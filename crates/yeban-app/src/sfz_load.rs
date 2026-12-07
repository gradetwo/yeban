//! SFZ 乐器**装载**与**离线音符探测**（用户："加载一个 SFZ ⇒ 出声"）。
//!
//! ## 数据流（每一步都复用既有设施，⛔ 无旁路）
//!
//! ```text
//! 文件文本 ──▶ SfzInstrument::load(text, &ParseLimits)   // 引擎的闭包式装载器（控制侧）
//!          ──▶ region_count()                            // 报告里的"区域数"
//!          ──▶ InMemorySample::sine(440 Hz, engine_hz, n) // ⚠ 样本数据是**内存正弦**
//!          ──▶ render_note_into(&sample, note, vel, &mut out, engine_hz)
//!          ──▶ 帧数 ＋ 能量（Σx²）                        // 可机械判定的"非静音"证据
//! ```
//!
//! ## ⭐ 导出音源上的**轨增益**（归属裁决 `R711`；⛔ 不重复计）
//!
//! ```text
//! TrackV3{mute, solo, solo_safe, volume_db} ──▶ yeban_engine::synth::track_gain_scale(...)
//!          ──▶ SfzTrackSource::with_track_gain(门)      // ⭐ 与引擎侧**同一个算子**
//!          ──▶ 乘在 render_note_into 的输出之外          // 乐器层 × 轨增益，⛔ 不重复
//! ```
//!
//! 值由 [`crate::render_core`] 逐轨算出（⛔ 本模块不写第二份 `volume_db ⇒ 线性` 换算）。
//!
//! ## ⭐ 导出音源上的**轨声相**（任务单 `#255`；⛔ 不写第二条曲线）
//!
//! ```text
//! TrackV3.pan ──▶ crate::audio_clip::track_pan_gains(project, track)  // 唯一曲线
//!            ──▶ SfzTrackSource::with_pan((左, 右))                  // ⭐ 与 MIDI 路径同一个入口
//!            ──▶ 乘在 render_note_into × 轨增益的输出之外            // 声相只乘一次
//! ```
//!
//! ⚠ 本类型只服务 **`--sfz` 旁路**；`TrackV3.sampler` 那条**模型链条**由
//! [`crate::export_wav::EngineTrackSource`] 在引擎轨输出（声相之前）之后乘**同一个**
//! `track_pan_gains` ⇒ 两条采样器入口与 MIDI 振荡器路径是同一条等功率曲线。
//! `pan == 0` ⇒ `(1.0, 1.0)` ⇒ `render_block` 走原来的"单声道铺到所有声道"分支，
//! 导出字节与接线前**逐位相同**。
//!
//! ## ⭐ 模型链条：`TrackV3.sampler` ⇒ 真的发声的摊平表（任务单 `#79`）
//!
//! ```text
//! EngineSnapshot::sfz_pending()   // ⭐ #78：引擎只带"这条轨有一份 SFZ"这一事实（⛔ 不读盘）
//!    ──▶ decode_sfz_plan(path)    // ⭐ 本模块：读盘 → 解析 → 路径全集 → 逐个解码 → prepare_with_samples
//!    ──▶ EngineSnapshot::with_sfz(track, plan)   // ⭐ 取代待摊平项（引擎侧既有入口）
//!    ──▶ SynthEngine::render_track(…, Some(plan.prepared()), …)  // 实时侧第三条音源支路
//! ```
//!
//! [`arm_pending_sfz`] 把这条链**一次走完**（`render_core` 在导出/录音的构造期调它）。
//! ⚠ 它与 `--sfz` **旁路**（[`SfzTrackSource`]）是两条**不同**的入口，关系与理由见
//! [`arm_pending_sfz`] 与 `render_core` 的模块文档：
//!
//! * **`--sfz <文件>`**：**整工程**用同一份 SFZ 替换引擎音源（旁路；不进引擎 SFZ 分支）；
//! * **`TrackV3.sampler`**：**按轨**绑定（模型链条；引擎 SFZ 分支真的发声）。
//!   两者同时给 ⇒ **旁路优先**（"整工程试听一份 SFZ"是显式请求）。
//!
//! ## ⚠ 三条诚实登记（⛔ 不假装）
//!
//! 1. **样本文件会被真读**：`sample=` 指到的文件经 [`read_sample_file`] 解码成**保声道**
//!    交错 `f32`（⭐ 任务单 `#85` 起按**后缀分派**：WAV 走 `yeban_render::wav::read_plain_wav_f32`，
//!    其余走 `yeban_decode::decode_path` —— 见下面的 ④；⭐ **立体声样本通路片起**
//!    两条腿都**保留声道**、⛔ 不再折单声道 —— 取代 R315 的声道 0 口径，见台账新条），
//!    报告行里写出
//!    `file(<path> frames=… channels=… rate=…)`。⚠ 仍然成立的两条限制：**WAV 那条腿**只吃 `hound`
//!    能读的 PCM／float WAV（16/24-bit 整数、32-bit 浮点）；任何一条腿读不到时都**如实回退**
//!    到内存正弦 [`InMemorySample::sine`] 并把原因写进来源文案
//!    （探测那一条 [`probe_note_energy`] 本身就用内存正弦 —— 它不解析 `sample=`）。
//!    ⭐ **"读不到"自任务单 `#83` 起是可判别的**：见下面的 ④。
//! 2. **红线 7**：`render_note_into` **每次调用都解析 ⇒ 分配** ⇒ 只能**离线/控制侧**调用，
//!    ⛔ 绝不可在音频回调里调用（与 `arm_from_snapshot` 同一条边）。
//! 3. **已接到导出/录音路径**：`--sfz` ＋ `--export-wav` / `--record-wav` 时，SFZ 音色经
//!    [`SfzTrackSource`] 进入音源链（报告里的 `wired_to_export=yes`）。单独给 `--sfz` 时仍是
//!    `wired_to_export=false` —— 那是"**没请求**导出/录音"，⛔ 不是"没接线"。
//!
//! ## ⭐ ④ **非 PCM-WAV 样本**（⭐ FLAC／OGG）：**已接线**（任务单 `#85` ⇒ 收窄 `#83` 的乙口径）
//!
//! ⭐ **接线后的格式面**（按**后缀**分派，见 [`decode_sample_classified`]）：
//!
//! | `sample=` 后缀 | 解码器 | 口径 |
//! | :--- | :--- | :--- |
//! | `.wav` / `.wave`（大小写不敏感） | `yeban_render::wav::read_plain_wav_f32`（hound） | **保声道**：交错 PCM 原样读出（换算与单声道腿同一份本体、声道 0 逐位相同） |
//! | **其余**（`.flac` / `.ogg` / …） | `yeban_decode::decode_path`（symphonia：wav／ogg／flac／vorbis／adpcm） | ⭐ **保声道**（交错原样，与 hound 那条腿**同一口径**） |
//!
//! ⚠ **口径差（⛔ 别踩）**：`DecodedAsset::samples()` 是**交织**多声道。立体声通路片
//! 之前两条腿都按 `step_by(channels)` 取**声道 0**（R315 裁决）；本片起交织数据
//! **连同声道数**一起进 [`InMemorySample`]，由引擎按帧/交错步长取数 —— ⛔ 把交织
//! 数据当单声道交给引擎（声道数字段填 1）会让立体声样本以 2× 帧数、左右交替
//! 发声，比折声道 0 更糟。两条腿对同一文件给出的交错 `f32` 与声道数必须一致
//! （端到端判据见 `tests/sfz_decoded_formats.rs`，已按本片改钉）。声道数 >2
//! 两条腿都**响亮拒绝**（sfizz 文件池只收 1/2 声道，见 [`decode_with_hound`]）。
//!
//! ⚠ **采样率不匹配**：`DecodedAsset::sample_rate()` 与工程采样率不同时**不重采样** ——
//! 它原样进 [`InMemorySample::sample_hz`]，由引擎既有的 `RenderRates::new(sample_hz, engine_hz)`
//! 在**播放速率**上换算（WAV 那条腿从来就是这个口径，⛔ 本单不新造第二条）。理由与
//! "为什么不接 rubato"见 [`decode_sample_classified`]。
//!
//! ⭐ **`#83` 的 `UnsupportedFormat` 因此收窄**：从前"⛔ 不是 PCM WAV"＝ `UnsupportedFormat`；
//! 现在只有**解码器真的不认识**（symphonia 探测失败 / 本构建没启用那个编解码器）才算。
//! 一份**损坏的 FLAC**（`fLaC` 魔数 ＋ 垃圾体）现在归 [`SampleReadFailure::Unreadable`] ——
//! 那是"文件在、也像那种容器，但读不动"，与"格式不受支持"是**两回事**。
//!
//! ⚠ **依赖边**：本单由**人类批文**（"加 `yeban-decode`"）在
//! `crates/yeban-app/Cargo.toml` 新增一条**工作区内部**边，并重生成
//! `docs/ledger/dependency-licenses.md`。⛔ 没有引入任何新的第三方包
//! （`symphonia`／`rubato` 早由 `yeban-mcp` 那条边进了 `Cargo.lock`）。
//!
//! ## ⭐ ⑤ **样本路径里的 Windows 反斜杠**（任务单 `#205`）
//!
//! SFZ 是 Windows 工具链的格式，`sample=arco\arco_c4_mf_down.wav` 是合法写法。在
//! macOS／Linux 上 `\` 只是**普通文件名字符** ⇒ `Path::join` 出一个不存在的名字 ⇒
//! 解码失败 ⇒ 如实回退内存正弦（`#203` 实测到的静音）。归一只发生在
//! [`resolve_sample_path`]（**读取前的路径解析**，两条消费腿共用）：
//!
//! * ① `sample=` 的值：由 [`normalize_sample_path`] 把 `\` 换成 `/`；
//! * ② `<control> default_path=`：`Region::sample_path()` 先拼前缀再交给同一个解析函数
//!   ⇒ **同一处归一**覆盖（`vsco2ce` 就是这种：`sample=` 干净，`default_path` 带 `\`）；
//! * ③ `#include`：**不归本模块管** —— `yeban-sfz` 的 include 沙箱早已在
//!   `parser.rs` 的 `check_relative` 做过 `raw.replace('\\', "/")`。⭐ 任务单 `#206`
//!   起 include 由**装载入口**（[`load_sfz_with_instrument`]）交给
//!   `SfzInstrument::load_with_includes` 真正展开；本模块只把被跳过的目标
//!   （缺失 / glob 无匹配）逐条放进 [`SfzLoadReport::include_issues`]。
//!
//! ⛔ **本层不改原样字符串**：`Region::sample`／`sample_path()`／
//! [`SfzDecodeReport::referenced_sample_paths`] 与引擎的 `missing_sample_paths` 仍逐字是
//! SFZ 写的东西（它们是**事实记录**，不是路径）；`label=`／`sw_label=` 等文本字段里的
//! `\` 也**一个都不动**。
//!
//! ## ⭐ ⑥ **`sample=*silence` 是内建伪样本**（任务单 `#217`）
//!
//! 规范逐字（<https://sfzformat.com/opcodes/sample/>）：ARIA 把 `sample=` 用于内建波形，
//! 其中 `*silence` 表示"region 存在、会被触发、但⛔ 不播任何采样"（典型用途：用
//! `group`/`off_by` 关掉别的 region）。同页并写明 "the `*` is a real character and not
//! a wildcard"。⇒ 它**不是文件名**，⛔ 不能交给 [`read_sample_file`] 去找。
//!
//! 修前（`#206` 实测）：`*silence` 被当文件 ⇒ `回退: …/Programs/*silence: No such file`
//! ⇒ 回退内存正弦 ⇒ **本该静音的 region 反而出声**。
//!
//! 修后两条消费腿都分得开：
//!
//! | 腿 | 位置 | 行为 |
//! | :--- | :--- | :--- |
//! | **摊平表**（`TrackV3.sampler` ⇒ 导出/录音） | [`decode_sfz_plan`] 跳过解码；引擎 `flatten_regions` 标 `NO_SAMPLE` | 进 `silent`、⛔ 不进 `missing`／`unreadable` ⇒ `sfz(... silent=1 missing=[])` |
//! | **`--sfz` 旁路** | [`region_sample_for`] 返回空 PCM ＋ [`BUILTIN_SILENCE_SOURCE`]；`render_note_into` 也跳过该 region | `source=sfz(builtin-silence(*silence))`，输出能量/峰值 **0** |
//!
//! ⚠ **只认小写 `*silence`**（规范只给 lowercase；登记语料 95 处全小写、大小写变体 0 处）。
//! `*Silence` 仍是一条普通样本路径（本仓不发明"大小写不敏感的内建值"）。
//! ⚠ 同页列出的其它 ARIA 波形（`*sine`/`*saw`/`*square`/`*triangle`/`*tri`/`*noise`）
//! **未实现**（语料 0 处）⇒ 仍按样本路径处理，⛔ 不假装有振荡器。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use yeban_decode::{DecodeError, DecodeOptions, decode_path};
use yeban_dsp::math::note_to_hz;
use yeban_engine::sfz_instrument::{
    InMemorySample, NotationShiftSource, SampleLoop, SfzInstrument, SfzPlan,
};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::EntityId;
use yeban_render::wav::WavError;
use yeban_sfz::error::SfzError;
use yeban_sfz::instrument::{BuiltinWaveform, builtin_waveform_pcm, is_builtin_silence_sample};
use yeban_sfz::notation::{NotationDetection, NotationMissReason};
use yeban_sfz::parser::Warning;
use yeban_sfz::parser::{IncludeBase, IncludeHit, IncludeIssue, ParseLimits};

/// ⭐ **控制侧读盘计数器**（任务单 `#80` 的缓存判据的**可观测量**）。
///
/// ## 数什么（对象 ＋ 单位）
///
/// | 读数 | 对象 | 单位 |
/// | :--- | :--- | :--- |
/// | `sfz_text_reads` | **本线程**对 SFZ 文本文件发起的 `read_to_string` | 次 |
/// | `sample_decodes` | **本线程**对 `sample=` 指向的样本（两条解码腿：WAV 走 hound／其余走 `yeban_decode`）发起的解码尝试 | 次 |
///
/// ⚠ 计的是**发起次数**（失败也算一次：读盘动作已经发生），⛔ 不是"成功次数"。
///
/// ## 为什么按线程计（⛔ 不用进程级 `AtomicU64`）
///
/// 与 `yeban-engine` 的 `release_probe` 同一条纪律：跨线程的窗口必须**按线程归账**，
/// 否则同一进程里并行的判据会互相污染读数（本仓实测过这类假红：目录计数被并行活动扰动，
/// 见 `sfz_load` 测试 c 的注释）。控制侧的装载/解码都发生在**调用它的那一条线程**上
/// （GUI 主线程 / MCP 控制线程 / 判据线程），因此按线程计恰好覆盖真实调用面。
///
/// ## 红线 7（实时线程零可见性）
///
/// 它只在**控制侧**（[`load_sfz_with_instrument`] 与 [`read_sample_file`]）自增；
/// 实时侧不读盘（引擎快照只带已摊平的表）⇒ ⛔ 音频回调一个字都不碰它。
pub mod read_probe {
    use std::cell::Cell;

    thread_local! {
        static SFZ_TEXT_READS: Cell<u64> = const { Cell::new(0) };
        static SAMPLE_DECODES: Cell<u64> = const { Cell::new(0) };
    }

    /// 一次读盘读数的**快照**（单位：次）。
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SfzReadCounts {
        /// SFZ 文本文件的读盘尝试次数。
        pub sfz_text_reads: u64,
        /// 样本（WAV 走 hound；其余走 `yeban_decode`，任务单 `#85`）的解码尝试次数。
        pub sample_decodes: u64,
    }

    impl SfzReadCounts {
        /// 两个分量之和（仍是一个"次数"）。
        #[must_use]
        pub const fn total(self) -> u64 {
            self.sfz_text_reads + self.sample_decodes
        }

        /// 相对 `earlier` 的**增量**（`self − earlier`，逐分量）。
        ///
        /// ⚠ 前一个读数更大时**饱和到 0**（⛔ 不 panic、⛔ 不绕回）。
        #[must_use]
        pub const fn since(self, earlier: Self) -> Self {
            Self {
                sfz_text_reads: self.sfz_text_reads.saturating_sub(earlier.sfz_text_reads),
                sample_decodes: self.sample_decodes.saturating_sub(earlier.sample_decodes),
            }
        }
    }

    /// 此刻**本线程**的读数。
    #[must_use]
    pub fn counts() -> SfzReadCounts {
        SfzReadCounts {
            sfz_text_reads: SFZ_TEXT_READS.with(Cell::get),
            sample_decodes: SAMPLE_DECODES.with(Cell::get),
        }
    }

    /// 记一次 SFZ 文本读盘尝试（[`super::load_sfz_with_instrument`] 唯一调用点）。
    pub(super) fn note_sfz_text_read() {
        SFZ_TEXT_READS.with(|counter| counter.set(counter.get().saturating_add(1)));
    }

    /// 记一次样本解码尝试（[`super::read_sample_file`] 唯一调用点）。
    pub(super) fn note_sample_decode() {
        SAMPLE_DECODES.with(|counter| counter.set(counter.get().saturating_add(1)));
    }
}

/// 探测用的样本源（440 Hz 内存正弦）的文案——报告行里逐字使用。
pub const SAMPLE_SOURCE: &str = "in-memory-sine(440Hz)";

/// ⭐ 任务单 `#217`：`source=` 里**内建静音伪样本**的文案。
///
/// 它必须与三种既有来源**一眼分得开**（⛔ 不混淆）：
/// `file(<path> frames=… rate=…)`（真读到文件）、[`SAMPLE_SOURCE`]（回退正弦）、
/// 以及带 `回退:` 的原因版。`*silence` 是规范内建值，⛔ 不是"读不到的文件"。
pub const BUILTIN_SILENCE_SOURCE: &str = "builtin-silence(*silence)";

/// ⭐ T-FIX-2014335：`source=` 里**内建波形伪样本**的文案前缀
/// （完整形如 `builtin-waveform(*sine)`，与 [`BUILTIN_SILENCE_SOURCE`] 同形）。
pub const BUILTIN_WAVEFORM_SOURCE_PREFIX: &str = "builtin-waveform";

/// ⭐ T-FIX-2014335：内建波形生成缓冲的帧数 —— 1 秒 @ 48 kHz。1 秒足够让
/// 整数个周期（最低可听基频也有数十个周期）无缝循环；单份缓冲 192 KB，
/// 同一份表共享（`Arc`），不随区域数放大。
const BUILTIN_WAVEFORM_FRAMES: usize = 48_000;

/// ⭐ T-FIX-2014335：为一条 ARIA 内建波形生成共享表里的那份 [`InMemorySample`]。
///
/// 缓冲固有基频 = 引用区域的 `pitch_keycenter` 音高（[`note_to_hz`]），于是
/// 既有 `Region::playback_rate` 不用改就能 trans 到演奏音高；`loop_points`
/// 覆盖整段缓冲（整数个周期 ⇒ 无缝循环）。
fn builtin_waveform_sample_data(waveform: BuiltinWaveform, keycenter: i32) -> InMemorySample {
    let freq_hz = note_to_hz(keycenter as f32);
    InMemorySample {
        pcm: Arc::new(builtin_waveform_pcm(
            waveform,
            48_000.0,
            freq_hz,
            BUILTIN_WAVEFORM_FRAMES,
        )),
        channels: 1,
        sample_hz: 48_000.0,
        loop_points: Some(SampleLoop {
            start: 0,
            end: BUILTIN_WAVEFORM_FRAMES as u32,
        }),
    }
}

/// 探测音符的默认音高（A4）。
pub const DEFAULT_PROBE_NOTE: u8 = 60;

/// 探测用的力度。
pub const DEFAULT_PROBE_VELOCITY: u8 = 100;

/// 装载失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SfzLoadError {
    /// 读文件失败。
    Read(String),
    /// SFZ 文本非法（语法/超限）—— 引擎原样透出的裁决。
    Parse(String),
    /// 样本文件读取/解码失败（⭐ 任务单 `#85` 起格式面 = PCM／float WAV **＋ FLAC／OGG**）。
    ///
    /// ⭐ 需要区分"文件不存在 / 格式不受支持 / 文件在但读不动"时走 [`decode_sfz_plan`]：
    /// 它把同一次失败同时填进 [`SfzDecodeReport::unreadable_sample_reasons`]。
    Sample(String),
    /// 代际已前进：这份 SFZ 装载已被更新的请求取代，中止（L-03）。
    ///
    /// ⛔ 不是失败：调用方应静默丢弃（宿主的 `drain_arm_outcomes` 不把它记入
    /// 失败记录），⛔ 不得当成解码失败上报。
    Cancelled(String),
}

impl core::fmt::Display for SfzLoadError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Read(reason) => write!(formatter, "读 SFZ 失败: {reason}"),
            Self::Parse(reason) => write!(formatter, "SFZ 非法: {reason}"),
            Self::Sample(reason) => write!(formatter, "样本读取失败: {reason}"),
            Self::Cancelled(reason) => write!(formatter, "SFZ 装载已取消: {reason}"),
        }
    }
}

impl core::error::Error for SfzLoadError {}

/// 代际取消令牌（L-03）：后台装载在解码每个样本前检查它。
///
/// `current` 是宿主侧每轨一个的共享代际计数器（见 [`crate::arm_worker::ArmWorker`]）；
/// `expected` 是本件工作派发时的代际。派发该轨新请求时计数器 +1 ⇒ 旧请求的
/// [`Self::is_cancelled`] 立即为真，旧请求在下一个样本边界中止（工作线程停止
/// 新工作 ≤200ms：一次样本解码远短于此时限；队列里还没开始的旧请求在入口处
/// 直接取消，⛔ 不解码）。
#[derive(Clone, Debug)]
pub struct SfzLoadGeneration {
    current: std::sync::Arc<std::sync::atomic::AtomicU64>,
    expected: u64,
}

impl SfzLoadGeneration {
    /// 新令牌：`current` 为共享计数器，`expected` 为派发时代际。
    #[must_use]
    pub fn new(current: std::sync::Arc<std::sync::atomic::AtomicU64>, expected: u64) -> Self {
        Self { current, expected }
    }

    /// 代际是否已前进（本件工作已被更新的请求取代）。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.current.load(std::sync::atomic::Ordering::SeqCst) != self.expected
    }
}

/// T-FIX-2003884：给 SFZ 装载失败附加上**受影响轨道**身份（`轨道 轨名(ULID): ...`
/// 或 `轨道 ULID: ...`），确保文件缺失/解析失败时用户一眼能看出**缺哪个文件、影响哪条轨**。
/// 幂等：若消息已带 `轨道 ` 前缀则原样返回，避免多层包装重复前缀。
#[must_use]
pub fn with_track_context(
    error: SfzLoadError,
    track: EntityId,
    track_name: Option<&str>,
) -> SfzLoadError {
    let id = track.to_canonical_string();
    let label = match track_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("轨道 {name}({id})"),
        None => format!("轨道 {id}"),
    };
    let attach = |reason: String| {
        if reason.starts_with("轨道 ") {
            reason
        } else {
            format!("{label}: {reason}")
        }
    };
    match error {
        SfzLoadError::Read(reason) => SfzLoadError::Read(attach(reason)),
        SfzLoadError::Parse(reason) => SfzLoadError::Parse(attach(reason)),
        SfzLoadError::Sample(reason) => SfzLoadError::Sample(attach(reason)),
        SfzLoadError::Cancelled(reason) => SfzLoadError::Cancelled(attach(reason)),
    }
}

/// 一次音符探测的读数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SfzProbeReading {
    /// 探测音高。
    pub note: u8,
    /// 探测力度。
    pub velocity: u8,
    /// `render_note_into` 写入的帧数（`0` = 没有匹配区域，**合法**：该音符不发声）。
    pub frames: usize,
    /// 输出能量 `Σx²`（`0.0` = 静音）。
    pub energy: f32,
}

impl SfzProbeReading {
    /// `true` 表示这次探测**真的出了声**（有帧且能量大于 0）。
    #[must_use]
    pub fn is_audible(&self) -> bool {
        self.frames > 0 && self.energy > 0.0
    }
}

/// 一条被忽略的未知 opcode：名字 + 首次出现的行号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownOpcodeNote {
    /// opcode 名（原文，大小写敏感）。
    pub name: String,
    /// 首次扫到它的行号（1-based；与解析器 `Warning::UnknownOpcode.line` 同源）。
    pub line: usize,
}

/// 解析告警的**结构化摘要**（T-FIX-485）：未知 opcode 计数 + 前若干条名字/行号 + 截断事实。
///
/// 为什么要有它：解析器早就产生 [`Warning::UnknownOpcode`] 与 [`Warning::Truncated`]（裁决
/// R46：截断是真实发生的事实，必须出现在公开输出里），但装载报告过去只报区域数 ⇒
/// 用户看不到哪些 opcode 被忽略、告警是否被截断，违反"默认不能静默"。
///
/// ⚠ 预览是**有界**的（[`MAX_UNKNOWN_OPCODE_PREVIEW`]）：超出的部分靠 `total` /
/// `unknown_opcode_count` / `truncated` 三个计数如实交代，⛔ 不假装只有预览那几条。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SfzWarningsSummary {
    /// 解析器给出的告警总条数（含 `Truncated` 标记本身）。
    pub total: usize,
    /// 未知 opcode 的**去重后**条数（解析器按名去重）。
    pub unknown_opcode_count: usize,
    /// 未知 opcode 的前若干条（名字 + 行号，按解析顺序）。
    pub unknown_opcodes: Vec<UnknownOpcodeNote>,
    /// 解析器的告警表是否被 `max_warnings` 截断过。
    pub truncated: bool,
    /// 截断时实际保留的实质告警条数（未截断 ⇒ 0）。
    pub kept: usize,
    /// 截断时被丢弃的实质告警条数（未截断 ⇒ 0）。
    pub dropped: usize,
    /// 前若干条**全部类别**的告警原文（`Truncated` 标记除外，最多
    /// [`MAX_UNKNOWN_OPCODE_PREVIEW`] 条）。
    ///
    /// 为什么单独留这一列：面板要把**钳位告警**（`ClampedStaticValue` /
    /// `ClampedModulationDepth`）与未知 opcode 一起显示；旧摘要只数 unknown
    /// opcode，钳位告警虽进了 `total`，用户却看不到具体是哪一条。本列与
    /// [`Self::unknown_opcodes`] 同源（都从 `from_warnings` 的唯一入口折叠），
    /// ⛔ 不是第二份解析结果。
    pub warning_lines: Vec<String>,
    /// 钳位类告警的条数（`ClampedStaticValue` ＋ `ClampedModulationDepth`）。
    pub clamped_count: usize,
}

/// 未知 opcode 预览最多列几条（其余靠计数交代）。
pub const MAX_UNKNOWN_OPCODE_PREVIEW: usize = 8;

impl SfzWarningsSummary {
    /// 从解析器的告警切片折叠出摘要（唯一入口：报告与回执读的是同一份）。
    #[must_use]
    pub fn from_warnings(warnings: &[Warning]) -> Self {
        let mut summary = Self {
            total: warnings.len(),
            ..Self::default()
        };
        for warning in warnings {
            if !matches!(warning, Warning::Truncated { .. }) {
                if summary.warning_lines.len() < MAX_UNKNOWN_OPCODE_PREVIEW {
                    summary.warning_lines.push(warning.to_string());
                }
                if matches!(
                    warning,
                    Warning::ClampedModulationDepth { .. } | Warning::ClampedStaticValue { .. }
                ) {
                    summary.clamped_count += 1;
                }
            }
            match warning {
                Warning::UnknownOpcode { line, name } => {
                    summary.unknown_opcode_count += 1;
                    if summary.unknown_opcodes.len() < MAX_UNKNOWN_OPCODE_PREVIEW {
                        summary.unknown_opcodes.push(UnknownOpcodeNote {
                            name: name.clone(),
                            line: *line,
                        });
                    }
                }
                Warning::Truncated { kept, dropped } => {
                    summary.truncated = true;
                    summary.kept = *kept;
                    summary.dropped = *dropped;
                }
                _ => {}
            }
        }
        summary
    }

    /// 一条告警都没有（未截断、无未知 opcode、总数为 0）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// 预览串：`name@line,name@line[,…]`；无未知 opcode ⇒ `-`。
    #[must_use]
    pub fn preview(&self) -> String {
        if self.unknown_opcodes.is_empty() {
            return "-".to_owned();
        }
        self.unknown_opcodes
            .iter()
            .map(|note| format!("{}@{}", note.name, note.line))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// 回执字段（`key=value`，与 `load-sfz` 其余字段同一形态；⛔ 不在这里拼散文）。
    #[must_use]
    pub fn receipt_fields(&self) -> Vec<String> {
        vec![
            format!("warnings={}", self.total),
            format!("unknownOpcodes={}", self.unknown_opcode_count),
            format!("clampedWarnings={}", self.clamped_count),
            format!("unknownOpcodeList={}", self.preview()),
            format!(
                "warningsTruncated={}",
                if self.truncated { "yes" } else { "no" }
            ),
            format!(
                "warningsKept={} warningsDropped={}",
                self.kept, self.dropped
            ),
        ]
    }
}

/// 装载报告（形态照 `MidiImportReport`：路径／字节／区域数／探测读数／诚实字段）。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzLoadReport {
    /// SFZ 文件路径。
    pub path: PathBuf,
    /// 文件字节数。
    pub bytes: u64,
    /// 区域数（`SfzInstrument::region_count`）。
    pub regions: usize,
    /// 探测读数（`probe_note = None` 时为 `None`）。
    pub probe: Option<SfzProbeReading>,
    /// **探测那一步**的样本来源文案（恒为 [`SAMPLE_SOURCE`] —— `probe_note_energy` 不解析
    /// `sample=`）。导出/录音真正用的样本来源由 `export_wav` 报告行的 `source=` 给出。
    pub sample_source: String,
    /// 是否已经接到导出/录音的音源上：默认 `false`（本次装载**没有请求**导出/录音），
    /// 调用方（CLI 的 `run_batch`）在真的要用它导出/录音时改写为 `true`。
    pub wired_to_export: bool,
    /// ⭐ `#206`：`#include` **容错展开时被跳过的**目标（文件不存在 / glob 无匹配）。
    ///
    /// 空 ⇒ 全部 include 都读到了。每条都带**行号 + 请求路径 + 原因**；装载本身
    /// **不会**因为一条缺失就失败（其余 include 与 inline `<region>` 照常）。
    pub include_issues: Vec<IncludeIssue>,
    /// ⭐ T-FIX-2005425：成功命中的 `#include`（含**实际落盘路径**与所用基准）。
    ///
    /// `Programs/` 回退命中在 [`Self::panel_lines`] 里单独醒目展示；入口目录命中
    /// 仍逐条保留结构化记录，⛔ 不静默。
    pub include_hits: Vec<IncludeHit>,
    /// ⭐ T-FIX-485：解析告警的结构化摘要（未知 opcode / 截断事实）。
    ///
    /// 空摘要 ⇒ 解析器一条告警都没发（⛔ 不是"没接线"：`from_warnings` 是唯一入口）。
    pub warnings: SfzWarningsSummary,
    /// ⭐ 阶段 2：(b) 记法检测的**结构化报告**（命中/未命中原因 + 证据计数）。
    ///
    /// `None` 只出现在 (c) 手动覆盖在场时（检测**停跑**，⛔ 不是"没结论"）。
    /// 未命中时本字段照样有值 —— "没移位"必须带原因，⛔ 不许静默。
    pub notation: Option<NotationDetection>,
    /// ⭐ 阶段 2：实际施加的**外部移位**（半音；文件自带 (a) 之外的那份）。
    pub notation_shift: i32,
    /// ⭐ 阶段 2：外部移位的来源（自动检测／手动覆盖／无）。
    pub notation_source: NotationShiftSource,
    /// ⭐ 阶段 2：文件自带移位 (a) 的**逐 region 归属**（`(region 下标, 半音)`，
    /// 只含非零；空 ⇒ 文件没声明 (a)，或声明被后续 `<control>` 归零）。
    pub declared_shifts: Vec<(usize, i32)>,
    /// ⭐ 阶段 2：**移位后**实际覆盖键位范围（`min(lokey) ..= max(hikey)`，
    /// 只数 note 触发 region）；无 note 触发 region ⇒ `None`。
    pub key_range: Option<(i32, i32)>,
}

impl SfzLoadReport {
    /// 一行可读摘要（CLI 打印它）。
    #[must_use]
    pub fn summary(&self) -> String {
        // ⭐ T-FIX-577：报告行必须把"这份 SFZ 引用的 `sample=` 有几条不在盘上"印出来
        // —— 否则 `--sfz` 只留一行 `sample_source=in-memory-sine(440Hz)` 看起来正常，
        // 实际一个 wav 都没装。只在**打印报告**时查盘（⛔ 不让每次装载都扫一遍）；
        // 查不了（文件被移走）⇒ 如实写 `-`，⛔ 不编 0。
        let missing_samples = missing_sample_refs(&self.path)
            .map_or_else(|_| "-".to_owned(), |missing| missing.len().to_string());
        let include_fallback = self
            .include_hits
            .iter()
            .filter(|hit| hit.base == IncludeBase::ProgramsDirectory)
            .count();
        let probe = match self.probe {
            Some(reading) => format!(
                "{}:{}:{}:{}",
                reading.note, reading.velocity, reading.frames, reading.energy
            ),
            None => "-".to_owned(),
        };
        format!(
            "loaded-sfz: path={} bytes={} regions={} include_issues={} include_fallback={} missing_samples={} sample_source={} probe(note:vel:frames:energy)={probe} wired_to_export={} warnings={} unknown_opcodes={} unknown_opcode_list={} warnings_truncated={} warnings_kept={} warnings_dropped={}",
            self.path.display(),
            self.bytes,
            self.regions,
            self.include_issues.len(),
            include_fallback,
            missing_samples,
            self.sample_source,
            if self.wired_to_export { "yes" } else { "no" },
            self.warnings.total,
            self.warnings.unknown_opcode_count,
            self.warnings.preview(),
            if self.warnings.truncated { "yes" } else { "no" },
            self.warnings.kept,
            self.warnings.dropped,
        )
    }

    /// ⭐ 阶段 2：记法适配的**响亮报告行**（⛔ 绝不静默移位是硬口径）。
    ///
    /// 只在有事可报时产行：文件自带 (a) 生效、(b) 命中、(c) 覆盖生效、
    /// (b) 未命中但**疑似**（带手动出路）、**零证据**（音名键位 + 采样无
    /// 嵌入根音，独立点名）。普通对齐乐器（未命中、无疑似、无 (a)、非零
    /// 证据形态）⇒ 空 —— 它们的完整结论在 [`Self::notation`] 结构里，
    /// 不刷屏。
    /// 文案构造与 [`SfzDecodeReport::notation_lines`] 共用
    /// [`notation_report_lines`]（⛔ 不许两份措辞）。
    #[must_use]
    pub fn notation_lines(&self) -> Vec<String> {
        notation_report_lines(
            &self.declared_shifts,
            self.notation_source,
            self.notation_shift,
            self.notation.as_ref(),
        )
    }

    /// ⭐ T-FIX-999：GUI「SFZ 装载报告」面板的**逐轨文本**（空 ⇒ 无装载告警）。
    ///
    /// 只读**这一份** [`SfzLoadReport`]：解析告警（未知 opcode / 钳位 /
    /// effect 未处理等）来自 [`SfzWarningsSummary::warning_lines`]，include
    /// 缺口来自 [`Self::include_issues`]，记法适配行来自
    /// [`Self::notation_lines`]。⛔ 不重读 SFZ、⛔ 不另建报告结构。
    #[must_use]
    pub fn panel_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.warnings.total > 0 {
            lines.push(format!(
                "解析告警 {} 条（钳位 {}，未知 opcode {}）",
                self.warnings.total,
                self.warnings.clamped_count,
                self.warnings.unknown_opcode_count
            ));
            lines.extend(self.warnings.warning_lines.iter().cloned());
            if self.warnings.truncated {
                lines.push(format!(
                    "告警表被截断：保留 {} 条，丢弃 {} 条",
                    self.warnings.kept, self.warnings.dropped
                ));
            }
        }
        for issue in &self.include_issues {
            lines.push(format!("include 缺口：{issue}"));
        }
        for hit in &self.include_hits {
            if hit.base == IncludeBase::ProgramsDirectory {
                lines.push(format!(
                    "include 回退：第 {} 行 `#include \"{}\"` 命中 {}（Programs 基准）",
                    hit.line, hit.path, hit.resolved
                ));
            }
        }
        lines.extend(self.notation_lines());
        lines
    }
}

/// ⭐ 记法适配响亮行的**唯一**文案构造（装载报告与解码报告共用）。
///
/// 入参就是两份报告共同的那组事实：(a) 逐 region 归属、外部移位来源、
/// 外部移位量、(b) 的结构化结论。规则同 [`SfzLoadReport::notation_lines`]：
/// 只在有事可报时产行，普通对齐乐器 ⇒ 空。
fn notation_report_lines(
    declared_shifts: &[(usize, i32)],
    notation_source: NotationShiftSource,
    notation_shift: i32,
    notation: Option<&NotationDetection>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !declared_shifts.is_empty() {
        let mut values: Vec<i32> = declared_shifts.iter().map(|&(_, shift)| shift).collect();
        values.sort_unstable();
        values.dedup();
        let rendered: Vec<String> = values.iter().map(|value| format!("{value:+}")).collect();
        lines.push(format!(
            "记法适配：文件自带移位（note_offset/octave_offset）在 {} 个 region 生效：{} 半音",
            declared_shifts.len(),
            rendered.join("/")
        ));
    }
    match notation_source {
        NotationShiftSource::AutoDetected => {
            if let Some(detection) = notation {
                lines.push(format!(
                    "记法适配：检测到八度记法冲突，已整体移位 {:+} 半音；证据 {}/{} 个音名 region 的嵌入根音一致（带采样 region 共 {} 个）",
                    notation_shift,
                    detection.matching_count(),
                    detection.evidence_count,
                    detection.sampled_region_count,
                ));
            }
        }
        NotationShiftSource::ManualOverride => {
            if notation_shift != 0 {
                lines.push(format!(
                    "记法适配：按工程手动八度覆盖移位 {:+} 半音（手动覆盖优先，自动检测未运行）",
                    notation_shift,
                ));
            }
        }
        NotationShiftSource::None => {
            if let Some(detection) = notation {
                if detection.miss_reason == Some(NotationMissReason::NoEvidence) {
                    // ⭐ **零证据独立行**（修复建议第 1 条）：文件用音名写
                    //    键位、采样却没有嵌入根音 ⇒ 检测**原理上**无从判定。
                    //    这类文件（SSO 式老库）必须被单独点名并给出手动
                    //    出路，⛔ 不许与「数字键位、本来就没什么可查」的
                    //    普通文件一样一行不发。
                    lines.push(format!(
                        "记法适配：文件用音名写键位（{} 个 region），但采样没有嵌入根音，自动检测零证据、未移位（notation_shift=0 reason=no_evidence evidence={}/{}）；若按作者键位触发静音，多半是采样库的八度记法与夜半的 IPN（C4=60）不一致，可用八度覆盖修正（setTrackSampler 的 noteOctaveOverride 或乐器面板）",
                        detection.named_key_region_count,
                        detection.evidence_count,
                        detection.sampled_region_count,
                    ));
                } else if let Some(suspected) = detection.suspected_shift {
                    let reason = detection
                        .miss_reason
                        .map_or("证据不足", |reason| reason.describe());
                    lines.push(format!(
                        "记法适配：疑似八度记法偏移 {:+} 半音，证据不足未自动移位（{reason}）；可在乐器面板手动设八度覆盖，或用 setTrackSampler 的 noteOctaveOverride 写入工程",
                        suspected,
                    ));
                }
            }
        }
    }
    lines
}

/// 装载一份 SFZ 并（可选）探测一个音符。
///
/// # Errors
///
/// 读文件失败 / SFZ 文本非法。⛔ 本函数**不写任何文件** ⇒ 失败时不会留下半成品。
pub fn load_sfz(
    path: &Path,
    probe_note: Option<u8>,
    engine_hz: f32,
) -> Result<SfzLoadReport, SfzLoadError> {
    load_sfz_with_instrument(path, probe_note, engine_hz).map(|(report, _instrument)| report)
}

/// 与 [`load_sfz`] 相同，但**同时交出乐器本体**（`--sfz` ＋ `--export-wav` 接线要用它发声）。
///
/// ⭐ 任务单 `#206`：本函数是**唯一**的 SFZ 读入口，因此 `#include` 展开也在这里接线：
/// 根文本仍在**这里**读（读盘计数与字节数口径不变），但解析交给
/// [`SfzInstrument::load_with_includes`]（`base_dir` ＝ 根文件所在目录）。
/// 缺失的 include 只记进 [`SfzLoadReport::include_issues`]，⛔ 不让整份乐器失败。
///
/// # Errors
///
/// 与 [`load_sfz`] 相同。
pub fn load_sfz_with_instrument(
    path: &Path,
    probe_note: Option<u8>,
    engine_hz: f32,
) -> Result<(SfzLoadReport, SfzInstrument), SfzLoadError> {
    load_sfz_adapted(path, probe_note, engine_hz, None)
}

/// ⭐ 阶段 2：与 [`load_sfz_with_instrument`] 相同，但调用方给出 (c) **手动
/// 八度覆盖**（半音，来自工程乐器绑定）：有值 ⇒ (b) 自动检测**停跑**、
/// 外部移位直接取覆盖值；`None` ⇒ 跑 (b)，命中才施加。
///
/// 适配在装载期只跑一次，结论（结构化报告 + 响亮行）进 [`SfzLoadReport`]；
/// 探测在适配**之后**做 ⇒ 探测读数就是用户将听到的键位。
///
/// # Errors
///
/// 与 [`load_sfz_with_instrument`] 相同。
pub fn load_sfz_adapted(
    path: &Path,
    probe_note: Option<u8>,
    engine_hz: f32,
    override_shift: Option<i32>,
) -> Result<(SfzLoadReport, SfzInstrument), SfzLoadError> {
    // ⭐ 读盘计数器（任务单 `#80`）：只在这里自增 —— 本函数是 SFZ 文本**唯一**的读入口。
    read_probe::note_sfz_text_read();
    let text = std::fs::read_to_string(path)
        .map_err(|error| SfzLoadError::Read(format!("读 `{}` 失败: {error}", path.display())))?;
    let bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);
    let limits = ParseLimits::default();
    // 控制侧专用（会分配）—— 见模块文档 ②。
    // ⭐ `#206`：有目录 + UTF-8 文件名 ⇒ 走 include 展开；否则退回纯文本（既有行为）。
    let base_dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let entry = path.file_name().and_then(|name| name.to_str());
    let mut instrument = match entry {
        Some(entry) if !entry.is_empty() => {
            SfzInstrument::load_with_includes(text, base_dir, entry, &limits)
        }
        _ => SfzInstrument::load(text, &limits),
    }
    .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    // ⭐ 阶段 2 记法适配（§14.4）：证据锚点 = WAV `smpl` 嵌入根音（按解析后
    //    路径缓存，每个文件只扫一遍）；非 WAV 样本没有这个锚点 ⇒ 不进证据集。
    let root_cache = std::cell::RefCell::new(BTreeMap::<PathBuf, Option<i32>>::new());
    let adaptation = instrument
        .adapt_notation(
            &|sample_path| {
                // ⭐ T-FIX-126：逃逸样本**不进证据集**（⛔ 不判根外文件的 `smpl`）。
                let Ok(resolved) = resolve_sample_path(path, Path::new(sample_path)) else {
                    return None;
                };
                if !is_wav_suffix(&resolved) {
                    return None;
                }
                root_cache
                    .borrow_mut()
                    .entry(resolved.clone())
                    .or_insert_with(|| read_wav_smpl_unity_note(&resolved))
                    .as_ref()
                    .copied()
            },
            override_shift,
        )
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let declared_shifts: Vec<(usize, i32)> = instrument
        .with_instrument(|parsed| parsed.declared_note_shifts().collect())
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let key_range = instrument
        .key_range()
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let probe = probe_note
        .map(|note| probe_note_energy(&instrument, note, engine_hz))
        .transpose()?;
    Ok((
        SfzLoadReport {
            path: path.to_path_buf(),
            bytes,
            regions: instrument.region_count(),
            probe,
            sample_source: SAMPLE_SOURCE.to_owned(),
            // 默认 `false`（本次装载没有请求导出/录音）；调用方（CLI）在真的要用它导出/录音时改写为 `true`。
            wired_to_export: false,
            include_issues: instrument.include_issues().to_vec(),
            include_hits: instrument.include_hits().to_vec(),
            warnings: SfzWarningsSummary::from_warnings(instrument.warnings()),
            notation: adaptation.detection,
            notation_shift: adaptation.applied_shift,
            notation_source: adaptation.source,
            declared_shifts,
            key_range,
        },
        instrument,
    ))
}

/// 用一个内存正弦样本触发 `note`，返回帧数与能量（离线/控制侧）。
///
/// ⭐ T-FIX-1143：`set_ccN` 初值播种 —— 有种子表 ⇒ 带探针渲染
/// （`loccN`/`hiccN` 门控与 `amplitude_ccN` 按播种后 CC 值判定）；
/// 无 `set_ccN` ⇒ 走旧入口，与接线前逐位相同。种子表先拷到栈上 128 B：
/// 探针闭包借用它，`instrument` 同时被借用，拷贝把两者解耦
/// （与 [`SfzTrackSource::ensure_rendered`] 同款做法）。
///
/// # Errors
///
/// 文本在此期间变得非法时透出解析错误（正常路径不会发生）。
pub fn probe_note_energy(
    instrument: &SfzInstrument,
    note: u8,
    engine_hz: f32,
) -> Result<SfzProbeReading, SfzLoadError> {
    // 0.5 秒的样本数据足够覆盖一次探测（引擎按 `RenderRates` 换算播放速率）。
    let frames = usize::try_from(engine_hz.max(1.0) as u64 / 2)
        .unwrap_or(1)
        .max(1);
    let source = InMemorySample::sine(440.0, engine_hz, frames);
    let mut out = vec![0.0_f32; frames];
    let written = match cc_seeds_of(instrument) {
        Some(seeds) => {
            let probe = |cc: u8| seeds.get(usize::from(cc)).copied().unwrap_or(0);
            instrument
                .render_note_into_with_cc(
                    &source,
                    note,
                    DEFAULT_PROBE_VELOCITY,
                    Some(&probe),
                    0.0,
                    &mut out,
                    engine_hz,
                )
                .map_err(|error| SfzLoadError::Parse(error.to_string()))?
        }
        None => instrument
            .render_note_into(&source, note, DEFAULT_PROBE_VELOCITY, &mut out, engine_hz)
            .map_err(|error| SfzLoadError::Parse(error.to_string()))?,
    };
    let energy: f32 = out.iter().map(|sample| sample * sample).sum();
    Ok(SfzProbeReading {
        note,
        velocity: DEFAULT_PROBE_VELOCITY,
        frames: written,
        energy,
    })
}

/// 把一个 SFZ 样本读成 [`InMemorySample`]（⭐ 任务单 `#85` 起支持 **FLAC／OGG**）。
///
/// ⭐ **立体声样本通路片起保留声道**（取代 R315 的"取声道 0"裁决）：立体声样本
/// 交错原样进 [`InMemorySample`] 并带声道数，引擎真立体声发声；⛔ 仍不自己
/// 发明下混规则 —— 声道数 >2 的文件两条腿都**响亮拒绝**（sfizz 文件池口径）。
/// **两条解码腿用同一口径**：WAV 走 `hound`（保声道腿，换算与旧单声道腿同一份
/// 本体、声道 0 逐位不变），其余走 `yeban_decode`。
///
/// # Errors
///
/// 读文件 / 解码失败 ⇒ [`SfzLoadError::Sample`]。
/// ⭐ 若调用方需要**可判别理由**（文件不存在 / 格式不受支持 / 文件在但读不动），
/// 走 [`decode_sfz_plan`] —— 它用 [`decode_sample_classified`] 并填
/// [`SfzDecodeReport::unreadable_sample_reasons`]。
pub fn read_sample_file(path: &Path) -> Result<(InMemorySample, u64, String), SfzLoadError> {
    decode_sample_classified(path).map_err(|failure| SfzLoadError::Sample(failure.detail))
}

/// [`read_sample_file`] 的实现体：**按后缀分派**两条解码腿，失败时**带上**可判别理由。
///
/// ## 分派（任务单 `#85`；⛔ 唯一判据是**文件后缀**）
///
/// | 后缀 | 腿 | 依据 |
/// | :--- | :--- | :--- |
/// | `wav` / `wave`（大小写不敏感） | [`decode_with_hound`] | ⭐ **保持既有 WAV 路径逐位不变**（`BASELINE_WAV_READ` 的指纹就是它） |
/// | **其余**（含 `.flac` / `.ogg` / 未知 / 无后缀） | [`decode_with_yeban_decode`] | 通用入口：symphonia 按**内容**探测容器 |
///
/// ⚠ **为什么按后缀而不是按内容嗅探**：内容嗅探会为 `.wav` 增加一次读盘/探测，并且
/// "哪个读取器先认领"变成一条隐含规则；按后缀分派让"WAV 走老腿"这条**可判据的**承诺
/// 逐字成立（既有判据 `sfz_sample_formats::the_wav_sample_path_is_bit_identical_...` 断言
/// 的正是它）。代价如实登记：**无后缀／冷门后缀的 WAV** 现在走通用腿（symphonia 也解 WAV，
/// 结果同口径），`.wav` 但 hound 读不动的位深（32-bit 整数）**仍然读不动**（⛔ 不被新腿救回）。
///
/// ## 采样率（任务单 `#85` 第 4 条：**不重采样**）
///
/// 两条腿都**原样上报文件自己的采样率**（[`InMemorySample::sample_hz`]），由引擎既有的
/// `RenderRates::new(source.sample_hz, engine_hz)` 在**播放速率**上换算。
/// ⛔ 本层**不**调 `rubato` —— 那会把"引擎已经处理好的事"做成第二条换算，
/// 且 WAV 那条腿从来就是这个口径（44.1 kHz 样本在 48 kHz 工程里一直靠播放速率换算）。
///
/// ⚠ 读盘计数（任务单 `#80`）在**这里**自增：**两条腿都会先经过它** ⇒ 两条入口
/// （[`read_sample_file`] 与 [`decode_sfz_plan`]）各调一次都恰好记**一次**，与接线前**逐次相同**
/// （⛔ 不多不少；⛔ 也没有因为分派而多记一次）。
fn decode_sample_classified(
    path: &Path,
) -> Result<(InMemorySample, u64, String), UnreadableSample> {
    read_probe::note_sample_decode();
    if is_wav_suffix(path) {
        decode_with_hound(path)
    } else {
        decode_with_yeban_decode(path)
    }
}

/// 后缀是不是**既有 hound 路径**的那一族（`wav` / `wave`，大小写不敏感）。
///
/// ⚠ 只决定**走哪条腿**，⛔ 不决定成功与否：腿自己失败时按 [`classify_sample_failure`] /
/// [`classify_decode_failure`] 分类。
fn is_wav_suffix(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("wave")
        })
}

/// ⭐ **读 WAV 的 `smpl` 块里第一个 loop**（任务单 `#331`）。
///
/// # 为什么要自己扫 chunk
///
/// `read_plain_wav_mono_f32`（以及底下的 `hound`）只关心格式与 PCM —— **不暴露
/// `smpl`**。而 SFZ 规范把"没写 `loop_start`/`loop_end` 时用样本自带的第一个 loop"
/// 写成了缺省行为（<https://sfzformat.com/opcodes/loop_start/>），采样库的常态正是
/// "loop 画在音频编辑器里、写进 WAV，SFZ 只写 `loop_mode`" ⇒ 不读它，这些音色就
/// **整段不循环**（听感上是"一个音只响一声"，很难查到根因）。
///
/// # 口径
///
/// * **流式**：只读 `RIFF`/`WAVE` 头与 8 字节 chunk 头，遇到 `data` **seek 跳过**
///   （⛔ 不把几十 MB 的采样读进内存 —— 解码那一步已经读过一遍了）；
/// * **只认 `RIFF`**（little-endian）：`RIFX`（big-endian）与 `RF64` 一律 `None`
///   （本仓的 WAV 读腿只吃 RIFF，不认识的文件在解码那一步就已经失败了）；
/// * **取第一个 loop**（`dwNumSampleLoops` 的第 0 条）—— 规范逐字 "the first loop
///   defined in the file"，多 loop 时"只能拿到第一个"正是规范说的事实；
/// * ⭐ **`dwEnd` 是含的**（"sample index of the loop end"），本仓的窗口是**半开**
///   `[start, end)` ⇒ 这里 **＋1**。差一不补的后果是每次循环丢一个样本（听感是
///   "循环缝里有周期性咔哒"，在低频长音上极明显）；
/// * 任何一步读不动 / 尺寸不够 / `end < start` ⇒ `None`（⛔ 不 panic、⛔ 不猜）。
///
/// ⚠ **失败是静默的**：`smpl` 缺失/损坏 ⇒ `None` ⇒ 退回"整段循环"（接线前的行为）。
/// 这与"解码失败"不同（那个有 `unreadable_samples` 报告行）—— `smpl` 只是**可选的
/// 元数据**，它的缺失不改变"这个样本能不能播"。
fn read_wav_smpl_loop(path: &Path) -> Option<SampleLoop> {
    parse_wav_smpl_loop(&scan_wav_smpl_payload(path)?)
}

/// ⭐ **流式扫 chunk 取 `smpl` 块 payload**（loop 点与嵌入根音共用这一遍扫描）。
///
/// 口径与 [`read_wav_smpl_loop`] 的文档一致：只认 `RIFF`、遇到 `data` seek 跳过、
/// payload 至多读 1 KiB、任何一步失败 ⇒ `None`（⛔ 不 panic）。
fn scan_wav_smpl_payload(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff).ok()?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return None;
    }
    loop {
        let mut header = [0u8; 8];
        // 尾部不完整（有些写入器不带 padding）⇒ 结束扫描。
        if file.read_exact(&mut header).is_err() {
            return None;
        }
        let size = u64::from(u32::from_le_bytes([
            header[4], header[5], header[6], header[7],
        ]));
        if &header[0..4] == b"smpl" {
            // `smpl` 头 36 B ＋ 每条 loop 24 B；⛔ 不读超过 1 KiB（恶意/损坏的尺寸）。
            let take = usize::try_from(size.min(1024)).ok()?;
            let mut payload = vec![0u8; take];
            file.read_exact(&mut payload).ok()?;
            return Some(payload);
        }
        // RIFF 的 chunk 一律**偶数字节对齐**（奇数长度后有一个 padding 字节）。
        let skip = size + (size & 1);
        let skip = i64::try_from(skip).ok()?;
        if file.seek(SeekFrom::Current(skip)).is_err() {
            return None;
        }
    }
}

/// ⭐ **读 WAV 的 `smpl` 块里的嵌入根音**（阶段 2 记法检测 (b) 的锚点证据）。
///
/// `dwMIDIUnityNote`（payload 偏移 12）是采样**文件自己**声明的原始音高（MIDI 号，
/// 与任何记法无关 —— 正因为它不依赖记法，才配当锚点，见设计 §14.4）。
/// 读不到（非 WAV、无 `smpl`、字段越界 > 127）⇒ `None`（该 region 不进证据集）。
/// ⚠ 字段未写时写入器常留 0 —— 0 是合法 MIDI 号、按**可读**处理（它会成为
/// 「与写出值对不上」的证据，正是鼓组类样本被正确判不命中的来源，⛔ 不特判）。
fn read_wav_smpl_unity_note(path: &Path) -> Option<i32> {
    parse_wav_smpl_unity_note(&scan_wav_smpl_payload(path)?)
}

/// `smpl` 块 payload → 嵌入根音（布局见 [`parse_wav_smpl_loop`] 的表：偏移 12）。
fn parse_wav_smpl_unity_note(payload: &[u8]) -> Option<i32> {
    if payload.len() < 16 {
        return None;
    }
    let value = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let note = i32::try_from(value).ok()?;
    (0..=127).contains(&note).then_some(note)
}

/// `smpl` 块 payload → [`SampleLoop`]（半开区间；见 [`read_wav_smpl_loop`] 的口径）。
///
/// 布局（little-endian，`smpl` 规范）：
///
/// | 偏移 | 字段 |
/// | ---: | :--- |
/// | 0 | `dwManufacturer`（9 个 u32 的块头，到 28 为止是 `dwNumSampleLoops`） |
/// | 28 | `dwNumSampleLoops` |
/// | 32 | `dwSamplerData` |
/// | 36 | `dwCuePointID`（第 0 条 loop 从这里开始） |
/// | 40 | `dwType`（0 = 正向） |
/// | 44 | `dwStart` |
/// | 48 | `dwEnd`（**含**） |
/// | 52 | `dwFraction` |
/// | 56 | `dwPlayCount` |
fn parse_wav_smpl_loop(payload: &[u8]) -> Option<SampleLoop> {
    /// 读到第 0 条 loop 的 `dwEnd` 为止需要 52 字节（`48 + 4`）。
    const NEEDED: usize = 52;
    if payload.len() < NEEDED {
        return None;
    }
    let word = |offset: usize| {
        u32::from_le_bytes([
            payload[offset],
            payload[offset + 1],
            payload[offset + 2],
            payload[offset + 3],
        ])
    };
    if word(28) == 0 {
        return None;
    }
    let start = word(44);
    // ⭐ `dwEnd` 含 ⇒ 半开上界 ＋1（`u32::MAX` 之上饱和，窗口随后由引擎钳到 PCM 尾）。
    let end = word(48).saturating_add(1);
    if end <= start {
        return None;
    }
    Some(SampleLoop { start, end })
}

/// ⭐ **声道数越界的响亮拒绝**（立体声样本通路片；两条解码腿共用）。
///
/// sfizz 的文件池只收单声道与立体声（`FilePool::getReaderInformation`：
/// `channels != 1 && channels != 2` ⇒ 文件不可用），夜半照此口径：>2 声道
/// ⛔ 不取前两声道、⛔ 不发明下混 —— 落 [`SampleReadFailure::Unreadable`]，
/// detail 写明实际声道数与支持集，进装载报告（默认不能静默）。
fn unsupported_channel_count(path: &Path, channels: u16) -> UnreadableSample {
    UnreadableSample {
        path: path.display().to_string(),
        reason: SampleReadFailure::Unreadable,
        detail: format!(
            "`{}`: unsupported channel count {channels} (only mono and stereo sample files are supported)",
            path.display()
        ),
    }
}

/// **WAV 腿**（任务单 `#79`／`#83` 的形状；⭐ 立体声样本通路片改走保声道读法）。
///
/// ⭐ **共享实现**（`yeban-render`）：改走 `read_plain_wav_f32` —— 与单声道腿
/// **同一份换算本体**（`Float32` 直用、整数除 `2^(bits-1)`，render 侧判据钉
/// 两腿声道 0 逐位相同），只是⛔ 不再 `step_by` 折掉其余声道：立体声 PCM
/// 交错原样进 [`InMemorySample`] 并带声道数。`describe` 随之多一段
/// `channels=<n>`（`file(<path> frames=… channels=… rate=…)`，两条腿同形）；
/// 返回的帧数按**帧**计（交错长度 ÷ 声道数），与预算口径一致。
/// 声道数 >2 ⇒ [`unsupported_channel_count`] 响亮拒绝。
fn decode_with_hound(path: &Path) -> Result<(InMemorySample, u64, String), UnreadableSample> {
    match yeban_render::wav::read_plain_wav_f32(path) {
        Ok((pcm, channels, sample_rate, describe)) => {
            if channels > 2 {
                return Err(unsupported_channel_count(path, channels));
            }
            let frames =
                u64::try_from(pcm.len() / usize::from(channels.max(1))).unwrap_or(u64::MAX);
            Ok((
                InMemorySample {
                    // ⭐ `#279`：解码结果包一次 `Arc` ⇒ 摊平表 `Arc::clone` 共享它。
                    pcm: Arc::new(pcm),
                    // ⭐ 本片：声道数随 PCM 一起交出（`1` ＝ 单声道、与接线前逐位相同）。
                    channels,
                    sample_hz: sample_rate as f32,
                    // ⭐ `#331`：文件自带的循环点（WAV 的 `smpl` 块）。`read_plain_wav`
                    // **不读**它（它只关心采样与格式）⇒ 这里单独扫一次 chunk 头。
                    loop_points: read_wav_smpl_loop(path),
                },
                frames,
                describe,
            ))
        }
        Err(error) => {
            let reason = classify_sample_failure(path, &error);
            Err(UnreadableSample {
                path: path.display().to_string(),
                reason,
                // ⚠ 负载与接线前**逐字相同**（`SfzLoadError::Sample` 的构造式没变）
                // ⇒ `read_sample_file` 透出的错误文案、`region_sample_for` 的回退文案、
                //   以及 `unreadable_samples` 那一行都⛔ 不漂移。
                detail: format!("`{}`: {error}", path.display()),
            })
        }
    }
}

/// ⭐ **通用解码腿**（任务单 `#85`）：`yeban_decode::decode_path` ⇒ 交错样本原样交出。
///
/// ## 保声道（⭐ 立体声样本通路片修订；原文保留于 git 历史）
///
/// 本函数在 `#85` 存在过的唯一理由是"把交织样本按 `step_by(channels)` 折成
/// 声道 0"（R315 裁决：本仓 SFZ 播放按单声道叠加）。本片起该裁决被台账新条
/// 取代：[`yeban_decode::DecodedAsset::samples`] 的交织样本（`frames × channels`）
/// **连同声道数原样**进 [`InMemorySample`]，引擎按交错步长取数、立体声真发声。
/// ⛔ 交出交织缓冲却把声道数填 1 仍然是错的（引擎会以 2× 帧数、左右交替
/// 播放）—— 声道数与 PCM 必须同真。声道数 >2 ⇒ 与 WAV 腿同一个
/// [`unsupported_channel_count`] 响亮拒绝。
///
/// ## 与 WAV 腿的语义对齐
///
/// * `sample_hz` ← [`yeban_decode::DecodedAsset::sample_rate`]（原样，⛔ 不重采样）；
/// * `describe` ← 同一形状 `file(<path> frames=<帧数> channels=<声道数> rate=<文件采样率>)`；
/// * 帧数 ← 交错长度 ÷ 声道数（= 每声道帧数，与 WAV 腿同义、与预算口径一致）。
fn decode_with_yeban_decode(
    path: &Path,
) -> Result<(InMemorySample, u64, String), UnreadableSample> {
    match decode_path(path, &DecodeOptions::default()) {
        Ok(asset) => {
            // `decode_path` 保证 `channels >= 1`（0 声道的布局在闸门处就被拒）。
            let channels = asset.channels();
            if channels > 2 {
                return Err(unsupported_channel_count(path, channels));
            }
            let pcm: Vec<f32> = asset.samples().to_vec();
            let sample_rate = asset.sample_rate();
            let frame_count = pcm.len() / usize::from(channels.max(1));
            let describe = format!(
                "file({} frames={} channels={} rate={})",
                path.display(),
                frame_count,
                channels,
                sample_rate
            );
            let frames = u64::try_from(frame_count).unwrap_or(u64::MAX);
            Ok((
                InMemorySample {
                    // ⭐ `#279`：与 WAV 腿同一条 —— 包一次 `Arc`，摊平表共享它。
                    pcm: Arc::new(pcm),
                    // ⭐ 本片：声道数随 PCM 一起交出。
                    channels,
                    sample_hz: sample_rate as f32,
                    loop_points: None,
                },
                frames,
                describe,
            ))
        }
        Err(error) => {
            let reason = classify_decode_failure(path, &error);
            Err(UnreadableSample {
                path: path.display().to_string(),
                reason,
                // ⚠ 与 WAV 腿**同一个形状**（`` `<path>`: <读取器原文> ``）⇒
                // `UnreadableSample::row` / `message` 不需要第二条格式化。
                detail: format!("`{}`: {error}", path.display()),
            })
        }
    }
}

/// ⭐ 一份**读不到的样本**为什么读不到（任务单 `#83` 的**乙**口径：可判别，⛔ 不再只是一句
/// 混在一起的错误文案）。
///
/// ⚠ 本枚举只描述**已经读失败**的那一类。它⛔ 不参与任何成功路径，也⛔ 不改变
/// [`read_sample_file`] 的成功结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SampleReadFailure {
    /// **文件不存在**：`sample=` 解析出来的路径在盘上没有（资源没随 SFZ 分发，或路径写错）。
    NotFound,
    /// **格式不受支持**：文件在，但**两条解码腿都不认识它**。
    ///
    /// ⭐ **本档自任务单 `#85` 起收窄**（`#83` 的乙口径 ⇒ 甲口径）：
    ///
    /// | 情形 | `#83`（接线前） | `#85`（接线后） |
    /// | :--- | :--- | :--- |
    /// | `.flac` / `.ogg` 的**真文件** | `UnsupportedFormat` | **读成功**（⛔ 不再落这一档） |
    /// | 解码器**认不出**的容器（如 `.xyz` 文本） | `UnsupportedFormat` | `UnsupportedFormat` |
    /// | 本构建**没启用**那个编解码器 | `UnsupportedFormat` | `UnsupportedFormat` |
    /// | 是 RIFF/WAVE 但位深不受支持（如 32-bit 整数） | `UnsupportedFormat` | `UnsupportedFormat` |
    ///
    /// ⚠ **为什么收窄是对的**：`UnsupportedFormat` 的语义是"**这个格式**不受支持"，
    /// 而 FLAC／OGG 现在**受支持** ⇒ 再把它们记成"格式不受支持"就是一条**假读数**
    /// （用户会据此去转格式，而真正的问题是别的）。反过来，一份**损坏的 FLAC**
    /// （`fLaC` 魔数 ＋ 垃圾体）落 [`SampleReadFailure::Unreadable`] —— 容器认得、内容坏，
    /// 与"格式不支持"分得开，正是 `#83` 建立可判别性时要的那个区分。
    UnsupportedFormat,
    /// **文件在、容器也（可能）认得，但读不动**：截断／容器字段非法（声道或采样率为 0）／
    /// 样本越界／坏帧／声明时长与实际不符／其它 I/O 失败。
    ///
    /// ⚠ 对**通用腿**（`yeban_decode`）而言，本档还涵盖"像某种容器但内容坏"——
    /// 例如 `fLaC` 魔数 ＋ 垃圾体（见上表）。
    Unreadable,
    /// **路径逃逸出采样库沙箱**：`sample=` 试图越过 instrument 根。
    ///
    /// ⭐ T-FIX-1137 起的新理由：`..` 超出 instrument 根、根外绝对路径、
    /// Windows 盘符相对路径、以及 `canonicalize + starts_with` 拦住的符号
    /// 链接逃逸 —— 它们⛔ 不再只落 [`SampleReadFailure::Unreadable`]（`other`
    /// 计数），而是按名登记进 [`SfzDecodeReport::escaped_sample_paths`]，摘要里
    /// `unreadable_kind(...,escape=N)` 与 `escaped=[...]` 点名。
    ///
    /// `Programs/../Samples` ⛔ **不算**逃逸：SFZ 在 `Programs` 目录里时沙箱根
    /// 是其父目录（instrument 根），`..` 先抵一份上层额度（MCP T-FIX-266
    /// 口径），见 [`resolve_sample_path`]。
    Escape,
}

impl core::fmt::Display for SampleReadFailure {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotFound => write!(formatter, "文件不存在"),
            Self::UnsupportedFormat => write!(
                formatter,
                "格式不受支持（本入口读 PCM／float WAV 与 FLAC／OGG；这条读失败是解码器\
                 认不出容器，或本构建没启用那个编解码器）"
            ),
            Self::Unreadable => write!(
                formatter,
                "文件在、但读取/解析失败（截断／字段非法／样本越界／坏帧／I/O）"
            ),
            Self::Escape => write!(
                formatter,
                "路径逃逸出采样库沙箱（`sample=` 越过 instrument 根；\
                 `Programs/../Samples` 布局不在此列）"
            ),
        }
    }
}

/// ⭐ 一条**读不到的样本**的登记：路径 ＋ **可判别理由** ＋ 读取器原文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableSample {
    /// [`resolve_sample_path`] 解析后的路径（`Display` 形态）。
    pub path: String,
    /// ⭐ 可判别理由（[`SampleReadFailure`]）。
    pub reason: SampleReadFailure,
    /// 读取器原文：`SfzLoadError::Sample` 的**负载**（形如 `` `<path>`: <读取器错误> ``；
    /// WAV 腿是 `WavError`，通用腿（`#85`）是 `DecodeError`）。
    pub detail: String,
}

impl UnreadableSample {
    /// 与接线前**逐字相同**的那一行 `"<路径>: <错误>"`（既有判据按它断言，⛔ 不改）。
    #[must_use]
    pub fn row(&self) -> String {
        format!("{}: {}", self.path, self.message())
    }

    /// [`SfzLoadError::Sample`] 的 `Display`（`row` 与错误透出共用**同一份**格式化）。
    #[must_use]
    pub fn message(&self) -> String {
        SfzLoadError::Sample(self.detail.clone()).to_string()
    }
}

/// 文件头是不是 WAV 家族（`RIFF` 或 `RF64` ＋ `WAVE`）。
///
/// ⚠ 只读**前 12 个字节**，且只用于**已经读失败**的文件分类：用它区分"根本不是 WAV"
/// （⇒ 别的容器/编码）与"是 WAV 但读不动"。⛔ 不参与成功路径（那条路走 `hound` 的判定）。
fn looks_like_wav_family(path: &Path) -> bool {
    use std::io::Read;

    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0_u8; 12];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    let riff = header[0..4] == *b"RIFF" || header[0..4] == *b"RF64";
    let wave = header[8..12] == *b"WAVE";
    riff && wave
}

/// ⭐ 给一份**读不到的 WAV 样本**分类（任务单 `#83`；⛔ 只服务 `wav` / `wave` 那条腿）。
///
/// ⚠ 任务单 `#85` 之后，本函数**只**由 [`decode_with_hound`] 调用；非 WAV 后缀走
/// [`classify_decode_failure`]。两条腿共用同一个 [`SampleReadFailure`] 词表
/// （⇒ 报告里的 `unreadable_kind(...)` 计数对两条腿**同一口径**）。
///
/// 顺序：① 盘上有没有这个路径 ⇒ [`SampleReadFailure::NotFound`]；
/// ② 读取器的错误种类 ＋ 文件头是不是 WAV 家族 ⇒ 格式面 / 内容面。
#[must_use]
pub fn classify_sample_failure(path: &Path, error: &WavError) -> SampleReadFailure {
    if std::fs::metadata(path).is_err() {
        return SampleReadFailure::NotFound;
    }
    match error {
        // 位深不受支持 ⇒ **格式面**（文件本身没坏，是本读取器不吃它）。
        WavError::UnsupportedDepth(_) => SampleReadFailure::UnsupportedFormat,
        // `hound` 把"根本不是 WAV"与"WAV 但内容坏"报成同一类错 ⇒ 用**内容**分开。
        WavError::Hound(_) if !looks_like_wav_family(path) => SampleReadFailure::UnsupportedFormat,
        // 剩下的是"文件在、也像 WAV，但读不动"。
        WavError::Hound(_)
        | WavError::Io { .. }
        | WavError::FormatMismatch { .. }
        | WavError::BudgetExceeded { .. }
        | WavError::AllocationRefused { .. }
        | WavError::RejectedFormat { .. } => SampleReadFailure::Unreadable,
    }
}

/// ⭐ 给一份**读不到的通用腿样本**分类（任务单 `#85`）。
///
/// ## 三档怎么分（⛔ 不是"非 WAV 就不支持"）
///
/// | `DecodeError` | 档 | 为什么 |
/// | :--- | :--- | :--- |
/// | [`DecodeError::UnsupportedFormat`] | [`SampleReadFailure::UnsupportedFormat`] | 探测器**认不出容器** ⇒ 真的是格式问题（`.xyz` 落这里） |
/// | [`DecodeError::UnsupportedCodec`] | [`SampleReadFailure::UnsupportedFormat`] | 容器认得，但**本构建没启用**那个编解码器 ⇒ 对用户同样是"格式不受支持" |
/// | [`DecodeError::Io`] 且 `kind == NotFound` | [`SampleReadFailure::NotFound`] | 竞态下文件在 `metadata` 之后消失 ⇒ 仍是"不存在"，⛔ 不冒充"读不动" |
/// | 其余（畸形／无音轨／缺编解码参数／空流／超预算／重采样…） | [`SampleReadFailure::Unreadable`] | 文件在、内容坏 ⇒ 与"格式不受支持"分得开 |
///
/// ⚠ 顺序与 [`classify_sample_failure`] **同款**：先判盘上有没有（`metadata`），
/// 再判错误种类 —— 两条腿因此对"文件不存在"给出**同一个**读数。
#[must_use]
pub fn classify_decode_failure(path: &Path, error: &DecodeError) -> SampleReadFailure {
    if std::fs::metadata(path).is_err() {
        return SampleReadFailure::NotFound;
    }
    match error {
        DecodeError::UnsupportedFormat | DecodeError::UnsupportedCodec { .. } => {
            SampleReadFailure::UnsupportedFormat
        }
        DecodeError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
            SampleReadFailure::NotFound
        }
        _ => SampleReadFailure::Unreadable,
    }
}

/// 为一个音符**解析它的区域样本**：优先读 `sample=` 指到的文件，读不到则**如实回退**到内存正弦。
///
/// ⚠ 路径语义：`sample=` 相对路径按 SFZ 惯例**相对 SFZ 文件所在目录**解析（`sample_path()`
/// 已含 `default_path` 前缀）；绝对路径原样使用。⭐ 读盘前先把 `\` 归一成 `/`
/// （[`resolve_sample_path`]，任务单 `#205`）。
///
/// ⭐ 任务单 `#217`：`sample=*silence` 是**内建静音伪样本**（⛔ 不是文件、⛔ 不读盘、
/// ⛔ 不回退正弦）⇒ 返回**空 PCM** ＋ [`BUILTIN_SILENCE_SOURCE`] 文案。引擎的
/// [`SfzInstrument::render_note_into`] 本身也会跳过这类 region（双保险：即便调用方
/// 给的样本非空，它也一帧不写）。
///
/// 返回 `(样本, 来源文案)`；`None` = 该音符没有匹配区域（合法：不发声）。
///
/// # Errors
///
/// 只在该音符**有**匹配区域且样本文件**存在但读不了**时返回错误？⛔ 不 —— 本函数**不**返回错误：
/// 读不到就回退（并要求调用方把回退写进输出行）。⇒ 实际上返回 `Result` 是为了**路径不可解析**这类
/// 需要调用方知道的失败；样本不可读按"回退"处理。
/// ⭐ **"尾巴"的上限**（秒）：`note-off` 之后允许继续渲染多久。
///
/// 取 8 s 的理由：语料里最长的单次衰减（钢琴踏板、镲片）在 6 s 内落到 −60 dB；
/// 再长就不是"尾巴"而是漏了 `loop_mode` 的 bug。上限的作用是**防止 OOM**，
/// ⛔ 不是音乐判断 —— 真正的停点由释放段走完 / 采样到尾决定。
const MAX_TAIL_SECONDS: u64 = 8;

/// ⭐ **每个音符的轮替序号**（任务 `#310`）：同一音高上第几次触发（`0` 起）。
///
/// 顺序**就是** `notes` 给定顺序（`track_notes_in_frames` 已按起始帧升序）
/// ⇒ 与实时路径"第 n 次 note-on"同一口径。
fn occurrences_of(notes: &[(u64, u64, u8, u8)]) -> Vec<u32> {
    let mut counter: BTreeMap<u8, u32> = BTreeMap::new();
    notes
        .iter()
        .map(|(_, _, pitch, _)| {
            let slot = counter.entry(*pitch).or_insert(0);
            let occurrence = *slot;
            *slot = slot.saturating_add(1);
            occurrence
        })
        .collect()
}

/// ⭐ 一条**缺样本**的完整诊断：`sample=` 原文 ＋ 解析后路径 ＋ 可判别理由 ＋ 读取器原文。
///
/// 这是救援面板逐条展示/复制的**唯一数据源**：理由在 [`build_region_samples`] 当场留下，
/// ⛔ 不在面板层按字符串再猜一次。分类与 [`SfzDecodeReport::unreadable_*`] 同源
/// （[`classify_resolve_error`] / [`UnreadableSample::reason`]），所以导出的
/// `not_found / unsupported / escape / other` 四类计数与这里逐条一致。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingSample {
    /// SFZ 里写的 `sample=` 原文（用户照它补文件/搜文件）。
    pub sample: String,
    /// 解析后的路径（逃逸/非法路径时保留原文；读取失败时是 [`UnreadableSample::path`]）。
    pub path: String,
    /// 可判别理由；⛔ 不退回成一句"读不到"。
    pub reason: SampleReadFailure,
    /// 读取器原文（含 path）；空 ⇒ 调用方必须显示"未知原因"（⛔ 不静默）。
    pub detail: String,
}

impl MissingSample {
    /// 展示用文件名（`sample=` 原文的文件名；没有文件名时退回原文）。
    #[must_use]
    pub fn display_name(&self) -> String {
        let normalized = self.sample.replace('\\', "/");
        Path::new(&normalized)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.sample.clone())
    }

    /// 与导出路径 `unreadable_kind(...)` 同名的四类标签。
    #[must_use]
    pub fn category(&self) -> &'static str {
        match self.reason {
            SampleReadFailure::NotFound => "not_found",
            SampleReadFailure::UnsupportedFormat => "unsupported",
            SampleReadFailure::Escape => "escape",
            SampleReadFailure::Unreadable => "other",
        }
    }

    /// 行内可见的中文理由（与 [`Self::category`] 一一对应）。
    #[must_use]
    pub fn reason_label(&self) -> &'static str {
        match self.reason {
            SampleReadFailure::NotFound => "文件不存在",
            SampleReadFailure::UnsupportedFormat => "格式不受支持",
            SampleReadFailure::Escape => "路径逃逸",
            SampleReadFailure::Unreadable => "其他读取失败",
        }
    }

    /// 复制/报告用的逐条原文：`path：reason [category] detail`。
    ///
    /// ⚠ `detail` 为空时**响亮**写"未知原因（上游未提供）"，⛔ 不留下一个空白字段。
    #[must_use]
    pub fn diagnostic_line(&self) -> String {
        let detail = if self.detail.trim().is_empty() {
            "未知原因（上游未提供）"
        } else {
            self.detail.as_str()
        };
        format!(
            "{}：{} [{}] {}",
            self.path,
            self.reason_label(),
            self.category(),
            detail
        )
    }
}

/// ⭐ **region 级样本表**（任务 `#310`）：把这份 SFZ 里**所有** `sample=` 指向的文件
/// 各读一次，键用 SFZ 里的**原样字符串**（与 `Region::sample_path()` 逐字相同）。
///
/// # 三种区域
///
/// | 区域 | 表里放什么 |
/// | :--- | :--- |
/// | `sample=*silence`（内建静音，`#217`） | **空 PCM** ⇒ 渲染时一帧都不写（⛔ 不是正弦） |
/// | 正常 `sample=xxx.wav` | 真读出来的 PCM |
/// | **读不到**（不存在／截断／格式不支持） | 回退的内存正弦 ＋ 来源文案里写明原因 |
///
/// ⚠ 最后一行是**保留的旧语义**（`region_sample_for` 一直是这么做的）：本单
/// ⛔ 不把它改成"静音"，因为那会静默改变既有工程的产物字节；要的是"**每个区域**
/// 各自回退"，而不是"所有区域共用第一个匹配区域的回退"。
///
/// ⚠ 红线 7：读盘与解码都发生在**构造期**（离线/控制侧），⛔ 不进音频回调。
/// ⭐ **`--sfz` 的 region 级样本表 ＋ 它的诊断**（任务 `#311`）。
///
/// # 为什么要把"读不到"单独记下来
///
/// 修前：[`build_region_samples`] 在 `read_sample_file` 失败时**静默**塞一份
/// 440 Hz 正弦（`InMemorySample::sine`）继续渲染。用户听到的是"音色完全不对"，
/// 而 stdout 上只有一行 `loaded-sfz: ...` 看起来一切正常 —— 一次真实的排查里，
/// 这个静默回退让我先怀疑了音源、采样率、包络三条错路，最后才发现是 `.sfz`
/// 里的相对路径没解对。
///
/// ⇒ 现在把失败清单（`raw` 路径 ＋ 原因）带出来，由调用方**明确地**报给用户。
/// ⚠ 回退本身**保留**（⛔ 不改渲染行为：少一个采样的工程仍然能出带子，这是对的），
/// 改的只是"**不再静默**"。
#[derive(Debug, Clone, Default)]
pub struct RegionSampleTable {
    /// 共享表（全工程一份；`Arc` 只加引用计数）。
    pub samples: Arc<BTreeMap<String, InMemorySample>>,
    /// 第一条成功读到的样本描述（`sample_source` 的来源文案）。
    pub describe: String,
    /// ⭐ **读不到的区域**：`(sfz 里写的 sample= 原文, 失败原因)`。
    pub missing: Vec<(String, String)>,
    /// ⭐ 与 [`Self::missing`] **逐条同源**的结构化诊断（预留理由给救援面板）。
    pub missing_reasons: Vec<MissingSample>,
}

/// 一份 SFZ 的**采样文件存在性盘点**（⛔ 不解码；只统计 `sample=` 引用的文件）。
///
/// 与 [`build_region_samples`] 的区别：这里只做"文件在不在"的盘点，不读 PCM、
/// 不分配 `InMemorySample`。鼓机在打开生成对话框 / 选风格时用它做**轻量前置检查**，
/// 避免为 3 000 多条样本解码一次才告诉用户"采样库没装"。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SampleFileInventory {
    /// 去重后的 `sample=` 引用数（内建 `*silence` 不算）。
    pub referenced: usize,
    /// 其中解析不到或文件不存在的条数。
    pub missing: usize,
    /// 去重后的引用原文，供上层按程序做并集统计（判据用）。
    pub paths: BTreeSet<String>,
    /// 解析不到或文件不存在的引用原文。
    pub missing_paths: BTreeSet<String>,
}

/// 盘点一个 SFZ 的采样文件存在性（⛔ 不读 PCM）。
///
/// 路径解析与播放路径**同一口径**：`sample=` 相对顶层 SFZ 所在目录、以
/// `Programs` 布局的 instrument 根为沙箱根（见 [`resolve_sample_path`]）。
/// 读不懂 SFZ 本身 ⇒ `Err`，由调用方响亮报出。
pub fn sample_file_inventory(sfz_path: &Path) -> Result<SampleFileInventory, String> {
    let (_, instrument) =
        load_sfz_with_instrument(sfz_path, None, 48_000.0).map_err(|error| error.to_string())?;
    let mut inventory = SampleFileInventory::default();
    let Ok(items) = instrument.with_instrument(|parsed| {
        parsed
            .regions()
            .iter()
            .map(|region| {
                (
                    region.sample_path().into_owned(),
                    region.is_builtin_silence(),
                    // ⭐ T-FIX-2014335：内建波形不是文件 —— 不入库存、不记缺失。
                    region.builtin_waveform().is_some(),
                )
            })
            .collect::<Vec<_>>()
    }) else {
        return Err(format!("SFZ 区域读取失败：{}", sfz_path.display()));
    };
    for (raw, silence, waveform) in items {
        if silence || waveform {
            continue;
        }
        if !inventory.paths.insert(raw.clone()) {
            continue;
        }
        inventory.referenced += 1;
        let present = resolve_sample_path(sfz_path, Path::new(&raw))
            .map(|resolved| resolved.is_file())
            .unwrap_or(false);
        if !present {
            inventory.missing += 1;
            inventory.missing_paths.insert(raw);
        }
    }
    Ok(inventory)
}

/// ⭐ **把一个 `.sfz` 里所有区域的 `sample=` 解码成共享表**（任务 `#310`）。
///
/// 每个 `sample=` 原文 → 一份 `InMemorySample`；同一份表被全工程所有轨共享
/// （`Arc` 只加引用计数）⇒ 79 轨的工程也只解码一遍（修前逐轨各解一次 ⇒ OOM）。
///
/// 读不到的区域**记进 [`RegionSampleTable::missing`]**（⛔ 不再静默回退）——
/// 回退成 440 Hz 正弦**保留**（工程仍能出带子），但用户会被明确告知。
///
/// # Errors
///
/// [`SfzInstrument::with_instrument`] 重放失败（例如初始装载用了放宽的
/// [`ParseLimits`] 而这里固定用默认上限）⇒ `Err(SfzLoadError::Parse)`
/// 带路径与原错误。⛔ 不再返回空表冒充“没有样本”。
pub fn build_region_samples(
    instrument: &SfzInstrument,
    sfz_path: &Path,
) -> Result<RegionSampleTable, SfzLoadError> {
    let mut table: BTreeMap<String, InMemorySample> = BTreeMap::new();
    let mut describe = String::new();
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut missing_reasons: Vec<MissingSample> = Vec::new();
    let items = instrument
        .with_instrument(|parsed| {
            parsed
                .regions()
                .iter()
                .map(|region| {
                    (
                        region.sample_path().into_owned(),
                        region.is_builtin_silence(),
                        // ⭐ T-FIX-2014335：内建波形 + 首个引用区域的 `pitch_keycenter`
                        //    （同一路径只生成一份缓冲，按首个为准 —— 与提供表
                        //    "同一路径出现两次时首个为准"的口径一致）。
                        region.builtin_waveform(),
                        region.pitch_keycenter,
                    )
                })
                .collect::<Vec<_>>()
        })
        .map_err(|error| {
            SfzLoadError::Parse(format!(
                "重放 `{}` 的区域表失败: {error}",
                sfz_path.display()
            ))
        })?;
    for (raw, silence, waveform, keycenter) in items {
        if table.contains_key(&raw) {
            continue;
        }
        // ⚠ 这一行**必须先有值**：`describe` 是"第一条"的来源文案，内建静音也要能说清
        //    自己是谁（`#217` 的判据钉的就是 `source=sfz(builtin-silence(*silence))`）。
        //    修前这条走的是 `per_note`（`region_sample_for` 填的），本单改走共享表之后
        //    必须在这里补上，否则 CLI 路径会退回 `in-memory-sine(440Hz)` ——
        //    那正是 `sfz_silence_pseudo_sample` 当场红掉的原因。
        // ⚠ 两条分支都只在**自己**里面赋值 ⇒ 这里用不带初值的 `let line: String;`，
        //    ⛔ 不再先 `String::new()` 再覆盖（那是"赋值后从未读取"的警告）。
        let line: String;
        let in_memory = if let Some(waveform) = waveform {
            // ⭐ T-FIX-2014335：内建波形 —— 生成 PCM，⛔ 不读盘、⛔ 不记 `missing`。
            line = format!(
                "{BUILTIN_WAVEFORM_SOURCE_PREFIX}({})",
                waveform.sample_name()
            );
            builtin_waveform_sample_data(waveform, keycenter)
        } else if silence {
            // `#217`：内建静音 —— 空 PCM ＋ ⛔ 不走 `read_sample_file`（那会记一次
            // "解码尝试"并把一份健康文件登记成 `NotFound`）。
            line = BUILTIN_SILENCE_SOURCE.to_owned();
            InMemorySample {
                pcm: Arc::new(Vec::new()),
                channels: 1,
                sample_hz: 48_000.0,
                loop_points: None,
            }
        } else {
            // ⭐ T-FIX-126：逃逸 ⇒ 与读不到走**同一个**回退分支（原因带 `escapes` 原文）。
            // ⭐ T-FIX-2002190：**原因不许在 rescue 层重新猜** —— 就在这里把
            //    `path + reason + detail` 留进 `missing_reasons`。分类函数与
            //    `decode_sfz_plan` 共用（`classify_resolve_error` / `decode_sample_classified`），
            //    所以救援面板与导出的 not_found/unsupported/escape/other 同口径。
            match resolve_sample_path(sfz_path, Path::new(&raw)) {
                Ok(resolved) => match decode_sample_classified(&resolved) {
                    Ok((in_memory, _, det)) => {
                        line = det;
                        in_memory
                    }
                    Err(failure) => {
                        let detail = failure.message();
                        line = format!("in-memory-sine(440Hz, 回退: {detail})");
                        if !missing.iter().any(|(seen, _)| seen == &raw) {
                            missing.push((raw.clone(), detail));
                            missing_reasons.push(MissingSample {
                                sample: raw.clone(),
                                path: failure.path,
                                reason: failure.reason,
                                detail: failure.detail,
                            });
                        }
                        InMemorySample::sine(440.0, 48_000.0, 48_000)
                    }
                },
                Err(error) => {
                    let detail = error.to_string();
                    let reason = classify_resolve_error(sfz_path, &raw, &error);
                    line = format!("in-memory-sine(440Hz, 回退: {detail})");
                    // ⭐ 任务 `#311`：**记下来**（⛔ 不再静默）—— 由调用方报给用户。
                    //    去重按 `raw` 做：同一个坏路径在 79 轨里只会记一条。
                    if !missing.iter().any(|(seen, _)| seen == &raw) {
                        missing.push((raw.clone(), detail.clone()));
                        missing_reasons.push(MissingSample {
                            sample: raw.clone(),
                            path: raw.clone(),
                            reason,
                            detail,
                        });
                    }
                    InMemorySample::sine(440.0, 48_000.0, 48_000)
                }
            }
        };
        if describe.is_empty() {
            describe = line;
        }
        table.insert(raw, in_memory);
    }
    Ok(RegionSampleTable {
        samples: Arc::new(table),
        describe,
        missing,
        missing_reasons,
    })
}

/// ⭐ T-FIX-2003038：`--sfz` **旁路**的缺样本读数编译成与模型链条同形的 `SfzDecodeReport`。
///
/// 旁路不走 `decode_sfz_plan`（没有 `TrackV3.sampler`），此前 `build_region_samples` 的
/// 440 Hz 回退只打 stderr ⇒ GUI 导出回执无 `sfz_missing`、无警告，用户只听到错音色。
/// 这里把共享表的 `missing` 结构化，**复用既有** `sfz_decoded` → `sfz_export_receipt_fields` /
/// `sfz_export_warning` 通道，⛔ 不新造第二套 SFZ 口径。
///
/// 共享表只保留 `(sample= 原文, 读取错误文本)`，没有 `SampleReadFailure` 的结构化分类；
/// 故这些条目统一按 `NotFound` 记账（它们确实是“读不到”），并在 `detail` 里保留原文理由。
/// 不猜“格式不支持/沙箱拒绝”，那会把假读数带进回执。
#[must_use]
pub fn bypass_decode_report(
    sfz_path: &Path,
    table: &RegionSampleTable,
    regions: usize,
) -> SfzDecodeReport {
    let mut referenced: Vec<String> = table
        .samples
        .keys()
        .cloned()
        .chain(table.missing.iter().map(|(raw, _)| raw.clone()))
        .collect();
    referenced.sort();
    referenced.dedup();
    let missing_paths: Vec<String> = table.missing.iter().map(|(raw, _)| raw.clone()).collect();
    let reasons: Vec<UnreadableSample> = table
        .missing
        .iter()
        .map(|(raw, why)| UnreadableSample {
            path: raw.clone(),
            reason: SampleReadFailure::NotFound,
            detail: why.clone(),
        })
        .collect();
    let unreadable: Vec<String> = reasons.iter().map(UnreadableSample::row).collect();
    SfzDecodeReport {
        path: sfz_path.to_path_buf(),
        bytes: std::fs::metadata(sfz_path)
            .map(|metadata| metadata.len())
            .unwrap_or(0),
        regions,
        referenced_sample_paths: referenced,
        decoded_samples: table.samples.len(),
        missing_sample_paths: missing_paths,
        escaped_sample_paths: Vec::new(),
        not_loaded_sample_paths: Vec::new(),
        // 回退正弦仍在出声，不把这些区域记成“静音”；缺口由 missing/unreadable 表达。
        silent_region_count: 0,
        builtin_silent_region_count: 0,
        unreadable_samples: unreadable,
        unreadable_sample_reasons: reasons,
        plan_bytes: 0,
        notation: None,
        notation_shift: 0,
        notation_source: yeban_engine::sfz_instrument::NotationShiftSource::None,
        declared_shifts: Vec::new(),
        key_range: None,
        unmatched_note_count: 0,
        unmatched_note_pitches: Vec::new(),
    }
}

/// 为一个音符挑**第一条**匹配区域的样本（旧入口的样本选择，保留给来源文案与判据对照）。
///
/// # 返回语义（T-FIX-2192）
///
/// - `Err(reason)`：乐器文本**重新解析失败**（`with_instrument` 透出的 [`SfzError`]，
///   带原因）。修前这里被 `.ok().flatten()?` 吞成 `None`，与"没选中任何区域"混为一谈，
///   调用方无法区分失败；公开 API 不得保留这条静默吞错路径。
/// - `Ok(None)`：没有匹配该音符/力度的 region（正常空结果，保持旧入口的 `None` 语义）。
/// - `Ok(Some((sample, source)))`：匹配到区域 —— 文件样本、内建静音（`*silence`）、
///   内建波形（T-FIX-2014335：生成 PCM）或读不到时带原因的回退正弦（后两者的原因
///   照旧写进 `source` 文案）。
///
/// 返回 `Result` 本身已带 `#[must_use]`，故此处不再重复标注（clippy `double_must_use`）。
pub fn region_sample_for(
    instrument: &SfzInstrument,
    sfz_path: &Path,
    note: u8,
    velocity: u8,
) -> Result<Option<(InMemorySample, String)>, String> {
    // `(文件路径, 内建波形)`：
    //   `(Some(p), None)`               = 该 region 要读文件；
    //   `(None, None)`                  = 该 region 是内建静音 `*silence`；
    //   `(None, Some((波形, 根音)))`    = 该 region 是内建波形（T-FIX-2014335）。
    //
    // ⭐ T-FIX-2192：解析失败不再被 `.ok()` 吞成 `None` —— `.map_err` 透出带原因的
    // `Err`，调用方能区分「乐器文本解析失败」与「没有匹配的 region / 内建静音」。
    let maybe_sample = instrument
        .with_instrument(|parsed| {
            parsed
                .regions()
                .iter()
                .find(|region| region.matches_key(note) && region.matches_velocity(velocity))
                .map(|region| {
                    if region.is_builtin_silence() {
                        (None, None)
                    } else if let Some(waveform) = region.builtin_waveform() {
                        (None, Some((waveform, region.pitch_keycenter)))
                    } else {
                        (Some(region.sample_path().into_owned()), None)
                    }
                })
        })
        .map_err(|error| format!("SFZ 乐器文本解析失败: {error}"))?;
    // `maybe_sample`: Option<(Option<String>, Option<(BuiltinWaveform, i32)>)>
    //   None                          = 没有匹配的 region（正常空结果）
    //   Some((None, None))            = 匹配到内建静音 `*silence`
    //   Some((None, Some((w, kc))))   = 匹配到内建波形
    //   Some((Some(p), None))         = 匹配到要读文件的 region
    let Some((sample_opt, waveform_opt)) = maybe_sample else {
        return Ok(None);
    };
    if let Some((waveform, keycenter)) = waveform_opt {
        // ⭐ T-FIX-2014335：内建波形 —— 生成 PCM，⛔ 不走 `read_sample_file`
        // （那会把它登记成 `NotFound`），⛔ 不回退正弦。
        return Ok(Some((
            builtin_waveform_sample_data(waveform, keycenter),
            format!(
                "{BUILTIN_WAVEFORM_SOURCE_PREFIX}({})",
                waveform.sample_name()
            ),
        )));
    }
    let Some(sample) = sample_opt else {
        // ⭐ `#217`：内建静音 —— 空 PCM ＋ 明说来源。⛔ 不走 `read_sample_file`
        // （那会记一次"解码尝试"并把它登记成 `NotFound`），⛔ 不回退正弦。
        return Ok(Some((
            InMemorySample {
                pcm: Arc::new(Vec::new()),
                channels: 1,
                sample_hz: 48_000.0,
                loop_points: None,
            },
            BUILTIN_SILENCE_SOURCE.to_owned(),
        )));
    };
    let raw = Path::new(&sample);
    // ⭐ T-FIX-126：解析错与读错并成**同一条** Err 文案（回退正弦仍然响亮）。
    let outcome = resolve_sample_path(sfz_path, raw)
        .map_err(|error| error.to_string())
        .and_then(|resolved| read_sample_file(&resolved).map_err(|error| error.to_string()));
    match outcome {
        Ok((in_memory, _frames, describe)) => Ok(Some((in_memory, describe))),
        Err(error) => {
            // 如实回退：读不到 ⇒ 内存正弦，并把原因写进来源文案（⛔ 不假装读到了文件）。
            let in_memory = InMemorySample::sine(440.0, 48_000.0, 48_000);
            Ok(Some((
                in_memory,
                format!("in-memory-sine(440Hz, 回退: {error})"),
            )))
        }
    }
}

/// 解析一个 `sample=` 的**真路径**（⛔ 唯一实现：新解码管线与 [`region_sample_for`] 共用）。
///
/// ⚠ 路径语义（SFZ 惯例）：相对路径**相对 SFZ 文件所在目录**；绝对路径原样使用。
/// `sample=` 里已经带了 `default_path` 前缀（见 `Region::sample_path`）。
///
/// ⭐ 任务单 `#205`：`\` 先按**分隔符**归一成 `/`（见 [`normalize_sample_path`]），
/// 然后再判相对／绝对。⭐ 这是**唯一**的归一插入点：`--sfz` 的探测／导出
/// （[`region_sample_for`]）与摊平表管线（[`decode_sfz_plan`]）都经过这里。
/// ⛔ **不允许**在这里"补一个 join 就算"：交
/// [`yeban_sfz::instrument::resolve_sample_under_roots`]（库根内 canonicalize 判定），
/// 那是 app / MCP 共用的唯一收口。
///
/// ⭐ T-FIX-444：库根由 [`yeban_sfz::instrument::library_root_for_sfz`] 找出
/// （最近的、同时含 `Programs/` 与 `Samples/` 的祖先）。相对路径仍按 SFZ 父目录
/// 拼接，因此标准布局的 `Programs/../Samples/x.wav` 可读；`../../etc` 仍判逃逸。
///
/// # Errors
///
/// 逃逸（相对 `..` 越出库根 / Windows 驱动器相对路径 / 规范化后落在根外，
/// 含符号链接）⇒ [`SfzError::SampleEscape`]；根外**不存在**的绝对路径 ⇒
/// [`SfzError::SampleAbsolutePath`]；空串、含 NUL 或其它不可规范化错误 ⇒
/// [`SfzError::SampleInvalidPath`]。
///
/// ⭐ 库根内**不存在**的样本**不是错误**：返回词法候选，交调用方按缺样本诊断
/// （⛔ 不许静默回退成"能读"）。
fn resolve_sample_path(sfz_path: &Path, sample: &Path) -> Result<PathBuf, SfzError> {
    // ⭐ T-FIX-444：沙箱根提升到库根（含 `Programs/` + `Samples/` 的目录），
    // 但相对路径仍按 SFZ 父目录拼接；`Programs/../Samples` 合法，
    // `../../etc` 仍由 `resolve_sample_under_roots` 判逃逸。
    let normalized = normalize_sample_path(sample)
        .into_owned()
        .to_string_lossy()
        .into_owned();
    let base = sfz_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let root = yeban_sfz::instrument::library_root_for_sfz(sfz_path);
    yeban_sfz::instrument::resolve_sample_under_roots(&base, &root, &normalized)
}

/// ⭐ **T-FIX-577**：列出这份 SFZ 里**解析不到文件**的 `sample=` 目标（去重，保持出现序）。
///
/// 只解析元数据（`sample_path()` 已按 `default_path` ＋ 相对 SFZ 目录拼好），
/// **不解码、不建 PCM 表** —— 救援/已装判定只问"字节在不在"，⛔ 不为它把整库读进内存。
/// `sample=*silence` 是内建伪样本（按设计静音，⛔ 不是缺文件）⇒ 跳过。
/// 返回空 ⇒ 这份 SFZ 的全部引用样本都在盘上。
///
/// # Errors
///
/// 读文件失败或 SFZ 文本非法。调用方必须把错误当成"装得不完整"**响亮**处理。
pub fn missing_sample_refs(path: &Path) -> Result<Vec<String>, SfzLoadError> {
    let (_, instrument) = load_sfz_with_instrument(path, None, 48_000.0)?;
    let samples = instrument
        .with_instrument(|parsed| {
            parsed
                .regions()
                .iter()
                // ⭐ T-FIX-2014335：内建波形不是文件 —— 与 `*silence` 同理，不算缺失。
                .filter(|region| {
                    !region.is_builtin_silence() && region.builtin_waveform().is_none()
                })
                .map(|region| region.sample_path().into_owned())
                .collect::<Vec<_>>()
        })
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let mut missing: Vec<String> = Vec::new();
    for sample in samples {
        // `resolve_sample_path` 对"库根内不存在"返回词法候选（不是错误）⇒ 必须再问
        // `is_file()`，否则零字节包会被当成已装。
        let on_disk =
            resolve_sample_path(path, Path::new(&sample)).is_ok_and(|resolved| resolved.is_file());
        if !on_disk && !missing.contains(&sample) {
            missing.push(sample);
        }
    }
    Ok(missing)
}

/// 解析失败时的**可判别理由**（`#83` 口径；T-FIX-1137 起逃逸单独成档）：
/// 逃逸 ⇒ [`SampleReadFailure::Escape`]（按名登记，⛔ 不再落 `Unreadable` 的
/// `other` 计数）；"本来就没有这个文件"仍记 `NotFound`（否则既有计数口径会整体漂移）。
fn classify_resolve_error(sfz_path: &Path, raw: &str, error: &SfzError) -> SampleReadFailure {
    match error {
        SfzError::SampleEscape { .. } | SfzError::SampleAbsolutePath { .. } => {
            SampleReadFailure::Escape
        }
        _ => {
            let normalized = normalize_sample_path(Path::new(raw));
            let lexical = sfz_path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
                .join(normalized.as_ref());
            if lexical.is_file() {
                SampleReadFailure::Unreadable
            } else {
                SampleReadFailure::NotFound
            }
        }
    }
}

/// ⭐ 把 SFZ 样本路径里的 Windows 分隔符 `\` 归一成 `/`（任务单 `#205`）。
///
/// # 为什么这是**唯一**正确的语义（不是"猜"）
///
/// SFZ 的 `opcode=value` 值里**没有转义语法**：解析器只去掉一层成对双引号
/// （`yeban-sfz/src/parser.rs` 的 `unquote`），其余字节原样进 `Region::sample`。
/// 所以 `sample=arco\c4.wav` 里的 `\` 就是作者写的**路径分隔符**，不是转义符。
/// 同一件事在 `#include` 的沙箱里已经是既定口径（`parser.rs:1667` 的
/// `raw.replace('\\', "/")`）—— 本函数只是把同一条口径补到**样本路径**上。
///
/// # `\\` 怎么算
///
/// 两个连续 `\` ⇒ 两个 `/`（`a\\b.wav` ⇒ `a//b.wav`）。既然没有转义语法，这**不是**
/// "一个转义反斜杠"；操作系统把连续分隔符折叠成同一个（POSIX 下 `a//b` 与 `a/b` 同指），
/// 因此行为正确。⚠ 本函数**不**折叠 `//`，也⛔ 不动 `\` 以外的任何字符。
///
/// # 绝对路径
///
/// * POSIX `/x/y`：`Path::is_absolute()` 为真 ⇒ 原样（既有口径，⛔ 不拼 SFZ 目录）。
/// * Windows 盘符 `C:\x` ⇒ `C:/x`：Unix 上 `Path::is_absolute()` 为假，但它显然不是
///   "相对 SFZ 目录"的路径；join 会造出 `<sfzdir>/C:/x` 这种作者没写过的路径。因此
///   Windows 盘符绝对路径 `C:/x` 由 `yeban-sfz` 的根解析器当成**外来绝对路径**响亮拒绝，
///   不会在 Unix 上被拼成 `<sfzdir>/C:/x` 这种作者没写过的路径。
/// * UNC `\\server\share\x` ⇒ `//server/share/x`：以 `/` 开头 ⇒ 本来就 absolute，原样。
///
/// # 为什么用 [`Cow`]
///
/// 绝大多数 `sample=` 没有 `\`（本仓 `#203` 的 26 个完整 instrument 里 20 个没有）⇒
/// **零分配**地借用原 `Path`；只有真的含 `\` 时才分配一份归一后的 [`PathBuf`]。
#[must_use]
fn normalize_sample_path(sample: &Path) -> Cow<'_, Path> {
    match sample.to_str() {
        Some(text) if text.contains('\\') => Cow::Owned(PathBuf::from(text.replace('\\', "/"))),
        // 非 UTF-8 路径不可能来自 `Region::sample`（它本身是 `str`）；原样借用。
        _ => Cow::Borrowed(sample),
    }
}

/// ⭐ **一次控制侧解码的读数**（任务单 `#79`；形状照 [`SfzLoadReport`]：路径／字节／区域数／
/// **诚实字段**）。
///
/// 它是"⭐ **缺样本要如实**"的载体：`decoded_samples` / `missing_sample_paths` /
/// `silent_region_count` / `unreadable_samples` 四条一起回答"哪一份读了、哪一份没读"，
/// ⭐ 再加上 `unreadable_sample_reasons` 回答"**为什么**没读"（任务单 `#83`：把
/// "文件不存在"与"格式不受支持（FLAC／OGG）"分开）。
/// ⚠ 三个缺样本字段都是**引擎口径**（直接读 [`yeban_engine::sfz_instrument::PreparedSfz`] 的
/// 同名方法），⛔ 本层**不另定义**一套。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzDecodeReport {
    /// SFZ 文件路径（逐字来自调用方；⛔ 不规范化）。
    pub path: PathBuf,
    /// 文件字节数。
    pub bytes: u64,
    /// 区域数（[`SfzInstrument::region_count`]）。
    pub regions: usize,
    /// ⭐ [`SfzInstrument::referenced_sample_paths`] 的读数（排序 ＋ 去重；`sample=` 原样字符串）。
    pub referenced_sample_paths: Vec<String>,
    /// 真的解码成功、进了提供表的样本**份数**。
    pub decoded_samples: usize,
    /// ⭐ **文件不存在**的样本行（排序 ＋ 去重，元素是 `sample=原样:行号`）。
    ///
    /// ⭐ 第五份报告 A-2 起的新口径：修前本字段直接抄引擎摊平表的
    /// `missing_sample_paths`，把"文件不存在"与"解码失败"混成一桶（引擎只知道
    /// 提供表里没有，不知道为什么没有）；自此只收读失败理由 =
    /// [`SampleReadFailure::NotFound`] 的那些路径，与
    /// [`Self::unreadable_not_found_count`] 恒等。解码失败的路径只进
    /// [`Self::unreadable_sample_reasons`]，⛔ 不再进 `missing`。
    ///
    /// ⭐ T-FIX-2003193：每条 `sample=` 后追加它**首次出现**的 `<region>` 段头行号
    /// （1 起算，来自 [`yeban_sfz::instrument::Region::line`]）⇒ 用户能直接跳到
    /// 缺采样的那一行，而不必在几千行的库里 grep `sample=`。同一路径被多个 region
    /// 引用时只报**最小行号**，条数仍等于缺文件路径数（计数口径不变）。
    pub missing_sample_paths: Vec<String>,
    /// ⭐ **沙箱拒绝**的样本路径（排序 ＋ 去重，元素是 `sample=` 原样字符串）。
    ///
    /// T-FIX-1137 起的新口径：理由 = [`SampleReadFailure::Escape`] 的那些路径
    /// （`..` 超出 instrument 根、根外绝对路径、盘符相对、符号链接逃逸）——
    /// 它们⛔ 不进 `missing`（那不是"文件不存在"），也⛔ 不再只落
    /// [`Self::unreadable_other_count`]；与 [`Self::unreadable_escape_count`] 恒等。
    pub escaped_sample_paths: Vec<String>,
    /// ⭐ 第五份报告 A-2：**未加载**的样本路径（排序 ＋ 去重）。
    ///
    /// 本解码路（`decode_sfz_plan`）逐个真读全部引用路径 ⇒ 本字段恒为空；
    /// 字段存在是为了让 `sfz(...)` label 与 MCP 渲染侧（有按需装载）**逐字
    /// 同形**（`#221` 判据比的是同一份形态）。
    pub not_loaded_sample_paths: Vec<String>,
    /// ⭐ **不产生采样输出**的**区域数**（引擎口径）：缺样本 ＋ 内建静音（`#217`）。
    ///
    /// ⚠ 它与 [`Self::missing_sample_paths`] **不是**同义词：内建静音
    /// `sample=*silence` 会计入这里、但⛔ **不**进 `missing`（见
    /// [`Self::builtin_silent_region_count`]）。
    pub silent_region_count: usize,
    /// ⭐ 任务单 `#217`：`sample=*silence` 的**区域数**（[`Self::silent_region_count`] 的子集）。
    ///
    /// ⚠ 这些区域：① 不是缺文件（⛔ 不进 `missing_sample_paths`）；
    /// ② 不是读盘失败（⛔ 不进 `unreadable_samples`）；③ 真的不产生采样输出。
    pub builtin_silent_region_count: usize,
    /// 读盘失败的样本（`"<解析后路径>: <原因>"` 逐条登记；⛔ 不静默）。
    ///
    /// ⚠ **逐字与接线前相同**（既有判据按它断言）。结构化视图见
    /// [`Self::unreadable_sample_reasons`] —— 后者是**唯一来源**，本字段由它导出。
    pub unreadable_samples: Vec<String>,
    /// ⭐ 同样那些读失败的样本，但**带可判别理由**（任务单 `#83` 的乙口径：
    /// [`SampleReadFailure::NotFound`] 与 [`SampleReadFailure::UnsupportedFormat`] 分得开）。
    ///
    /// ⚠ 与 [`Self::unreadable_samples`] **逐条同序同源**（后者每一行都是本字段的
    /// [`UnreadableSample::row`]）⇒ 两者⛔ 不可能不一致。
    pub unreadable_sample_reasons: Vec<UnreadableSample>,
    /// 摊平表占用的字节数（[`SfzPlan::memory_bytes`]）。
    pub plan_bytes: usize,
    /// ⭐ 阶段 2：(b) 记法检测的结构化报告（透传装载报告；(c) 在场时为 `None`）。
    pub notation: Option<NotationDetection>,
    /// ⭐ 阶段 2：摊平所依据的**外部移位**（半音；0 ⇒ 摊平表与未适配时逐位同）。
    pub notation_shift: i32,
    /// ⭐ 阶段 2：外部移位的来源（自动检测／手动覆盖／无）。
    pub notation_source: NotationShiftSource,
    /// ⭐ 阶段 2：文件自带移位 (a) 的**逐 region 归属**（透传装载报告；
    /// 只含非零，空 ⇒ 文件没声明 (a)）。
    pub declared_shifts: Vec<(usize, i32)>,
    /// ⭐ 阶段 2：移位后实际覆盖键位范围（透传装载报告）。
    pub key_range: Option<(i32, i32)>,
    /// ⭐ **未命中音符数**（单位：个）：渲染侧（`render_core`）在摊平后按
    /// 工程逐轨回填 —— 该轨工程音符里**打不中任何 region** 的个数（判据 =
    /// 引擎自身静态接受谓词 `PreparedRegion::accepts`；口径：非静音轨、
    /// 非静音摆放、每摆放按谱面音符各计一次，不展开循环重复）。
    ///
    /// ⚠ 本函数（解码）**不知道工程** ⇒ 构造时恒为 0；只有走渲染回填的
    /// 报告才有真值。0 的含义是「没有未命中」**或**「没数过」，靠
    /// [`Self::unmatched_notes_line`] 的调用方语境区分（CLI 只在导出
    /// 报告上打印它，那条路恒回填）。
    pub unmatched_note_count: usize,
    /// ⭐ 未命中音符的**不同音高**（升序去重；与 [`Self::unmatched_note_count`]
    /// 同一次回填产出）。告警行靠它让用户一眼看出是哪几个键位错位。
    pub unmatched_note_pitches: Vec<u8>,
}

impl SfzDecodeReport {
    /// 一行可读摘要（导出报告/SFZ 报告行直接用）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "path={} bytes={} regions={} samples={} silent={} builtin_silent={} missing={:?} escaped={:?} \
             unreadable={} unreadable_kind(not_found={},unsupported={},other={},escape={}) plan_bytes={}",
            self.path.display(),
            self.bytes,
            self.regions,
            self.decoded_samples,
            self.silent_region_count,
            self.builtin_silent_region_count,
            self.missing_sample_paths,
            self.escaped_sample_paths,
            self.unreadable_samples.len(),
            self.unreadable_not_found_count(),
            self.unreadable_unsupported_format_count(),
            self.unreadable_other_count(),
            self.unreadable_escape_count(),
            self.plan_bytes,
        )
    }

    /// ⭐ 读失败的样本里，理由 = [`SampleReadFailure::NotFound`] 的**条数**（单位：条）。
    #[must_use]
    pub fn unreadable_not_found_count(&self) -> usize {
        self.count_reason(SampleReadFailure::NotFound)
    }

    /// ⭐ 读失败的样本里，理由 = [`SampleReadFailure::UnsupportedFormat`] 的**条数**（单位：条）。
    ///
    /// ⚠ **这一条就是"SFZ 用了 FLAC／OGG"的读数**：它⛔ 不再与"文件不存在"混在一起。
    #[must_use]
    pub fn unreadable_unsupported_format_count(&self) -> usize {
        self.count_reason(SampleReadFailure::UnsupportedFormat)
    }

    /// 读失败的样本里，其余理由（[`SampleReadFailure::Unreadable`]）的**条数**（单位：条）。
    ///
    /// ⚠ T-FIX-1137 起：逃逸（[`SampleReadFailure::Escape`]）⛔ 不再计入这里，
    /// 见 [`Self::unreadable_escape_count`]。
    #[must_use]
    pub fn unreadable_other_count(&self) -> usize {
        self.count_reason(SampleReadFailure::Unreadable)
    }

    /// ⭐ 读失败的样本里，理由 = [`SampleReadFailure::Escape`] 的**条数**（单位：条）。
    ///
    /// ⚠ **这一条就是"SFZ 的 `sample=` 越过采样库沙箱"的读数**：它⛔ 不再与"读不动"
    /// 混在一起（T-FIX-1137 之前逃逸只落 `other`，用户看不出是"路径写越界了"）。
    #[must_use]
    pub fn unreadable_escape_count(&self) -> usize {
        self.count_reason(SampleReadFailure::Escape)
    }

    fn count_reason(&self, reason: SampleReadFailure) -> usize {
        self.unreadable_sample_reasons
            .iter()
            .filter(|entry| entry.reason == reason)
            .count()
    }

    /// ⭐ 阶段 2：记法适配的**响亮报告行**（与 [`SfzLoadReport::notation_lines`]
    /// 同一份文案构造，⛔ 不许两份措辞）。CLI 的 `--export-wav` 路径打印它 ——
    /// 在此之前解码报告里的检测结论只躺在结构里，命令行用户看不见
    /// （问题文件 drum-octave-issue 第 3 节）。
    #[must_use]
    pub fn notation_lines(&self) -> Vec<String> {
        notation_report_lines(
            &self.declared_shifts,
            self.notation_source,
            self.notation_shift,
            self.notation.as_ref(),
        )
    }

    /// ⭐ **未命中告警行**：该轨有工程音符打不中任何 region 时产行，否则
    /// `None`。⛔ 这是**告警不是错误**：草稿里可以有意把音符写在乐器范围
    /// 之外；但整段键位错位（采样库八度记法与工程不一致）也会长成这个
    /// 形状 —— 响亮报出来，让用户自己判是哪一种（默认不能静默）。
    #[must_use]
    pub fn unmatched_notes_line(&self) -> Option<String> {
        if self.unmatched_note_count == 0 {
            return None;
        }
        Some(format!(
            "sfz-unmatched-notes: path={} notes={} pitches={:?}（这些音符打不中任何 region、不会发声；若整段错位，多半是采样库的八度记法与工程不一致，可用八度覆盖修正）",
            self.path.display(),
            self.unmatched_note_count,
            self.unmatched_note_pitches,
        ))
    }
}

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#168`：SFZ 资产根的**唯一**解析
// ---------------------------------------------------------------------------

/// ⭐ T-FIX-1979：发行包里没有源码树 ⇒ ⛔ 不能用编译期 `CARGO_MANIFEST_DIR` 当仓库根。
/// 按序试：显式环境变量 → 可执行文件同目录 → 安装资源目录 → 安装前缀 → cwd →
/// 编译期源码根（**仅当它真有清单时**，开发期兼容；发行包里它不存在 ⇒ 绝不出现在错误信息里）。
/// 一个都没找到时返回相对根 `.`，让错误信息只给出 `./assets/samples/manifest.json` 而不是构建机绝对路径。
fn runtime_asset_root_for_exe(exe: Option<&Path>) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(root) = std::env::var("YEBAN_ASSETS_ROOT")
        && !root.is_empty()
    {
        candidates.push(PathBuf::from(root));
    }
    if let Some(dir) = exe.and_then(Path::parent) {
        candidates.push(dir.to_path_buf());
        candidates.push(dir.join("Resources"));
        candidates.push(dir.join("resources"));
        // macOS .app: Contents/MacOS/yeban-app -> Contents/Resources
        candidates.push(dir.join("../Resources"));
        // Linux DEB: /usr/bin/yeban -> /usr/share/yeban, /usr/lib/yeban/yeban-app -> /usr/share/yeban
        candidates.push(dir.join("../share/yeban"));
        candidates.push(dir.join("../../share/yeban"));
        candidates.push(dir.join(".."));
        candidates.push(dir.join("../.."));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    for candidate in candidates {
        let path = candidate.join(crate::builtin_sounds::MANIFEST_RELATIVE);
        if path.is_file() {
            return candidate.canonicalize().unwrap_or(candidate);
        }
    }
    // 没找到也⛔ 不把构建机绝对路径交给调用方（错误里只出现相对路径）。
    PathBuf::from(".")
}

fn runtime_asset_root() -> PathBuf {
    let exe = std::env::current_exe().ok();
    runtime_asset_root_for_exe(exe.as_deref())
}
/// ⭐ **仓库根目录**（`CARGO_MANIFEST_DIR/../..`）—— 内置 SFZ 清单相对路径的契约根。
///
/// 它是 [`resolve_sampler_path`] 的**仓库根**候选（顺序见该函数的规则 2），也是**唯一**一份
/// "仓库根"取值：
/// 探测（`bridge::sfz_samples_present`）与渲染（[`arm_pending_sfz`]）都经
/// [`resolve_sampler_path`] 取它，⛔ 不各自写 `join("../..")`。
///
/// 优先 `canonicalize`（把 `..` 与符号链接消掉，错误信息里读得到真实的根）；
/// 失败时退回**未规范化**的那条路径（宁可给出带 `..` 的根，也不静默换一个根）。
#[must_use]
pub fn repo_root() -> &'static Path {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(runtime_asset_root).as_path()
}

/// ⭐ 解析一条 SFZ 路径时**按序试**的几个根（任务单 `#168`）。
///
/// | 字段 | 什么时候是 `Some` | 语义 |
/// | :--- | :--- | :--- |
/// | [`Self::project_dir`] | 工程是**从文件打开的** | 工程文件所在目录（用户写的相对路径通常相对它） |
/// | [`Self::library_root`] | 判据要**显式注入**库根；生产传 `None` | 采样库根（[`crate::samples::library_root`]，任务单 `#196`） |
/// | [`Self::cwd`] | 判据要**显式注入** cwd；生产传 `None` | 进程当前目录（兼容旧行为） |
///
/// ⚠ `cwd: None` **不是**"没有 cwd 这个根"，而是"取 `std::env::current_dir()`"——
/// 生产路径因此不必传它；判据传 `Some` 就能在**同一进程**里模拟三种 cwd
/// （`set_current_dir` 是进程级副作用，并行判据会互相污染）。
///
/// ⚠ `library_root: None` **不是**"没有库根这个候选"，而是"取
/// [`crate::samples::library_root`]"（`YEBAN_SAMPLE_LIBRARY` 覆盖在同一处生效）。
/// 判据用 [`Self::with_library_root`] 显式注入时**不读环境变量** ⇒ 并行判据互不污染。
///
/// ⚠ ⛔ **本结构不是"根的真相源"**：仓库根永远来自 [`repo_root`]，库根永远来自
/// [`crate::samples::library_root`]（未显式注入时），⛔ 调用方不能各写一份平台路径。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SfzRoots<'a> {
    /// 工程文件所在目录（`None` = 工程不是从文件打开的 / 装配方没给）。
    pub project_dir: Option<&'a Path>,
    /// 采样库根（`None` = 解析时取 [`crate::samples::library_root`]）。
    pub library_root: Option<&'a Path>,
    /// 进程当前目录（`None` = 解析时读 `std::env::current_dir()`）。
    pub cwd: Option<&'a Path>,
}

impl<'a> SfzRoots<'a> {
    /// 仓库根 ＋ 默认采样库根 ＋ 进程 cwd（探测与离线导出用它）。
    ///
    /// ⚠ 任务单 `#196` 起**多了一个库根**：它不是"仓库里的另一个目录"，而是
    /// 用户数据目录（[`crate::samples::library_root`]）—— 内置 SFZ 的样本字节
    /// 按需下载到那里，于是"装了却静音"（`#164`／`#165`）有了修复路径。
    #[must_use]
    pub const fn none() -> Self {
        Self {
            project_dir: None,
            library_root: None,
            cwd: None,
        }
    }

    /// 工程文件所在目录优先，其次采样库根、仓库根，最后进程 cwd。
    #[must_use]
    pub const fn under_project(project_dir: &'a Path) -> Self {
        Self {
            project_dir: Some(project_dir),
            library_root: None,
            cwd: None,
        }
    }

    /// 判据用：显式指定采样库根（⛔ 不读 `YEBAN_SAMPLE_LIBRARY`，⛔ 不碰用户真实目录）。
    #[must_use]
    pub const fn with_library_root(mut self, library_root: &'a Path) -> Self {
        self.library_root = Some(library_root);
        self
    }

    /// 判据用：显式指定 cwd（替代进程真实 cwd，避免并行判据互相污染）。
    #[must_use]
    pub const fn with_cwd(mut self, cwd: &'a Path) -> Self {
        self.cwd = Some(cwd);
        self
    }
}

/// ⭐ 一条相对 SFZ 路径**在所有候选根下都找不到**时的逐个候选（任务单 `#168`）。
///
/// 它存在的唯一理由：⛔ **不许静默静音**。`Display` 逐字列出"试过：⟨根1⟩／⟨根2⟩／⟨根3⟩"，
/// 于是用户/判据能从一条错误里读出"我到底在哪些目录下找过"，而不是只看到"加载失败"。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzPathError {
    /// 模型里逐字存的那条路径（⛔ 不规范化 —— 用户看到的必须是他写下的那句）。
    path: String,
    /// 按**尝试顺序**排的候选绝对路径（去重后；通常 4 条，工程未知时 3 条）。
    tried: Vec<PathBuf>,
}

impl SfzPathError {
    /// 模型里逐字存的那条路径。
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// 按尝试顺序排的候选路径（错误信息的可机械断言形态）。
    #[must_use]
    pub fn tried(&self) -> &[PathBuf] {
        &self.tried
    }
}

impl core::fmt::Display for SfzPathError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "SFZ 路径 `{}` 找不到；试过：", self.path)?;
        for (index, candidate) in self.tried.iter().enumerate() {
            if index > 0 {
                write!(formatter, "／")?;
            }
            write!(formatter, "{}", candidate.display())?;
        }
        Ok(())
    }
}

impl core::error::Error for SfzPathError {}

/// ⭐ T-FIX-723：历史 demo 工程写死的 SFZ 路径 → 现行资源路径的**精确**重定向表。
///
/// 背景：远程 demo（《雨声太吵》等，从 `gradetwo/yeban-extras` 下载）的工程文件把
/// `emily_basic` 写死成 `assets/samples/_suite/emily_basic.sfz`，但本仓现行资源的登记
/// 路径是 `assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz`
/// （见 `assets/samples/manifest.json`）。`_suite/` 是早期 bundling 布局的历史残留。
///
/// demo 工程文件**不随本仓分发**（远程下载），无法改源引用；故在唯一解析收口
/// [`resolve_sampler_path`] 处做重定向——一处同时覆盖打开校验、渲染导出、缺音源救援。
/// ⛔ 只认下表的**精确**路径，不做前缀/模糊匹配，绝不影响其它工程写的 SFZ 路径。
pub const LEGACY_SFZ_REDIRECTS: &[(&str, &str)] = &[(
    "assets/samples/_suite/emily_basic.sfz",
    "assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz",
)];

/// 若 `path` 是已知历史路径，返回它应重定向到的现行路径；否则 `None`。
///
/// 精确匹配：把 `\` 归一成 `/` 后逐字相等（Windows 存下来的工程可能带反斜杠）。
#[must_use]
pub fn legacy_sfz_redirect(path: &str) -> Option<&'static str> {
    let normalized = path.replace('\\', "/");
    LEGACY_SFZ_REDIRECTS
        .iter()
        .find(|(legacy, _)| *legacy == normalized.as_str())
        .map(|(_, current)| *current)
}

/// ⭐ ⭐ **SFZ 路径的唯一种解析**（任务单 `#168`）：探测与渲染都调它。
///
/// ## 规则（按序，**先命中先返回**）
///
/// 1. **绝对路径 ⇒ 原样返回**（⛔ 不查存在性、⛔ 不改写：模型里写的就是它；
///    文件真的不在时，`decode_sfz_plan` 自己的 `Read` 错误带着这条路径 —— 仍**响亮**）；
/// 2. **相对路径** ⇒ 依次试：
///    ① 工程文件所在目录（若 [`SfzRoots::project_dir`] 给了）；
///    ② **采样库根**（[`SfzRoots::library_root`]，缺省取 [`crate::samples::library_root`]；
///    `assets/samples/` 前缀会先剥掉 ⇒ 库内布局是 `<库根>/<乐器>/…`）；
///    ③ **仓库根**（[`repo_root`]，内置清单的契约）；
///    ④ 进程 cwd（[`SfzRoots::cwd`]，缺省读 `std::env::current_dir()`）；
///    第一个 `is_file()` 的候选胜出；
/// 3. **都找不到 ⇒ [`SfzPathError`]**（`Display` 逐字列出全部候选；⛔ 绝不静默静音）。
///
/// ## 为什么这个顺序
///
/// * **工程目录第一**：用户把样本放在工程旁边是**可迁移**的写法，且它比库根 / 仓库根 /
///   cwd 更具体 —— 同一个相对字符串在两种解释下都存在时，选"跟工程走"的那份；
/// * **库根第二**（任务单 `#196`）：内置清单的样本字节**不随仓库分发**，按需下载进
///   用户数据目录；它比仓库根更"用户可写"，所以排在仓库里的静态文本之前 ——
///   同一条 `assets/samples/…` 路径，下载后的库内样本优先于仓内的空目录；
/// * **仓库根第三**：内置清单（[`crate::bridge::BUILTIN_INSTRUMENTS`]）的路径**逐字
///   相对仓库根**写进模型，这是 `#164` 的既有契约；
/// * **cwd 最后**：它只是 `#79` 之前的历史行为，绝不优先于前三者 —— 否则"从别的目录
///   启动"又会改变解释，正是 `#168` 要堵的那条路。
///
/// ⚠ 候选按 `PathBuf` **去重**（工程目录可能就是仓库根）⇒ 错误信息不会有重复行。
/// ⚠ 本函数**只查存在性**（`is_file`），⛔ 不读文件内容、⛔ 不解析 SFZ。
///
/// ## T-FIX-723：历史 demo 路径重定向
///
/// 相对路径先经 [`legacy_sfz_redirect`] 精确映射（如 `_suite/emily_basic.sfz` ⇒
/// `karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz`），**再用映射后的路径**找候选；
/// 绝对路径（规则 1）⛔ 不重定向。错误里的 [`SfzPathError::path`] 仍是**原样字符串**
/// （用户写什么就报什么），但 `tried` 列的是映射后真正找过的位置 —— 响亮、不骗人。
///
/// # Errors
///
/// [`SfzPathError`]：相对路径在全部候选根下都不是一个文件。
pub fn resolve_sampler_path(path: &str, roots: SfzRoots<'_>) -> Result<PathBuf, SfzPathError> {
    let raw = Path::new(path);
    // 规则 1：绝对路径原样（缺文件由 `decode_sfz_plan` 的 Read 错误兜住，仍响亮）。
    if raw.is_absolute() {
        return Ok(raw.to_path_buf());
    }
    // ⭐ T-FIX-723：相对路径先做历史 demo 路径精确重定向，再按映射后的路径找候选。
    let effective = legacy_sfz_redirect(path).unwrap_or(path);
    let raw = Path::new(effective);
    // 规则 2：四个候选，按序。
    let mut tried: Vec<PathBuf> = Vec::with_capacity(4);
    if let Some(project_dir) = roots.project_dir {
        push_unique_candidate(&mut tried, project_dir.join(raw));
    }
    // ⭐ 任务单 `#196`：采样库根。库内布局剥掉 `assets/samples/` 前缀
    // （下载脚本 `--dest` 用**同一条**规则）⇒ `<库根>/<乐器>/…`。
    let library = roots
        .library_root
        .map_or_else(crate::samples::library_root, Path::to_path_buf);
    let library_relative = raw.strip_prefix("assets/samples").unwrap_or(raw);
    push_unique_candidate(&mut tried, library.join(library_relative));
    push_unique_candidate(&mut tried, repo_root().join(raw));
    let cwd = roots
        .cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok());
    if let Some(cwd) = cwd {
        push_unique_candidate(&mut tried, cwd.join(raw));
    }
    if let Some(found) = tried.iter().find(|candidate| candidate.is_file()) {
        return Ok(found.clone());
    }
    // 规则 3：响亮（逐字列出试过的根）。
    Err(SfzPathError {
        path: path.to_owned(),
        tried,
    })
}

/// 按 `PathBuf` 逐字去重地追加一个候选（顺序 = 尝试顺序）。
fn push_unique_candidate(tried: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !tried.contains(&candidate) {
        tried.push(candidate);
    }
}

/// ⭐ ⭐ **控制侧解码管线**（任务单 `#79`）：SFZ 文件路径 ⇒ 可发声的 [`SfzPlan`]。
///
/// ## 六步（每一步都**复用既有形状**，⛔ 不另写一份解码）
///
/// ```text
/// ① 读盘 ＋ 解析   load_sfz_with_instrument(path, None, hz)   // 与 --sfz 装载同一个函数
/// ② 区域数/字节    ← 同一个 SfzLoadReport 的字段（⛔ 不再数一遍）
/// ③ 路径全集       SfzInstrument::referenced_sample_paths()   // 引擎给的路径全集
/// ④ 逐个解码       read_sample_file(resolve_sample_path(…))   // 与 region_sample_for 同一条解析
/// ⑤ 摊平           SfzPlan::prepare_with_samples()            // 引擎口径：去重 ＋ 缺样本 NO_SAMPLE
/// ⑥ 读数           plan.prepared() 的 missing/silent ＋ 本函数登记的 unreadable
/// ```
///
/// ⚠ **缺样本 ⇒ 如实**：读不到的 `sample=` **⛔ 不放进提供表** ⇒
/// [`yeban_engine::sfz_instrument::PreparedSfz::prepare_with_samples`] 把该区域标
/// `NO_SAMPLE`（触发时**不建声部**）＋ 计数 ⇒ 路径进 `missing_sample_paths`。
/// ⛔ 本函数**不发明替代内容**（不回退内存正弦、不去播别人的采样）—— 归属裁决见台账 `R711`。
///
/// ⭐ 任务单 `#217`：`sample=*silence` **⛔ 不是缺样本** —— 它在 ④ 之前被跳过
/// （⛔ 不读盘、⛔ 不进 `unreadable`），引擎在摊平期把它标 `NO_SAMPLE` 并计入
/// `silent_region_count`／`builtin_silent_region_count`，⛔ **不**进 `missing_sample_paths`。
/// ⇒ 报告读数是 `silent=<含内建静音> missing=[]`。
///
/// ⚠ **红线 7**：本函数读盘 ＋ 分配（解析、PCM）⇒ **只**用于离线/控制侧（导出、装载、
/// 判据），⛔ 绝不在音频回调里调用。
///
/// # Errors
///
/// * [`SfzLoadError::Read`]：SFZ 文件读不到（**明确错误**，⛔ 不静默回退）；
/// * [`SfzLoadError::Parse`]：SFZ 文本非法，或区域表无法摊平。
///   ⚠ 样本读不到**不是**错误（走"缺样本 ⇒ 静音 ＋ 计数"那条既有口径，见上）。
pub fn decode_sfz_plan(
    sfz_path: &Path,
    engine_hz: f32,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    decode_sfz_plan_with_override(sfz_path, engine_hz, None)
}

/// ⭐ 阶段 2：与 [`decode_sfz_plan`] 相同，但带 (c) **手动八度覆盖**
/// （半音；来自工程乐器绑定 —— 渲染/导出路径据此让 (c) 优先于 (b)）。
///
/// # Errors
///
/// 与 [`decode_sfz_plan`] 相同。
pub fn decode_sfz_plan_with_override(
    sfz_path: &Path,
    engine_hz: f32,
    override_shift: Option<i32>,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    decode_sfz_plan_core(sfz_path, engine_hz, override_shift, true, None)
}

/// 与 [`decode_sfz_plan_with_override`] 相同，但带代际取消令牌（L-03）。
///
/// 后台装载专用：解码每个样本前检查代际，已被取代 ⇒ `Err(Cancelled)`。
///
/// # Errors
///
/// 与 [`decode_sfz_plan`] 相同，另加 [`SfzLoadError::Cancelled`]（代际已前进）。
pub fn decode_sfz_plan_with_override_and_generation(
    sfz_path: &Path,
    engine_hz: f32,
    override_shift: Option<i32>,
    generation: &SfzLoadGeneration,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    decode_sfz_plan_core(sfz_path, engine_hz, override_shift, true, Some(generation))
}

/// ⭐ T-FIX-2002093：解码管线的**唯一核心**，`keep_pcm` 决定解码出的 PCM 是否常驻。
///
/// * `keep_pcm = true`（实时演奏 / 渲染导出 / 原 `decode_sfz_plan` 全量路径）：
///   逐份解码出的 [`InMemorySample`] **原样**进提供表 ⇒ 摊平表持有全部 PCM —— 行为与
///   接线前逐字相同。
/// * `keep_pcm = false`（乐器探测 / 预览场景，`probe_instrument_samples` 走这条）：
///   每份仍**真解码一次**（`decoded_samples` / `missing` 口径逐字不变，因为解码成功/失败
///   判定完全复用 [`decode_sample_classified`]），但解码出的 PCM **立即丢弃**，只在提供表
///   留一份 `sample_hz` 相同、PCM 为空的轻量壳。峰值内存从「N 份 PCM 常驻」降为「一次只
///   活一份 PCM」——这正是 Salamander 大库（4,466 份样本）冷启动 2.5 GiB 峰值的根因所在。
///   空壳只进探测用的临时摊平表（⛔ 不交给引擎发声），所以不会让任何音源静音或错播。
///
/// ⚠ 两条路共用**同一份** `prepare_with_samples` ⇒ `silent_region_count` /
/// `decoded_samples` / `missing_sample_paths` 的**计数口径逐字一致**，探测判定不变。
///
/// * `cancel = Some(g)`（L-03，后台装载）：解码每个样本前检查代际，已前进 ⇒
///   `Err(SfzLoadError::Cancelled)`；`None`（同步调用方）⇒ 不检查。
fn decode_sfz_plan_core(
    sfz_path: &Path,
    engine_hz: f32,
    override_shift: Option<i32>,
    keep_pcm: bool,
    cancel: Option<&SfzLoadGeneration>,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    // ① ＋ ②：读盘与解析走 `--sfz` 装载的**同一个**函数（⛔ 不复制读文件/解析那两行）。
    let (load, instrument) = load_sfz_adapted(sfz_path, None, engine_hz, override_shift)?;
    // ③：引擎给的路径全集（排序 ＋ 去重 ⇒ 确定性顺序）。
    let referenced = instrument
        .referenced_sample_paths()
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    // ⭐ T-FIX-2014335：内建波形按 `sample=` **原值**识别（⛔ 不是 `sample_path()` ——
    // 后者会拼上 `<control> default_path=` 前缀）。键仍是 `sample_path()` 字符串
    // （与 `referenced` 同口径），值是（波形，首个引用区域的 `pitch_keycenter`）——
    // 同一路径只生成一份缓冲，按首个为准（与提供表"同一路径出现两次时首个为准"
    // 的口径一致）。
    let builtin_waveforms: BTreeMap<String, (BuiltinWaveform, i32)> = instrument
        .with_instrument(|parsed| {
            let mut map = BTreeMap::new();
            for region in parsed.regions() {
                if let Some(waveform) = region.builtin_waveform() {
                    map.entry(region.sample_path().into_owned())
                        .or_insert((waveform, region.pitch_keycenter));
                }
            }
            map
        })
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    // ④：逐个真读（复用 `decode_sample_classified`；解析规则与 `region_sample_for` 共用）。
    let mut provided: Vec<(String, InMemorySample)> = Vec::new();
    let mut unreadable_sample_reasons: Vec<UnreadableSample> = Vec::new();
    // ⭐ 第五份报告 A-2：失败的**原始路径＋理由**平行登记一份 ——
    // `UnreadableSample` 只带解析后路径，`missing` 新口径要的是 `sample=`
    // 原样字符串，只能在还握着 `raw` 的这一层算。
    let mut referenced_failures: Vec<(String, SampleReadFailure)> = Vec::new();
    for raw in &referenced {
        // ⭐ L-03：代际已前进 ⇒ 旧请求立即中止（⛔ 不再解码后续样本）。
        if cancel.is_some_and(|generation| generation.is_cancelled()) {
            return Err(SfzLoadError::Cancelled(
                "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
            ));
        }
        // ⭐ 任务单 `#217`：`sample=*silence` 是**内建静音**，⛔ 不是文件 ——
        // ① ⛔ 不读盘（不增加 `sample_decodes`）、② ⛔ 不进 `unreadable`、
        // ③ ⛔ 不进提供表（引擎摊平期会把它标成 `NO_SAMPLE` 并计入 `silent`）。
        // ⚠ `referenced_sample_paths` 仍**逐字保留**它（那是事实记录，不是读取用的路径）。
        if is_builtin_silence_sample(raw) {
            continue;
        }
        // ⭐ T-FIX-2014335：内建波形 —— 生成 PCM 进提供表，⛔ 不读盘、
        // ⛔ 不进 `unreadable`。探测路径（`keep_pcm=false`）与文件样本同口径：
        // 只保留解码成功这一事实与采样头，PCM 丢弃。
        if let Some(&(waveform, keycenter)) = builtin_waveforms.get(raw) {
            let generated = builtin_waveform_sample_data(waveform, keycenter);
            let stored = if keep_pcm {
                generated
            } else {
                InMemorySample {
                    pcm: std::sync::Arc::new(Vec::new()),
                    channels: generated.channels,
                    sample_hz: generated.sample_hz,
                    loop_points: generated.loop_points,
                }
            };
            provided.push((raw.clone(), stored));
            continue;
        }
        // ⭐ T-FIX-126：逃逸 ⇒ **不解析**、不进提供表，但如实登记（理由可判别）。
        let resolved = match resolve_sample_path(sfz_path, Path::new(raw)) {
            Ok(resolved) => resolved,
            Err(error) => {
                let failure = UnreadableSample {
                    path: raw.clone(),
                    reason: classify_resolve_error(sfz_path, raw, &error),
                    detail: error.to_string(),
                };
                referenced_failures.push((raw.clone(), failure.reason));
                unreadable_sample_reasons.push(failure);
                continue;
            }
        };
        match decode_sample_classified(&resolved) {
            Ok((sample, _frames, _describe)) => {
                // ⭐ T-FIX-2002093：探测路径丢弃 PCM（只保留解码成功这一事实与采样头），
                // 使峰值常驻内存与样本数解耦；实时/渲染路径原样保留。
                let stored = if keep_pcm {
                    sample
                } else {
                    InMemorySample {
                        pcm: std::sync::Arc::new(Vec::new()),
                        channels: sample.channels,
                        sample_hz: sample.sample_hz,
                        loop_points: sample.loop_points,
                    }
                };
                provided.push((raw.clone(), stored));
            }
            // ⭐ 读不到 ⇒ **不放进提供表**（⇒ 引擎按缺样本处理），但把原因**如实登记**
            //    ＋ **可判别理由**（任务单 `#83`：文件不存在 / 格式不受支持 / 读不动）。
            Err(failure) => {
                referenced_failures.push((raw.clone(), failure.reason));
                unreadable_sample_reasons.push(failure);
            }
        }
    }
    // ⭐ 旧的字符串形态由结构化登记**导出**（⛔ 不写第二份 ⇒ 两者不可能不一致）。
    let unreadable_samples: Vec<String> = unreadable_sample_reasons
        .iter()
        .map(UnreadableSample::row)
        .collect();
    // ⭐ 任务单 `#217`：内建静音**区域数**（按区域数，⛔ 不是按去重路径数）。
    // 与 `silent_region_count` 的关系：后者 ＝ 缺样本区域数 ＋ 本读数（引擎口径）。
    let builtin_silent_region_count = instrument
        .with_instrument(|parsed| {
            parsed
                .regions()
                .iter()
                .filter(|region| region.is_builtin_silence())
                .count()
        })
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    // ⭐ L-03：循环里最后一批样本解完后若已被取代，⛔ 不再摊平。
    if cancel.is_some_and(|generation| generation.is_cancelled()) {
        return Err(SfzLoadError::Cancelled(
            "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
        ));
    }
    // ⑤：引擎口径的摊平（去重键 = `sample_path` 原样字符串；缺样本 ⇒ `NO_SAMPLE` ＋ 计数）。
    let plan = SfzPlan::prepare_with_samples(&instrument, &provided, engine_hz)
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let prepared = plan.prepared();
    // ⭐ 第五份报告 A-2：`missing` 只收**文件不存在**（理由 = NotFound 的原始
    // 路径；`referenced` 已排序去重 ⇒ 本表同序）。引擎摊平表的
    // `missing_sample_paths` 仍是"提供表里没有"的全集（静音判定靠它），
    // ⛔ 不再直接抄进报告的 `missing`。
    // ⭐ T-FIX-2003193：每条路径补**首次出现的 region 段头行** ⇒ `path:line`。
    // 同一路径多处缺失时取最小行号，条数仍等于缺文件路径数（不改变计数口径）。
    let missing_raw: Vec<String> = referenced_failures
        .iter()
        .filter(|(_, reason)| *reason == SampleReadFailure::NotFound)
        .map(|(raw, _)| raw.clone())
        .collect();
    let missing_sample_paths = if missing_raw.is_empty() {
        Vec::new()
    } else {
        instrument
            .with_instrument(|parsed| {
                missing_raw
                    .iter()
                    .map(|raw| {
                        parsed
                            .regions()
                            .iter()
                            .filter(|region| region.sample.as_ref() == raw.as_str())
                            .map(|region| region.line)
                            .min()
                            .map_or_else(|| raw.clone(), |line| format!("{raw}:{line}"))
                    })
                    .collect()
            })
            .map_err(|error| SfzLoadError::Parse(error.to_string()))?
    };
    // ⭐ T-FIX-1137：`escaped` 只收**沙箱拒绝**（理由 = Escape 的原始路径；
    // 与 `unreadable_escape_count` 恒等）。逃逸 ⛔ 不进 `missing`（那不是
    // "文件不存在"），也 ⛔ 不再只落 `other`。
    let escaped_sample_paths: Vec<String> = referenced_failures
        .iter()
        .filter(|(_, reason)| *reason == SampleReadFailure::Escape)
        .map(|(raw, _)| raw.clone())
        .collect();
    let report = SfzDecodeReport {
        path: sfz_path.to_path_buf(),
        bytes: load.bytes,
        regions: load.regions,
        referenced_sample_paths: referenced,
        decoded_samples: provided.len(),
        missing_sample_paths,
        escaped_sample_paths,
        not_loaded_sample_paths: Vec::new(),
        silent_region_count: prepared.silent_region_count(),
        builtin_silent_region_count,
        unreadable_samples,
        unreadable_sample_reasons,
        plan_bytes: plan.memory_bytes(),
        notation: load.notation.clone(),
        notation_shift: load.notation_shift,
        notation_source: load.notation_source,
        declared_shifts: load.declared_shifts.clone(),
        key_range: load.key_range,
        // 未命中计数要工程音符才能算 ⇒ 解码期恒 0，渲染侧回填（见字段文档）。
        unmatched_note_count: 0,
        unmatched_note_pitches: Vec::new(),
    };
    Ok((plan, report))
}

/// ⭐ T-FIX-2002093：乐器探测 / 预览场景的**低内存**解码入口。
///
/// 与 [`decode_sfz_plan_with_override`] 走**同一条**解码与摊平管线（⛔ 不另写第二份），
/// 唯一区别是解码出的 PCM 不常驻（见 [`decode_sfz_plan_core`] 的 `keep_pcm`）。因此：
///
/// * `decoded_samples` / `missing_sample_paths` / `silent_region_count` 与原探测**逐字一致**
///   ⇒ `probe_instrument_samples` 的可装判定不变；
/// * 峰值内存从 O(样本数 × 样本长度) 降为 O(单份样本的解码缓冲) —— 大库冷启动不再因
///   「为判断能否安装而把整库 PCM 读进内存」产生 2.5 GiB 级峰值。
///
/// ⚠ 返回的 `SfzPlan` 只含空 PCM 壳，**仅供探测/计数**，⛔ 不得交给引擎发声
///   （生产发声一律走 `decode_sfz_plan_with_override`）。
pub fn decode_sfz_plan_probing(
    sfz_path: &Path,
    engine_hz: f32,
) -> Result<SfzDecodeReport, SfzLoadError> {
    let (_plan, report) = decode_sfz_plan_core(sfz_path, engine_hz, None, false, None)?;
    Ok(report)
}

/// ⭐ **把快照里的待摊平项全部变成摊平表**（任务单 `#79` 的接线：`PendingSfz` ⇒ `with_sfz`）。
///
/// 逐条（`BTreeMap` ⇒ 键升序、确定性）调 [`decode_sfz_plan`]，再用
/// [`EngineSnapshot::with_sfz`] 注入 —— 后者会把该轨的待摊平项**移除**（"已经有摊平表了"）。
///
/// `prebuilt`：调用方**已经**持有摊平表时的注入入口（缓存/判据；⛔ 不重复解码该轨）。
/// 它先注入，因此也享受 `with_sfz` 的"取代待摊平项"语义。
///
/// ⚠ **SFZ 文件本身缺失 ⇒ 明确错误**（`Err`，消息里带路径），⛔ 不静默回退到复音合成器：
/// 模型说"这条轨用这份文件"，而文件读不到时仍出一版**不是它**的声音，是用户听不出、
/// 报告里也看不见的内容错。缺**样本**（文件在、`sample=` 读不到）仍走既有口径
/// （区域静音 ＋ 计数，见 [`decode_sfz_plan`]）。
///
/// ⭐ **任务单 `#168`**：每条待摊平项的路径都先经 [`resolve_sampler_path`]（**唯一**解析：
/// 绝对原样 ⇒ 工程目录 ⇒ 仓库根 ⇒ cwd）。相对路径在全部候选根下都找不到时，错误原文
/// 逐字带"试过：⟨根1⟩／⟨根2⟩／⟨根3⟩"（⛔ 不静默静音）。
///
/// # Errors
///
/// 任一 SFZ 文件读不到 / 文本非法 ⇒ 透出 [`SfzLoadError`]（消息含具体路径与试过的根）。
pub fn arm_pending_sfz(
    snapshot: EngineSnapshot,
    engine_hz: f32,
    prebuilt: BTreeMap<EntityId, SfzPlan>,
    roots: SfzRoots<'_>,
) -> Result<(EngineSnapshot, Vec<(EntityId, SfzDecodeReport)>), SfzLoadError> {
    let mut snapshot = snapshot;
    for (track, plan) in prebuilt {
        snapshot = snapshot.with_sfz(track, plan);
    }
    // 先收集（键升序）再逐条解码：`with_sfz` 需要 `&mut self`，⛔ 不能边借边改。
    // ⭐ 阶段 2：八度覆盖随待摊平项一并收集（(c) 优先于 (b)，在解码装载期生效）。
    let pending: Vec<(EntityId, String, Option<i32>)> = snapshot
        .sfz_pending()
        .iter()
        .map(|(track, entry)| (*track, entry.path().to_owned(), entry.octave_override()))
        .collect();
    let mut reports = Vec::with_capacity(pending.len());
    for (track, path, octave_override) in pending {
        // ⭐ `#168`：唯一解析（绝对原样 ⇒ 工程目录 ⇒ 仓库根 ⇒ cwd）；找不到 ⇒ 响亮。
        // ⭐ T-FIX-2003884：任一步失败均附带受影响轨道身份，写明缺哪个文件、影响哪条轨。
        let resolved = resolve_sampler_path(&path, roots).map_err(|error| {
            with_track_context(SfzLoadError::Read(error.to_string()), track, None)
        })?;
        let (plan, report) = decode_sfz_plan_with_override(&resolved, engine_hz, octave_override)
            .map_err(|error| with_track_context(error, track, None))?;
        snapshot = snapshot.with_sfz(track, plan);
        reports.push((track, report));
    }
    Ok((snapshot, reports))
}

/// 取 SFZ 的 `set_ccN` 初值表（`<control>` 段，128 项定长）。
///
/// 返回 `None` ⇒ 该 SFZ 没有声明任何 `set_ccN`（语料绝大多数）⇒ 渲染走**旧入口**、
/// 与接线前逐位相同。返回 `Some` ⇒ 渲染期喂给带探针的那一份入口。
///
/// ⚠ 键是 `u16`（`set_hdccN` 之类可能 >127）⇒ 超出表的键**不抄**（本引擎的 CC 域
/// 是 `u8`；抄不进去的键本来也不参与 `loccN`/`hiccN` 判定）。
fn cc_seeds_of(instrument: &SfzInstrument) -> Option<Box<[u8; 128]>> {
    let (table, any) = instrument
        .with_instrument(|inst| {
            let mut table = Box::new([0_u8; 128]);
            let mut any = false;
            for (cc, value) in inst.cc_defaults() {
                if let Some(slot) = table.get_mut(usize::from(*cc)) {
                    *slot = *value;
                    any = true;
                }
            }
            (table, any)
        })
        .ok()?;
    any.then_some(table)
}

/// **SFZ 音源**：让 `--export-wav` 用 SFZ 的区域/样本发声（**离线**路径）。
///
/// ## 怎么发声（复用既有设施，⛔ 无旁路）
///
/// 每个音符在**第一次需要时整段渲染一次**（`SfzInstrument::render_note_into`）到自己的 scratch，
/// 之后按块把该块对应的窗口**叠加**进 `out` ⇒ 音符可以跨块延续，且每条音符只解析渲染一次。
/// 样本数据：用 [`SfzTrackSource::new_from_sfz_path`] 构造时逐音符真读 `sample=` 指向的
/// PCM WAV／FLAC／OGG；读不到（或用 [`SfzTrackSource::new`]）才用**共享的一份内存正弦**
/// （[`InMemorySample::sine`]）。
///
/// ## ⚠ 红线 7
///
/// `render_note_into` **每次调用都解析（⇒ 分配）** ⇒ 本类型**只**用于**离线导出**，
/// ⛔ 绝不进音频回调（与 `arm_from_snapshot` 同一条边）。
pub struct SfzTrackSource {
    /// 已装载的 SFZ（多轨可共享同一份 ⇒ 用 `Arc`，⛔ 不重复解析文本）。
    instrument: std::sync::Arc<SfzInstrument>,
    /// 共享的样本数据（**未指定 SFZ 路径**时的回退：内存正弦）。
    sample: InMemorySample,
    /// 每个音符自己的样本与来源文案（`None` = 用共享的内存正弦）。
    ///
    /// ⚠ 保留它**只为来源文案**（[`Self::sample_source`]）与旧入口的样本选择；
    /// 真正的渲染从任务 `#310` 起走 [`Self::samples`]（region 级）。
    per_note: Vec<Option<(InMemorySample, String)>>,
    /// ⭐ **region 级样本表**（任务 `#310`）：键 ＝ `region.sample_path()` 的**原样字符串**
    /// （即 SFZ 里 `sample=` 写的那一串，⛔ 不是展开后的绝对路径）。
    ///
    /// ## 为什么必须到 region 级
    ///
    /// 修前每个**音符**只拿**一份**样本（[`region_sample_for`] 取第一个匹配区域），
    /// 而 [`SfzInstrument::render_note_into`] 会把**所有**匹配区域都用这一份渲染 ⇒
    /// 三件事一起错：
    ///
    /// * 力度分层（`lovel`/`hivel` 重叠）⇒ 同一份采样播 N 遍叠加；
    /// * round-robin（`seq_length`）⇒ 两个变体同相叠成 +6 dB，轮替本身消失；
    /// * 多音区共用一个 `sample=` 的写法（`key=` 范围重叠）⇒ 高音区播低音区采样。
    ///
    /// 表里**没有**的区域 ⇒ 该区域不发声（⛔ 不静默借用别的样本）。
    /// 空表 ⇒ 退回"所有区域共用 [`Self::sample`] 的内存正弦"（`new()` 的判据对照路径）。
    samples: Option<Arc<BTreeMap<String, InMemorySample>>>,
    /// 这张表的**来源文案**（第一条成功读到的样本描述）。
    ///
    /// ⚠ 与 [`Self::per_note`] 的分工：后者是"第一个音符命中的区域"，前者是"表里第一条"。
    /// [`Self::sample_source`] 优先用 `per_note`（历史口径逐字不变），只在它为空时用本字段
    /// —— 也就是"共享表的注入路径"（[`Self::with_shared_samples`]）。
    describe: String,
    /// ⭐ T-FIX-2003195：本轨样本表里**读不到**的条目（`(.sfz 里的 sample= 原文, 原因)`）。
    ///
    /// ## 为什么必须留在这里（修前是 `drop(built.missing)`）
    ///
    /// 本类型走的是**控制侧回退**：读不到的 `sample=` 在表里对应一份 440 Hz 内存正弦
    /// ⇒ 导出照常出声（⛔ 不改渲染行为）。这与**摊平表**那条腿的语义**不同** ——
    /// 引擎收到的提供表里**没有**那条路径 ⇒ 区域标
    /// [`yeban_engine::sfz_instrument::PreparedRegion::NO_SAMPLE`] ⇒ 不建声部 ⇒ 静音 ＋ 计数。
    ///
    /// 两条腿的差别本身是裁决过的（台账 `R711`：引擎出静音，**合成替代内容是控制侧的决定**），
    /// ⛔ 但"用户能不能看出来"不该分叉：修前本入口把失败清单**直接扔掉**
    /// （注释说"`render_core` 统一打一次"——那是**共享表**那条路，逐轨自建表的入口没人打），
    /// ⇒ 同一份 `.sfz`，走 `--sfz` 出声但没人说"这是正弦"，走模型采样器链却静音。
    ///
    /// 现在失败清单留在这里，由 [`Self::sample_source`] 写进来源文案
    /// （`, fallback=sine(missing=N)`）⇒ 回执层面两条腿都**明说**发生了什么。
    /// 空 = 全部读到（来源文案**一个字都不多**，既有判据逐字不变）。
    missing: Vec<(String, String)>,
    /// ⭐ **每个音符的轮替序号**（任务 `#310`）：同一音高上**第几次**触发（`0` 起，
    /// 按 `notes` 给定顺序）。喂给 [`SfzInstrument::render_note_into_from_samples`] 的
    /// `occurrence` ⇒ 与实时声部 [`yeban_engine::sfz_instrument::SfzVoicePool::trigger_note`]
    /// 的 `seq_occurrence[note]` **同一条**轮替判据。
    ///
    /// ⚠ 只有在 SFZ 里出现 `seq_length > 1` 时才改变输出；其余音色拿到它也一字不变
    /// （判据 `region.seq_length > 1` 才参与互斥）。
    occurrences: Vec<u32>,
    /// ⭐ **CC 初值表**（`<control>` 段的 `set_ccN`，128 项定长，缺省 `None`）。
    ///
    /// `Some` ⇒ 渲染期用它构造探针，喂给
    /// [`SfzInstrument::render_note_into_from_samples_with_cc`] 与释放族的那一份
    /// ⇒ `loccN`/`hiccN` 门才可能通过。`None`（语料绝大多数）⇒ 走旧入口、
    /// 与接线前**逐位相同**。
    cc_seeds: Option<Box<[u8; 128]>>,
    /// 引擎采样率。
    engine_hz: f32,
    /// 声道数。
    channels: usize,
    /// ⭐ **引擎层的轨增益门**（可闻门 ＝ 静音/独奏 × 推子；默认 **`1.0`＝单位增益**）。
    ///
    /// ## 归属裁决 `R711`（⛔ 不重复计）
    ///
    /// **乐器层**拥有乐器内增益（`volume_gain` / `velocity_gain[128]` / `key_crossfade` /
    /// `velocity_fade_*` / `amp_veltrack`），**引擎层**拥有轨增益（推子 / 静音 / 独奏）⇒
    /// ⭐ **两者相乘、⛔ 不重复**：`render_block` 把本标量乘在
    /// [`SfzInstrument::render_note_into`] 的**输出之外** ⇒ 与引擎侧
    /// （`synth::SfzVoicePool::trigger_note` 的 `region.gain_at(...) * track_gain`）
    /// 同一个形状。⛔ 力度那一半属于乐器层，本类型**不碰**。
    ///
    /// ## 值从哪来（⭐ 同一个算子，⛔ 不是这里自己换算）
    ///
    /// 调用方（[`crate::render_core`]）用引擎的
    /// [`yeban_engine::synth::track_gain_scale`] 逐轨算出同一个值再经
    /// [`Self::with_track_gain`] 注入 —— 那个函数正是引擎快照投影
    /// （`snapshot::project_schedules`）与声部槽（`SynthEngine::set_track_gain_scales`）
    /// 共用的**唯一**实现。⛔ 本类型**不**自己写一份 `volume_db ⇒ 线性` 的换算。
    track_gain: f32,
    /// ⭐ **轨声相**（`(左, 右)`；默认 **`(1.0, 1.0)`＝居中**，任务单 `#255`）。
    ///
    /// 值由 [`crate::render_core`] 从 [`crate::audio_clip::track_pan_gains`] 注入 ——
    /// 与引擎乐器路径、MCP 的采样器轨（⭐ `#274` 起与本文同一条引擎 SFZ 支路）
    /// **同一条**等功率曲线（⛔ 本类型不自己算 `cos`/`sin`）。`(1.0, 1.0)` ⇒ 走原来的
    /// "单声道铺到所有声道"分支 ⇒ `pan = 0` 的导出字节逐位不变。
    pan: (f32, f32),
    /// 每个音符的渲染状态。
    notes: Vec<SfzNoteState>,
}

/// 一个音符的离线渲染状态。
struct SfzNoteState {
    /// 起始帧。
    start_frame: u64,
    /// 时值（帧；上限）。
    target_frames: u64,
    /// 音高。
    pitch: u8,
    /// 力度。
    velocity: u8,
    /// 整段渲染结果的左声道（单声道样本时与 `scratch_r` 逐位相同）。
    scratch_l: Vec<f32>,
    /// 整段渲染结果的右声道（立体声样本取源声道 1；单声道样本自动复制）。
    scratch_r: Vec<f32>,
    /// `scratch` 里有效样本数（`render_note_into` 的返回值）。
    rendered: usize,
}

impl SfzTrackSource {
    /// 用一份已装载的 SFZ 造一条轨道源。
    ///
    /// `notes` 为 `(起始帧, 时值帧, 音高, 力度)`；帧由调用方按 960 PPQ 换算好。
    #[must_use]
    pub fn new(
        instrument: std::sync::Arc<SfzInstrument>,
        notes: &[(u64, u64, u8, u8)],
        engine_hz: f32,
        channels: usize,
    ) -> Self {
        let sample_frames = usize::try_from(engine_hz.max(1.0) as u64)
            .unwrap_or(48_000)
            .max(1);
        Self {
            // ⭐ `set_ccN` 初值（`<control>` 段）：`--sfz` 旁路**没有 MIDI CC 流**，
            // 这些初值是这条路上唯一的 CC 来源。⛔ 不在这里播种 ⇒ 靠 `loccN`/`hiccN`
            // 选区域的库（Karoryfer Big Rusty Drums 原厂 SFZ）整份静音，
            // 而同一份文件走工程内 sampler 路径却正常 —— 同一个库换装法就哑了。
            // 解析一次、抄进 128 字节的定长表（渲染期零分配）。
            cc_seeds: cc_seeds_of(&instrument),
            instrument,
            sample: InMemorySample::sine(440.0, engine_hz, sample_frames),
            engine_hz,
            channels: channels.max(1),
            // ⭐ 默认**单位增益**（⛔ 不是 `0.0`：默认不是静音）—— 与引擎侧
            // `NoteSchedule::from_sorted` 的默认 `track_gain = 1.0` 同口径。
            track_gain: 1.0,
            // ⭐ 默认**居中**（`1.0, 1.0`）：没注入时导出字节与接线前逐位相同（`#255`）。
            pan: (1.0, 1.0),
            notes: notes
                .iter()
                .map(|(start, duration, pitch, velocity)| SfzNoteState {
                    start_frame: *start,
                    target_frames: (*duration).max(1),
                    pitch: *pitch,
                    velocity: *velocity,
                    scratch_l: Vec::new(),
                    scratch_r: Vec::new(),
                    rendered: 0,
                })
                .collect(),
            per_note: Vec::new(),
            // ⭐ `None` ⇒ 渲染退回"所有区域共用内存正弦"（判据对照路径的字节一位不变）。
            samples: None,
            describe: String::new(),
            // ⭐ T-FIX-2003195：`new()`（无表 = 全部走内存正弦）**没有**"读不到"这回事
            //    —— 它不是回退，是这条对照路径的设计 ⇒ 失败清单恒空。
            missing: Vec::new(),
            // ⭐ 轮替序号：同一音高按 `notes` 顺序计数（`0` 起）。
            occurrences: occurrences_of(notes),
        }
    }

    /// 与 [`Self::new`] 相同，但**按 SFZ 文件路径解析每条音符的区域样本**（`sample=` 真读文件）。
    ///
    /// ⚠ 读不到（不存在／截断／格式不受支持）⇒ **如实回退**到内存正弦，并把原因写进来源文案
    /// （⛔ 不假装读到了文件）。⚠ 红线 7：读文件与解析都发生在**构造期**（离线/控制侧）。
    ///
    /// # Errors
    ///
    /// [`build_region_samples`] 重放失败 ⇒ `Err(SfzLoadError::Parse)`；⛔ 不用空表继续构造。
    pub fn new_from_sfz_path(
        instrument: std::sync::Arc<SfzInstrument>,
        sfz_path: &Path,
        notes: &[(u64, u64, u8, u8)],
        engine_hz: f32,
        channels: usize,
    ) -> Result<Self, SfzLoadError> {
        let mut source = Self::new(instrument.clone(), notes, engine_hz, channels);
        // ⭐ **region 级样本表**（任务 `#310`）：一次装齐所有 `sample=` 指向的文件，
        //    键用 SFZ 里的原样字符串（与 `region.sample_path()` 逐字相同）。
        //    ⚠ 逐 region 读盘仍发生在**构造期**（红线 7：不进音频回调）。
        let built = build_region_samples(&instrument, sfz_path)?;
        source.samples = Some(built.samples);
        source.describe = built.describe;
        // ⭐ T-FIX-2003195：**不再 `drop` 失败清单**（修前那句 `drop(built.missing)` 连同
        //    "`render_core` 会统一打一次"的解释一起删掉 —— 那句只对**共享表**那条路成立：
        //    `render_core` 打的是它自己 `build_region_samples` 的那一份；本入口逐轨自建表，
        //    打的人根本不存在 ⇒ 缺样本在这里是**彻底静默**的）。
        //    现在清单进字段（[`Self::missing_samples`]），来源文案带
        //    `, fallback=sine(missing=N)` ⇒ 回执层面两条消费腿都明说"这是正弦不是采样"。
        source.missing = built.missing;
        // ⚠ `per_note` 只服务来源文案：从表里查，⛔ 不再逐音符重复读盘。
        // T-FIX-2192：`region_sample_for` 现在透出解析错误（`Err(reason)`）；这里不静默
        // 丢掉它 —— 把原因写进回退正弦的来源文案（响亮、逐字可查），与函数内"读不到"
        // 那条回退同口径。
        source.per_note = notes
            .iter()
            .map(|(_, _, pitch, velocity)| {
                match region_sample_for(&instrument, sfz_path, *pitch, *velocity) {
                    Ok(entry) => entry,
                    Err(reason) => Some((
                        InMemorySample::sine(440.0, 48_000.0, 48_000),
                        format!("in-memory-sine(440Hz, 回退: {reason})"),
                    )),
                }
            })
            .collect();
        Ok(source)
    }

    /// 本次导出用的样本来源文案（**文件样本优先**，取第一条；否则内存正弦）。
    ///
    /// ⭐ T-FIX-2003195：当表里**有读不到的条目**时，文案尾部追加
    /// `, fallback=sine(missing=N)`（`N` ＝ [`Self::missing_samples`] 的条数）。
    ///
    /// ## 为什么需要这个尾巴（两条消费腿的对称性）
    ///
    /// 只有**第一条**样本失败时，`describe` 才会自带 `回退:` 字样；**第一条成功、后面失败**
    /// 时（多区域音色的常态：钢琴读到了、某个力度层没读到），旧文案会逐字是
    /// `file(...)` ⇒ 用户看到"文件样本"，实际有一部分区域在播正弦。
    /// 摊平表那条腿对同一批路径是**静音 ＋ 计数**（引擎 `NO_SAMPLE`）——
    /// 两条腿的**声音**不同是 `R711` 的裁决，但"有没有如实说"不该不同。
    ///
    /// ⚠ 失败清单为空时**一个字都不追加** ⇒ 健康工程的 `source=` 逐字不变。
    #[must_use]
    pub fn sample_source(&self) -> String {
        let base = self
            .per_note
            .iter()
            .flatten()
            .map(|(_, describe)| describe.clone())
            .next()
            .or_else(|| (!self.describe.is_empty()).then(|| self.describe.clone()))
            .unwrap_or_else(|| SAMPLE_SOURCE.to_owned());
        // 第一条样本就失败 ⇒ `base` 自己已经是 `in-memory-sine(440Hz, 回退: …)`，
        // ⛔ 不再叠一条（重复报同一件事只会让回执更难读）。
        if self.missing.is_empty() || base.starts_with("in-memory-sine") {
            return base;
        }
        format!(
            "{base}, fallback=sine(missing={})",
            self.missing_samples().len()
        )
    }

    /// ⭐ T-FIX-2003195：本轨有几条样本是**回退的正弦**（＝ [`Self::missing_samples`] 条数）。
    ///
    /// 与**摊平表**那条腿的 `silent_region_count` 是同一批缺文件在两条腿上的两个读数：
    /// 这里 `N` 条在出声（正弦），那里 `N` 条在**静音**。两个数都该出现在回执里。
    #[must_use]
    pub const fn fallback_sine_count(&self) -> usize {
        self.missing.len()
    }

    /// ⭐ 写入**引擎层的轨增益门**（推子 × 静音/独奏；构造期一次）。
    ///
    /// ⚠ 值必须来自引擎的**同一个算子** [`yeban_engine::synth::track_gain_scale`]
    /// （见字段文档）—— ⛔ 本类型不接受"这里自己换算"的第二份实现。
    /// 与引擎侧 [`yeban_engine::synth::NoteSchedule::with_track_gain`] 同名同形。
    #[must_use]
    pub const fn with_track_gain(mut self, track_gain: f32) -> Self {
        self.track_gain = track_gain;
        self
    }

    /// ⭐ 本源的**轨增益门**（与力度无关：可闻门 × 推子）。
    ///
    /// 产品路径下它逐位等于引擎调度表上 [`yeban_engine::synth::NoteSchedule::track_gain`]
    /// 的那一份（同一次 [`yeban_engine::synth::track_gain_scale`] 的值）。
    #[must_use]
    pub const fn track_gain(&self) -> f32 {
        self.track_gain
    }

    /// ⭐ 写入**轨声相**（`(左, 右)`；构造期一次，任务单 `#255`）。
    ///
    /// 值必须来自 [`crate::audio_clip::track_pan_gains`]（MIDI 路径与音频片段路径的
    /// **同一个**函数）—— ⛔ 本类型不接受"这里自己写一条曲线"。缺省 `(1.0, 1.0)`
    /// ⇒ 原来的单声道铺放分支，导出字节逐位不变。
    #[must_use]
    pub const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
        self
    }

    /// ⭐ **注入跨轨共享的 region 级样本表**（任务 `#310`）。
    ///
    /// ## 为什么必须共享（一次真实的 OOM 换来的）
    ///
    /// 第一版让每条轨自己调 [`build_region_samples`] ⇒ 79 轨的工程把 212 个鼓采样
    /// **各解码 79 遍**（`InMemorySample::pcm` 是 `Arc<Vec<f32>>`，但**每次解码都是一个新
    /// Arc**）⇒ 进程被 OOM killer 干掉（`exit=137`）。
    /// 注入同一份 `Arc` 之后，`BTreeMap` 的克隆只加引用计数，PCM 全进程一份。
    ///
    /// ⚠ `describe` 是这张表的来源文案（第一条成功读到的样本）；`per_note` 为空时
    /// （本入口就是），[`Self::sample_source`] 会用它。
    #[must_use]
    pub fn with_shared_samples(
        mut self,
        samples: Arc<BTreeMap<String, InMemorySample>>,
        describe: String,
    ) -> Self {
        self.samples = Some(samples);
        self.describe = describe;
        self
    }

    /// ⭐ T-FIX-2003195：把**共享表**的失败清单也接进来（与 [`Self::with_shared_samples`] 配对用）。
    ///
    /// 共享表的 `missing` 属于**整张表**（全工程一份），⛔ 不是本轨独有 —— 但来源文案是
    /// **逐轨**印的（`render_core` 的 `labels`），所以每一条轨都要能说出"我的表里有 N 条
    /// 是正弦"。调用方传同一份清单的克隆即可（`BTreeMap` 的 `Arc` 已经共享，清单本身很小）。
    #[must_use]
    pub fn with_missing_samples(mut self, missing: Vec<(String, String)>) -> Self {
        self.missing = missing;
        self
    }

    /// ⭐ T-FIX-2003195：本轨样本表里**读不到**的条目（`sample=` 原文 ＋ 原因）。
    ///
    /// 空 = 表里的样本全部真读到了文件。非空 ⇒ 这些路径在渲染时是 **440 Hz 内存正弦**
    /// （控制侧回退），而**摊平表**那条腿对同一批路径是**静音**（引擎
    /// `NO_SAMPLE`）—— 两条腿的差别是 `R711` 的裁决，本读数让它在回执里可见。
    #[must_use]
    pub fn missing_samples(&self) -> &[(String, String)] {
        &self.missing
    }

    /// 保证第 `index` 个音符**整段**渲染完成（只做一次）。
    ///
    /// ## ⭐ note-off 与"尾巴"（任务 `#310`）
    ///
    /// 修前这里固定按**时值**分配 `scratch` 并调 [`SfzInstrument::render_note_into`] ——
    /// 那条路**没有 note-off**，于是三件事同时发生：
    ///
    /// * `ampeg_release` **一点不生效**（实时声部生效、导出不生效 ⇒ 试听与成品不同）；
    /// * `loop_mode=one_shot` 的采样（鼓／镲）被时值**硬切**；
    /// * 任何有自然衰减的采样（钢琴／吉他）都在时值处截断 ⇒ "断气"。
    ///
    /// 修法：走 [`SfzInstrument::render_note_into_from_samples`]，`held_frames = 时值`，
    /// 且缓冲**按需扩容**：只要这次写满了缓冲（说明释放段/采样还没完），就翻倍重来，
    /// 上限 [`MAX_TAIL_SECONDS`]。⚠ 扩容是"重渲染"，⛔ 不是拼接 —— 因为包络的时刻
    /// 依赖 `out` 的起点，分段渲染会在接缝处重置包络。
    fn ensure_rendered(&mut self, index: usize) {
        if self.notes[index].rendered > 0 {
            return;
        }
        let held = self.notes[index].target_frames;
        let pitch = self.notes[index].pitch;
        let velocity = self.notes[index].velocity;
        // ⭐ 轮替序号（同一音高第几次触发）；表缺失 ⇒ 0（等价于"总是第一个变体"）。
        let occurrence = self.occurrences.get(index).copied().unwrap_or(0);
        let ceiling =
            held.saturating_add((self.engine_hz.max(0.0) as u64).saturating_mul(MAX_TAIL_SECONDS));
        // ⭐ 起点：时值 + 5 ms（刚好越过 note-off 一帧，好让"是否还在响"可判）。
        let mut cap = held.saturating_add(2_048_u64.min(ceiling.saturating_sub(held)));
        let (mut scratch_l, mut scratch_r, written) = loop {
            let size = usize::try_from(cap).unwrap_or(usize::MAX).max(1);
            let mut buf_l = vec![0.0_f32; size];
            let mut buf_r = vec![0.0_f32; size];
            // ⭐ 有共享表 ⇒ region 级 ＋ note-off ＋ 轮替；无表 ⇒ 旧入口（判据对照腿，
            //    逐位等于接线前：内存正弦、无 note-off、无轮替）。
            // ⭐ CC 探针（`set_ccN` 初值）：先拷到栈上 128 B —— 探针闭包要借用它，
            //    而 `self` 在下面那行同时被不可变借用（`self.instrument` / `self.samples`）。
            //    拷贝成局部量把两者解耦，且仍零分配（定长数组）。
            let seeds = self.cc_seeds.as_deref().copied();
            let got = match (self.samples.as_deref(), seeds.as_ref()) {
                // ⭐ 有 `set_ccN` ⇒ 带探针（`loccN`/`hiccN` 门才可能通过）。
                (Some(table), Some(seeds)) => {
                    let probe = |cc: u8| seeds.get(usize::from(cc)).copied().unwrap_or(0);
                    self.instrument
                        .render_note_into_from_samples_stereo_with_cc(
                            table,
                            pitch,
                            velocity,
                            Some(held),
                            Some(occurrence),
                            &mut buf_l,
                            &mut buf_r,
                            self.engine_hz,
                            Some(&probe),
                        )
                }
                (Some(table), None) => self
                    .instrument
                    .render_note_into_from_samples_stereo_with_cc(
                        table,
                        pitch,
                        velocity,
                        Some(held),
                        Some(occurrence),
                        &mut buf_l,
                        &mut buf_r,
                        self.engine_hz,
                        None,
                    ),
                (None, _) => {
                    let sample = self
                        .per_note
                        .get(index)
                        .and_then(|entry| entry.as_ref())
                        .map_or(&self.sample, |(in_memory, _)| in_memory);
                    // ⭐ 无共享表时只有单声道旧入口：左右各调一次同一条路，右遍与左遍
                    //    逐位相同（与接线前单缓冲的行为一致；立体声文件样本走共享表腿）。
                    let left = self.instrument.render_note_into(
                        sample,
                        pitch,
                        velocity,
                        &mut buf_l,
                        self.engine_hz,
                    );
                    let right = self.instrument.render_note_into(
                        sample,
                        pitch,
                        velocity,
                        &mut buf_r,
                        self.engine_hz,
                    );
                    left.map(|written| written.max(right.unwrap_or(0)))
                }
            }
            .unwrap_or(0);
            // 写满了 ⇒ 声音还没完 ⇒ 翻倍再试（到顶就认了）。
            if got == size && cap < ceiling {
                cap = cap.saturating_mul(2).min(ceiling);
                continue;
            }
            break (buf_l, buf_r, got);
        };
        // ⭐⭐ **释放族**（`trigger=release` / `release_key`；本片）：note-on 那一段写完之后，
        // 从 **松键那一帧**（`held`）起再叠一段释放采样。引擎侧 `note_off_with_sources`
        // 做的是**同一件事**（`release_note` ＋ `trigger_release`）⇒ 导出与试听同口径。
        //    ⚠ 缓冲按需扩容时**重渲染**释放段（与上面同一条"重渲染不拼接"纪律：释放段的
        //    帧偏移是相对 `held` 的常量 ⇒ 重渲染逐位相同）。
        let mut written = written;
        if let Some(table) = self.samples.as_deref() {
            // ⭐ 释放族同样要探针：`trigger=release` 的区域也可能挂 `loccN`/`hiccN` 门
            //    （没有探针时整族被严格策略挡掉，用户只听到「松键后没尾音」）。
            let seeds = self.cc_seeds.as_deref().copied();
            loop {
                let got = match seeds.as_ref() {
                    Some(seeds) => {
                        let probe = |cc: u8| seeds.get(usize::from(cc)).copied().unwrap_or(0);
                        self.instrument
                            .render_release_into_from_samples_stereo_with_cc(
                                table,
                                pitch,
                                velocity,
                                held,
                                Some(occurrence),
                                &mut scratch_l,
                                &mut scratch_r,
                                self.engine_hz,
                                Some(&probe),
                            )
                    }
                    None => self
                        .instrument
                        .render_release_into_from_samples_stereo_with_cc(
                            table,
                            pitch,
                            velocity,
                            held,
                            Some(occurrence),
                            &mut scratch_l,
                            &mut scratch_r,
                            self.engine_hz,
                            None,
                        ),
                }
                .unwrap_or(0);
                let end = usize::try_from(held)
                    .unwrap_or(usize::MAX)
                    .saturating_add(got);
                // 写满了 ⇒ 释放尾巴还没完 ⇒ 翻倍再试（上限同 `MAX_TAIL_SECONDS`）。
                if end >= scratch_l.len() && (scratch_l.len() as u64) < ceiling {
                    let next = (scratch_l.len().saturating_mul(2))
                        .min(usize::try_from(ceiling).unwrap_or(usize::MAX));
                    let want = next.max(scratch_l.len() + 1);
                    scratch_l.resize(want, 0.0);
                    scratch_r.resize(want, 0.0);
                    continue;
                }
                written = written.max(end.min(scratch_l.len()));
                break;
            }
        }
        // ⭐ **引擎层的轨增益门**乘在**乐器层输出之外**（归属裁决 `R711`：两者相乘、
        //    ⛔ 不重复）。乐器层（`render_note_into`）已经含它自己的 `volume_gain` /
        //    `velocity_gain` / 交叉淡化等 —— 这里**只**乘轨增益这一半。
        //    `1.0` 是 IEEE 恒等 ⇒ 跳过乘法，让"调用方没给轨参数"的读数逐位不变。
        let track_gain = self.track_gain;
        if track_gain != 1.0 {
            let limit = written.min(scratch_l.len());
            for sample in &mut scratch_l[..limit] {
                *sample *= track_gain;
            }
            for sample in &mut scratch_r[..limit] {
                *sample *= track_gain;
            }
        }
        // ⚠ `written` 在解构里没有 `mut`：这里重绑定成可变值（后面还要用最大值语义）。
        let written = written.max(1).min(scratch_l.len());
        let state = &mut self.notes[index];
        state.scratch_l = scratch_l;
        state.scratch_r = scratch_r;
        state.rendered = written;
    }
}

impl yeban_render::render::AudioSource for SfzTrackSource {
    /// ⭐ 定位语义（第五份报告 B-1 的冷启动定位 + 跨起点追补，与引擎源同口径）。
    ///
    /// **跨过定位点的音符**（`start_frame < frame < start_frame + target_frames`）
    /// **保留**：本源的每个音符都是整段预渲染进自己的 scratch 的
    /// （[`Self::ensure_rendered`]），`render_block` 按绝对帧偏移取窗
    /// ⇒ 保留即追补 —— 区间产物与全程渲染在定位点之后的切片逐样本一致
    /// （判据 `seek_to_chases_cross_start_notes_and_matches_the_full_slice`）。
    /// 这与引擎源 `EngineTrackSource::seek_to` 的预滚追补是**同一条口径**：
    /// 引擎靠预滚重建声部状态，本源的状态全在 scratch 里、按构造即对齐，
    /// 不需要预滚。（订正史：本函数旧版把跨点音符整体丢弃，注释自称"与
    /// 引擎侧调度表过滤同一条口径"；引擎源已于 2026-11-18 改为预滚追补，
    /// 两者自此不同口径，本次对齐。）
    ///
    /// **定位点之前已结束的音符**（note-off 在定位点之前，含恰好落在
    /// 定位点上）删除：三张平行表（`notes` / `per_note` / `occurrences`）
    /// 按同一谓词同步删 ⇒ 保留音符的轮替序号仍是它在**全程**里的第几次
    /// 触发，round-robin 选样与全程渲染一致。残余（与引擎源如实登记的
    /// 同一条）：已结束音符的**释放尾不重建** —— note-off 已过定位点的
    /// 音符即使释放尾跨过定位点也不追补。
    ///
    /// 保留音符的预渲染缓存一并清掉（冷启动：状态复位）。插件／采样器
    /// 内部状态（混响尾等）无复位通路是既知冷启动边界，不在本函数
    /// 范围：本源的状态只有逐音符 scratch，清掉即复位，不存在静默带入
    /// 的尾音。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        for index in (0..self.notes.len()).rev() {
            let note = &self.notes[index];
            let ended = note.start_frame < frame
                && note.start_frame.saturating_add(note.target_frames) <= frame;
            if ended {
                self.notes.remove(index);
                if index < self.per_note.len() {
                    self.per_note.remove(index);
                }
                if index < self.occurrences.len() {
                    self.occurrences.remove(index);
                }
            }
        }
        for note in &mut self.notes {
            note.scratch_l = Vec::new();
            note.scratch_r = Vec::new();
            note.rendered = 0;
        }
        Ok(())
    }

    fn render_block(
        &mut self,
        context: yeban_render::render::BlockContext,
        out: &mut [f32],
    ) -> Result<(), yeban_render::render::RenderError> {
        out.fill(0.0);
        let channels = self.channels;
        let frames = context.frames.min(out.len() / channels);
        let block_start = context.first_frame;
        let block_end = block_start + frames as u64;
        let (gain_l, gain_r) = self.pan;
        for index in 0..self.notes.len() {
            let note_start = self.notes[index].start_frame;
            if block_end <= note_start {
                continue;
            }
            let window_start = block_start.saturating_sub(note_start);
            // ⭐⭐ **窗口上限不再钉在时值上**（任务 `#310`）：修前是
            //    `.min(target_frames)` ⇒ `ampeg_release` 的尾巴与 `loop_mode=one_shot`
            //    采样的自然尾音都被这条线切断（与实时声部行为不同）。
            //    现在只按"本块还剩多少帧"取上限，真正的停点由下面 `limit`（＝
            //    `rendered`）决定 —— 那个数要等 [`Self::ensure_rendered`] 跑完才知道，
            //    ⛔ 不能在这里当窗口上限用（否则第一次调用时它是 0 ⇒ 一个音符都不渲染）。
            let window_end = (block_end - note_start).min(u64::from(u32::MAX));
            if window_end <= window_start {
                continue;
            }
            self.ensure_rendered(index);
            let state = &self.notes[index];
            let limit = state
                .rendered
                .min(state.scratch_l.len())
                .min(state.scratch_r.len());
            let lo = usize::try_from(window_start).unwrap_or(usize::MAX);
            let hi = usize::try_from(window_end).unwrap_or(usize::MAX).min(limit);
            for offset in lo..hi {
                let frame_in_block = if note_start >= block_start {
                    usize::try_from(note_start - block_start).unwrap_or(usize::MAX) + offset
                } else {
                    offset - lo
                };
                if frame_in_block >= frames {
                    break;
                }
                let value_l = state.scratch_l[offset];
                let value_r = state.scratch_r[offset];
                let base = frame_in_block * channels;
                if gain_l == 1.0 && gain_r == 1.0 {
                    // ⭐ 居中（绝大多数工程）：左右各取自己的源声道；单声道样本两遍
                    //    逐位相同 ⇒ 与"原来的单声道铺到所有声道"逐位不变。
                    out[base] += value_l;
                    if channels > 1 {
                        out[base + 1] += value_r;
                    }
                    for channel in 2..channels {
                        out[base + channel] += value_l;
                    }
                } else {
                    // ⭐ `#255`：等功率声相。第 0 声道左、第 1 声道右，其余保持 0
                    //    （与 MIDI 振荡器路径 / 引擎乐器源逐声道口径相同）。
                    out[base] += value_l * gain_l;
                    if channels > 1 {
                        out[base + 1] += value_r * gain_r;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sfz-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 判据 a：最小 SFZ（两条区域）⇒ 区域数与文件内容一致。
    #[test]
    fn the_region_count_matches_the_file() {
        let dir = temp_dir("count");
        let path = dir.join("two.sfz");
        std::fs::write(
            &path,
            "<region> sample=a.wav key=60\n<region> sample=b.wav key=64\n",
        )
        .expect("写夹具");
        let report = load_sfz(&path, None, 48_000.0).expect("装载");
        assert_eq!(report.regions, 2, "两条 <region> ⇒ 2");
        assert!(report.probe.is_none(), "没要求探测 ⇒ 无探测读数");
        assert!(
            report.summary().contains(SAMPLE_SOURCE),
            "报告必须如实说明样本来源（⛔ 不是 wav 文件名）"
        );
        assert!(!report.wired_to_export, "今天必须如实说未接到导出");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// T-FIX-2003193：缺采样的报告行必须带 `sample=原样:region 段头行`。
    ///
    /// 夹具第 1 行是注释、两条 region 都在第 2 行引用同一个缺失路径：
    /// 报告只报**首次出现**的最小行号，条数仍按路径去重（1 条）。
    /// 红对照：修前 `missing` 里只有裸路径 `missing.wav`，无 `:2` ⇒ 本判据红。
    #[test]
    fn a_missing_sample_row_carries_the_region_header_line() {
        let dir = temp_dir("missing-line");
        let sfz = dir.join("missing-line.sfz");
        std::fs::write(
            &sfz,
            "// comment\n<region> sample=missing.wav key=60\n<region> sample=missing.wav key=64\n",
        )
        .expect("写夹具 SFZ");
        let (_plan, report) = decode_sfz_plan(&sfz, 48_000.0).expect("装载");
        println!("[missing-line] {}", report.summary());
        assert_eq!(
            report.missing_sample_paths,
            vec!["missing.wav:2".to_owned()],
            "缺采样行必须是 path:line，且同一路径只报最小行: {report:?}"
        );
        assert_eq!(
            report.unreadable_not_found_count(),
            1,
            "条数口径按路径，不因两条 region 翻倍"
        );
        assert_eq!(report.silent_region_count, 2, "两条 region 都缺样本 ⇒ 2");
        assert!(
            report.summary().contains("missing.wav:2"),
            "摘要行必须直接给出 path:line: {}",
            report.summary()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 b：**触发某音符 ⇒ 非静音**（帧数 > 0 且能量 > 0），且与**不触发**（不匹配的键）可区分。
    #[test]
    fn a_matching_key_is_audible_and_an_unmatched_key_is_silent() {
        let dir = temp_dir("probe");
        let path = dir.join("one.sfz");
        std::fs::write(&path, "<region> sample=a.wav key=60\n").expect("写夹具");
        let instrument = {
            let text = std::fs::read_to_string(&path).expect("读");
            SfzInstrument::load(text, &ParseLimits::default()).expect("装载")
        };
        let hit = probe_note_energy(&instrument, 60, 48_000.0).expect("探测");
        let miss = probe_note_energy(&instrument, 127, 48_000.0).expect("探测");
        println!(
            "[sfz-probe] key=60: {} 帧，能量 {:.6}；key=127: {} 帧，能量 {:.6}",
            hit.frames, hit.energy, miss.frames, miss.energy
        );
        assert!(hit.is_audible(), "匹配键必须非静音: {hit:?}");
        assert!(
            !miss.is_audible(),
            "不匹配键必须静音（合法的不发声）: {miss:?}"
        );
        assert_eq!(miss.frames, 0, "没有匹配区域 ⇒ 写入 0 帧");
        assert_eq!(miss.energy, 0.0, "没有匹配区域 ⇒ 能量 0");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// T-FIX-1143：set_cc 播种的区域在探针通路必须可发声。
    ///
    /// 夹具：`<control> set_cc70=100` + 区域 `key=60 locc70=1`。
    /// 播种前探针按未播种 CC（70 号槽 = 0）判定 locc 门控 ⇒ 区域不匹配 ⇒
    /// 能量 0；播种后 CC70=100 ⇒ locc70=1 通过 ⇒ 正弦样本可发声。
    /// 红对照：本判据在修复前失败（能量 0）、修复后通过。
    #[test]
    fn set_cc_seeded_region_is_audible_in_probe() {
        let dir = temp_dir("set-cc-probe");
        let path = dir.join("a.sfz");
        std::fs::write(
            &path,
            "<control> set_cc70=100\n<region> sample=a.wav key=60 locc70=1\n",
        )
        .expect("写夹具");
        let instrument = {
            let text = std::fs::read_to_string(&path).expect("读");
            SfzInstrument::load(text, &ParseLimits::default()).expect("装载")
        };
        // set_cc 解析到了种子表，才谈得上播种。
        let seeds = cc_seeds_of(&instrument).expect("set_cc70=100 必须产出种子表");
        assert_eq!(seeds[70], 100, "70 号槽必须播种为 100");
        let probe = probe_note_energy(&instrument, 60, 48_000.0).expect("探测");
        println!(
            "[sfz-probe] set_cc70=100 + locc70=1: {} 帧，能量 {:.6}",
            probe.frames, probe.energy
        );
        assert!(
            probe.is_audible(),
            "set_cc 播种的区域在探针通路必须可发声: {probe:?}"
        );
        assert!(probe.energy > 0.0, "能量必须大于 0: {probe:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 c：文件不存在 ⇒ `Read` 错误（⛔ 不 panic），且**不写出任何文件**。
    ///
    /// ⚠ **为何不直接比较目录计数**（2026-10-16 修，见台账 R709／R710）：本判据原以
    /// `read_dir(..).count()` 前后相等为准，而在 Windows runner 上**偶发变红**（同一提交
    /// 时红时绿、本机 macOS 复现不出）。目录计数是**间接量**：它会被与该判据无关的
    /// 文件系统活动扰动（另一个并行测试、杀软/索引器、临时目录的惰性回收）。
    /// 把断言改成**直接量**——"目标路径不存在" ＋ "目录里没有 `.sfz`"——才是它真正要证的
    /// 事（"⛔ 不写出东西"），且不再受无关活动影响。
    #[test]
    fn a_missing_file_is_an_error_and_writes_nothing() {
        let dir = temp_dir("missing");
        let missing = dir.join("nope.sfz");
        let error = load_sfz(&missing, Some(60), 48_000.0).expect_err("文件不存在必须失败");
        assert!(matches!(error, SfzLoadError::Read(_)), "实际: {error:?}");
        // ⭐ 直接量之一：目标文件⛔ 必须不存在（"writes nothing" 的字面意思）。
        assert!(!missing.exists(), "load_sfz 失败时⛔ 不得写出目标文件");
        // ⭐ 直接量之二：目录里⛔ 不得出现任何 `.sfz`（间接量的窄化版，仍不依赖裸计数）。
        let sfz_files: Vec<String> = std::fs::read_dir(&dir)
            .expect("列目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".sfz"))
            .collect();
        assert!(
            sfz_files.is_empty(),
            "load_sfz 失败时⛔ 不得写出 .sfz：{sfz_files:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    // -----------------------------------------------------------------------
    // ⭐ 任务单 `#205`：SFZ 样本路径里的 Windows 反斜杠
    // -----------------------------------------------------------------------

    /// 判据 1（读数表）：`\` 是**分隔符**；相对路径在**根内**解析成真路径。
    ///
    /// ⭐ T-FIX-126 之后的语义：`resolve_sample_path` 不再只做词法 join —— 它交
    /// [`yeban_sfz::instrument::resolve_sample_under_roots`]，已存在的样本返回
    /// **canonical 真路径**（所以断言一律贴 `canonicalize` 后的目录）。
    #[test]
    fn a_backslash_in_a_sample_path_is_a_separator() {
        let dir = std::fs::canonicalize(temp_dir("bslash-lex")).expect("canonicalize dir");
        let base = dir.join("inst.sfz");
        let relatives = [
            ("arco\\arco_c4_mf_down.wav", "arco/arco_c4_mf_down.wav"),
            (
                "samples\\linguine\\db2_vl1_rr1.wav",
                "samples/linguine/db2_vl1_rr1.wav",
            ),
            (
                "Woodwinds\\Bassoon\\stac\\PSBassoon_A1.wav",
                "Woodwinds/Bassoon/stac/PSBassoon_A1.wav",
            ),
            // `\\`：SFZ 没有转义语法 ⇒ 两个分隔符 ⇒ OS 折叠成同一个。
            ("a\\\\b.wav", "a/b.wav"),
            ("arco/c4.wav", "arco/c4.wav"),
        ];
        for (_, expected_rel) in relatives {
            let parent = Path::new(expected_rel).parent().expect("parent");
            std::fs::create_dir_all(dir.join(parent)).expect("建样本目录");
            std::fs::write(dir.join(expected_rel), b"RIFF").expect("写样本");
        }
        for (raw, expected_rel) in relatives {
            assert_eq!(
                resolve_sample_path(&base, Path::new(raw)).expect("根内相对路径必须可解析"),
                dir.join(expected_rel),
                "`{raw}` 必须解析成根内真路径 `{expected_rel}`",
            );
        }
    }

    /// 判据 1（逃逸/外来绝对路径）：⛔ 一律 `Err`，且理由**可判别**。
    #[test]
    fn escaping_and_foreign_absolute_sample_paths_are_rejected() {
        let dir = std::fs::canonicalize(temp_dir("bslash-escape")).expect("canonicalize dir");
        let base = dir.join("inst.sfz");
        let cases = [
            ("../../../etc/passwd", "dotdot"),
            ("samples/../../out.wav", "dotdot-mid"),
            ("C:\\dir\\kick.wav", "drive-absolute"),
            ("C:kick.wav", "drive-relative"),
            ("c:foo.wav", "drive-relative-lower"),
        ];
        for (raw, tag) in cases {
            let error = resolve_sample_path(&base, Path::new(raw))
                .expect_err(&format!("`{raw}`（{tag}）必须被拒绝"));
            assert!(
                matches!(
                    error,
                    SfzError::SampleEscape { .. } | SfzError::SampleAbsolutePath { .. }
                ),
                "`{raw}`（{tag}）应落逃逸类错误，实际 {error:?}"
            );
        }
        // 根外绝对路径必须先有真实文件，才能穿过 canonicalize 到达前缀检查；
        // 用根目录同级的临时目录，避免依赖 Unix `/x/y` 或 Windows `C:\\x\\y` 可写。
        let outside_dir = temp_dir("bslash-escape-outside");
        let outside = outside_dir.join("kick.wav");
        std::fs::write(&outside, b"RIFF").expect("写根外绝对路径夹具");
        // 先 canonicalize，拿到与根同一形态的真路径；否则 Windows 的 `C:...`
        // 会在词法层被判成 SampleAbsolutePath，走不到“根外”前缀检查。
        let outside = std::fs::canonicalize(&outside).expect("canonicalize 根外夹具");
        let error = resolve_sample_path(&base, &outside).expect_err("根外绝对路径必须拒绝");
        assert!(
            matches!(error, SfzError::SampleEscape { .. }),
            "根外绝对路径必须是 SampleEscape（⛔ 不是 SampleInvalidPath）: {error:?}"
        );
        std::fs::remove_dir_all(&outside_dir).ok();
        // 根内 POSIX 绝对路径**仍然允许**（`#205` 语义：先解析再判包含）。
        let inside = dir.join("kick.wav");
        std::fs::write(&inside, b"RIFF").expect("写样本");
        assert_eq!(
            resolve_sample_path(&base, &inside).expect("根内绝对路径必须可解析"),
            inside,
        );
    }

    /// 判据 2（端到端）：反斜杠样本**真的被解码成文件**，⛔ 不是回退。
    ///
    /// 这是本单的承重判据：`decode_sfz_plan` 的 `decoded_samples` ＋ 导出源的
    /// `source=`（逐字 `file(`、不含 `回退`）。⚠ 能量 > 0 **不是**解码证据。
    #[test]
    fn a_backslash_sample_path_is_decoded_from_the_file_not_fallen_back() {
        let dir = temp_dir("bslash-decode");
        let arco = dir.join("arco");
        std::fs::create_dir_all(&arco).expect("建样本目录");
        let wav = arco.join("c4.wav");
        let format = yeban_render::rf64::PcmFormat::integer(1, 48_000, 16);
        let buffer = yeban_render::dither::PcmBuffer::Int16(vec![1_000_i16; 48]);
        yeban_render::wav::write_plain_wav(&wav, &format, &buffer).expect("写夹具 WAV");

        let sfz = dir.join("inst.sfz");
        // 两条区域：一条反斜杠、一条正斜杠 —— 后者是**不退化**的对照。
        std::fs::write(
            &sfz,
            "<region> sample=arco\\c4.wav key=60\n<region> sample=arco/c4.wav key=64\n",
        )
        .expect("写夹具 SFZ");

        let (_plan, report) = decode_sfz_plan(&sfz, 48_000.0).expect("装载");
        println!("[bslash-decode] {}", report.summary());
        assert_eq!(
            report.decoded_samples, 2,
            "两条 sample= 都必须解码成功（反斜杠＋正斜杠各一）: {report:?}"
        );
        assert!(
            report.missing_sample_paths.is_empty(),
            "⛔ 不得有缺样本: {:?}",
            report.missing_sample_paths
        );
        assert!(
            report.unreadable_samples.is_empty(),
            "⛔ 不得有读不动的样本: {:?}",
            report.unreadable_samples
        );
        // ⭐ 原样字符串**不改**：事实记录仍逐字是 SFZ 写的东西。
        assert_eq!(
            report.referenced_sample_paths,
            vec!["arco/c4.wav".to_owned(), "arco\\c4.wav".to_owned()],
            "报告里的 sample= 必须原样（排序后）"
        );

        // 导出腿（`region_sample_for`）同一处解析：来源必须逐字是 `file(…)`。
        let (_load, instrument) = load_sfz_with_instrument(&sfz, None, 48_000.0).expect("装载");
        let source = SfzTrackSource::new_from_sfz_path(
            std::sync::Arc::new(instrument),
            &sfz,
            &[(0, 960, 60, 100)],
            48_000.0,
            2,
        )
        .expect("构造导出声源必须成功");
        let described = source.sample_source();
        println!("[bslash-decode] 导出 source={described}");
        assert!(
            described.starts_with("file("),
            "反斜杠样本必须真读文件（source=file(…)）: {described}"
        );
        assert!(
            !described.contains("回退"),
            "⛔ 不得回退到内存正弦: {described}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ 存入归一化往返（Wang 2026-11-01 定）：库根下绝对路径 ⇒ 模型纯函数
    /// 存成 `assets/samples/…` 相对形式 ⇒ 本模块规则 2（显式库根）必须解析回
    /// 原文件（⛔ 不是字符串自比：走真的 `resolve_sampler_path`）。
    #[test]
    fn stored_relative_form_resolves_back_through_rule_two() {
        let dir = temp_dir("relative-store");
        let library = dir.join("library");
        let sfz_dir = library.join("vsco2ce");
        std::fs::create_dir_all(&sfz_dir).expect("建库内目录");
        let original = sfz_dir.join("Harp_slim.sfz");
        std::fs::write(&original, "<region> sample=tone.wav\n").expect("写夹具 SFZ");
        let stored = yeban_model::sampler_path::normalize_sampler_path_for_storage(
            &library,
            original.to_str().expect("夹具路径 UTF-8"),
        );
        assert_eq!(
            stored, "assets/samples/vsco2ce/Harp_slim.sfz",
            "存入形式必须是相对形式: {stored}"
        );
        let resolved = resolve_sampler_path(&stored, SfzRoots::none().with_library_root(&library))
            .expect("规则 2 必须解析回原文件");
        assert_eq!(
            resolved, original,
            "相对形式必须解析回同一文件（按路径比较）"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ 判据（第五份报告 B-1 ＋ 跨起点追补对齐）：SFZ 源的定位语义
    /// 与引擎源 `EngineTrackSource::seek_to` 同口径。
    ///
    /// 量什么：四个音符 A(帧 0、时值 12_000，定位点前已结束)、B(帧
    /// 72_000、时值 96_000，跨过定位点 96_000)、C(帧 120_000)、D(帧
    /// 132_000，与 A 同音高 ⇒ 全程里是第 2 次触发)。`seek_to(96_000)`
    /// 后的区间渲染与**带 B 的**全程渲染的同段切片**逐样本相同**
    /// （单位：线性幅度）；A 被删、B/C/D 保留且 D 的轮替序号仍是 1；
    /// 只剩 B 时定位后仍发声、与不定位的同段切片逐样本相同。
    /// （旧口径在此断言"与没有 B 的全程切片相同"且"B 独占时全零"，
    /// 已随追补对齐改写。）
    #[test]
    fn seek_to_chases_cross_start_notes_and_matches_the_full_slice() {
        use yeban_render::render::AudioSource as _;

        let text = "<region> sample=a.wav key=60\n\
                    <region> sample=a.wav key=64\n\
                    <region> sample=a.wav key=67\n";
        let instrument = std::sync::Arc::new(
            SfzInstrument::load(text.to_owned(), &ParseLimits::default())
                .expect("夹具 SFZ 必须能装载"),
        );
        let notes_all: [(u64, u64, u8, u8); 4] = [
            (0, 12_000, 60, 100),
            (72_000, 96_000, 64, 100),
            (120_000, 12_000, 67, 100),
            (132_000, 6_000, 60, 90),
        ];
        let notes_no_cross: [(u64, u64, u8, u8); 3] = [notes_all[0], notes_all[2], notes_all[3]];
        fn render(source: &mut SfzTrackSource, start: u64, frames: u64) -> Vec<f32> {
            let mut out = vec![0.0_f32; frames as usize * 2];
            let mut done = 0u64;
            let mut index = 0u64;
            while done < frames {
                let n = 8192u64.min(frames - done);
                let context = yeban_render::render::BlockContext {
                    block_index: index,
                    first_frame: start + done,
                    frames: n as usize,
                    channels: 2,
                    sample_rate: 48_000,
                    seed: 0,
                };
                let from = done as usize * 2;
                let to = (done + n) as usize * 2;
                source
                    .render_block(context, &mut out[from..to])
                    .expect("SFZ 渲染必须成功");
                done += n;
                index += 1;
            }
            out
        }
        let mut full = SfzTrackSource::new(instrument.clone(), &notes_all, 48_000.0, 2);
        let expected_full = render(&mut full, 0, 144_000);
        let expected = &expected_full[96_000 * 2..];
        let mut ranged = SfzTrackSource::new(instrument.clone(), &notes_all, 48_000.0, 2);
        ranged.seek_to(96_000).expect("SFZ 源定位必须成功");
        assert_eq!(
            ranged.notes.len(),
            3,
            "定位后只删已结束的 A，跨点的 B 与 C、D 保留"
        );
        assert_eq!(
            ranged.occurrences,
            vec![0, 0, 1],
            "保留音符的轮替序号必须是全程序号（D 仍是音高 60 的第 2 次触发）"
        );
        let actual = render(&mut ranged, 96_000, 48_000);
        assert_eq!(
            actual, expected,
            "区间渲染必须与带跨起点音符的全程切片逐样本相同（追补）"
        );
        assert!(
            actual.iter().any(|sample| sample.abs() > 0.01),
            "区间内音符必须真发声（牙齿）"
        );
        // 牙齿 1：去掉 B 的全程切片与区间渲染必须不同（B 的追补贡献在区间里）。
        let mut full_no_cross =
            SfzTrackSource::new(instrument.clone(), &notes_no_cross, 48_000.0, 2);
        let no_cross_full = render(&mut full_no_cross, 0, 144_000);
        assert!(
            no_cross_full[96_000 * 2..]
                .iter()
                .zip(actual.iter())
                .any(|(a, b)| a != b),
            "跨起点音符的追补贡献必须在区间渲染里存在（否则判据无牙）"
        );
        // 跨起点音符独占时：定位后照常发声，与不定位的同段切片逐样本相同。
        let mut only_cross = SfzTrackSource::new(instrument.clone(), &[notes_all[1]], 48_000.0, 2);
        only_cross.seek_to(96_000).expect("定位必须成功");
        let chased = render(&mut only_cross, 96_000, 48_000);
        assert_eq!(chased.len(), 48_000 * 2, "区间输出长度 = 请求帧数 × 声道");
        let mut unseeked = SfzTrackSource::new(instrument, &[notes_all[1]], 48_000.0, 2);
        let unseeked_full = render(&mut unseeked, 0, 144_000);
        assert_eq!(
            chased,
            unseeked_full[96_000 * 2..],
            "跨起点音符独占时定位后必须与不定位的同段切片逐样本相同"
        );
        assert!(
            chased.iter().any(|sample| sample.abs() > 0.01),
            "跨起点音符定位后必须发声（牙齿：旧口径在此断言全零）"
        );
    }

    /// ⭐ **旁路 CC 播种：`<control> set_ccN` 的初值必须被抄进定长表**。
    ///
    /// 这条锁的是 `--sfz` 覆盖路径的上游一半：抄不到表 ⇒ 渲染期没有探针 ⇒
    /// 带 `loccN` 门的库整份静音（实测 `karoryfer.big-rusty-drums` 原厂
    /// `Programs/01-full.sfz`：`--sfz` 下 `peak 0.0000`，`--track-sampler` 下
    /// `peak 1.0000` —— 同一个库换装法就哑了）。
    #[test]
    fn the_control_section_seeds_are_read_for_the_bypass_source() {
        let dir = temp_dir("cc-seeds");
        let seeded = dir.join("seeded.sfz");
        std::fs::write(
            &seeded,
            "<control> set_cc1=100 set_cc70=100\n<region> sample=a.wav key=60\n",
        )
        .expect("写夹具");
        let text = std::fs::read_to_string(&seeded).expect("读夹具");
        let instrument = SfzInstrument::load(text, &Default::default()).expect("夹具必须解析成功");
        let table = cc_seeds_of(&instrument).expect("有 `set_ccN` ⇒ 必须给出表");
        assert_eq!(table[1], 100, "⭐ `set_cc1=100` ⇒ 表[1]");
        assert_eq!(
            table[70], 100,
            "⭐ `set_cc70=100` ⇒ 表[70]（鼓库每段 `<master>` 挂的 `locc70=1` 就靠它）"
        );
        assert_eq!(table[2], 0, "⭐ 没声明的控制器 ⇒ 0");

        // 反向腿：没有 `<control>` ⇒ `None`（渲染走旧入口、逐位不变）。
        let plain = dir.join("plain.sfz");
        std::fs::write(&plain, "<region> sample=a.wav key=60\n").expect("写夹具");
        let plain_text = std::fs::read_to_string(&plain).expect("读夹具");
        let plain_instrument =
            SfzInstrument::load(plain_text, &Default::default()).expect("夹具必须解析成功");
        assert!(
            cc_seeds_of(&plain_instrument).is_none(),
            "⛔ 没有 `set_ccN` ⇒ `None`（走旧入口、与接线前逐位相同）"
        );

        // ⭐ 端到端：`SfzTrackSource` 构造期就把表抄好（渲染期零解析）。
        let source = SfzTrackSource::new(std::sync::Arc::new(instrument), &[], 48_000.0, 2);
        assert!(
            source.cc_seeds.is_some(),
            "⭐ 带 `set_ccN` 的音源必须在构造期拿到种子表"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-485：未知 opcode 必须进装载报告（名字 + 行号 + 计数）。
    #[test]
    fn unknown_opcodes_reach_the_load_report() {
        let dir = temp_dir("warn-unknown");
        let path = dir.join("unknown.sfz");
        std::fs::write(
            &path,
            "<region> sample=a.wav key=60 zz_unknown_one=1 zz_unknown_two=2\n",
        )
        .expect("写夹具");
        let report = load_sfz(&path, None, 48_000.0).expect("装载");
        assert_eq!(
            report.warnings.unknown_opcode_count, 2,
            "两个未知 opcode 必须都记进计数，实得 {:?}",
            report.warnings
        );
        assert_eq!(report.warnings.unknown_opcodes.len(), 2, "预览条数");
        let names: Vec<&str> = report
            .warnings
            .unknown_opcodes
            .iter()
            .map(|note| note.name.as_str())
            .collect();
        assert!(names.contains(&"zz_unknown_one") && names.contains(&"zz_unknown_two"));
        assert!(
            report
                .warnings
                .unknown_opcodes
                .iter()
                .all(|note| note.line == 1),
            "行号必须折回原文件（第 1 行），实得 {:?}",
            report.warnings.unknown_opcodes
        );
        assert!(!report.warnings.truncated, "两条告警远未触顶 ⇒ 不得报截断");
        let summary = report.summary();
        assert!(
            summary.contains("unknown_opcodes=2"),
            "报告行必须带计数: {summary}"
        );
        assert!(
            summary.contains("zz_unknown_one@1"),
            "报告行必须带名字@行号: {summary}"
        );
        assert!(summary.contains("warnings_truncated=no"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-485：超过 max_warnings 时的截断标记必须原样进报告（R46）。
    #[test]
    fn a_truncated_warning_list_is_reported_as_truncated() {
        let warnings = vec![
            Warning::UnknownOpcode {
                line: 7,
                name: "zz_capped".to_owned(),
            },
            Warning::Truncated {
                kept: 256,
                dropped: 5,
            },
        ];
        let summary = SfzWarningsSummary::from_warnings(&warnings);
        assert!(summary.truncated, "Truncated 标记必须被识别");
        assert_eq!(summary.kept, 256);
        assert_eq!(summary.dropped, 5);
        assert_eq!(summary.total, 2);
        assert_eq!(summary.unknown_opcode_count, 1);
        let fields = summary.receipt_fields().join(" ");
        assert!(
            fields.contains("warningsTruncated=yes"),
            "回执字段: {fields}"
        );
        assert!(fields.contains("warningsKept=256"), "回执字段: {fields}");
        assert!(fields.contains("warningsDropped=5"), "回执字段: {fields}");
        assert!(
            fields.contains("unknownOpcodeList=zz_capped@7"),
            "回执字段: {fields}"
        );
    }

    /// ⭐ T-FIX-999：钳位告警虽计入 `total`，旧摘要只留 unknown opcode 的
    /// 名字；面板要看到具体是哪一条钳位，所以 `warning_lines` 必须收
    /// 全部类别（去截断标记），并单独给出 `clamped_count`。
    #[test]
    fn clamp_warnings_are_kept_for_the_gui_panel() {
        let warnings = vec![
            Warning::UnknownOpcode {
                line: 2,
                name: "zz_unknown".to_owned(),
            },
            Warning::ClampedStaticValue {
                line: 3,
                opcode: "pan".to_owned(),
                value: "180".to_owned(),
                clamped: "100".to_owned(),
            },
            Warning::ClampedModulationDepth {
                line: 4,
                opcode: "pan_oncc10".to_owned(),
                value: "200".to_owned(),
                clamped: "100".to_owned(),
            },
            Warning::Truncated {
                kept: 3,
                dropped: 7,
            },
        ];
        let summary = SfzWarningsSummary::from_warnings(&warnings);
        assert_eq!(summary.total, 4);
        assert_eq!(summary.clamped_count, 2, "两条钳位必须计数");
        assert_eq!(summary.warning_lines.len(), 3, "截断标记不进明细");
        assert!(
            summary
                .warning_lines
                .iter()
                .any(|line| line.contains("pan")),
            "钳位明细必须进面板源: {:?}",
            summary.warning_lines
        );
        assert!(
            summary
                .warning_lines
                .iter()
                .any(|line| line.contains("zz_unknown")),
            "未知 opcode 明细必须保留: {:?}",
            summary.warning_lines
        );
        let fields = summary.receipt_fields().join(" ");
        assert!(fields.contains("clampedWarnings=2"), "{fields}");
    }

    /// ⭐ T-FIX-2005425：`Programs/` 回退命中的实际路径必须进装载报告。
    ///
    /// 夹具：入口 `Programs/default/fallback.sfz` 写 `#include "maps/kick.sfz"`，
    /// 入口目录下没有 `maps/`，乐器库的 `Programs/maps/kick.sfz` 存在。
    /// 红对照：回退前该 include 记 NotFound、region 被丢，报告里没有 `include 回退` 行。
    #[test]
    fn programs_fallback_hit_lands_in_the_load_report_with_its_real_path() {
        let dir = temp_dir("include-programs-fallback");
        let programs = dir.join("Programs");
        let entry = programs.join("default/fallback.sfz");
        std::fs::create_dir_all(entry.parent().expect("parent")).expect("dirs");
        std::fs::write(
            &entry,
            "<region>sample=root.wav key=60\n#include \"maps/kick.sfz\"\n",
        )
        .expect("entry");
        let included = programs.join("maps/kick.sfz");
        std::fs::create_dir_all(included.parent().expect("parent")).expect("dirs");
        std::fs::write(&included, "<region>sample=kick.wav key=36\n").expect("included");

        let report = load_sfz(&entry, None, 48_000.0).expect("装载");
        assert!(
            report.include_issues.is_empty(),
            "Programs/ 命中后不得再记缺口: {:?}",
            report.include_issues
        );
        assert_eq!(report.regions, 2, "根 region + 回退 include 的 region");
        let hit = report
            .include_hits
            .iter()
            .find(|hit| hit.path == "maps/kick.sfz")
            .expect("必须有一条命中记录");
        assert_eq!(
            hit.base,
            IncludeBase::ProgramsDirectory,
            "该 include 只能从 Programs/ 命中"
        );
        assert_eq!(
            hit.resolved,
            std::fs::canonicalize(&included)
                .expect("canonical")
                .display()
                .to_string(),
            "报告必须写实际落盘路径"
        );
        let summary = report.summary();
        assert!(
            summary.contains("include_fallback=1"),
            "装载摘要必须显式写回退命中数: {summary}"
        );
        let panel = report.panel_lines();
        assert!(
            panel.iter().any(|line| {
                line.contains("include 回退")
                    && line.contains("maps/kick.sfz")
                    && line.contains(&hit.resolved)
            }),
            "面板必须写明实际命中路径: {panel:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-2005425：两处都缺时，装载报告必须把请求路径与两个候选都写出来。
    #[test]
    fn a_missing_include_names_the_request_and_both_candidate_roots_in_the_report() {
        let dir = temp_dir("include-programs-missing");
        let programs = dir.join("Programs");
        let entry = programs.join("default/broken.sfz");
        std::fs::create_dir_all(entry.parent().expect("parent")).expect("dirs");
        std::fs::write(&entry, "#include \"maps/nope.sfz\"\n<region>sample=a.wav\n")
            .expect("entry");

        let report = load_sfz(&entry, None, 48_000.0).expect("装载");
        assert_eq!(report.include_issues.len(), 1);
        let issue = &report.include_issues[0];
        assert_eq!(issue.tried.len(), 2, "入口目录 + Programs/ 两个候选");
        let panel = report.panel_lines().join("\n");
        assert!(panel.contains("maps/nope.sfz"), "{panel}");
        assert!(
            panel.contains("Programs/default/maps/nope.sfz")
                && panel.contains("Programs/maps/nope.sfz"),
            "两条候选路径都必须出现在报告里: {panel}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-999：空报告必须明确为空（面板据此显示「无装载告警」）。
    #[test]
    fn a_clean_sfz_panel_has_no_lines() {
        let dir = temp_dir("panel-clean");
        let path = dir.join("clean.sfz");
        std::fs::write(&path, "<region> sample=a.wav key=60\n").expect("写夹具");
        let report = load_sfz(&path, None, 48_000.0).expect("装载");
        assert!(report.panel_lines().is_empty(), "干净文件不得编造告警");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-485：没有告警时不得误报（计数为 0、不出现 truncated=yes）。
    #[test]
    fn a_clean_sfz_reports_no_warnings() {
        let dir = temp_dir("warn-clean");
        let path = dir.join("clean.sfz");
        std::fs::write(&path, "<region> sample=a.wav key=60\n").expect("写夹具");
        let report = load_sfz(&path, None, 48_000.0).expect("装载");
        assert!(report.warnings.is_empty(), "干净文件不得产生告警");
        assert_eq!(report.warnings.unknown_opcode_count, 0);
        assert!(report.warnings.preview() == "-", "无未知 opcode ⇒ 预览是 -");
        let summary = report.summary();
        assert!(summary.contains("warnings=0"), "{summary}");
        assert!(summary.contains("unknown_opcodes=0"), "{summary}");
        assert!(summary.contains("warnings_truncated=no"), "{summary}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ 立体声样本 ⇒ `SfzTrackSource` 的离线导出保留左右声道：
    /// 左输出逐位等于声道 0 的单声道渲染，右输出逐位等于声道 1 的单声道渲染。
    #[test]
    fn the_export_source_keeps_stereo_sample_channels_separate() {
        use yeban_render::render::AudioSource as _;

        fn stereo_sample() -> InMemorySample {
            let frames = 256usize;
            let mut pcm = Vec::with_capacity(frames * 2);
            for frame in 0..frames {
                pcm.push(((frame * 7) % 61) as f32 / 61.0 - 0.5);
                pcm.push(0.4 - ((frame * 5) % 47) as f32 / 47.0);
            }
            InMemorySample {
                pcm: Arc::new(pcm),
                channels: 2,
                sample_hz: 48_000.0,
                loop_points: None,
            }
        }

        fn mono_sample(pcm: Vec<f32>) -> InMemorySample {
            InMemorySample {
                pcm: Arc::new(pcm),
                channels: 1,
                sample_hz: 48_000.0,
                loop_points: None,
            }
        }

        fn render(sample: InMemorySample) -> (Vec<f32>, Vec<f32>) {
            let text = "<region> sample=a.wav key=60 pitch_keycenter=60\n";
            let instrument = Arc::new(
                SfzInstrument::load(text.to_owned(), &Default::default())
                    .expect("夹具 SFZ 必须解析成功"),
            );
            let table = Arc::new(BTreeMap::from([("a.wav".to_owned(), sample)]));
            let mut source = SfzTrackSource::new(instrument, &[(0, 256, 60, 127)], 48_000.0, 2)
                .with_shared_samples(table, "stereo fixture".to_owned());
            let mut out = vec![0.0_f32; 256 * 2];
            source
                .render_block(
                    yeban_render::render::BlockContext {
                        block_index: 0,
                        first_frame: 0,
                        frames: 256,
                        channels: 2,
                        sample_rate: 48_000,
                        seed: 0,
                    },
                    &mut out,
                )
                .expect("离线导出源渲染必须成功");
            let left = out.iter().step_by(2).copied().collect();
            let right = out.iter().skip(1).step_by(2).copied().collect();
            (left, right)
        }

        let stereo = stereo_sample();
        let channel0: Vec<f32> = stereo.pcm.iter().step_by(2).copied().collect();
        let channel1: Vec<f32> = stereo.pcm.iter().skip(1).step_by(2).copied().collect();
        let (left, right) = render(stereo);
        let (ref_left, _) = render(mono_sample(channel0));
        let (_, ref_right) = render(mono_sample(channel1));

        assert!(
            left.iter().any(|value| value.abs() > 0.01)
                && right.iter().any(|value| value.abs() > 0.01),
            "夹具必须真的双声道出声"
        );
        assert_ne!(left, right, "左右声道必须不同（⛔ 不是声道 0 复制）");
        assert_eq!(left, ref_left, "左输出必须逐位等于源声道 0");
        assert_eq!(right, ref_right, "右输出必须逐位等于源声道 1");
    }

    /// 上升沿过零点计数 ⇒ 估计基频（Hz）：周期波每周期恰一次上升沿过零。
    /// （T-FIX-2014335；与 `yeban-sfz` 的同名判据辅助同口径。）
    fn rising_zero_crossing_freq(pcm: &[f32], sample_hz: f32) -> f32 {
        let mut crossings = 0usize;
        for pair in pcm.windows(2) {
            if pair[0] <= 0.0 && pair[1] > 0.0 {
                crossings += 1;
            }
        }
        crossings as f32 * sample_hz / pcm.len().max(1) as f32
    }

    /// ⭐ T-FIX-2014335：内建波形区域**生成样本、不记缺失** —— `decode_sfz_plan`
    /// 的 `decoded_samples` 计入两份波形，`missing` 为空；共享表里 `*sine` /
    /// `*saw` 都在，且 `*sine` 缓冲的固有基频是其 `pitch_keycenter` 60 的音高。
    #[test]
    fn builtin_waveform_regions_generate_samples_instead_of_missing() {
        let dir = temp_dir("waveform-decode");
        let sfz = dir.join("wave.sfz");
        std::fs::write(
            &sfz,
            "<region> sample=*sine key=60 pitch_keycenter=60\n<region> sample=*saw key=64 pitch_keycenter=64\n",
        )
        .expect("写夹具 SFZ");
        let (_plan, report) = decode_sfz_plan(&sfz, 48_000.0).expect("装载");
        println!("[sfz/waveform-app] {}", report.summary());
        assert_eq!(report.decoded_samples, 2, "两份波形都应进提供表");
        assert!(
            report.missing_sample_paths.is_empty(),
            "内建波形 ⛔ 不算缺失：{:?}",
            report.missing_sample_paths
        );
        assert!(
            report.unreadable_samples.is_empty(),
            "内建波形 ⛔ 不进 unreadable：{:?}",
            report.unreadable_samples
        );
        let (_, instrument) = load_sfz_with_instrument(&sfz, None, 48_000.0).expect("重读乐器");
        let table = build_region_samples(&instrument, &sfz).expect("建共享表");
        assert!(
            table.missing.is_empty(),
            "共享表也不记缺失：{:?}",
            table.missing
        );
        for name in ["*sine", "*saw"] {
            let sample = table
                .samples
                .get(name)
                .unwrap_or_else(|| panic!("{name} 必须在表里"));
            assert_eq!(sample.channels, 1, "{name} 单声道");
            assert_eq!(sample.sample_hz, 48_000.0, "{name} 采样率 48k");
            assert_eq!(sample.pcm.len(), 48_000, "{name} 1 秒缓冲");
            assert_eq!(
                sample.loop_points,
                Some(SampleLoop {
                    start: 0,
                    end: 48_000
                }),
                "{name} 循环点覆盖整段缓冲"
            );
        }
        let sine = table.samples.get("*sine").expect("sine 在表里");
        let freq = rising_zero_crossing_freq(&sine.pcm, 48_000.0);
        println!("[sfz/waveform-app] *sine freq={freq:.2}Hz (want 261.63)");
        assert!(
            (freq - 261.6256).abs() / 261.6256 < 0.01,
            "`*sine` 缓冲基频必须是 keycenter 60 的 261.63Hz（±1%）：{freq}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-2014335：`region_sample_for` 对内建波形返回生成样本 +
    /// `builtin-waveform(*square)` 文案；库存盘点与缺失引用都不把它算成文件。
    #[test]
    fn region_sample_for_returns_generated_waveform() {
        let dir = temp_dir("waveform-region-sample");
        let sfz = dir.join("wave.sfz");
        std::fs::write(&sfz, "<region> sample=*square key=60 pitch_keycenter=60\n")
            .expect("写夹具 SFZ");
        let (_, instrument) = load_sfz_with_instrument(&sfz, None, 48_000.0).expect("重读乐器");
        let (sample, source) = region_sample_for(&instrument, &sfz, 60, 100)
            .expect("取样不得报错")
            .expect("音符 60 必须匹配到区域");
        println!("[sfz/waveform-app] source={source}");
        assert_eq!(
            source, "builtin-waveform(*square)",
            "来源文案必须明说是内建波形"
        );
        assert_eq!(sample.pcm.len(), 48_000, "1 秒缓冲");
        let freq = rising_zero_crossing_freq(&sample.pcm, 48_000.0);
        assert!(
            (freq - 261.6256).abs() / 261.6256 < 0.01,
            "`*square` 基频必须是 keycenter 60 的 261.63Hz（±1%）：{freq}"
        );
        let inventory = sample_file_inventory(&sfz).expect("盘点");
        assert_eq!(inventory.referenced, 0, "内建波形不入库存");
        assert_eq!(inventory.missing, 0, "内建波形不记缺失");
        assert!(
            missing_sample_refs(&sfz).expect("缺失引用").is_empty(),
            "内建波形不是缺失引用"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-2014335：波形、静音、文件三类区域共存 —— 波形进提供表、静音
    /// 仍计入 `builtin_silent_region_count`、缺文件仍如实记 `missing`，互不干扰。
    #[test]
    fn waveform_silence_and_file_regions_coexist() {
        let dir = temp_dir("waveform-coexist");
        let sfz = dir.join("mix.sfz");
        std::fs::write(
            &sfz,
            "<region> sample=*sine key=60 pitch_keycenter=60\n<region> sample=*silence key=62\n<region> sample=a.wav key=64\n",
        )
        .expect("写夹具 SFZ");
        let (_plan, report) = decode_sfz_plan(&sfz, 48_000.0).expect("装载");
        println!("[sfz/waveform-app] {}", report.summary());
        assert_eq!(report.decoded_samples, 1, "只有 `*sine` 进提供表");
        assert_eq!(report.builtin_silent_region_count, 1, "`*silence` 计 1 条");
        assert_eq!(
            report.missing_sample_paths,
            vec!["a.wav:3".to_owned()],
            "缺文件仍如实记 missing（带段头行）"
        );
        let (_, instrument) = load_sfz_with_instrument(&sfz, None, 48_000.0).expect("重读乐器");
        let table = build_region_samples(&instrument, &sfz).expect("建共享表");
        assert!(table.samples.contains_key("*sine"), "`*sine` 在共享表里");
        assert!(table.samples.contains_key("a.wav"), "缺文件仍有 440Hz 回退");
        assert_eq!(table.missing.len(), 1, "共享表 missing 只记 a.wav");
        assert_eq!(table.missing[0].0, "a.wav", "missing 的是 a.wav");
        std::fs::remove_dir_all(&dir).ok();
    }
}
