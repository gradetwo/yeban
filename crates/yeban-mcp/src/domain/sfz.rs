//! `yeban_load_sfz` 与 `yeban_render_sfz_wav` 的实现：**SFZ 音色真的出声**。
//!
//! ## 为什么有这一条（缺口的实测证据，不是从词面推的）
//!
//! `AGENTS.md` §6.3 要求先 `grep` 交付形态再下结论。本线开工时实测：
//!
//! ```text
//! grep -rn "sfz" crates/yeban-mcp/src/            ⇒ 当时只有 render.rs 的一个 unsupported 键
//! grep -rn "yeban_load_sfz\|yeban_render_sfz_wav" crates/ ⇒ 0 命中
//! ```
//!
//! 上面那个键就是**采样器绑定**，已在 `#221` **退役**（采样器现在真的被渲染）——
//! 现行 `unsupported` 全集以 `domain/render.rs` 的 `KNOWN_UNSUPPORTED_KEYS` 为
//! **唯一事实源**，里面没有它。
//!
//! `yeban_render_master` **能**导 WAV（真走 `yeban-render`，见 `render.rs` 的模块头），
//! 但当时它的 `unsupported` 里**明写**"本模型版本（`DeviceKind`）里**没有** SFZ 设备
//! 变体"⇒ 工具面**没有**任何通路让 SFZ 音色参与导出。本模块补的就是这一条。
//!
//! ## 数据流（每一段都复用既有设施，⛔ 无旁路）
//!
//! ```text
//! yeban_load_sfz
//!   读文件 ⇒ sha256(bytes)
//!          ⇒ yeban_sfz::IncludeResolver::resolve_text_lossy(根文本, 基准目录)
//!               ├─ 读到 ⇒ parse_sources(片段序列)
//!               └─ 缺失 ⇒ 记一条 include_issue（⛔ 不失败；循环/超深仍是错误）
//!          ⇒ 区域数 + 逐区域摘要 (键/力度范围 + sample 路径)
//!          ⇒ 会话内 registry.insert(id, text + 片段序列 + 摘要 + 路径)
//!               [MODEL-ISO-001 第 2 层]
//!
//! yeban_render_sfz_wav
//!   活跃工程的 MIDI 片段 ⇒ 每个音符 (start_frame, frames, pitch, velocity)
//!                        [与 render.rs 的连击/微时值格点**同一份**公式]
//!                        力度可被 `velocity` 实参整段覆盖（不给 ⇒ 逐音符用自己的）
//!          ⇒ 逐音符: 区域选择 Region::matches_key/matches_velocity ＋ 事件门控
//!                    (Trigger::responds_to(NoteOn)：本工具只渲染 note-on ⇒
//!                     `trigger=release` / `release_key` 的区域⛔ 不被选中)
//!                    播放速率 Region::playback_rate
//!                    总增益   Region::playback_spec(..).total_gain()
//!          ⇒ 交织成立体声（音轨音量 × 等功率声相）
//!          ⇒ render::write_master_container(.., with_bext = false)
//!               ← 与 yeban_render_master **同一份**编码器：TPDF 抖动 → 24-bit PCM
//!                 → RIFF 容器。⛔ 本模块不自写 RIFF 头。
//!                 `false` = 不写 bext ⇒ 无时间戳 ⇒ 同一请求逐字节可复现。
//!          ⇒ store::write_project_atomic(临时文件) ⇒ rename  [ARCH-SEC-004]
//! ```
//!
//! ## 六条诚实登记（⛔ 不假装）
//!
//! 1. **采样文件会被真读**：`Region::sample_path()`（含 `<control> default_path=` 前缀的
//!    **有效路径**）指向的样本由 [`read_sample_file`] 解码（`#223` 起与 app 的
//!    `sfz_load::read_sample_file` **同一条分派**：`.wav`/`.wave` 走 hound **保声道**腿
//!    `yeban_render::wav::read_plain_wav_f32`，其余走 `yeban_decode::decode_path`
//!    ＝ symphonia 解码、交错样本原样保留；⭐ 立体声样本通路的 MCP 侧接线
//!    （台账 §15.8）：样本连同声道数进 [`SampleFileReading`]，引擎摊平据此走
//!    立体声通路；声道数 >2 与 app 同一条响亮拒绝），经 [`SampleCache`] 去重并受三条上限约束；
//!    响应里的 `sampleSource` / `sampleFilesRead` 逐字反映读了哪些文件。
//!    ⚠ 读不到（或没有区域声明 `sample=`）时，**只有 `yeban_render_sfz_wav` 这条
//!    试听导出路径**会如实回退到 [`InMemorySfzSample::sine`]（内存正弦）并把原因写进
//!    该工具的 `sampleSource`；装载回执里的 `sampleSource` 同样点名这条回退，
//!    但**加上了适用范围**（它不描述绑轨后的母带路径）。
//!    ⭐ `#275`：**何时非 0** 只有两条 —— ① 命中的区域不是 `sample=*silence`；
//!    ② 它的 `sample=` 为空 / 路径读不到 / 解码失败。`notesUsingSineFallback` 就是
//!    这两种情形下的音符数；`*silence` 与未命中区域**都不计**。
//!    ⚠ 采样器轨（`yeban_render_master` 的 `TrackV3.sampler`）**没有**这条回退：
//!    它走引擎 SFZ 支路，缺样本 ⇒ 静音 ＋ `notesWithoutSample`（`#274`/`#275`）。
//!    装载回执的 `silentRegionCount` 因此按**引擎摊平口径**（缺样本 ＋ 内建静音）计数，
//!    与 `yeban_render_master` 的 `sampler.silentRegionCount` 同一个含义（`#G4`）。
//!    ⛔ 内建静音伪样本**不走这条路**（它没有文件可读，见第 6 条）。
//! 2. **工具面没有设备链**：`DeviceKind` 没有 SFZ 变体，本模块**不**往
//!    `TrackV3::devices` 里塞任何东西（塞一个就是发明规范）。SFZ 音色只在这一条
//!    **显式**导出路径上取代 MIDI 合成源。
//! 3. **没有循环**：SFZ 的 `loop_mode` / `loop_start` / `loop_end` 没有被求值
//!    （`PlaybackSpec::loops()` 为真时**登记**，⛔ 不静默当一个长音）。
//! 4. **只走 `yeban-sfz` 的公开口径**：区域选择用 `matches_key` / `matches_velocity`
//!    ＋ 事件门控 `Trigger::responds_to(TriggerEvent::NoteOn)`（与引擎摊平门控
//!    `non_cc_gates_open` **同一条谓词**；本工具只渲染 note-on，`trigger=release` /
//!    `release_key` 的区域⛔ 不能在"按下"时被选中），速率用 `playback_rate`，增益用 `playback_spec(..).total_gain()` —— 本层
//!    ⛔ 不重写这些规则（也没有把 `yeban-engine` 拖进 MCP：见
//!    `crates/yeban-mcp/Cargo.toml` 的"轻量 crate"注释）。
//! 5. ⭐ **`#include` 在装载期展开**（任务单 `#208`）：走 `yeban-sfz` 的
//!    `IncludeResolver` + `parse_sources`（与 `yeban-engine` 的
//!    `SfzInstrument::load_with_includes` **同一份**实现，⛔ 不是 MCP 侧第二套展开器）。
//!    缺失的 include 只记进 [`SfzLoad::include_issues`]（⛔ 不让装载失败）；循环 / 超深 /
//!    沙箱逃逸仍是错误。展开后的片段序列随 [`SfzLoad::sources`] 一起登记，因此
//!    `yeban_render_sfz_wav` 的 `with_instrument` 重放的是**同一份**片段（⛔ 不是拿根文本
//!    再 `parse_text` 把 include 悄悄丢掉）。
//! 6. ⭐ **只认 `*silence`**（任务单 `#218`）：`sample=*silence` 是 SFZ 的**内建静音伪样本**
//!    （⛔ 不是文件）。判据**只有一份**：`yeban-sfz` 的 [`Region::is_builtin_silence()`]
//!    （判 `sample=` **原值**，⛔ 不判拼过 `default_path` 的 `sample_path()`；也⛔ 不判
//!    `*Silence` 这类大小写变体）。装载期：**⛔ 不读盘**、⛔ 不进 `sampleFailures`、
//!    计入 [`SfzLoad::silent_regions`] / [`SfzLoad::builtin_silent_regions`]、
//!    区域状态逐字 [`BUILTIN_SILENCE_SOURCE`]；
//!    渲染期：该区域**真的写零**（⛔ 不回退内存正弦）。其它 ARIA 内建波形
//!    （`*sine` / `*saw` / `*square` / …）**未实现** —— 仍按普通样本路径处理。
//!
//! 本模块是**离线/控制侧**代码：`parse_text` / `parse_sources` 会分配 ⇒ ⛔ 不得在音频
//! 回调里调用（红线 7 / `MUST-GATE-001`）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use yeban_decode::{DecodeError, probe_path as probe_media_header};
use yeban_model::{AssetHash, AutomationTarget, ClipContent, EntityId, PPQ, YebanProjectV1};
use yeban_render::wav::{
    WavError, probe_plain_wav, read_plain_wav_f32, read_plain_wav_f32_from_bytes,
};
use yeban_sfz::PlayDirection;
use yeban_sfz::SampleEnd;
use yeban_sfz::Warning;
use yeban_sfz::instrument::{
    AMPLITUDE_DEFAULT_PERCENT, CcGate, FilterType, Instrument, OffMode, Region, Trigger,
    TriggerEvent, amp_random_gain, rt_decay_gain, trigger_rand,
};
use yeban_sfz::modulation::{
    AmpegParam, CcMod, ModTarget, bake_cc_mods, tune_ratio_with_baked, volume_ratio_with_baked,
};
use yeban_sfz::parser::{
    IncludeHit, IncludeIssue, IncludeIssueKind, IncludeResolver, ParseLimits, SfzSource,
    parse_sources, parse_text,
};
use yeban_sfz::playback::{LoopWindow, RenderRates};

use super::error::Fault;
use super::render;
use super::render_math as math;
use crate::tools::ErrorCode;

/// 装载实参的默认样本采样率（Hz）。
pub const DEFAULT_SAMPLE_HZ: f32 = 48_000.0;

/// 渲染实参的默认输出采样率（Hz）。
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// 渲染实参的默认样本频率（Hz）——与 `yeban-app --sfz` 的探测音同一个值。
pub const DEFAULT_TONE_HZ: f32 = 440.0;

/// 样本来源的**如实**文案（⛔ 不是采样文件名）。
pub const SAMPLE_SOURCE: &str = "in-memory-sine";

/// 正弦回退的**适用范围**文案（报告缺口 `G4`）。
///
/// 装载/枚举回执里的 `sampleSource` 会带它：正弦回退只存在于 `yeban_render_sfz_wav`
/// 试听导出路径；绑到采样器轨后 `yeban_render_master` 缺样本即整轨静音 —— 不带这句话
/// 时，`yeban_load_sfz` 的回执会被读成"母带也有声"（Zimmer 2026-10-31 报告的实测：
/// 同一乐器载入回执称回退正弦、渲染音频 −144.53 dBFS）。
pub const SINE_FALLBACK_SCOPE: &str =
    "仅 yeban_render_sfz_wav 试听路径; 采样器轨不回退, 缺样本即整轨静音";

/// ⭐ 内建静音伪样本的来源/状态文案（任务单 `#218`）。
///
/// 与 `yeban-app::sfz_load::BUILTIN_SILENCE_SOURCE` **逐字相同**（本 crate 不依赖 app，
/// 因此这里是同一个显示字面量；**判定逻辑**仍只有 `yeban-sfz` 一份）。
/// 它描述的区域状态是 `builtin-silence(*silence)` —— ⛔ 不是 `unreadable(...)`。
pub const BUILTIN_SILENCE_SOURCE: &str = "builtin-silence(*silence)";

/// 每个音符末尾的淡出帧数（去咔哒；与渲染侧振幅包络同族的最小实现——包络走引擎的 `release_s`）。
const NOTE_FADE_FRAMES: u64 = 64;

/// ⭐ `trigger=release` / `release_key` 的**离线尾巴长度**（秒）。
///
/// 离线没有 note-off 事件流，音符的结束帧就是 note-off；释放采样从那个帧开始播，
/// 播到样本自己结束或到这条尾巴上限（引擎按声部播到样本尾，这里只是内存上限）。
const RELEASE_TAIL_SECONDS: f32 = 2.0;

/// 单个样本文件的**读取上限**（字节）。
///
/// `read_plain_wav` 会把整份 PCM 读进内存 ⇒ 一个 10 分钟的立体声文件就是几百 MB。
/// 因此先看 `metadata.len()`：**超过上限就拒绝读取**，并把原因写进来源文案 ——
/// ⛔ **绝不静默截断**（截断会让"听到的"与"文件里的"不是同一段音频，且没人知道）。
///
/// ⭐ **256 MiB**（2026-11-18 对齐）：此前本门是 64 MiB，而导入侧
/// （`yeban-app` 的 `MAX_AUDIO_FILE_BYTES`）已按同一条理由升到 256 MiB
/// —— 整曲级素材（伴奏、现场录音）常态超过 64 MiB，同一份文件在导入侧
/// 读得进、在 SFZ 装载侧被挡住是口径分裂。两门现同为 256 MiB，但仍是
/// **两个独立常量**：本门之外还有帧数/文件数预算（见下），导入侧没有。
/// ⚠ 本门只管**单文件字节数**，另有帧数总量门（[`MAX_SAMPLE_FRAMES_TOTAL`]）；
/// 该门已于 2026-11-18 升到 2^27 帧，等于本门以帧数最密的格式（16-bit
/// 单声道）计的帧数 ⇒ **任何过本门的文件必过帧数门**（256 MiB 的 16-bit
/// 立体声约 6 711 万帧、16-bit 单声道约 13 421 万帧，均 ≤ 2^27），帧数门
/// 只约束同轨多文件合计。
pub const MAX_SAMPLE_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// 一次装载 / 一次渲染的**缺省**文件数上界（去重后**不同**文件数）。
///
/// ⚠ 1024 而不是 32／128／512：真实大库的**一件**乐器就会有上百份不同样本 ——
/// `GM-StylePerc`（220 区域 / 184 份 wav）、`freepats-spanish-classical-guitar`
/// （48 区域在 32 时只读到 26）；而 `Salamander Grand` 一件就要 **641 份**样本文件，
/// 旧缺省 512 下必然截断 ⇒ 一批音区**静默缺席**（外部实测，2026-11-15）。
/// 截断是**响亮报告**的（`sampleReadsTruncated` ＋ `sampleTruncation` 结构化记账
/// ＋ `sfzSampleBudgetTruncated` 警告），但"读不全"会让大乐器的**力度层 / 音区层
/// 静默缺席** ⇒ 默认值必须容得下真实乐器。1024 按"已知最重真实乐器 641 份
/// × 约 1.6 余量"取（Wang 2026-11-15 裁决：512 → 1024）。
/// 这一条只放行**文件数**，内存的真实上界仍是 [`MAX_SAMPLE_FRAMES_TOTAL`]。
///
/// ⭐ 运行期可用 `yeban_load_sfz.maxSampleFiles` / `yeban_render_master.maxSampleFiles`
/// 覆盖（见 [`SampleLimits`]），⛔ 不必改常量重编。
pub const MAX_SAMPLE_FILES_READ: usize = 1024;

/// 一次装载 / 一次渲染的**缺省**帧数上界（所有文件**合计**，按**解码后**的规模算）。
///
/// ⚠ 为什么是 64,000,000 而不是 8,000,000：**八百万帧只够 181 s 单声道**，而真实乐器
/// 一件就要 4–37 M 帧。VSCO-2-CE 的实测解码量（本仓库自带库，逐文件 WAV 头求和）：
///
/// | 乐器 | 帧数 | ≈ 内存 |
/// | :--- | ---: | ---: |
/// | `CelloEnsSpic` | 4.36 M | 17 MB |
/// | `ViolinEnsSusVib` | 11.49 M | 46 MB |
/// | `ContrabassSusVB` / `NV` | 11.99 / 13.20 M | 48 / 53 MB |
/// | `FHornSus` | 12.66 M | 51 MB |
/// | `TromboneSus` | 15.03 M | 60 MB |
/// | `SViolinVib` | 18.59 M | 74 MB |
/// | `GM-StylePerc` | **36.82 M** | 147 MB |
///
/// 旧默认值下装载 `FHornSus` 的读数是 `regions=29 samples=17 silent=12` —— **12 个音区
/// 被预算砍掉，而采样器轨没有正弦回退**，那些音就是数字静音。旧值不是保护，是缺陷：
/// 它等于"稍大一点的乐器就用不了力度分层"。
///
/// 新默认值按"一件最重的真实乐器 × 1.7 余量"取：64 M 帧 ＝ 256 MB 单声道 f32／轨。
///
/// ⭐ **2026-11-18 再升（Wang 裁决：总量门挡住过单文件门的文件就放开）**：
/// 单文件门升到 256 MiB 后，256 MiB 的 16-bit 立体声约 6 711 万帧 > 6 400 万
/// ⇒ 过字节门的文件被帧数门挡住，两门口径分裂。缺省总量升到 **2^27
/// （134,217,728）帧**：等于 256 MiB 以帧数最密的格式（16-bit 单声道）计的
/// 帧数 ⇒ 任何格式下、任何过单文件门的文件必过本门；本门从此只约束**同轨
/// 多文件合计**。内存口径：2^27 帧 ＝ 512 MB 单声道 f32／轨（立体声存储
/// 按声道数倍增）；逐轨记账与跨轨共享口径不变（见下）。
/// ⚠ 记账口径是**逐轨**（[`TrackSampleCache`]），一次渲染里已解码的 PCM 由
/// [`SampleStore`] 跨轨共享 ⇒ 峰值内存 ≈ 全部**不同**样本之和（实测本曲 12 件
/// 乐器合计 157.7 M 帧 ≈ 630 MB），⛔ 不是"轨数 × 上界"。
///
/// ⭐ 运行期可用 `maxSampleFrames` 覆盖（见 [`SampleLimits`]）；`0` ＝ 不限。
pub const MAX_SAMPLE_FRAMES_TOTAL: u64 = 134_217_728;

/// 一次装载 / 一次渲染的**样本读取预算**（运行期可配置，⛔ 不是编译期常量）。
///
/// 三条上界里，单文件字节数是**格式护栏**（[`MAX_SAMPLE_FILE_BYTES`]，与预算无关），
/// 其余两条由本类型承载：不同文件数、文件数之外的累计解码帧数。
///
/// ## 优先级
///
/// `resolve(调用方给的文件数, 调用方给的帧数)`：
/// ① 调用方显式给值（`yeban_load_sfz` / `yeban_render_master` 的 `maxSampleFiles` /
///   `maxSampleFrames`）→ ② [`MAX_SAMPLE_FILES_READ`] / [`MAX_SAMPLE_FRAMES_TOTAL`]。
///
/// ⚠ **`0` ＝ 不限**（两条都如此）—— 给"我知道这库有多大，别拦我"留一条正门；
/// 截断仍然是响亮报告的（`sampleReadsTruncated` ＋ [`SampleTruncation`]
/// 结构化记账 ＋ 逐条 `sampleFailures`），⛔ 从来不会静默丢弃。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleLimits {
    /// 不同样本文件数上界（`0` ＝ 不限）。
    pub max_files: usize,
    /// 累计解码帧数上界（`0` ＝ 不限）。
    pub max_frames: u64,
}

impl Default for SampleLimits {
    fn default() -> Self {
        Self {
            max_files: MAX_SAMPLE_FILES_READ,
            max_frames: MAX_SAMPLE_FRAMES_TOTAL,
        }
    }
}

impl SampleLimits {
    /// 用调用方给的值（`None` ＝ 用默认值）解析出一份预算。
    #[must_use]
    pub fn resolve(max_files: Option<usize>, max_frames: Option<u64>) -> Self {
        let defaults = Self::default();
        Self {
            max_files: max_files.unwrap_or(defaults.max_files),
            max_frames: max_frames.unwrap_or(defaults.max_frames),
        }
    }

    /// 文件数是否已到上限（`0` ＝ 不限 ⇒ 恒 `false`）。
    #[must_use]
    pub const fn files_exhausted(self, count: usize) -> bool {
        self.max_files != 0 && count >= self.max_files
    }

    /// 再读 `frames` 帧是否会超上限（`0` ＝ 不限 ⇒ 恒 `false`）。
    #[must_use]
    pub const fn frames_exceeded(self, loaded: u64, frames: u64) -> bool {
        self.max_frames != 0 && loaded.saturating_add(frames) > self.max_frames
    }

    /// 读数的 JSON 形态（响应里回显"这一次用的是哪一条预算"）。
    #[must_use]
    pub fn to_value(self) -> serde_json::Value {
        let limit = |value: u64| {
            if value == 0 {
                serde_json::Value::Null
            } else {
                serde_json::Value::from(value)
            }
        };
        serde_json::json!({
            "maxSampleFiles": limit(self.max_files as u64),
            "maxSampleFrames": limit(self.max_frames),
            "unlimited": self.max_files == 0 && self.max_frames == 0,
        })
    }
}

/// 样本失败文案里**文件数上限命中**的识别标记（构造点在 [`cache_get`]）。
///
/// 三个标记是失败文案与 [`classify_sample_failure`] 之间的**唯一**契约：
/// ⛔ 不许在别处另写一份近似措辞 —— 文案漂移会让分类静默失效（单测
/// `the_truncation_classifier_reads_all_three_limit_reasons` 钉住三条真实
/// 文案都含各自标记）。
pub const FILE_LIMIT_REASON_MARK: &str = "达到本次调用的上限";

/// 样本失败文案里**帧数上限命中**的识别标记（构造点在 [`cache_get`]）。
pub const FRAME_LIMIT_REASON_MARK: &str = "会超过本次调用的上限";

/// 样本失败文案里**单文件字节上限命中**的识别标记（构造点在
/// [`read_sample_file`] 与 `decode_sample_bytes`）。
pub const SIZE_LIMIT_REASON_MARK: &str = "超过单文件上限";

/// 一条样本失败命中的是哪条上限（分类不出 ⇒ 不是上限问题，是文件本身读不到）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TruncationCause {
    /// 不同文件数上限（[`SampleLimits::max_files`]，运行期 `maxSampleFiles`）。
    FileCount,
    /// 累计解码帧数上限（[`SampleLimits::max_frames`]，运行期 `maxSampleFrames`）。
    FrameTotal,
    /// 单文件字节上限（[`MAX_SAMPLE_FILE_BYTES`]，格式护栏，⛔ 不可经参数改）。
    FileBytes,
}

/// 把一条样本失败原因分类：命中上限 ⇒ `Some(cause)`；其余（文件不存在 /
/// 解码失败 / 是目录…）⇒ `None`。
#[must_use]
pub fn classify_sample_failure(reason: &str) -> Option<TruncationCause> {
    if reason.contains(FILE_LIMIT_REASON_MARK) {
        Some(TruncationCause::FileCount)
    } else if reason.contains(FRAME_LIMIT_REASON_MARK) {
        Some(TruncationCause::FrameTotal)
    } else if reason.contains(SIZE_LIMIT_REASON_MARK) {
        Some(TruncationCause::FileBytes)
    } else {
        None
    }
}

/// 一次装载 / 渲染里**因上限被跳过**的结构化记账（按上限分计，⛔ 不是把
/// `sampleFailures` 字符串再数一遍：文件数 / 帧数两条在 [`cache_get`] 的
/// 命中点直接记账；单文件字节一条在同一命中点按 [`classify_sample_failure`]
/// 分类 —— 三条缓存（[`SampleCache`] / [`TrackSampleCache`] /
/// `EmbeddedSampleCache`）共用这一份口径）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SampleTruncation {
    /// 因**文件数上限**没读的**不同**文件数。
    pub files_at_file_limit: usize,
    /// 因**帧数上限**被拒的**不同**文件数（文件已解码、但装不进预算）。
    pub files_at_frame_limit: usize,
    /// 因**单文件字节上限**被拒的**不同**文件数。
    pub files_over_size_limit: usize,
}

impl SampleTruncation {
    /// 是否命中过任何一条上限。
    #[must_use]
    pub const fn any(&self) -> bool {
        self.files_at_file_limit > 0
            || self.files_at_frame_limit > 0
            || self.files_over_size_limit > 0
    }

    /// 因上限没读到的**不同**文件总数（三条之和）。
    #[must_use]
    pub const fn total_files(&self) -> usize {
        self.files_at_file_limit + self.files_at_frame_limit + self.files_over_size_limit
    }

    /// 记一次命中（[`cache_get`] 专用）。
    fn record(&mut self, cause: TruncationCause) {
        match cause {
            TruncationCause::FileCount => self.files_at_file_limit += 1,
            TruncationCause::FrameTotal => self.files_at_frame_limit += 1,
            TruncationCause::FileBytes => self.files_over_size_limit += 1,
        }
    }

    /// 响应里的结构化形态：总跳过数 ＋ 逐条命中的上限（**名 ＋ 本次生效值
    /// ＋ 跳过数 ＋ 改法**）；⛔ 只列真的命中的那几条（没命中的不假装）。
    #[must_use]
    pub fn to_value(&self, limits: SampleLimits) -> serde_json::Value {
        let mut hits = Vec::new();
        if self.files_at_file_limit > 0 {
            hits.push(serde_json::json!({
                "limit": "maxSampleFiles",
                "limitValue": limits.max_files,
                "filesSkipped": self.files_at_file_limit,
                "remedy": "传 maxSampleFiles 提高 (0 = 不限)",
            }));
        }
        if self.files_at_frame_limit > 0 {
            hits.push(serde_json::json!({
                "limit": "maxSampleFrames",
                "limitValue": limits.max_frames,
                "filesSkipped": self.files_at_frame_limit,
                "remedy": "传 maxSampleFrames 提高 (0 = 不限)",
            }));
        }
        if self.files_over_size_limit > 0 {
            hits.push(serde_json::json!({
                "limit": "maxSampleFileBytes",
                "limitValue": MAX_SAMPLE_FILE_BYTES,
                "filesSkipped": self.files_over_size_limit,
                "remedy": "单文件上限是格式护栏, 不可经参数修改: 把超限文件切小或转码后再装载",
            }));
        }
        serde_json::json!({
            "filesSkipped": self.total_files(),
            "hits": hits,
        })
    }
}

/// 内存正弦回退的频率（Hz）——与 `app` 侧 `region_sample_for` 的回退同值。
pub const FALLBACK_SINE_HZ: f32 = 440.0;

/// 内存正弦回退的采样率（Hz）——与 `app` 侧同值。
pub const FALLBACK_SINE_HZ_RATE: f32 = 48_000.0;

/// 读一个样本文件的结果（**保声道**：交错 PCM，归一化到 `[-1, 1]`）。
#[derive(Clone, Debug, PartialEq)]
pub struct SampleFileReading {
    /// 交错 PCM（帧 × 声道；单声道文件就是每帧一个样本，与改前逐位相同）。
    pub pcm: Arc<Vec<f32>>,
    /// 声道数（1 ＝ 单声道、2 ＝ 立体声；>2 在读取处已响亮拒绝，不会到这里）。
    pub channels: u16,
    /// 文件自身的采样率（Hz）。
    pub sample_hz: f32,
    /// 帧数（**每声道**帧数 ＝ `pcm.len() / channels`，与装载预算口径一致）。
    pub frames: u64,
    /// 如实描述（`file(<path> frames=N channels=C rate=R)`）。
    pub describe: String,
}

/// 读一份样本文件（先过**单文件字节上限**，再交给共享读取器）。
///
/// ## 格式面（⭐ `#223`：与 `yeban-app` 的 `sfz_load::read_sample_file` **同一条**）
///
/// | 后缀 | 解码腿 | 依据 |
/// | :--- | :--- | :--- |
/// | `wav` / `wave`（大小写不敏感） | [`yeban_render::wav::read_plain_wav_f32`]（hound） | ⭐ **保声道**：与单声道腿同一份换算本体（声道 0 逐位相同），交错 PCM 原样读出 |
/// | **其余**（含 `.flac` / `.ogg` / 无后缀） | [`yeban_decode::decode_path`]（symphonia） | ⭐ **保声道**：交错样本原样（与 app 的非 WAV 腿同一口径） |
///
/// ⚠ **为什么按后缀而不是按内容嗅探**：与 app 的 `decode_sample_classified` 逐字同一条
/// 理由 —— 内容嗅探会给 `.wav` 增加一次探测，并让"哪个读取器先认领"变成隐含规则；
/// 按后缀分派让"WAV 走老腿、读数逐字不变"这条**可判据的**承诺成立。
///
/// ⚠ **归一化不在本函数里**：WAV 腿的归一化在 `yeban-render`，非 WAV 腿的归一化在
/// `yeban-decode`（symphonia）；两条腿都 ⛔ 不折声道，`describe` 同形
/// （`file(<path> frames=<每声道帧数> channels=<声道数> rate=<采样率>)`，与 app 两腿同形）。
/// 声道数 >2 ⇒ [`unsupported_channel_count`] 响亮拒绝（与 app 同一条、同一句文案）。
///
/// 本函数只多做两件属于 MCP 侧的事：
/// ① **先看 `metadata.len()`** 再决定读不读（两条腿都会把整份 PCM 读进内存）；
/// ② 把读数包成 [`SampleFileReading`]（`Arc` 让同一份样本被多个音符共享）。
///
/// # Errors
///
/// 返回**人话原因**（⛔ 不是 `Fault`）：调用方按"如实回退"处理，而不是让整次调用失败。
pub fn read_sample_file(path: &Path) -> Result<SampleFileReading, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("{} ({})", path.display(), error.kind()))?;
    if metadata.is_dir() {
        return Err(format!("{} 是一个目录", path.display()));
    }
    if metadata.len() > MAX_SAMPLE_FILE_BYTES {
        return Err(format!(
            "{} 有 {} 字节, 超过单文件上限 {} 字节 (拒绝读取, ⛔ 不截断)",
            path.display(),
            metadata.len(),
            MAX_SAMPLE_FILE_BYTES
        ));
    }
    let (pcm, channels, sample_rate, describe) = if is_plain_wav_suffix(path) {
        let (pcm, channels, sample_rate, describe) =
            read_plain_wav_f32(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if channels > 2 {
            return Err(unsupported_channel_count(
                &path.display().to_string(),
                channels,
            ));
        }
        (pcm, channels, sample_rate, describe)
    } else {
        // ⭐ 立体声接线（台账 §15.8）：FLAC／OGG 等由 `yeban-decode` 按**内容**探测
        // 容器，交错样本**原样**交出（⛔ 不再 `step_by` 折声道 0 —— 那是 R315
        // 单声道口径，已被立体声样本通路取代；与 app 的 `decode_with_yeban_decode`
        // 逐条同形：声道数随 PCM 一起交出、`describe` 同形、帧数按每声道计）。
        let asset = yeban_decode::decode_path(path, &yeban_decode::DecodeOptions::default())
            .map_err(|error| format!("{}: {error}", path.display()))?;
        // `decode_path` 保证 `channels >= 1`（0 声道的布局在闸门处就被拒）。
        let channels = asset.channels();
        if channels > 2 {
            return Err(unsupported_channel_count(
                &path.display().to_string(),
                channels,
            ));
        }
        let pcm: Vec<f32> = asset.samples().to_vec();
        let describe = format!(
            "file({} frames={} channels={} rate={})",
            path.display(),
            pcm.len() / usize::from(channels.max(1)),
            channels,
            asset.sample_rate()
        );
        (pcm, channels, asset.sample_rate(), describe)
    };
    let frames = u64::try_from(pcm.len() / usize::from(channels.max(1))).unwrap_or(u64::MAX);
    Ok(SampleFileReading {
        pcm: Arc::new(pcm),
        channels,
        sample_hz: sample_rate as f32,
        frames,
        describe,
    })
}

/// 声道数 >2 的**响亮拒绝**文案（与 app 的 `sfz_load::unsupported_channel_count`
/// 同一条、同一句：引擎只支持单声道与立体声样本，多声道文件如实报失败、
/// ⛔ 不静默丢声道）。
fn unsupported_channel_count(display: &str, channels: u16) -> String {
    format!(
        "`{display}`: unsupported channel count {channels} (only mono and stereo sample files are supported)"
    )
}

/// 后缀是不是**既有 hound WAV 腿**的那一族（`wav` / `wave`，大小写不敏感）。
///
/// ⚠ 只决定**走哪条腿**，⛔ 不决定成功与否（与 app 的 `is_wav_suffix` 逐字同一条判据）。
/// ⛔ 不用内容嗅探：那会给 `.wav` 多一次读盘/探测，见 [`read_sample_file`] 的文档。
#[must_use]
pub(crate) fn is_plain_wav_suffix(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("wave")
        })
}

/// ⭐ 第五份报告 A-2：一个被引用样本的**处置**（互斥五档，按 `sample=` 有效
/// 路径登记在 [`SfzLoad::sample_dispositions`]）。
///
/// 修前引擎摊平的 `missing_sample_paths` 把三件不同的事混成一桶：文件根本
/// 不存在、文件在但没读（按需装载未触达／预算拒绝）、文件在但读不动。
/// 报告与 `missing` 口径自此只认 [`Self::NotFound`]；其余各归各档。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleDisposition {
    /// 真的读到并解码成功（进了提供表）。
    Loaded,
    /// **没读**：按需装载判定本区域不会发声而跳过，或读盘预算拒绝再读。
    /// 文件在不在、能不能读，本次都没有验证。
    NotLoaded,
    /// 读了，但**文件不存在**（内嵌腿 = 映射表无此键 / CAS 池无此资产）。
    NotFound,
    /// 文件在，但**格式不受支持**（容器认不出 / 编解码器未启用 / 位深不支持 /
    /// `.wav` 后缀装着非 WAV 内容）。
    Unsupported,
    /// 文件在、格式也认得，但**读不动**（内容损坏、超单文件字节门等）。
    Other,
    /// **沙箱拒绝**：`sample=` 路径逃逸 SFZ 根目录，读盘之前已被拦下。
    Escape,
}

impl SampleDisposition {
    /// 合并优先级（同一路径被多个区域引用时取**信息量最高**的那次结果）：
    /// 真读结果（`Loaded` 与三档失败）覆盖 `NotLoaded`；同级取先到者。
    fn rank(self) -> u8 {
        match self {
            Self::Loaded => 3,
            Self::NotFound | Self::Unsupported | Self::Other | Self::Escape => 2,
            Self::NotLoaded => 1,
        }
    }
}

/// 把一次处置记进表（按 [`SampleDisposition::rank`] 合并，见该处说明）。
fn record_sample_disposition(
    table: &mut BTreeMap<String, SampleDisposition>,
    path: String,
    disposition: SampleDisposition,
) {
    match table.get(&path) {
        Some(existing) if existing.rank() >= disposition.rank() => {}
        _ => {
            table.insert(path, disposition);
        }
    }
}

/// 文件头是不是 WAV 家族（`RIFF`/`RF64` ＋ `WAVE`；与 app 的
/// `sfz_load::looks_like_wav_family` 同一条判定）。
///
/// 只读前 12 字节；读不到 ⇒ 不是 WAV 家族。
fn looks_like_wav_family(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 12];
    if file.read_exact(&mut head).is_err() {
        return false;
    }
    (&head[0..4] == b"RIFF" || &head[0..4] == b"RF64") && &head[8..12] == b"WAVE"
}

/// ⭐ 第五份报告 A-2：把一次**读失败**归档（⛔ 不返回 `Loaded`）。
///
/// 判定顺序（与 app 的 `classify_sample_failure` / `classify_decode_failure`
/// 同一口径在本侧字符串接口上的落点）：
/// 1. 预算拒绝（`cache_get` 的两条固定文案）⇒ 根本没读 ⇒ `NotLoaded`；
/// 2. 内嵌腿的缺失文案（映射表无键 / CAS 无资产）⇒ `NotFound`；
/// 3. 解码器自己的"不支持"文案（`yeban-decode` 的容器/编解码器两条、
///    WAV 腿的位深、hound 失败且文件头不是 WAV 家族）⇒ `Unsupported`；
/// 4. 解析后路径在盘上不存在 ⇒ `NotFound`；
/// 5. 其余 ⇒ `Other`。
fn classify_failed_read(resolved: &Path, reason: &str) -> SampleDisposition {
    if reason.contains("不再读盘") || reason.contains("拒绝再读") {
        return SampleDisposition::NotLoaded;
    }
    if reason.contains("内嵌映射表里没有样本") || reason.contains("不在会话 CAS 池里")
    {
        return SampleDisposition::NotFound;
    }
    if reason.contains("unrecognized or unsupported container format")
        || reason.contains("codec not enabled in this build")
        || reason.contains("不支持的位深")
        || reason.contains("UnsupportedDepth")
        || ((reason.contains("hound 失败") || reason.contains("Hound("))
            && !looks_like_wav_family(resolved))
    {
        return SampleDisposition::Unsupported;
    }
    if !resolved.exists() {
        return SampleDisposition::NotFound;
    }
    SampleDisposition::Other
}

/// `sample=` 的路径解析：先做词法沙箱检查，再相对 SFZ 文件所在目录解析，最后
/// 对**已存在的最深祖先** canonicalize 并断言仍在 SFZ 根目录内（防符号链接逃逸）。
///
/// 绝对路径与 `..` 一律返回 [`yeban_sfz::SfzError`]，不再原样放行。
///
/// # Errors
///
/// [`yeban_sfz::SfzError::SampleAbsolutePath`] / `SampleEscape` / `SampleInvalidPath`。
pub fn resolve_sample_path(sfz_path: &Path, sample: &str) -> Result<PathBuf, yeban_sfz::SfzError> {
    // ⭐ T-FIX-444：标准库布局 `Programs/../Samples` 是合法库内相对路径；
    // 沙箱根由 `library_root_for_sfz` 提升到库根，仍由
    // `resolve_sample_under_roots` 在 canonicalize 后复核是否越出库根。
    let base = sfz_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let root = yeban_sfz::instrument::library_root_for_sfz(sfz_path);
    let normalized = normalize_sample_path(sample);
    yeban_sfz::instrument::resolve_sample_under_roots(base, &root, normalized.as_ref())
}

/// 把 SFZ 样本路径里的 Windows 分隔符 `\` 归一成 `/`（与 app 的
/// `sfz_load::normalize_sample_path` **同一份语义**、**同一份实现**）。
///
/// **零分配**地借用原字符串；只有真的含 `\` 时才分配一份归一后的副本。
#[must_use]
fn normalize_sample_path(sample: &str) -> std::borrow::Cow<'_, str> {
    if sample.contains('\\') {
        std::borrow::Cow::Owned(sample.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(sample)
    }
}

/// 归一之后，`C:/…` 形式（盘符 ＋ 分隔符）算**绝对路径** —— 即使宿主是 Unix。
///
/// 只认 `字母:` 后紧跟 `/` 的形式（`C:foo` 是盘符相对路径，不在此列）。
#[must_use]
fn is_windows_drive_absolute(sample: &Path) -> bool {
    sample.to_str().is_some_and(|text| {
        let bytes = text.as_bytes();
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
    })
}

/// 缓存里那张**路径 → 读取结果**表（`BTreeMap` ⇒ 路径字典序 ⇒ 确定性）。
type SampleEntries = BTreeMap<PathBuf, Result<SampleFileReading, String>>;

/// 一次调用里的**样本文件缓存**（去重 + 上界 + 逐条如实记账）。
///
/// 上界三条（任一命中就**停止再读**并如实标注，⛔ 不静默丢弃）：
/// ① 单个文件字节数 > [`MAX_SAMPLE_FILE_BYTES`]；② 不同文件数 > `limits.max_files`；
/// ③ 累计解码帧数 > `limits.max_frames`。②③ 由 [`SampleLimits`] 运行期给出。
#[derive(Debug, Default)]
pub struct SampleCache {
    entries: SampleEntries,
    frames_loaded: u64,
    truncated: bool,
    truncation: SampleTruncation,
    limits: SampleLimits,
}

impl SampleCache {
    /// 空缓存（用[`SampleLimits::default`]）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 空缓存，指定预算。
    #[must_use]
    pub fn with_limits(limits: SampleLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// 取一份样本（命中缓存则**不**重复读盘）。
    ///
    /// # Errors
    ///
    /// 返回**人话原因**：读盘失败、上界命中（含"已截断"）。
    pub fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        let Self {
            entries,
            frames_loaded,
            truncated,
            truncation,
            limits,
        } = self;
        cache_get(
            path,
            entries,
            frames_loaded,
            truncated,
            truncation,
            *limits,
            read_sample_file,
        )
    }

    /// 读成功的**不同**文件数。
    #[must_use]
    pub fn files_read(&self) -> usize {
        self.entries.values().filter(|entry| entry.is_ok()).count()
    }

    /// 读失败的**不同**文件数。
    #[must_use]
    pub fn files_failed(&self) -> usize {
        self.entries.values().filter(|entry| entry.is_err()).count()
    }

    /// 是否命中过任何上界。
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.truncated
    }

    /// 因上限被跳过的结构化记账（按上限分计）。
    #[must_use]
    pub const fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    /// 已解码的总帧数。
    #[must_use]
    pub const fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    /// 逐条缓存项的只读迭代（路径 → 结果；`BTreeMap` ⇒ 路径字典序 ⇒ 确定性）。
    pub fn entries_iter(
        &self,
    ) -> impl Iterator<Item = (&PathBuf, &Result<SampleFileReading, String>)> {
        self.entries.iter()
    }

    /// 逐条来源描述（成功与失败都收；顺序 = 路径字典序 ⇒ 确定性）。
    #[must_use]
    pub fn descriptions(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|(path, entry)| match entry {
                Ok(reading) => reading.describe.clone(),
                Err(reason) => format!("unreadable({path}): {reason}", path = path.display()),
            })
            .collect()
    }
}

/// 读一份样本时的**共同记账**（[`SampleCache`] 与 [`TrackSampleCache`] 共用同一份实现）。
///
/// 记账口径逐条不变：命中 ⇒ 直接返回（**不**计帧、**不**计文件数）；上界命中 ⇒
/// 记一条 `Err` 到本次调用的表里并置 `truncated`，同时在 `truncation` 里按
/// 上限分计一笔；读成功 ⇒ 累加帧数。读取本身报的失败里只有**单文件字节
/// 上限**一条属于上限命中（按 [`classify_sample_failure`] 分类记账并同样置
/// `truncated` —— 修前这条不置位，`sampleReadsTruncated` 对它恒 `false`）。
#[allow(clippy::too_many_arguments)]
fn cache_get(
    path: &Path,
    entries: &mut SampleEntries,
    frames_loaded: &mut u64,
    truncated: &mut bool,
    truncation: &mut SampleTruncation,
    limits: SampleLimits,
    read: impl FnOnce(&Path) -> Result<SampleFileReading, String>,
) -> Result<SampleFileReading, String> {
    if let Some(hit) = entries.get(path) {
        return hit.clone();
    }
    if limits.files_exhausted(entries.len()) {
        *truncated = true;
        truncation.record(TruncationCause::FileCount);
        let reason = format!(
            "已有 {} 个不同样本文件, 达到本次调用的上限 {} ⇒ 不再读盘 (⛔ 不静默截断; \
             可用实参 maxSampleFiles 提高, 0 = 不限)",
            entries.len(),
            limits.max_files
        );
        entries.insert(path.to_path_buf(), Err(reason.clone()));
        return Err(reason);
    }
    let outcome = match read(path) {
        Ok(reading) => {
            if limits.frames_exceeded(*frames_loaded, reading.frames) {
                *truncated = true;
                truncation.record(TruncationCause::FrameTotal);
                Err(format!(
                    "累计样本帧数会超过本次调用的上限 {} 帧 (已读 {}, 本文件 {} 帧), 拒绝再读 {} \
                     (⛔ 不静默截断; 可用实参 maxSampleFrames 提高, 0 = 不限)",
                    limits.max_frames,
                    *frames_loaded,
                    reading.frames,
                    path.display()
                ))
            } else {
                *frames_loaded = frames_loaded.saturating_add(reading.frames);
                Ok(reading)
            }
        }
        Err(reason) => {
            // 单文件字节上限的拒绝由读取腿自己报（文案含
            // [`SIZE_LIMIT_REASON_MARK`]）⇒ 它同样是上限命中：记账 + 置截断位。
            if let Some(cause) = classify_sample_failure(&reason) {
                *truncated = true;
                truncation.record(cause);
            }
            Err(reason)
        }
    };
    entries.insert(path.to_path_buf(), outcome.clone());
    outcome
}

/// [`load_with`] 的**只读样本视图**：让"装载"既能用一次性缓存（[`SampleCache`]），
/// 也能用一次渲染内的共享池（[`TrackSampleCache`]），而记账口径只有一份。
pub trait SampleReads {
    /// 取一份样本（命中 ⇒ **不**重复读盘）。
    ///
    /// # Errors
    ///
    /// 返回**人话原因**：读盘失败、上界命中（含"已截断"）。
    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String>;
    /// 把一条 `sample=` 解析成交给 [`SampleReads::get`] 的路径。
    ///
    /// 盘上腿（默认实现）：宿主文件系统沙箱 [`resolve_sample_path`] ——
    /// 词法检查＋`canonicalize` 后复核仍在库根内，⛔ 不动。
    ///
    /// 内嵌腿（[`EmbeddedSampleCache`] 覆盖）：容器相对口径的**词法**拼接
    /// （与保存侧 [`embedded_sample_key`] 同一条语义），⛔ 不碰文件系统、
    /// 不套用宿主沙箱 —— 内嵌样本只可能来自 CAS 映射表，折叠后的键到不了
    /// 宿主磁盘；容器路径与宿主路径的区分就落在这一个方法上（⛔ 不是
    /// "宿主上不存在就放行"）。
    ///
    /// # Errors
    ///
    /// 盘上腿：[`yeban_sfz::SfzError`]（绝对路径／逃逸／无效路径）；
    /// 内嵌腿：仅 NUL（[`yeban_sfz::SfzError::SampleInvalidPath`]），
    /// 其余键查不到时由 [`SampleReads::get`] 按缺样本响亮登记。
    fn resolve_sample(&self, sfz_path: &Path, raw: &str) -> Result<PathBuf, yeban_sfz::SfzError> {
        resolve_sample_path(sfz_path, raw)
    }
    /// 本次调用已经过的**路径 → 结果**表（装载读数的唯一来源）。
    fn entries(&self) -> &SampleEntries;
    /// 是否命中过任何上界。
    fn truncated(&self) -> bool;
    /// 因上限被跳过的结构化记账（按上限分计）。
    fn truncation(&self) -> SampleTruncation;
    /// 本次调用累计解码帧数（上界③的记账值）。
    fn frames_loaded(&self) -> u64;
    /// 这次读取用的预算（回显用；⛔ 不从常量再读一遍 —— 那样会在"调用方覆盖过"时说错话）。
    fn limits(&self) -> SampleLimits;
}

impl SampleReads for SampleCache {
    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        SampleCache::get(self, path)
    }

    fn entries(&self) -> &SampleEntries {
        &self.entries
    }

    fn truncated(&self) -> bool {
        self.truncated
    }

    fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    fn limits(&self) -> SampleLimits {
        self.limits
    }
}

/// ⭐ `#276`：**一次渲染调用内**已解码样本的共享池。
///
/// 同一份样本被**多条轨**引用 ⇒ 只解码一次（`read_sample_file` 只在池里没有时调用）。
/// ⚠ 预算（文件数 / 帧数 / 截断）**不**在池上记账 —— 它由每条轨自己的
/// [`TrackSampleCache`] 按与 [`SampleCache`] **逐条相同**的口径记账，因此
/// `SfzLoad` 的 `sampleSources` / `sampleFailures` / `sampleFramesLoaded` /
/// `sampleReadsTruncated` 与"每条轨各读一遍"时**逐字相同**。
///
/// 生命周期＝一次 `build`（渲染）；渲染结束随作用域释放，⛔ 不跨调用留存。
#[derive(Debug, Default)]
pub struct SampleStore {
    decoded: SampleEntries,
}

impl SampleStore {
    /// 空池。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 池里没有 ⇒ 真读一次并记住（成功与失败都记）；池里有 ⇒ 直接复用。
    fn read(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        if let Some(hit) = self.decoded.get(path) {
            return hit.clone();
        }
        let outcome = read_sample_file(path);
        self.decoded.insert(path.to_path_buf(), outcome.clone());
        outcome
    }

    /// 本次渲染**真的解码成功**的不同文件数（判据读数；⛔ 不是某条轨的装载读数）。
    #[must_use]
    pub fn decoded_files(&self) -> usize {
        self.decoded.values().filter(|entry| entry.is_ok()).count()
    }
}

/// 一条轨在共享池上的**预算视图**（记账口径与 [`SampleCache`] 逐条相同）。
///
/// 存在理由：池负责"同一文件只解码一次"，本类型负责"每条轨仍按自己的上限记账"——
/// 两者分开，才能既省解码、又让每条轨的读数（含截断）与修前**逐字相同**。
#[derive(Debug)]
pub struct TrackSampleCache<'a> {
    store: &'a mut SampleStore,
    entries: SampleEntries,
    frames_loaded: u64,
    truncated: bool,
    truncation: SampleTruncation,
    limits: SampleLimits,
}

impl<'a> TrackSampleCache<'a> {
    /// 在共享池上开一条轨的预算视图（[`SampleLimits::default`]）。
    #[must_use]
    pub fn new(store: &'a mut SampleStore) -> Self {
        Self::with_limits(store, SampleLimits::default())
    }

    /// 在共享池上开一条轨的预算视图，指定预算（渲染实参透传的那一份）。
    #[must_use]
    pub fn with_limits(store: &'a mut SampleStore, limits: SampleLimits) -> Self {
        Self {
            store,
            entries: SampleEntries::new(),
            frames_loaded: 0,
            truncated: false,
            truncation: SampleTruncation::default(),
            limits,
        }
    }
}

impl SampleReads for TrackSampleCache<'_> {
    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        let Self {
            store,
            entries,
            frames_loaded,
            truncated,
            truncation,
            limits,
        } = self;
        cache_get(
            path,
            entries,
            frames_loaded,
            truncated,
            truncation,
            *limits,
            |resolved| store.read(resolved),
        )
    }

    fn entries(&self) -> &SampleEntries {
        &self.entries
    }

    fn truncated(&self) -> bool {
        self.truncated
    }

    fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    fn limits(&self) -> SampleLimits {
        self.limits
    }
}

/// SFZ 装载/导出的错误码（全部取自 `ADR-0001` D25 的 20 值联集，⛔ 不发明新码）。
const CODE_IO: ErrorCode = ErrorCode::IoError;
const CODE_RANGE: ErrorCode = ErrorCode::InvalidParameterRange;
const CODE_RENDER: ErrorCode = ErrorCode::RenderFailed;

// ---------------------------------------------------------------------------
// ① yeban_load_sfz
// ---------------------------------------------------------------------------

/// 一条区域的只读摘要。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionSummary {
    /// 区域下标（文件里的顺序）。
    pub index: usize,
    /// `sample=` 的原始取值（**原样登记**；它指向的文件读到没有，见 `sample_file_state`）。
    pub sample: String,
    /// 键下限（`lokey`）。
    pub key_low: i32,
    /// 键上限（`hikey`）。
    pub key_high: i32,
    /// 力度下限（`lovel`）。
    pub velocity_low: u8,
    /// 力度上限（`hivel`）。
    pub velocity_high: u8,
    /// 根音（`pitch_keycenter`）。
    pub pitch_keycenter: i32,
    /// ⭐ 滤波类型（`fil_type` 的规范名，见 [`FilterType::name`]；缺省
    /// `lpf_2p`）。规范内 23 个值都能解析且全部有 DSP 实现
    /// （`filterImplemented` 恒为 `true`；能力报告见 [`SfzLoad::unsupported_filter_types`]）。
    pub filter_type: FilterType,
    /// ⭐ 滤波增益（`fil_gain`，dB，原样；缺省 0）。
    ///
    /// 只被 `lsh` / `hsh` / `peq` 消费；其它类型原样回显、不生效。
    pub filter_gain_db: f32,
    /// 是否由音符触发（`key=-1` 时为 `false`）。
    pub trigger_by_note: bool,
    /// 该区域是否要求循环（`loop_mode` 命中且窗口有效）——本实现**不**展开循环。
    pub loops: bool,
    /// ⭐ `sample=` 是**内建静音伪样本** `*silence`（任务单 `#218`）。
    ///
    /// 判定来自 [`Region::is_builtin_silence()`]（与引擎/app **同一份**）；为真时该区域
    /// 不读盘、不计入 `sampleFailures`、渲染时写零。
    pub builtin_silence: bool,
    /// `sample=` 指向的文件的**读取真相**：`file(<path> frames=N rate=R)`（读到了）
    /// 或 `unreadable(<path>): <原因>`（没读到 ⇒ ⚠ 只有 `yeban_render_sfz_wav` 试听
    /// 路径回退内存正弦；绑到采样器轨（`yeban_render_master`）则该轨整轨静音）；
    /// ⭐ 内建静音则是 [`BUILTIN_SILENCE_SOURCE`]（没有文件可读）。
    pub sample_file_state: String,
    /// ⭐ CC 门控（`loccN` / `hiccN` 归约后的闭区间，解析产物 [`Region::cc_gates`]
    /// 的原样抄录）。乐器初值状态（`set_ccN` 种子，未声明的 CC = 0）下初值落在
    /// 区间外的区域不会发声，见 [`CcGateCensus`]。
    pub cc_gates: Vec<CcGate>,
    /// ⭐ CC 触发门（`on_loccN` / `on_hiccN` 归约后的闭区间，解析产物
    /// [`Region::cc_triggers`] 的原样抄录；与 [`RegionSummary::cc_gates`]
    /// 同形，判定口径见解析层字段文档）。
    pub cc_triggers: Vec<CcGate>,
    /// ⭐ `amplitude` 基值（线性百分比，缺省 [`AMPLITUDE_DEFAULT_PERCENT`] = 100）。
    pub amplitude: f32,
    /// ⭐ `amplitude` 族的 CC 调制项（[`Region::cc_modulations`] 里
    /// `target == ModTarget::Amplitude` 的子集，原样抄录）。
    pub amplitude_cc_mods: Vec<CcMod>,
}

impl RegionSummary {
    fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "index": self.index,
            "sample": self.sample,
            "keyRange": [self.key_low, self.key_high],
            "velocityRange": [self.velocity_low, self.velocity_high],
            "pitchKeycenter": self.pitch_keycenter,
            "filterType": self.filter_type.name(),
            "filterImplemented": self.filter_type.is_implemented(),
            "filterGainDb": self.filter_gain_db,
            "triggerByNote": self.trigger_by_note,
            "loops": self.loops,
            "builtinSilence": self.builtin_silence,
            "sampleFileState": self.sample_file_state,
            "ccGates": self.cc_gates.iter().map(|gate| serde_json::json!({
                "cc": gate.cc,
                "lo": gate.lo,
                "hi": gate.hi,
            })).collect::<Vec<_>>(),
            "ccTriggers": self.cc_triggers.iter().map(|gate| serde_json::json!({
                "cc": gate.cc,
                "lo": gate.lo,
                "hi": gate.hi,
            })).collect::<Vec<_>>(),
            "amplitude": self.amplitude,
            "amplitudeCcMods": self.amplitude_cc_mods.iter().map(|m| serde_json::json!({
                "cc": m.cc,
                "delta": m.delta,
                "curve": m.curve,
            })).collect::<Vec<_>>(),
        })
    }
}

/// ⭐ **乐器初值状态下的门控普查**（装载期一次算清，⛔ 不是渲染期判定）。
///
/// 口径：每路控制器取乐器初值 —— 文件 `<control>` 里 `set_ccN` 声明了的取
/// 种子值，没声明的取 MIDI 缺省值 `0`。这正是离线渲染探针的种子层
/// （`CcProbe`，路线 a）与 [`DemandLoadFilter::wants`] 并入种子后的可达集
/// 在「无泳道」时的同一份状态：普查说静音的区域，就是离线渲染里（无泳道
/// 干预时）真的不会发声的区域。没有 `set_ccN` 的乐器初值全 `0`，普查结果
/// 与旧「全 0」口径逐条相同。回执键名 `silentAtDefaultCc` 是既有 wire 形状，
/// 沿用不改（其语义自路线 a 起是「乐器初值」）。
/// 一条区域在初值状态下**不可发声**，当且仅当下面两条之一成立：
///
/// - **门控（gate）**：某个 `loccN` / `hiccN` 区间不含该控制器的初值
///   （初值 `< lo` 或 `> hi`）；
/// - **振幅（amplitude）**：`amplitude` 基值 ＋ 各 `amplitude_*ccN` 调制项在
///   初值处的值（`delta × curve(初值 / 127)`，曲线解析不到的项不贡献 —— 求值走
///   `Instrument::amplitude_value_with_cc`）恰为 `0` ⇒ 有效增益 `value / 100 == 0`。
///
/// ⚠ 只写 `amplitude_ccN=100` 而基值缺省 100 的区域**不算**静音：曲线 0 在
/// `x = 0` 处为 `0` ⇒ 有效值仍是 `100`、增益恰 `1.0`（`modulation.rs` §5 的裁决）。
/// ⚠ 交叉淡化（`xfin_*` / `xfout_*`）不在本普查内：那是逐块增益，不是区域门控。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CcGateCensus {
    /// 乐器初值下不可发声的区域总数（门控与振幅的**并集**，同一区域只计一次）。
    pub silent_regions: usize,
    /// 其中因 CC 门控不含初值而静音的区域数。
    pub gate_silent_regions: usize,
    /// 其中因有效振幅为 0 而静音的区域数。
    pub amplitude_silent_regions: usize,
    /// 涉及的 CC 号（升序去重）：静音区域的门控 CC ＋ 振幅调制 CC。
    pub cc_numbers: Vec<u8>,
}

impl CcGateCensus {
    /// 回执形态（`response_data` / `preview` 的 `ccGateCensus` 键）。
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "silentAtDefaultCc": self.silent_regions,
            "byGate": self.gate_silent_regions,
            "byAmplitude": self.amplitude_silent_regions,
            "ccNumbers": self.cc_numbers,
        })
    }
}

/// `initialCc` 的回执形态：控制器号 → 值（JSON 对象键 = 十进制字符串；
/// `BTreeMap` 迭代序 = 控制器号升序，两次回执逐字一致）。
pub fn initial_cc_value(initial_cc: &BTreeMap<u8, u8>) -> serde_json::Value {
    serde_json::Value::Object(
        initial_cc
            .iter()
            .map(|(controller, value)| (controller.to_string(), serde_json::Value::from(*value)))
            .collect(),
    )
}

/// 对一整件乐器做 [`CcGateCensus`] 普查（纯函数：只读解析产物，⛔ 不碰文件系统）。
///
/// 探针 = 文件 `<control> set_ccN` 种子（未声明者 MIDI 缺省 `0`）：种子值在解析期
/// 已被限定在 `0..=127`（越界是解析错误，见 `yeban-sfz` 的 `set_cc_declaration`），
/// 因此本读数与引擎摊平的 `CcSeedTable` 逐值相同。带用户 `initialCc` 时走
/// [`cc_gate_census_seeded`]（用户值覆于文件种子之上）。
///
/// 振幅求值属主是 `yeban-sfz` 的 [`Instrument::amplitude_value_with_cc`]：
/// 公式、曲线解析与「解析不到的项不贡献」都在那一处，本普查只给探针，
/// ⛔ 不在这里自己求值曲线。
#[must_use]
pub fn cc_gate_census(instrument: &Instrument<'_>) -> CcGateCensus {
    cc_gate_census_seeded(instrument, &BTreeMap::new())
}

/// ⭐ **带用户初始 CC 的门控普查**：探针 = 生效种子值（用户初始值 ?? 文件
/// `set_ccN` 初值 ?? `0`，即 [`yeban_sfz::instrument::merged_cc_defaults`]
/// 的逐项读法）。
///
/// 装载带 `initialCc` 时，回执普查必须按**将要播种**的值算：否则会出现
/// 「摘要说静音、实际已播种发声」的矛盾。`initial_cc` 为空时**不得**走本
/// 函数（调用方走 [`cc_gate_census`]，与改前逐字一致）。
#[must_use]
pub fn cc_gate_census_seeded(
    instrument: &Instrument<'_>,
    initial_cc: &BTreeMap<u8, u8>,
) -> CcGateCensus {
    let probe = |cc: u8| {
        initial_cc
            .get(&cc)
            .copied()
            .or_else(|| instrument.cc_default(u16::from(cc)))
            .unwrap_or(0)
    };
    cc_gate_census_with_probe(instrument, &probe)
}

/// 在给定 CC 探针下对一整件乐器做 [`CcGateCensus`] 普查（纯函数：只读解析
/// 产物，⛔ 不碰文件系统）。
///
/// 门控口径：探针值落在某门控的 `[lo, hi]` 之外 ⇒ 该门控关着 ⇒ 区域计门控
/// 静音、该门控的 CC 进 `cc_numbers`。探针全 `0` 时「`0` 不在 `[lo, hi]`
/// 内」与 `lo > 0` 等价 ⇒ 与 [`cc_gate_census`] 的历史口径逐项一致；
/// 振幅口径同理（探针全 `0` 即在 CC = 0 处求值）。
fn cc_gate_census_with_probe(
    instrument: &Instrument<'_>,
    probe: &dyn Fn(u8) -> u8,
) -> CcGateCensus {
    let mut census = CcGateCensus::default();
    let mut cc_numbers: BTreeSet<u8> = BTreeSet::new();
    for region in instrument.regions() {
        let gate_hit = region
            .cc_gates
            .iter()
            .chain(&region.cc_triggers)
            .any(|gate| !(gate.lo <= probe(gate.cc) && probe(gate.cc) <= gate.hi));
        let amplitude_hit = instrument.amplitude_value_with_cc(region, probe).0 == 0.0;
        if gate_hit {
            census.gate_silent_regions += 1;
            for gate in region.cc_gates.iter().chain(&region.cc_triggers) {
                if !(gate.lo <= probe(gate.cc) && probe(gate.cc) <= gate.hi) {
                    cc_numbers.insert(gate.cc);
                }
            }
        }
        if amplitude_hit {
            census.amplitude_silent_regions += 1;
            for m in region
                .cc_modulations()
                .iter()
                .filter(|m| m.target == ModTarget::Amplitude)
            {
                cc_numbers.insert(m.cc);
            }
        }
        if gate_hit || amplitude_hit {
            census.silent_regions += 1;
        }
    }
    census.cc_numbers = cc_numbers.into_iter().collect();
    census
}

/// 一次 SFZ 装载的**已解析**产物（`plan` 的产物；`apply` 把它放进会话 registry）。
#[derive(Clone, Debug)]
pub struct SfzLoad {
    /// 会话内 instrumentId。
    pub id: u64,
    /// 磁盘路径（响应里原样回显）。
    pub path: PathBuf,
    /// 文件字节数。
    pub bytes: u64,
    /// 文件内容的 SHA-256（`AssetHash` 的文本形态）。
    pub digest: String,
    /// SFZ 原文（根文件；会话 registry 的载荷之一）。
    pub text: String,
    /// ⭐ 已展开 `#include` 的片段序列（`Some` ⇒ `parse_sources`；`None` ⇒ 纯文本
    /// `parse_text`，即根路径没有可用的 UTF-8 文件名时的既有行为）。
    pub sources: Option<Arc<[SfzSource]>>,
    /// ⭐ 容错展开时被跳过的 include（空 ⇒ 全部目标都读到了）。
    pub include_issues: Vec<IncludeIssue>,
    /// ⭐ T-FIX-2005425：成功命中的 include（含实际落盘路径与入口/Programs 基准）。
    pub include_hits: Vec<IncludeHit>,
    /// ⭐ 解析器的非致命降级 / 钳位告警（未知 opcode、越界值钳位、丢弃的段等）。
    ///
    /// `yeban-sfz` 已经把「默认不能静默」落在自己的装载报告里；这一层**原样**
    /// 带出，避免 MCP 调用方只看到 `loaded:true` 而不知道文件被降级处理过。
    pub parser_warnings: Vec<Warning>,
    /// 区域摘要（顺序 = 文件里的顺序）。
    pub regions: Vec<RegionSummary>,
    /// ⭐ **引擎摊平口径**的静音区域数（缺样本 ＋ 内建静音；任务单 `#218` 起计数、
    /// 报告缺口 `G4` 起与渲染侧对齐）。
    ///
    /// 口径与 app 的 `sfz_load::silent_region_count`、引擎 `PreparedSfz::silent_region_count`
    /// **逐条相同**：一条区域只要**不会产生采样输出**（`sample=*silence`、没声明 `sample=`、
    /// 或声明的文件读不到 / 解码失败）就计入。因此 `yeban_load_sfz` / `yeban_list_instruments`
    /// 的 `silentRegionCount` 与 `yeban_render_master` 的 `sampler.silentRegionCount`
    /// **可以直接比**（报告缺口 `G4` 修前：前者只数内建静音、后者是摊平 ⇒ 同一乐器
    /// 一个报 0、另一个报 360，正是被报告点名的矛盾）。
    ///
    /// ⚠ 正弦回退**不**改变这个计数：它只存在于 `yeban_render_sfz_wav` 试听导出路径，
    /// 采样器轨（`yeban_render_master`）缺样本就是静音（模块头第 1 条）。
    pub silent_regions: usize,
    /// ⭐ 内建静音（`sample=*silence`）的**子集**（任务单 `#218`）。
    ///
    /// 与 app 的 `builtin_silent_region_count` 同口径；`silent_regions` 已包含它。
    pub builtin_silent_regions: usize,
    /// ⭐ P1 按需装载：本次渲染因判定为不会发声而跳过解码的区域数。
    ///
    /// ⛔ 不计入 `silent_regions`：它们不是缺样本，是渲染步按本轨音符/CC 主动不读；
    /// 逐条摘要的 `sample_file_state` 登记为 `skippedDemandLoad`。
    pub skipped_regions: usize,
    /// 是否复用了已装载的同一份内容（内容寻址 ⇒ 同文本同一个 instrumentId）。
    pub reused: bool,
    /// 请求的样本侧采样率（进报告；它只用于**回退正弦**与报告口径）。
    pub sample_hz: f32,
    /// 本次装载**真的读到**的样本文件来源描述（升序；空 = 一个都没读到）。
    pub sample_sources: Vec<String>,
    /// 读失败的样本文件（`unreadable(...)` 摘要，升序）。
    pub sample_failures: Vec<String>,
    /// ⭐ 第五份报告 A-2：每个被引用样本的**处置**（键 = `sample=` 有效路径
    /// 原样字符串，与引擎摊平的去重键同一句；`BTreeMap` ⇒ 顺序确定）。
    ///
    /// 与 [`Self::sample_failures`] 在**同一次**区域遍历里产出：前者是给人看的
    /// 原因串，后者是给程序判的互斥五档（见 [`SampleDisposition`]）。
    /// `missing` 口径自此只收 [`SampleDisposition::NotFound`]。
    pub sample_dispositions: BTreeMap<String, SampleDisposition>,
    /// 是否命中过读盘上界（文件数 / 累计帧数 / 单文件字节数）。
    pub sample_reads_truncated: bool,
    /// 累计解码帧数（所有读成功的文件之和）。
    pub sample_frames_loaded: u64,
    /// ⭐ 因上限被跳过的**结构化**记账（按上限分计；全 0 ＝ 没命中过上限）。
    ///
    /// `sample_reads_truncated` 只说"截没截"，本字段说"被哪条上限、截了几个"，
    /// 回执里与 [`Self::limits`] 一起读才是完整的四要素（名＋值＋计数＋改法，
    /// 改法在 `sfzSampleBudgetTruncated` 警告与逐条 `sampleFailures` 里）。
    pub sample_truncation: SampleTruncation,
    /// ⭐ 因上限命中而静音的区域数（[`Self::silent_regions`] 中可归因于预算
    /// 的那部分；区域回路按失败原因分类计，⛔ 不含真缺文件 / 解码失败的静音）。
    pub budget_silent_regions: usize,
    /// ⭐ 本次装载**用的**预算（回显；`sampleReadsTruncated` 是不是"被这条预算"截的，
    /// 只有把它一起报出来才能判）。
    pub limits: SampleLimits,
    /// ⭐ 生效种子状态下的门控普查（[`cc_gate_census`]，装载期与摘要同一次解析算出）。
    ///
    /// 缺省普查按文件 `<control> set_ccN` 种子算（未声明者 0）；本次装载带
    /// [`Self::initial_cc`] 时，普查改走 [`cc_gate_census_seeded`]（按用户覆盖后
    /// 的生效值算），字段语义随之为「初始 CC 生效后仍不可发声的区域数」——
    /// 不得出现摘要说静音、实际已播种的矛盾。
    pub cc_census: CcGateCensus,
    /// ⭐ 用户显式初始 CC（`yeban_load_sfz.initialCc` / 预制 `cc` 段；空表 =
    /// 未给）。域校验与预制段共用 `yeban_model::preset::validate_initial_cc`。
    pub initial_cc: BTreeMap<u8, u8>,
    /// ⭐ **生效 CC 种子缺省表** = 文件 `<control> set_ccN` ⊕ 用户初始 CC
    /// （用户覆盖文件），由全仓唯一的合并实现
    /// [`yeban_sfz::instrument::merged_cc_defaults`] 在装载期算出；这正是
    /// 引擎种子表（`CcSeedTable::from_cc_defaults`）的入参形态 —— 消费侧
    /// （实时快照边界播种）读它，用户值与文件值进同一张表。
    /// `initial_cc` 为空时与文件 `cc_defaults()` 逐项相等。
    pub cc_seed_defaults: BTreeMap<u16, u8>,
}

impl SfzLoad {
    /// 装载的样本来源**汇总文案**（如实：读到就点名文件，读不到就说原因）。
    ///
    /// - 读到了至少一个文件 ⇒ `file(<第一个来源>)`（其余进 `sampleSources` 数组）；
    /// - 一个都没读到 ⇒ [`SAMPLE_SOURCE`]（内存正弦）＋**回退原因**（若有区域声明了 `sample=`）；
    ///   ⭐ **回退带适用范围**：正弦只属于 `yeban_render_sfz_wav` 试听导出路径，
    ///   绑到采样器轨后 `yeban_render_master` **不回退**（报告缺口 `G4`：不带范围时，
    ///   "in-memory-sine (回退: ...)" 会被读成"母带也有声"，而实测是整轨数字静音）；
    /// - ⭐ 只有内建静音区域、既无文件也无失败 ⇒ [`BUILTIN_SILENCE_SOURCE`]
    ///   （⛔ 不说成 `in-memory-sine` —— 那会把"按设计静音"说成"缺文件回退"）。
    #[must_use]
    pub fn sample_source(&self) -> String {
        let silence_note = if self.builtin_silent_regions > 0 {
            format!("; {} 个区域内建静音", self.builtin_silent_regions)
        } else {
            String::new()
        };
        match (self.sample_sources.first(), self.sample_failures.first()) {
            // `describe` 自己就以 `file(` 开头 ⇒ ⛔ 不再包一层 `file(...)`。
            (Some(first), _) => format!(
                "{first}{}{silence_note}",
                if self.sample_sources.len() > 1 {
                    format!("; 另 {} 个见 sampleSources", self.sample_sources.len() - 1)
                } else {
                    String::new()
                }
            ),
            (None, Some(reason)) => {
                format!("{SAMPLE_SOURCE} ({SINE_FALLBACK_SCOPE}) (回退: {reason}){silence_note}")
            }
            (None, None) if self.builtin_silent_regions > 0 => BUILTIN_SILENCE_SOURCE.to_owned(),
            (None, None) => format!("{SAMPLE_SOURCE} ({SINE_FALLBACK_SCOPE})"),
        }
    }

    /// ⭐ 第五份报告 A-2：处置 = [`SampleDisposition::NotFound`] 的样本路径
    /// （升序，去重 —— `sample_dispositions` 的键序即字典序）。
    ///
    /// 这是 `missing` 的**唯一**新口径：只有"文件不存在"进 `missing`。
    #[must_use]
    pub fn not_found_sample_paths(&self) -> Vec<String> {
        self.paths_with_disposition(SampleDisposition::NotFound)
    }

    /// ⭐ 第五份报告 A-2：处置 = [`SampleDisposition::NotLoaded`] 的样本路径
    /// （升序，去重）：文件在不在本次没有验证 —— 按需装载未触达或预算拒绝。
    #[must_use]
    pub fn not_loaded_sample_paths(&self) -> Vec<String> {
        self.paths_with_disposition(SampleDisposition::NotLoaded)
    }

    /// ⭐ T-FIX-1137：处置 = [`SampleDisposition::Escape`] 的样本路径
    /// （升序，去重）：`sample=` 原样字符串，沙箱拒绝 ⛔ 不再只落 `other`。
    #[must_use]
    pub fn escaped_sample_paths(&self) -> Vec<String> {
        self.paths_with_disposition(SampleDisposition::Escape)
    }

    /// ⭐ T-FIX-1137：读失败里**沙箱拒绝**的路径数（单位：条）。
    #[must_use]
    pub fn unreadable_escape_count(&self) -> usize {
        self.sample_dispositions
            .values()
            .filter(|d| **d == SampleDisposition::Escape)
            .count()
    }

    /// ⭐ 第五份报告 A-2：读失败两档的计数 `(unsupported, other)`（单位：路径条数）。
    #[must_use]
    pub fn unreadable_counts(&self) -> (usize, usize) {
        let unsupported = self
            .sample_dispositions
            .values()
            .filter(|d| **d == SampleDisposition::Unsupported)
            .count();
        let other = self
            .sample_dispositions
            .values()
            .filter(|d| **d == SampleDisposition::Other)
            .count();
        (unsupported, other)
    }

    fn paths_with_disposition(&self, wanted: SampleDisposition) -> Vec<String> {
        self.sample_dispositions
            .iter()
            .filter(|(_, d)| **d == wanted)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// **只读**地把原文（或已展开的片段序列）交给 `yeban-sfz` 的解析器
    /// （`plan` 与 `apply` 共用一份口径）。
    ///
    /// ⭐ `sources` 为 `Some` 时重放**同一份**片段序列 —— 否则渲染路径会把装载时
    /// 展开过的 include 悄悄丢掉（区域数变 0，音符无处可去）。
    ///
    /// # Errors
    ///
    /// 文本非法 ⇒ `INVALID_PARAMETER_RANGE` + `data.reason = "sfzParseFailed"`。
    pub fn with_instrument<R>(&self, f: impl FnOnce(&Instrument<'_>) -> R) -> Result<R, Fault> {
        parse_expanded(&self.text, self.sources.as_deref()).map(|instrument| f(&instrument))
    }

    /// ⭐ 被跳过的 `#include` 的 JSON 形态（`line` / `path` / `kind` / `tried` / `display`）。
    #[must_use]
    pub fn include_issues_value(&self) -> serde_json::Value {
        include_issues_value(&self.include_issues)
    }

    /// ⭐ T-FIX-2005425：成功命中的 `#include` 的 JSON 形态。
    ///
    /// 每条带 `from` / `line` / `path` / `resolved`（实际落盘路径）/ `base`
    /// （`entry` 或 `Programs`），装载回执据此写明“实际命中路径”。
    #[must_use]
    pub fn include_hits_value(&self) -> serde_json::Value {
        include_hits_value(&self.include_hits)
    }

    /// 经 `Programs/` 回退命中的 include 条数。
    #[must_use]
    pub fn include_fallback_count(&self) -> usize {
        self.include_hits
            .iter()
            .filter(|hit| hit.base == yeban_sfz::IncludeBase::ProgramsDirectory)
            .count()
    }

    /// ⭐ G4（`[MCP-TOOL-EXT-SFZ-LOAD]`）：样本读不到时的**非阻塞警告**。
    ///
    /// `loaded: true` 说的是"SFZ 文本解析成功、registry 注册成功"，**不**蕴含
    /// "有声音"：仓库采样是登记式（`assets/samples/manifest.json` 的 `policy`，
    /// 9.371 GiB 不随包分发），按 `instruments[].repo` + `pin` 外取后才会读到文件。
    /// 一个样本文件都读不到时，`status` 仍是 `success` —— 若没有这条警告，
    /// 调用方就只能从 `sampleFailures` 数组里自己数出"整轨绝对静音"。
    /// 因此口径与 `domain/render.rs` 的 `silent_sources_warning` 同型：
    /// 点名数量、给例子、说清后果（采样器轨**没有**正弦回退，见模块头第 1 条 ⚠）、
    /// ⛔ 不自动修、⛔ 不阻断。
    ///
    /// ⚠ **只数非预算失败**：因上限被跳过的文件不在这条里数 —— 它们在盘上、
    /// 不是缺失，本条的 hint（照 manifest 外取）对它们是**误导**；那一类由
    /// [`Self::budget_truncation_warning`] 单独点名（改法是抬预算，不是补文件）。
    #[must_use]
    pub fn samples_warning(&self) -> Option<serde_json::Value> {
        let failures: Vec<&String> = self
            .sample_failures
            .iter()
            .filter(|failure| classify_sample_failure(failure).is_none())
            .collect();
        if failures.is_empty() {
            return None;
        }
        let all_unreadable = self.sample_sources.is_empty();
        Some(serde_json::json!({
            "code": "sfzSamplesUnreadable",
            "severity": "warning",
            "blocking": false,
            "count": failures.len(),
            "allSamplesUnreadable": all_unreadable,
            "examples": failures.iter().take(5).copied().cloned().collect::<Vec<_>>(),
            "hint": format!(
                "SFZ 定义解析并注册成功（`loaded:true` 说的只是这件事），但 {} 个样本文件读不到{}\
                 。把这件乐器绑到采样器轨（`setTrackSampler`）后 `yeban_render_master` 会**整轨数字静音**\
                 —— 采样器路径没有正弦回退（`yeban_render_sfz_wav` 的回退只覆盖那条导出路径）。\
                 官方仓库按登记式策略**不随包分发**采样字节：请照 `assets/samples/manifest.json` 里\
                 `instruments[].repo` + `pin`（或 `archive.url`）自行拉取，并按每条 `sha256` 校验后\
                 放到 SFZ `sample=` 相对路径解析得到的位置。\
                 ⛔ 本工具不下载、不代生成采样，音频一个字节都没造。",
                failures.len(),
                if all_unreadable { "（全部 —— 绑轨渲染即绝对静音）" } else { "" },
            ),
        }))
    }

    /// ⭐ 样本被**预算上限**跳过时的**非阻塞警告**（与 [`Self::samples_warning`] 同型）。
    ///
    /// 与 `sfzSamplesUnreadable` 的分工：那条管"文件不在 / 读不出"，这条管
    /// "文件在盘上、但本次预算装不下"。四要素必须齐：**命中哪个上限**
    /// （逐条 `hits`：名 ＋ 本次生效值）、**被跳过的文件数**（按上限分计）、
    /// **因此静音的区域数**（`silentRegions`）、**改法**（`maxSampleFiles` /
    /// `maxSampleFrames` 提高或 0=不限；单文件上限是格式护栏，须切小/转码）。
    /// ⛔ 不阻断、⛔ 不自动改预算。
    #[must_use]
    pub fn budget_truncation_warning(&self) -> Option<serde_json::Value> {
        if !self.sample_truncation.any() {
            return None;
        }
        let truncation = self.sample_truncation.to_value(self.limits);
        let mut parts: Vec<String> = Vec::new();
        if self.sample_truncation.files_at_file_limit > 0 {
            parts.push(format!(
                "文件数上限 maxSampleFiles={} 跳过 {} 个文件",
                self.limits.max_files, self.sample_truncation.files_at_file_limit
            ));
        }
        if self.sample_truncation.files_at_frame_limit > 0 {
            parts.push(format!(
                "帧数上限 maxSampleFrames={} 跳过 {} 个文件",
                self.limits.max_frames, self.sample_truncation.files_at_frame_limit
            ));
        }
        if self.sample_truncation.files_over_size_limit > 0 {
            parts.push(format!(
                "单文件上限 {} 字节拒绝 {} 个文件",
                MAX_SAMPLE_FILE_BYTES, self.sample_truncation.files_over_size_limit
            ));
        }
        Some(serde_json::json!({
            "code": "sfzSampleBudgetTruncated",
            "severity": "warning",
            "blocking": false,
            "filesSkipped": self.sample_truncation.total_files(),
            "filesSkippedByFileLimit": self.sample_truncation.files_at_file_limit,
            "filesSkippedByFrameLimit": self.sample_truncation.files_at_frame_limit,
            "filesRejectedBySizeLimit": self.sample_truncation.files_over_size_limit,
            "silentRegions": self.budget_silent_regions,
            "sampleLimits": self.limits.to_value(),
            "hits": truncation["hits"].clone(),
            "hint": format!(
                "本次装载有 {} 个样本文件被**预算上限**跳过（{}），{} 个区域因此静音\
                 —— 采样器轨没有正弦回退，这些区域在母带里就是数字静音。\
                 文件本身在盘上、不是缺失：传 `maxSampleFiles` / `maxSampleFrames` 提高上限\
                 （`0` = 不限）即可全量装载；单文件上限是格式护栏、不可经参数修改，\
                 超限文件须切小或转码后再装载。⛔ 本警告不阻断：解析与注册已成功。",
                self.sample_truncation.total_files(),
                parts.join("；"),
                self.budget_silent_regions,
            ),
        }))
    }

    /// ⭐ 乐器初值下有区域不发声时的**非阻塞警告**（与 [`Self::samples_warning`] 同型）。
    ///
    /// `loaded: true` 只说解析与注册成功；分层选奏法的库（`loccN` 分层）在初值层
    /// 之外的区域**本来就不发声** —— 这不是错误，但调用方若不知道，就会把
    /// "没声"误诊成装载失败。因此普查非 0 时点名：数量、原因分计、涉及的 CC 号，
    /// 以及怎么让它发声（注入 `MidiCc` 泳道；泳道值覆于 `set_ccN` 种子之上）。
    /// ⛔ 不阻断、⛔ 不自动改。
    #[must_use]
    pub fn cc_gate_warning(&self) -> Option<serde_json::Value> {
        if self.cc_census.silent_regions == 0 {
            return None;
        }
        Some(serde_json::json!({
            "code": "sfzCcGatedSilence",
            "severity": "warning",
            "blocking": false,
            "count": self.cc_census.silent_regions,
            "byGate": self.cc_census.gate_silent_regions,
            "byAmplitude": self.cc_census.amplitude_silent_regions,
            "ccNumbers": self.cc_census.cc_numbers,
            "hint": format!(
                "该乐器有 {} 个区域在乐器初值下不发声（门控 {} 个、振幅 {} 个；涉及 CC {:?}）\
                 ：这些区域要求控制器离开初值（`<control> set_ccN` 种子，未声明者为 0）才发声。\
                 需要 CC 校准 —— 给工程加对应的 `MidiCc` 自动化泳道（泳道值覆于种子之上）。\
                 ⛔ 这不是装载失败：解析与注册已成功，本警告不阻断任何操作。",
                self.cc_census.silent_regions,
                self.cc_census.gate_silent_regions,
                self.cc_census.amplitude_silent_regions,
                self.cc_census.cc_numbers,
            ),
        }))
    }

    /// 解析器逐条降级 / 钳位告警的 JSON 形态（`sfzParserWarning`）。
    ///
    /// `display` 是 `yeban-sfz` 的逐字诊断；`detail` 是调试形态（含行号与
    /// 结构化字段），两者都不改写、不吞掉任何一条。
    #[must_use]
    pub fn parser_warnings_value(&self) -> Vec<serde_json::Value> {
        self.parser_warnings
            .iter()
            .map(|warning| {
                serde_json::json!({
                    "code": "sfzParserWarning",
                    "severity": "warning",
                    "blocking": false,
                    "display": warning.to_string(),
                    "detail": format!("{warning:?}"),
                    "hint": "解析器对这份 SFZ 的某条声明做了降级或钳位；按 display 修正文件后重新装载。⛔ 不是装载失败，但⛔ 也不代表文件被原样执行。",
                })
            })
            .collect()
    }

    /// 本次装载的全部非阻塞警告（解析器降级/钳位 ＋ 样本读不到 ＋ 预算截断 ＋ CC 门控普查，顺序固定）。
    #[must_use]
    pub fn all_warnings(&self) -> Vec<serde_json::Value> {
        let mut warnings: Vec<serde_json::Value> = self.parser_warnings_value();
        if let Some(warning) = self.samples_warning() {
            warnings.push(warning);
        }
        if let Some(warning) = self.budget_truncation_warning() {
            warnings.push(warning);
        }
        if let Some(warning) = self.cc_gate_warning() {
            warnings.push(warning);
        }
        warnings
    }

    /// ⭐ **能力报告**（T-FIX-278）：规范内但本仓**未实现**的 `fil_type`。
    ///
    /// 逐类型聚合（类型名 → 区域下标，BTreeMap ⇒ 名字升序、下标升序；下标即
    /// `regionDetails[].index`）。空 ⇒ 全部类型都有 DSP 实现（T-FIX-2006225
    /// 起 23 个全部实现，本函数恒为空；机制保留供未来新增类型复用）。
    ///
    /// ⚠ **这些区域照样装载**（解析成功、采样/包络照旧），只有滤波器**直通**
    /// —— 本函数的作用是让调用方知道"这个类型没生效"，⛔ 不是第二条失败通道。
    /// 修前这 12 个规范值直接 `InvalidOption` ⇒ **整份乐器无法装载**（ISS
    /// ISS-MWU4GFOJ-47EAFF 的病根）：合法 SFZ 文件不该因为用了规范类型而全盘拒绝。
    #[must_use]
    pub fn unsupported_filter_types(&self) -> Vec<serde_json::Value> {
        let mut by_type: std::collections::BTreeMap<&'static str, Vec<usize>> =
            std::collections::BTreeMap::new();
        for region in &self.regions {
            if !region.filter_type.is_implemented() {
                by_type
                    .entry(region.filter_type.name())
                    .or_default()
                    .push(region.index);
            }
        }
        by_type
            .into_iter()
            .map(|(name, regions)| {
                serde_json::json!({
                    "type": name,
                    "regionCount": regions.len(),
                    "regions": regions,
                    "supported": false,
                    "hint": format!(
                        "fil_type={name} 是 SFZ 规范值，但本仓尚未实现该滤波器拓扑 ⇒ 这些区域的滤波**直通**（采样与包络照常发声）；导入前请改用已实现类型，或在混音侧补等效 EQ。"
                    ),
                })
            })
            .collect()
    }

    /// 真调用响应的 `data`。
    #[must_use]
    pub fn response_data(&self) -> serde_json::Value {
        let mut data = serde_json::json!({
            "loaded": true,
            "instrumentId": self.id,
            "path": self.path.display().to_string(),
            "bytes": self.bytes,
            "sha256": self.digest,
            "regions": self.regions.len(),
            "silentRegionCount": self.silent_regions,
            "builtinSilentRegionCount": self.builtin_silent_regions,
            "regionDetails": self.regions.iter().map(RegionSummary::to_value).collect::<Vec<_>>(),
            "includeIssues": self.include_issues_value(),
            "includeIssueCount": self.include_issues.len(),
            "includeHits": self.include_hits_value(),
            "includeFallbackCount": self.include_fallback_count(),
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleFilesReadCount": self.sample_sources.len(),
            "sampleFilesFailedCount": self.sample_failures.len(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleFramesLoaded": self.sample_frames_loaded,
            "sampleLimits": self.limits.to_value(),
            "sampleTruncation": self.sample_truncation.to_value(self.limits),
            "budgetSilentRegionCount": self.budget_silent_regions,
            "sampleHz": self.sample_hz,
            "ccGateCensus": self.cc_census.to_value(),
            "warnings": self.all_warnings(),
            "sessionScoped": true,
            "contentAddressed": true,
            "reused": self.reused,
        });
        // ⭐ T-FIX-278：规范内未实现的 fil_type 在这里**显式点名**（只在命中时
        // 出现，免得给普通回执添噪声）；T-FIX-2006225 起 23 个全部实现、恒为空，
        // 机制保留供未来新增类型复用。
        let unsupported = self.unsupported_filter_types();
        if !unsupported.is_empty() {
            data["unsupportedFilterTypes"] = serde_json::Value::Array(unsupported);
        }
        // ⭐ 用户初始 CC 只在非空时回显（不带参装载的回执与改前逐字一致）；
        // 复用登记时回报的是**登记时**的那份（与 `path` / `sampleHz` 同口径）。
        if !self.initial_cc.is_empty() {
            data["initialCc"] = initial_cc_value(&self.initial_cc);
        }
        data
    }

    /// `dryRun` 预览：同一批实测数字 + `wouldRegister`（**不注册**）。
    #[must_use]
    pub fn preview(&self) -> serde_json::Value {
        let mut data = serde_json::json!({
            "path": self.path.display().to_string(),
            "bytes": self.bytes,
            "sha256": self.digest,
            "regions": self.regions.len(),
            "silentRegionCount": self.silent_regions,
            "builtinSilentRegionCount": self.builtin_silent_regions,
            "regionDetails": self.regions.iter().map(RegionSummary::to_value).collect::<Vec<_>>(),
            "includeIssues": self.include_issues_value(),
            "includeIssueCount": self.include_issues.len(),
            "includeHits": self.include_hits_value(),
            "includeFallbackCount": self.include_fallback_count(),
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleFilesReadCount": self.sample_sources.len(),
            "sampleFilesFailedCount": self.sample_failures.len(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleFramesLoaded": self.sample_frames_loaded,
            "sampleLimits": self.limits.to_value(),
            "sampleTruncation": self.sample_truncation.to_value(self.limits),
            "budgetSilentRegionCount": self.budget_silent_regions,
            "sampleHz": self.sample_hz,
            "ccGateCensus": self.cc_census.to_value(),
            "warnings": self.all_warnings(),
            "wouldRegister": {
                "instrumentId": self.id,
                "sessionScoped": true,
                "contentAddressed": true,
                "reused": self.reused,
            },
        });
        let unsupported = self.unsupported_filter_types();
        if !unsupported.is_empty() {
            data["unsupportedFilterTypes"] = serde_json::Value::Array(unsupported);
        }
        if !self.initial_cc.is_empty() {
            data["initialCc"] = initial_cc_value(&self.initial_cc);
        }
        data
    }
}

/// 解析 SFZ 文本（**纯文本模式**：`#include` 被忽略，既有行为）。
///
/// 装载路径用 `parse_expanded`（带已展开的片段序列）；本函数只保留给
/// "手里只有文本"的调用方，⛔ 不要在装载路径上用它（那会把 include 悄悄丢掉）。
///
/// # Errors
///
/// 文本非法 ⇒ `INVALID_PARAMETER_RANGE` + `data.reason = "sfzParseFailed"`。
pub fn parse(text: &str) -> Result<Instrument<'_>, Fault> {
    parse_expanded(text, None)
}

/// 只解析 SFZ（含 `#include` 展开）并取出**声明样本路径**，⛔ 不读样本字节。
///
/// 给 `yeban_list_presets` 的样本可用状态用：这里只要“声明了哪些文件”，
/// 再由调用方 stat；⛔ 不走 [`load`]（那会把整包样本解码一遍，列表不该付这个成本）。
///
/// # Errors
///
/// SFZ 读不到 / 非 UTF-8 / 语法错 / include 循环等 ⇒ [`Fault`]。
pub(crate) fn declared_sample_paths(sfz_path: &Path) -> Result<Vec<String>, Fault> {
    let bytes = super::store::read_bounded(sfz_path, 16 * 1024 * 1024, "SFZ 文件")
        .map_err(|error| Fault::io_msg(format!("读取 SFZ 文件: {error:?}")))?;
    let text = String::from_utf8(bytes).map_err(|error| {
        Fault::invalid_param_msg(format!(
            "SFZ 文件不是合法 UTF-8 文本 (validUpTo={})",
            error.utf8_error().valid_up_to()
        ))
    })?;
    let Some((sources, _issues, _hits)) = resolve_include_sources(&text, sfz_path)? else {
        let instrument = parse(&text)?;
        return Ok(instrument
            .regions()
            .iter()
            .filter(|region| !region.is_builtin_silence())
            .map(|region| region.sample_path().into_owned())
            .filter(|sample| !sample.trim().is_empty())
            .collect());
    };
    let instrument = parse_expanded(&text, Some(&sources))?;
    Ok(instrument
        .regions()
        .iter()
        .filter(|region| !region.is_builtin_silence())
        .map(|region| region.sample_path().into_owned())
        .filter(|sample| !sample.trim().is_empty())
        .collect())
}

/// T-FIX-661：从 SFZ（**含 `#include` 展开**）提取独占组关系，返回
/// `(off_by, 触发键集, 受害键集)`。
///
/// 与 `yeban-engine` 的 `SfzInstrument::load_with_includes` 同源：
/// `IncludeResolver` 展开 `#include` 后 `parse_sources` 解析片段序列 —— 独占组
/// 往往写在被包含文件里（如 karoryfer 鼓组的 `mappings/hihat_14_map.sfz` 用
/// `$htclstkey`=42 / `off_by=10`，受害键 56 在另一被包含文件），纯文本
/// `parse_text` 会忽略 `#include` ⇒ 漏报。
///
/// 返回 owned 键集，避开 `SfzSource` 的借用生命周期。`keys_of` 口径与渲染期
/// `check_choke_groups_not_split` 的 `lokey..=hikey` / key mask 一致。
///
/// # Errors
///
/// 读盘失败 / 非 UTF-8 / include 循环 / 解析失败 ⇒ [`Fault`]（由调用方决定
/// 是响亮拒绝还是交给渲染期守卫兜底）。
pub(crate) fn choke_group_keys(sfz_path: &Path) -> Result<Vec<ChokeGroupKeys>, Fault> {
    let bytes = super::store::read_bounded(sfz_path, 16 * 1024 * 1024, "SFZ 文件")
        .map_err(|error| Fault::io_msg(format!("读取 SFZ 文件: {error:?}")))?;
    let text = String::from_utf8(bytes).map_err(|error| {
        Fault::invalid_param_msg(format!(
            "SFZ 文件不是合法 UTF-8 文本 (validUpTo={})",
            error.utf8_error().valid_up_to()
        ))
    })?;
    let keys_of = |lokey: i32, hikey: i32| -> Vec<u8> {
        (lokey.max(0)..=hikey.min(127))
            .map(|key| u8::try_from(key).unwrap_or(u8::MAX))
            .collect()
    };
    let collect = |instrument: &yeban_sfz::Instrument<'_>| -> Vec<ChokeGroupKeys> {
        let mut groups = Vec::new();
        for region in instrument.regions() {
            let off_by = region.off_by;
            if off_by == 0 {
                continue;
            }
            let trigger_keys = keys_of(region.lokey, region.hikey);
            let mut victim_keys = Vec::new();
            for victim in instrument.regions() {
                if victim.group == off_by {
                    victim_keys.extend(keys_of(victim.lokey, victim.hikey));
                }
            }
            groups.push((off_by, trigger_keys, victim_keys));
        }
        groups
    };
    let Some((sources, _issues, _hits)) = resolve_include_sources(&text, sfz_path)? else {
        return Ok(collect(&parse_expanded(&text, None)?));
    };
    Ok(collect(&parse_expanded(&text, Some(&sources))?))
}

/// 解析根文本或**已展开的片段序列**（本模块唯一的解析入口）。
///
/// `Some(sources)` ⇒ `parse_sources`（跨片段状态延续，`#include` 真的进来了）；
/// `None` ⇒ `parse_text`（纯文本，既有行为）。
///
/// # Errors
///
/// 解析器拒绝（语法 / 行超长 / 警告上限等）⇒ `INVALID_PARAMETER_RANGE`
/// + `data.reason = "sfzParseFailed"`。
fn parse_expanded<'a>(
    text: &'a str,
    sources: Option<&'a [SfzSource]>,
) -> Result<Instrument<'a>, Fault> {
    let limits = ParseLimits::default();
    match sources {
        Some(sources) => parse_sources(sources, &limits),
        None => parse_text(text, &limits),
    }
    .map_err(|error| sfz_fault(&error))
}

/// 把 `yeban-sfz` 的错误映射成 MCP 的领域错误（码取自 D25 联集，⛔ 不发明新码）。
///
/// 循环 include 也走这条：`error` 的 `Display` 是
/// `include cycle detected at ...` ⇒ 调用方拿得到逐字原因。
fn sfz_fault(error: &yeban_sfz::SfzError) -> Fault {
    Fault::domain_with_data(
        CODE_RANGE,
        format!("SFZ 文本被解析器拒绝: {error}"),
        serde_json::json!({
            "reason": "sfzParseFailed",
            "parser": format!("{error:?}"),
        }),
    )
}

/// 一次 include 展开的结果：片段序列 ＋ 被跳过的 include ＋ 实际命中记录
/// （`None` ⇒ 纯文本模式）。
type ResolvedIncludeSources = (Vec<SfzSource>, Vec<IncludeIssue>, Vec<IncludeHit>);

/// T-FIX-661：一个 SFZ 独占组 `(off_by, 触发键集, 受害键集)`。
type ChokeGroupKeys = (u32, Vec<u8>, Vec<u8>);

/// ⭐ 在**装载期**展开 `#include`（任务单 `#208`）。
///
/// 与 `yeban-engine` 的 `SfzInstrument::load_with_includes` 走**同一份** `yeban-sfz`
/// 实现：`IncludeResolver` 做沙箱 + 环检测 + 容错展开，`parse_sources` 解析片段序列。
/// 本函数只补两件 MCP 侧的事：
/// ① 由**根文件路径**推出基准目录与 entry（`path.parent()` / `path.file_name()`）；
/// ② 把错误映射成 [`Fault`]。
///
/// 返回 `None` ⇒ 路径没有可用的 UTF-8 文件名（例如以 `..` 结尾的怪路径）⇒ 调用方
/// 退回纯文本模式（`parse_text` 的既有行为），⛔ 不因为一个无法定位的文件名让装载失败。
///
/// # Errors
///
/// 循环 / 超深 / 超文件数 / 沙箱逃逸 / 被包含文件非 UTF-8 ⇒ [`Fault`]
/// （`INVALID_PARAMETER_RANGE` + `sfzParseFailed`）。**缺失的目标不是错误**。
fn resolve_include_sources(
    text: &str,
    path: &Path,
) -> Result<Option<ResolvedIncludeSources>, Fault> {
    let base_dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let Some(entry) = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|entry| !entry.is_empty())
    else {
        return Ok(None);
    };
    let limits = ParseLimits::default();
    let resolver = IncludeResolver::new(base_dir, limits).map_err(|error| sfz_fault(&error))?;
    let resolution = resolver
        .resolve_text_lossy(entry, text)
        .map_err(|error| sfz_fault(&error))?;
    Ok(Some((
        resolution.sources,
        resolution.issues,
        resolution.hits,
    )))
}

/// `include_issues` 的 JSON 形态（`line` / `path` / `kind` / `tried` / `display`）。
fn include_hits_value(hits: &[IncludeHit]) -> serde_json::Value {
    serde_json::Value::Array(
        hits.iter()
            .map(|hit| {
                serde_json::json!({
                    "from": hit.from,
                    "line": hit.line,
                    "path": hit.path,
                    "resolved": hit.resolved,
                    "base": match hit.base {
                        yeban_sfz::IncludeBase::EntryDirectory => "entry",
                        yeban_sfz::IncludeBase::ProgramsDirectory => "Programs",
                    },
                })
            })
            .collect(),
    )
}

fn include_issues_value(issues: &[IncludeIssue]) -> serde_json::Value {
    serde_json::Value::Array(
        issues
            .iter()
            .map(|issue| {
                serde_json::json!({
                    "line": issue.line,
                    "path": issue.path,
                    "kind": match issue.kind {
                        IncludeIssueKind::NotFound => "notFound",
                        IncludeIssueKind::NoMatch => "noMatch",
                    },
                    "tried": issue.tried,
                    "display": issue.to_string(),
                })
            })
            .collect(),
    )
}

/// 解析 `maxSampleFiles` / `maxSampleFrames` 两个预算实参（两个工具共用同一份口径）。
///
/// 形状规则（与工具面其余整数实参同一条纪律）：
/// - 缺键 / `null` ⇒ `None` ⇒ 用[`SampleLimits::default`]；
/// - 整数 `>= 0`（`0` ＝ **不限**）⇒ 覆盖；
/// - 负数 / 非整数 / 布尔 / 字符串 ⇒ `INVALID_PARAMETER_RANGE`（⛔ 不静默钳制）。
///
/// # Errors
///
/// 两个键任一不是非负整数 ⇒ `INVALID_PARAMETER_RANGE`（带 `field` 与 `received`）。
pub fn parse_sample_limits(
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Result<SampleLimits, Fault> {
    let read = |field: &'static str| -> Result<Option<u64>, Fault> {
        match arguments.get(field) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
                Fault::domain_with_data(
                    CODE_RANGE,
                    format!("`{field}` 必须是非负整数 (0 = 不限), 实际收到 {number}"),
                    serde_json::json!({ "field": field, "received": number.to_string() }),
                )
            }),
            Some(other) => Err(Fault::domain_with_data(
                CODE_RANGE,
                format!("`{field}` 必须是非负整数 (0 = 不限), 实际收到 {other}"),
                serde_json::json!({ "field": field, "received": other.to_string() }),
            )),
        }
    };
    let max_files = read("maxSampleFiles")?.map(|value| {
        // `usize` 在 32 位宿主上比 u64 窄 ⇒ 用 try_from 而不是 as（⛔ 不静默截断）。
        usize::try_from(value).unwrap_or(usize::MAX)
    });
    let max_frames = read("maxSampleFrames")?;
    Ok(SampleLimits::resolve(max_files, max_frames))
}

/// 解析 `yeban_load_sfz` 的实参（**只做形状校验**，读文件在 [`load`] 里）。
///
/// # 相对路径（⭐ 补丁 `P1`）
///
/// `path` 为**相对路径**时，按 [`super::render::resolve_sampler_path`] 的**四档**解析
/// （工程目录 ⇒ 采样库根 ⇒ 仓库根 ⇒ cwd），与 `yeban_render_master` 说同一句话。
/// 修前这里只 `PathBuf::from(path)`，随后直接 `fs::metadata` —— 于是"哪条路径算数"
/// 在工具面有**两套**答案：装载要绝对、渲染要相对；而
/// `docs/SFZ_SAMPLE_ACQUISITION.md` 教的正是在工程里存 `assets/samples/<乐器>/…`
/// 这种相对形态。
///
/// 三条纪律：
///
/// - **绝对路径⛔ 不过四档**：原样返回，前序调用逐字节不变（严格扩张）；
/// - **四档都不中⛔ 不报错**：仍返回原样路径，由 [`load`] / [`plan_load_sfz`] 以既有
///   的 `sfzReadFailed` 报告 —— 错误码与 `data.reason` 的形状不变，只是 `path`
///   现在可能已被解析成绝对路径；
/// - `project_dir` 为 `None`（没打开工程）⇒ 少掉"工程目录"一档，其余三档照试。
///
/// # Errors
///
/// 缺 `path` / 空 `path` / `sampleHz` 非有限正数 ⇒ `INVALID_PARAMETER_RANGE`。
pub fn parse_load_arguments(
    arguments: &serde_json::Map<String, serde_json::Value>,
    project_dir: Option<&std::path::Path>,
) -> Result<(PathBuf, f32), Fault> {
    let path = arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Fault::domain(CODE_RANGE, "`path` 必须是字符串 (SFZ 文件路径)"))?;
    if path.is_empty() {
        return Err(Fault::domain(CODE_RANGE, "`path` 不得为空串"));
    }
    let sample_hz = match arguments.get("sampleHz") {
        None => DEFAULT_SAMPLE_HZ,
        Some(value) => {
            let hz = value.as_f64().ok_or_else(|| {
                Fault::domain(
                    CODE_RANGE,
                    format!("`sampleHz` 必须是数字, 实际收到 {value}"),
                )
            })? as f32;
            if !hz.is_finite() || hz <= 0.0 {
                return Err(Fault::domain(
                    CODE_RANGE,
                    format!("`sampleHz` 必须是有限正数 (Hz), 实际收到 {hz}"),
                ));
            }
            hz
        }
    };
    Ok((resolve_load_path(path, project_dir), sample_hz))
}

/// 解析 `yeban_load_sfz` 的可选 `initialCc`（用户初始 CC：控制器号 → 值）。
///
/// 校验分工照 `MidiCc` 自动化写入口的先例（形状层 / 模型层两段）：
/// - **形状层（本函数）**：必须是 JSON 对象；键必须是十进制整数字符串，
///   值必须是整数；键或值装不进 `u8`（负数 / 非整数 / `> 255`）⇒ 在这里
///   响亮拒绝，`data` 带 `{field, controller, value}` 便于定位；
/// - **域层（共享实现）**：键/值落在 `128..=255`（装得进 `u8`、不在 MIDI
///   CC 域 `0..=127` 内）⇒ 交全仓唯一的域校验
///   `yeban_model::preset::validate_initial_cc` 拒绝（与预制 `cc` 段同一份），
///   ⛔ 不在这里再写一份、⛔ 不钳位。
///
/// 未给 / `null` ⇒ 空表（不播种任何用户值，行为与改前逐字一致）。
///
/// # Errors
///
/// 非对象、键非十进制整数、值非整数或装不进 `u8`、键/值越出 CC 域。
pub fn parse_initial_cc(
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Result<BTreeMap<u8, u8>, Fault> {
    let Some(raw) = arguments.get("initialCc") else {
        return Ok(BTreeMap::new());
    };
    if raw.is_null() {
        return Ok(BTreeMap::new());
    }
    let Some(object) = raw.as_object() else {
        return Err(Fault::domain_with_data(
            CODE_RANGE,
            format!("`initialCc` 必须是对象（控制器号 → 值），实际收到 {raw}"),
            serde_json::json!({ "field": "initialCc", "value": raw }),
        ));
    };
    let mut out: BTreeMap<u8, u8> = BTreeMap::new();
    for (key, value) in object {
        let controller: u64 = key.parse().map_err(|_| {
            Fault::domain_with_data(
                CODE_RANGE,
                format!("`initialCc` 的键必须是十进制控制器号，实际收到 `{key}`"),
                serde_json::json!({ "field": "initialCc", "controller": key }),
            )
        })?;
        if controller > u64::from(u8::MAX) {
            return Err(Fault::domain_with_data(
                CODE_RANGE,
                format!("`initialCc` 的控制器号 {controller} 装不进 u8（形状上界 255）"),
                serde_json::json!({ "field": "initialCc", "controller": controller }),
            ));
        }
        let Some(number) = value.as_u64() else {
            return Err(Fault::domain_with_data(
                CODE_RANGE,
                format!("`initialCc` 中控制器 {controller} 的值必须是整数，实际收到 {value}"),
                serde_json::json!({
                    "field": "initialCc",
                    "controller": controller,
                    "value": value,
                }),
            ));
        };
        if number > u64::from(u8::MAX) {
            return Err(Fault::domain_with_data(
                CODE_RANGE,
                format!(
                    "`initialCc` 中控制器 {controller} 的值 {number} 装不进 u8（形状上界 255）"
                ),
                serde_json::json!({
                    "field": "initialCc",
                    "controller": controller,
                    "value": number,
                }),
            ));
        }
        out.insert(controller as u8, number as u8);
    }
    // 域层：与预制 `cc` 段共用同一份校验（128..=255 在这里响亮拒绝）。
    yeban_model::preset::validate_initial_cc(&out).map_err(|error| {
        Fault::domain_with_data(
            CODE_RANGE,
            format!("`initialCc` 域校验失败：{error}"),
            serde_json::json!({ "field": "initialCc" }),
        )
    })?;
    Ok(out)
}

/// `path` → **真的存在**的那份文件；解析不出（四档都不中）⇒ 原样返回。
///
/// 与 [`super::render::resolve_sampler_path`] 是**同一个函数**（⛔ 不复制候选表）：
/// 后者在绝对路径 / 四档都不中时返回 `Fault`，这里把它翻成"原样"，因为装载失败
/// 的报告职责在 [`load`]，本函数只管"能不能先换成一份找得到的路径"。
fn resolve_load_path(raw: &str, project_dir: Option<&std::path::Path>) -> PathBuf {
    // ⚠ `resolve_sampler_path` 收的是**工程文件**的路径、内部取 `parent()` 当"工程目录"。
    // 所以这里要**补一个文件名**再交过去 —— 直接传目录会再被削一层（实测：传
    // `/x/projects` ⇒ 候选变成 `/x/assets/samples/…`，工程目录那一档整个失效）。
    // 没有活跃工程时给一个不存在的相对名 ⇒ `parent()` 为空 ⇒ 跳过该档。
    let anchor = match project_dir {
        Some(dir) => dir.join("__active_project__.yeban"),
        None => PathBuf::from("__no_project__"),
    };
    match super::render::resolve_sampler_path(raw, &anchor) {
        Ok(resolved) => resolved,
        Err(_) => PathBuf::from(raw),
    }
}

/// 装载一份 SFZ：读文件 ⇒ SHA-256 ⇒ 解析 ⇒ 区域摘要。
///
/// **只读**：不写盘、不改工程。`assign_id` 由调用方（`Domain`）按已有的 registry 决定。
/// `limits` 是这一次装载的样本读取预算（[`SampleLimits`]；实参
/// `maxSampleFiles` / `maxSampleFrames` 由调用方解析后传进来）。
///
/// # Errors
///
/// - `IO_ERROR`：文件不存在 / 是目录 / 读失败；
/// - `INVALID_PARAMETER_RANGE`：非 UTF-8 文本，或 SFZ 文本被解析器拒绝。
pub fn load(
    path: &Path,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    limits: SampleLimits,
    initial_cc: &BTreeMap<u8, u8>,
) -> Result<SfzLoad, Fault> {
    let mut cache = SampleCache::with_limits(limits);
    load_with(
        path, sample_hz, assign_id, reused, &mut cache, None, initial_cc,
    )
    .map(|(load, _)| load)
}

/// 绑定预检的轻量探针：只读 SFZ 文本、样本路径与文件头，不解码样本帧。
///
/// 这是 [`load`] 的**只看头**兄弟：SFZ 读取/`#include` 展开/区域解析走同一套设施，
/// 但逐区域只拒绝"路径解析失败、文件不存在/不是文件、格式不支持、文件头读不动"，
/// 不调用 [`read_sample_file`]，因此不产生 PCM、不占 [`SampleLimits`] 的帧/文件预算。
/// 被预算截断或未触达的情形在这里不存在，也就不会把"没读"误报成"没有"。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzProbe {
    /// 读不到的样本，按 `sample=` 原样字符串去重。
    pub issues: Vec<SfzProbeIssue>,
}

/// 一条轻量探针失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzProbeIssue {
    /// `Region::sample_path()` 的有效路径原样串。
    pub sample: String,
    /// 失败分类（与 [`SampleDisposition`] 的三个失败态同义）。
    pub reason: ProbeIssueReason,
    /// 人读细节；含样本路径，供回执点名。
    pub detail: String,
}

/// 轻量探针的失败分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeIssueReason {
    /// 路径解析后目标文件不存在。
    Missing,
    /// 容器/编解码/位深/声道数不在本仓支持范围。
    Unsupported,
    /// 文件在，但文件头读不动或无法判定格式。
    Unreadable,
}

impl ProbeIssueReason {
    /// 绑定/保存回执里的既有 reason 词。
    #[must_use]
    pub const fn warning_reason(self) -> &'static str {
        match self {
            Self::Missing => "sample_missing",
            Self::Unsupported => "sample_unsupported",
            Self::Unreadable => "sample_unreadable",
        }
    }
}

/// 只读文件头地预检一份 SFZ 的全部有效样本路径。
///
/// 无需求过滤器：绑定动作没有"本次会不会发声"的信息，必须覆盖所有区域；
/// 但仍不进入帧解码。`*silence` 与空 `sample=` 照旧跳过。
///
/// # Errors
///
/// SFZ 本身读不到、不是 UTF-8、`#include` 循环/越界或解析失败 —— 与 [`load`] 同。
pub fn probe_samples(path: &Path) -> Result<SfzProbe, Fault> {
    let document = read_sfz_document(path)?;
    let instrument = match document.resolution.as_ref() {
        Some((sources, _, _)) => parse_expanded(&document.text, Some(sources.as_slice())),
        None => parse_expanded(&document.text, None),
    }?;
    let mut issues: BTreeMap<String, SfzProbeIssue> = BTreeMap::new();
    for region in instrument.regions() {
        if region.is_builtin_silence() {
            continue;
        }
        let sample = region.sample_path();
        if sample.trim().is_empty() {
            continue;
        }
        let raw = sample.into_owned();
        let probe = match resolve_sample_path(path, &raw) {
            Err(error) => Err((
                ProbeIssueReason::Unreadable,
                format!("rejected({raw}): {error}"),
            )),
            Ok(resolved) => probe_sample_header(&resolved).map_err(|(reason, detail)| {
                (
                    reason,
                    format!("unreadable({}): {detail}", resolved.display()),
                )
            }),
        };
        if let Err((reason, detail)) = probe {
            issues.entry(raw.clone()).or_insert(SfzProbeIssue {
                sample: raw,
                reason,
                detail,
            });
        }
    }
    Ok(SfzProbe {
        issues: issues.into_values().collect(),
    })
}

/// 单个样本文件的文件头探针。
///
/// WAV 后缀走 [`probe_plain_wav`]（与 [`read_sample_file`] 的 WAV 腿同源）；
/// 其余走 [`yeban_decode::probe_path`]（与 [`read_sample_file`] 的 symphonia 腿同源）。
/// 两者都不读样本帧。无法判定格式一律落 `Unreadable`，⛔ 不静默当可用。
fn probe_sample_header(path: &Path) -> Result<(), (ProbeIssueReason, String)> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        let reason = if error.kind() == std::io::ErrorKind::NotFound {
            ProbeIssueReason::Missing
        } else {
            ProbeIssueReason::Unreadable
        };
        (reason, error.to_string())
    })?;
    if metadata.is_dir() {
        return Err((
            ProbeIssueReason::Unreadable,
            "是一个目录, 不是样本文件".to_owned(),
        ));
    }
    if metadata.len() > MAX_SAMPLE_FILE_BYTES {
        return Err((
            ProbeIssueReason::Unreadable,
            format!(
                "文件超过单样本上限 {} bytes（实际 {}）",
                MAX_SAMPLE_FILE_BYTES,
                metadata.len()
            ),
        ));
    }
    if is_plain_wav_suffix(path) {
        return match probe_plain_wav(path) {
            Ok(probe) if probe.channels <= 2 => Ok(()),
            Ok(probe) => Err((
                ProbeIssueReason::Unsupported,
                format!("不支持的声道数 {}（只支持 1/2 声道）", probe.channels),
            )),
            Err(WavError::UnsupportedDepth(bits)) => Err((
                ProbeIssueReason::Unsupported,
                format!("不支持的 WAV 位深 {bits}"),
            )),
            Err(error) => {
                // 与 [`classify_failed_read`] 同一条分流：`.wav` 头不是 RIFF/WAVE
                // ⇒ 格式不支持；RIFF/WAVE 头但内容锁死 ⇒ 文件不可读。
                if looks_like_wav_family(path) {
                    Err((ProbeIssueReason::Unreadable, error.to_string()))
                } else {
                    Err((ProbeIssueReason::Unsupported, error.to_string()))
                }
            }
        };
    }
    match probe_media_header(path) {
        Ok(probe) if probe.channels <= 2 => Ok(()),
        Ok(probe) => Err((
            ProbeIssueReason::Unsupported,
            format!("不支持的声道数 {}（只支持 1/2 声道）", probe.channels),
        )),
        Err(
            DecodeError::UnsupportedFormat
            | DecodeError::UnsupportedCodec { .. }
            | DecodeError::TooManyStreamChannels { .. },
        ) => Err((
            ProbeIssueReason::Unsupported,
            "格式/编解码不受支持".to_owned(),
        )),
        Err(DecodeError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Err((ProbeIssueReason::Missing, error.to_string()))
        }
        Err(error) => Err((ProbeIssueReason::Unreadable, error.to_string())),
    }
}

/// 提供表的一行：`sample=` 的**原样字符串** ＋ 该文件的读取结果（读不到 ⇒ `Err`）。
///
/// ⭐ `#276`：这张表由 [`load_with`] 在同一次解析里产出，供引擎摊平使用。
pub type SampledProviderEntry = (String, Result<SampleFileReading, String>);

/// 引擎摊平用的**提供表**（按区域首见顺序、按 `sample=` 原样字符串去重）。
pub type SampledProviderTable = Vec<SampledProviderEntry>;

/// [`load`] 的**共享样本池 ＋ 提供表**版本（⭐ `#276`）。
///
/// ⭐ P1 按需装载：渲染步的命中区域判定器。
///
/// 只供渲染路径（[`load_with`] 的 `wanted` 参数）使用：按本轨的音符与 CC 状态，
/// 判断一条 SFZ 区域在本次离线渲染里会不会发声。判定**逐条复刻引擎自己的选择语义**
/// （`SfzVoicePool::trigger_note` ＋ `flatten_regions` 的摊平门控），⛔ 不是按音高估算：
///
/// - **通道**：采样器路径不传通道，摊平固定通道 `1` ⇒ 区域必须含通道 `1`。
/// - **键位切换**（摊平期 `last=None`、`down≡false` 时的 `keyswitch_ok`）：`sw_down` ⇒ 永假；
///   `sw_last` 有值且与 `sw_default` 不等（含无缺省）⇒ 假；`sw_up` 不挡；无门控 ⇒ 过。
/// - **CC 门控**：离线探针来自本轨 `MidiCc` 泳道 ＋ 宏级联 ＋ 本乐器自带的 `set_ccN`
///   种子（`CcProbe` 的种子层，路线 a —— 推翻 `#112` 的「种子只进实时会话」旧口径，
///   Wang 2026-11-14 裁决）。种子在本构造器之外并入（[`Self::with_cc_seeds`]，
///   装载点拿到解析产物时调用；本构造器不读文件），优先级与探针组表一致：
///   **有有效泳道／级联的控制器以泳道可达集为准，种子不并入；没有泳道的控制器
///   以种子值 `(v, v)` 为可达集；两者都没有的控制器恒 `(0, 0)`**。
///   **没有条目不等于控制器不可达**：MIDI CC 的缺省值是 `0`，所以无条目时每一路
///   控制器都按 `(0, 0)` 参与门控判定 —— 含 `0` 的区间（例如 `hicc105=63`、
///   `locc1=0 hicc1=127`）照常发声，不含 `0` 的区间（例如 `locc105=64`）在没有
///   种子与泳道时不发声。有泳道的控制器取值落在「曲线值域 ＋ 宏偏移值域」内
///   （`value_at` 首末保持、段内插值 ⇒ 值恒在点值域内；宏偏移 ＝ 各路
///   `depth × 宏曲线值` 之和）。CC 门控一控制器一门 ⇒ 逐门区间交集判定是精确的
///   （各控制器取值独立选取）。
///
///   ⚠ 修前这一条写的是「无有效探针 ⇒ 门控区域一律不发声」。实测后果：`locc/hicc`
///   分层选奏法的库（`cithara-barbarica` 的 `locc105=64`/`hicc105=63`、
///   `aliexpress-erhu`、`ixox-flute` 的 `locc$F1_ART=0 hicc$F1_ART=42`）在没有 CC 泳道
///   的工程里被**整件判死** —— 渲染回执是 `samples=0`、`silent=全部区域`、
///   `missing=[全部样本]`，而同一个 sfz 走 `yeban_load_sfz` 却逐条 `file(... frames=…)`。
///   这就是「编辑器里能试听、渲染出来整轨没声」的根因。
/// - **音符匹配**：键/力度范围（`trigger_by_note == false` 即 `key=-1` ⇒ 永不命中）＋ trigger 族。
///   `Attack`/`First`/`Legato` 走 note-on 掩码；`First` 要求 `held == 0`（轨内首个音符起音时
///   恒成立 ⇒ 只要有匹配音符就计入，多算安全）；`Legato` 要求 `held > 0`（至少两个音符
///   才可能 ⇒ 音符总数 `< 2` 时排除，多算安全）；`Release`/`ReleaseKey` 族当前引擎无
///   note-off 样本触发入口，但按任务要求保守计入（匹配音符即命中，多算安全）。
/// - **超集安全**：静音摆放、概率音符、循环重复、超 `MAX_NOTES_PER_TRACK` 丢弃的音符
///   一律照常计入 —— 它们至多让过滤器多读文件，⛔ 绝不会让可发声区域被漏掉。
///   轮询变体（`seq_*`）不在区域判定里：同一音高的全部变体按同一音符命中 ⇒ 全计入。
///
/// 构造只读工程模型（音符、泳道、宏映射），⛔ 不碰文件系统、不解码。
#[derive(Clone)]
pub struct DemandLoadFilter {
    /// 本轨全部 MIDI 音符的 `(pitch, velocity)`（含静音摆放的音符，见超集安全）。
    notes: Vec<(u8, u8)>,
    /// 本轨音符总数（`Legato` 门控用）。
    total_notes: usize,
    /// 每路控制器的离线探针可达整数区间 `[lo, hi]`（已 clamp 到 `0..=127`）。
    /// 无条目的控制器恒 `0`（与「没有探针」同一条缺省，见 `wants` 的 CC 分支）。
    /// 经 [`Self::with_cc_seeds`] 并入种子后，无泳道控制器的条目是种子值 `(v, v)`。
    cc_reachable: BTreeMap<u8, (u8, u8)>,
}

impl DemandLoadFilter {
    /// 从真实工程与本轨身份构造判定器。
    #[must_use]
    pub fn from_project_track(project: &YebanProjectV1, track: EntityId) -> Self {
        let mut notes = Vec::new();
        if let Some(track_v3) = project.tracks.get(&track) {
            for placement in track_v3.clips.values() {
                if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                    && let ClipContent::Midi { notes: midi_notes } = &entry.content
                {
                    for note in midi_notes.values() {
                        notes.push((note.pitch, note.velocity));
                    }
                }
            }
        }
        let total_notes = notes.len();
        // 本轨 MidiCc 泳道的曲线值域（`read_enabled` 且有点 ⇒ 有效；否则不算曲线）。
        let mut curve_range: BTreeMap<u8, (f32, f32)> = BTreeMap::new();
        // 宏级联到本轨 MidiCc 目标的偏移值域（`depth × 宏曲线值` 之和；逐控制器累加）。
        let mut cascade_range: BTreeMap<u8, (f32, f32)> = BTreeMap::new();
        // 宏级联是否非零（`CcProbe::is_zero` 口径：全部点都 `0.0` ⇒ 级联为零）。
        let mut cascade_nonzero: BTreeSet<u8> = BTreeSet::new();
        if let Some(track_v3) = project.tracks.get(&track) {
            for (target, lane) in &track_v3.automation_lanes {
                if let AutomationTarget::MidiCc {
                    track_id,
                    controller,
                    ..
                } = target
                    && *track_id == track
                    && *controller <= 127
                    && lane.read_enabled
                    && !lane.points.is_empty()
                {
                    let mut lo = f32::MAX;
                    let mut hi = f32::MIN;
                    for point in lane.points.values() {
                        lo = lo.min(point.value);
                        hi = hi.max(point.value);
                    }
                    curve_range.insert(*controller, (lo, hi));
                }
            }
        }
        // 宏级联扫描与 `MacroCascade::for_target` 同口径：全部音轨的 `Macro` 泳道
        // （`read_enabled` 且有点）→ 所属宏参数的映射 → 目标是本轨 MidiCc 且 `depth != 0`。
        for track_v3 in project.tracks.values() {
            for (lane_target, lane) in &track_v3.automation_lanes {
                let AutomationTarget::Macro {
                    track_id: macro_track_id,
                    macro_index,
                } = lane_target
                else {
                    continue;
                };
                if !lane.read_enabled || lane.points.is_empty() {
                    continue;
                }
                let Some(macro_track) = project.tracks.get(macro_track_id) else {
                    continue;
                };
                let Some(macro_param) = macro_track.macros.get(*macro_index) else {
                    continue;
                };
                let mut lo = f32::MAX;
                let mut hi = f32::MIN;
                let mut any_nonzero = false;
                for point in lane.points.values() {
                    lo = lo.min(point.value);
                    hi = hi.max(point.value);
                    any_nonzero |= point.value != 0.0;
                }
                for mapping in &macro_param.mappings {
                    if let AutomationTarget::MidiCc {
                        track_id,
                        controller,
                        ..
                    } = mapping.target
                        && track_id == track
                        && controller <= 127
                        && mapping.depth != 0.0
                    {
                        let (off_lo, off_hi) =
                            cascade_range.entry(controller).or_insert((0.0, 0.0));
                        let a = mapping.depth * lo;
                        let b = mapping.depth * hi;
                        *off_lo += a.min(b);
                        *off_hi += a.max(b);
                        if any_nonzero {
                            cascade_nonzero.insert(controller);
                        }
                    }
                }
            }
        }
        let mut cc_reachable: BTreeMap<u8, (u8, u8)> = BTreeMap::new();
        let controllers: BTreeSet<u8> = curve_range
            .keys()
            .copied()
            .chain(cascade_range.keys().copied())
            .collect();
        for controller in controllers {
            let has_curve = curve_range.contains_key(&controller);
            let has_cascade = cascade_nonzero.contains(&controller);
            // `CcProbe::new` 的取舍：曲线 present 或级联非零 ⇒ 该控制器进探针；
            // 否则该控制器不在探针里（探针存在时恒 `0`，见 `wants` 的缺省分支）。
            if !has_curve && !has_cascade {
                continue;
            }
            let (mut raw_lo, mut raw_hi) = if has_curve {
                curve_range[&controller]
            } else {
                (0.0, 0.0)
            };
            if has_cascade {
                let (off_lo, off_hi) = cascade_range[&controller];
                raw_lo += off_lo;
                raw_hi += off_hi;
            }
            let lo = raw_lo.clamp(0.0, 127.0).round() as u8;
            let hi = raw_hi.clamp(0.0, 127.0).round() as u8;
            cc_reachable.insert(controller, (lo, hi));
        }
        Self {
            notes,
            total_notes,
            cc_reachable,
        }
    }

    /// 并入一份乐器自带的 `set_ccN` 种子表（`Instrument::cc_defaults()`），返回新判定器。
    ///
    /// 并集口径与 `CcProbe` 的组表**逐条一致**（泳道赢）：`cc_reachable` 已有条目
    /// （＝该控制器有有效泳道／宏级联）的控制器**不动**；没有条目的控制器若有
    /// 种子 `(cc, v)`（`cc ≤ 127`；域外声明不进 CC 域，与 `CcSeedTable` 同口径），
    /// 插入 `(v, v)` —— 探针在该控制器上恒读种子值，可达集就是单点。
    /// 空种子表 ⇒ 返回的判定器与 `self` 逐字段相同（无 `set_ccN` 的工程装载
    /// 行为与接线前一致）。
    #[must_use]
    pub fn with_cc_seeds(&self, defaults: &BTreeMap<u16, u8>) -> Self {
        let mut next = self.clone();
        for (cc, value) in defaults {
            // CC 域只有 0..=127：域外声明（`set_cc200` 等）不进可达集，
            // 与引擎侧 `CcSeedTable` 的「只计数、不进表」同口径。
            if *cc <= 127 {
                let cc = u8::try_from(*cc).expect("≤127 必能进 u8");
                next.cc_reachable.entry(cc).or_insert((*value, *value));
            }
        }
        next
    }

    /// 该区域在本次离线渲染里会不会发声（见结构体文档的语义逐条）。
    #[must_use]
    pub fn wants(&self, region: &Region<'_>) -> bool {
        // 通道：摊平固定通道 1。
        if region.lochan > 1 || region.hichan < 1 {
            return false;
        }
        // 键位切换摊平规则（`keyswitch_ok(None, |_| false)`）。
        if region.sw_down.is_some() {
            return false;
        }
        if let Some(expected) = region.sw_last
            && region.sw_default != Some(expected)
        {
            return false;
        }
        // CC 门控。⚠ 无条目（无泳道、无种子）时**不是**"一律不发声"：MIDI CC 的缺省值是 0，
        // `locc/hicc` 的常见写法正是「0..63 一层、64..127 另一层」，缺省 0 落在第一层。
        // 修前这里 `if !probe_exists { return false }` 把整件库判死（见结构体文档）。
        // ⭐ `on_loccN`/`on_hiccN` 触发门与 CC 门控同一条可达集判定：
        // 可达区间与触发区间不交 ⇒ 该区域在本轨永不触发，不装其样本。
        for gate in region.cc_gates.iter().chain(&region.cc_triggers) {
            let (lo, hi) = self.cc_reachable.get(&gate.cc).copied().unwrap_or((0, 0));
            if hi < gate.lo || lo > gate.hi {
                return false;
            }
        }
        // `key=-1` 的区域不被任何音符触发。
        if !region.trigger_by_note {
            return false;
        }
        let key_vel_hit = self.notes.iter().any(|&(pitch, velocity)| {
            i32::from(pitch) >= region.lokey
                && i32::from(pitch) <= region.hikey
                && velocity >= region.lovel
                && velocity <= region.hivel
        });
        if !key_vel_hit {
            return false;
        }
        match region.trigger {
            Trigger::Attack | Trigger::First | Trigger::Release | Trigger::ReleaseKey => true,
            // `Legato` 要求起音时已有别的音符按住 ⇒ 至少两个音符才可能。
            Trigger::Legato => self.total_notes >= 2,
        }
    }
}

/// 磁盘 SFZ 的原文、字节数、摘要与 `#include` 展开结果。
struct SfzDocument {
    text: String,
    byte_len: u64,
    digest: String,
    resolution: Option<ResolvedIncludeSources>,
}

/// 读一份磁盘 SFZ 并展开 `#include`（只读文本，⛔ 不碰样本）。
fn read_sfz_document(path: &Path) -> Result<SfzDocument, Fault> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        Fault::domain_with_data(
            CODE_IO,
            format!("读 SFZ 文件失败: {} ({error})", path.display()),
            serde_json::json!({
                "reason": "sfzReadFailed",
                "path": path.display().to_string(),
                "ioError": error.kind().to_string(),
            }),
        )
    })?;
    if metadata.is_dir() {
        return Err(Fault::domain_with_data(
            CODE_IO,
            format!("SFZ 路径是一个目录, 不是文件: {}", path.display()),
            serde_json::json!({
                "reason": "sfzPathIsDirectory",
                "path": path.display().to_string(),
            }),
        ));
    }
    let bytes = super::store::read_bounded_io(path, 16 * 1024 * 1024).map_err(|error| {
        Fault::domain_with_data(
            CODE_IO,
            format!("读 SFZ 文件失败: {} ({error})", path.display()),
            serde_json::json!({
                "reason": "sfzReadFailed",
                "path": path.display().to_string(),
                "ioError": error.kind().to_string(),
            }),
        )
    })?;
    // ⚠ `String::from_utf8` 而不是 `from_utf8_lossy`：把非法字节**静默**换成 U+FFFD
    // 之后解析器会看到一份"看起来合法"的文本，区域数可能凭空变多 —— 那是发明输入。
    let text = String::from_utf8(bytes.clone()).map_err(|error| {
        Fault::domain_with_data(
            CODE_RANGE,
            format!("SFZ 文件不是合法 UTF-8 文本: {}", path.display()),
            serde_json::json!({
                "reason": "sfzNotUtf8",
                "path": path.display().to_string(),
                "validUpTo": error.utf8_error().valid_up_to(),
            }),
        )
    })?;
    let digest = AssetHash::of_bytes(&bytes).as_str().to_owned();
    // ⭐ `#208`：先把 `#include` 展开（缺失只记一条、循环/超深报错），再解析片段序列。
    let resolution = resolve_include_sources(&text, path)?;
    Ok(SfzDocument {
        text,
        byte_len: metadata.len(),
        digest,
        resolution,
    })
}

/// 与 [`load`] 在**同一次解析**里多产出一件东西：引擎摊平要的那张
/// `(sample= 的**原样字符串**, 读取结果)` 表 —— 按区域首见顺序、按原样字符串去重，
/// 跳过内建静音（`*silence`）与空 `sample=`。于是渲染路径
/// ⛔ 不必为了这张表再解析一遍（修前 `prepare_sampler_track` 会再开一次
/// `with_instrument`），也 ⛔ 不必再解码一遍（修前每次渲染自建一个 [`SampleCache`]）。
///
/// 读盘与预算仍由 `cache`（[`SampleReads`]）记账：传 [`SampleCache`] ⇒ 与 [`load`]
/// **完全同一条**；传 [`TrackSampleCache`] ⇒ 多轨共享已解码 PCM，而每条轨的记账
/// （文件数 / 帧数 / 截断）逐条不变。
///
/// # Errors
///
/// 与 [`load`] 相同。
pub fn load_with(
    path: &Path,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    cache: &mut dyn SampleReads,
    wanted: Option<&DemandLoadFilter>,
    initial_cc: &BTreeMap<u8, u8>,
) -> Result<(SfzLoad, SampledProviderTable), Fault> {
    let document = read_sfz_document(path)?;
    load_with_resolved(
        document.text,
        document.byte_len,
        document.digest,
        path,
        document.resolution,
        sample_hz,
        assign_id,
        reused,
        cache,
        wanted,
        initial_cc,
    )
}

/// [`load_with`] 与 [`load_with_embedded`] 共用的装载体：SFZ 文本已在手里，
/// 只差 `#include` 展开结果与样本来源（盘上缓存 / 内嵌 CAS 缓存）。
///
/// `sfz_path` 的双重身份：① `#include` 基准目录与 `sample=` 解析的锚点
/// （盘上腿 = 磁盘路径，解析走宿主沙箱 [`resolve_sample_path`]；内嵌腿 =
/// 绑定路径原样，解析走容器相对口径 [`resolve_embedded_sample_path`] ——
/// 拼出的就是内嵌映射表的键，⛔ 不得对绑定路径套用宿主文件系统的
/// `canonicalize` 逃逸判定，见 T-FIX-2005350）；② `SfzLoad.path` 的回显值。
/// 内嵌腿调用方必须保证 `resolution` 是 `None`（无 `#include`，见
/// [`load_with_embedded`]），⛔ 不能把绑定路径交给磁盘解析器去找 include 文件。
#[allow(clippy::too_many_arguments)]
fn load_with_resolved(
    text: String,
    byte_len: u64,
    digest: String,
    sfz_path: &Path,
    resolution: Option<ResolvedIncludeSources>,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    cache: &mut dyn SampleReads,
    wanted: Option<&DemandLoadFilter>,
    initial_cc: &BTreeMap<u8, u8>,
) -> Result<(SfzLoad, SampledProviderTable), Fault> {
    // ---- 逐区域**真读** `sample=<path>`（有界；读不到如实回退，⛔ 不让装载失败）----
    // ⭐ `#218`：`sample=*silence` **⛔ 不读盘**（它不是文件）—— 区域状态记内建静音，
    // ⛔ 不进 `sampleFailures`。判定只有一份：`yeban-sfz` 的 `Region::is_builtin_silence()`。
    // ⭐ 报告缺口 `G4`：静音计数按**引擎摊平口径**（缺样本 ＋ 内建静音），与
    // `yeban_render_master` 的 `sampler.silentRegionCount` 同一个含义 —— 修前这里只数
    // 内建静音，同一份"40 个样本全读不到"的乐器会被报成 0，而渲染侧报 360。
    let (
        regions,
        silent_regions,
        builtin_silent_regions,
        skipped_regions,
        sample_sources,
        sample_failures,
        sample_dispositions,
        sample_reads_truncated,
        sample_frames_loaded,
        sample_truncation,
        budget_silent_regions,
        provider,
        cc_census,
        cc_seed_defaults,
        parser_warnings,
    ) = {
        let instrument = match resolution.as_ref() {
            Some((sources, _, _)) => parse_expanded(&text, Some(sources.as_slice())),
            None => parse_expanded(&text, None),
        }?;
        let parser_warnings = instrument.warnings().to_vec();
        // ⭐ set_ccN 离线播种（路线 a）：需求过滤器的 CC 可达集在这里并入本乐器的
        // 种子表 —— 与探针的种子层同一次解析、同一个来源（`cc_defaults()`），
        // 装载侧与渲染侧自此读同一份初值（泳道赢的优先级在 `with_cc_seeds` 里）。
        let wanted_owned;
        let wanted = match wanted {
            Some(filter) => {
                wanted_owned = filter.with_cc_seeds(instrument.cc_defaults());
                Some(&wanted_owned)
            }
            None => None,
        };
        // ⭐ CC 门控普查与摘要在**同一次解析**里算（⛔ 不为普查再解析一遍）。
        // 带用户初始 CC 时普查按**生效种子**算（[`cc_gate_census_seeded`]），
        // 不带时走缺省口径 —— 与改前逐字一致。
        let cc_census = if initial_cc.is_empty() {
            cc_gate_census(&instrument)
        } else {
            cc_gate_census_seeded(&instrument, initial_cc)
        };
        // ⭐ 生效种子表在同一次解析里算出（唯一合并实现，用户覆盖文件）。
        let cc_seed_defaults =
            yeban_sfz::instrument::merged_cc_defaults(instrument.cc_defaults(), initial_cc);
        let mut regions: Vec<RegionSummary> = Vec::new();
        // ⭐ `#276`：提供表在**同一次**区域遍历里产出（⛔ 第二遍解析的替代品）。
        let mut provider: SampledProviderTable = Vec::new();
        let mut provider_seen: BTreeSet<String> = BTreeSet::new();
        // ⭐ 第五份报告 A-2：样本处置表与区域遍历同一次产出（见
        // [`SampleDisposition`]）；键 = `sample_path()` 有效路径原样字符串。
        let mut dispositions: BTreeMap<String, SampleDisposition> = BTreeMap::new();
        let mut rejected_sample_failures: Vec<String> = Vec::new();
        let mut silent_regions = 0usize;
        let mut builtin_silent_regions = 0usize;
        let mut skipped_regions = 0usize;
        // ⭐ 因上限命中而静音的区域数（失败原因按
        // [`classify_sample_failure`] 分类；真缺文件不计）。
        let mut budget_silent_regions = 0usize;
        for (index, region) in instrument.regions().iter().enumerate() {
            let mut summary = summarize(index, region);
            // ⭐ P1 按需装载：判定器说本区域在本次渲染里不会发声 ⇒ 跳过解码。
            // 不进提供表（引擎摊平按路径查表 ⇒ 缺项即 `NO_SAMPLE`，即静音）、
            // 不占预算、不计静音（它不是缺样本，是主动不读）。
            if let Some(filter) = wanted
                && !filter.wants(region)
            {
                summary.sample_file_state = "skippedDemandLoad".to_owned();
                skipped_regions += 1;
                // ⭐ 第五份报告 A-2：被跳过的样本记 `NotLoaded`（与"文件不存在"
                // 分开；同一路径若在别的区域真读过，合并时以真读结果为准）。
                // 内建静音不是文件 ⇒ 不记。
                if !summary.builtin_silence {
                    let path = region.sample_path();
                    if !path.trim().is_empty() {
                        record_sample_disposition(
                            &mut dispositions,
                            path.into_owned(),
                            SampleDisposition::NotLoaded,
                        );
                    }
                }
                regions.push(summary);
                continue;
            }
            // 本条区域会不会产生采样输出（引擎摊平口径）：内建静音 / 没声明 `sample=` /
            // 声明的文件读不到 ⇒ 静音；读到了 ⇒ 有声。
            let silent = if summary.builtin_silence {
                builtin_silent_regions += 1;
                summary.sample_file_state = BUILTIN_SILENCE_SOURCE.to_owned();
                true
            } else {
                // ⚠ 读盘用**有效路径**（`sample_path()` 会拼 `default_path=`）；
                // 内建静音的判定用**原值**（上面 `builtin_silence`，`#217` 的裁决）。
                let sample = region.sample_path();
                if sample.trim().is_empty() {
                    summary.sample_file_state = "noSampleOpcode".to_owned();
                    true
                } else {
                    let raw_path = sample.into_owned();
                    // ⭐ T-FIX-2005350：解析口径由缓存类型决定 —— 盘上腿走宿主沙箱，
                    // 内嵌腿走容器相对口径（`SampleReads::resolve_sample`），⛔ 不再
                    // 对内嵌绑定路径套用宿主文件系统的 `canonicalize` 逃逸判定。
                    match cache.resolve_sample(sfz_path, &raw_path) {
                        Err(error) => {
                            // 沙箱拒绝不是「文件不存在」：它在**读盘之前**就被拦下，
                            // 必须同时进区域状态与 `sampleFailures`，不能静默回退。
                            summary.sample_file_state =
                                format!("rejected(samplePathOutsideRoot): {error}");
                            rejected_sample_failures.push(format!("rejected({raw_path}): {error}"));
                            record_sample_disposition(
                                &mut dispositions,
                                raw_path.clone(),
                                SampleDisposition::Escape,
                            );
                            if provider_seen.insert(raw_path.clone()) {
                                provider.push((
                                    raw_path,
                                    Err(format!("rejected(samplePathOutsideRoot): {error}")),
                                ));
                            }
                            true
                        }
                        Ok(resolved) => {
                            let outcome = cache.get(&resolved);
                            // ⭐ 提供表的键是 `sample_path()` 的**原样字符串**（含 `default_path=`
                            // 前缀、⛔ 不规范化）—— 与引擎摊平的去重键同一句。
                            if provider_seen.insert(raw_path.clone()) {
                                provider.push((raw_path.clone(), outcome.clone()));
                            }
                            match outcome {
                                Ok(reading) => {
                                    summary.sample_file_state = reading.describe;
                                    // ⭐ 第五份报告 A-2：处置记账（键与提供表同一句）。
                                    record_sample_disposition(
                                        &mut dispositions,
                                        raw_path.clone(),
                                        SampleDisposition::Loaded,
                                    );
                                    false
                                }
                                Err(reason) => {
                                    if classify_sample_failure(&reason).is_some() {
                                        budget_silent_regions += 1;
                                    }
                                    summary.sample_file_state =
                                        format!("unreadable({}): {reason}", resolved.display());
                                    // ⭐ 第五份报告 A-2：失败按可判别理由归档
                                    // （不存在 / 格式不支持 / 读不动 / 预算未读）。
                                    record_sample_disposition(
                                        &mut dispositions,
                                        raw_path.clone(),
                                        classify_failed_read(&resolved, &reason),
                                    );
                                    true
                                }
                            }
                        }
                    }
                }
            };
            if silent {
                silent_regions += 1;
            }
            regions.push(summary);
        }
        let mut sample_sources: Vec<String> = cache
            .entries()
            .values()
            .filter_map(|entry| entry.as_ref().ok().map(|reading| reading.describe.clone()))
            .collect();
        sample_sources.sort_unstable();
        let mut sample_failures: Vec<String> = cache
            .entries()
            .iter()
            .filter_map(|(path, entry)| {
                entry
                    .as_ref()
                    .err()
                    .map(|reason| format!("unreadable({}): {reason}", path.display()))
            })
            .collect();
        sample_failures.extend(rejected_sample_failures);
        sample_failures.sort_unstable();
        (
            regions,
            silent_regions,
            builtin_silent_regions,
            skipped_regions,
            sample_sources,
            sample_failures,
            dispositions,
            cache.truncated(),
            cache.frames_loaded(),
            cache.truncation(),
            budget_silent_regions,
            provider,
            cc_census,
            cc_seed_defaults,
            parser_warnings,
        )
    };
    // 片段序列随装载一起登记：渲染路径的 `with_instrument` 必须重放**同一份**展开结果。
    let (sources, include_issues, include_hits) = match resolution {
        Some((sources, issues, hits)) => (Some(Arc::from(sources)), issues, hits),
        None => (None, Vec::new(), Vec::new()),
    };
    Ok((
        SfzLoad {
            id: assign_id,
            path: sfz_path.to_path_buf(),
            bytes: byte_len,
            digest,
            text,
            sources,
            include_issues,
            include_hits,
            regions,
            silent_regions,
            builtin_silent_regions,
            skipped_regions,
            reused,
            sample_hz,
            sample_sources,
            sample_failures,
            sample_dispositions,
            sample_reads_truncated,
            sample_frames_loaded,
            sample_truncation,
            budget_silent_regions,
            // ⭐ 预算随装载一起登记：读数的"截没截"必须能对回是哪一条预算判的。
            limits: cache.limits(),
            cc_census,
            parser_warnings,
            initial_cc: initial_cc.clone(),
            cc_seed_defaults,
        },
        provider,
    ))
}

// ---------------------------------------------------------------------------
// ③ 采样内嵌（`embedded_samples`）：CAS 字节装载与逐音触发集
// ---------------------------------------------------------------------------

/// 内嵌映射表的样本键：绑定目录 + `sample=` 原串的词法拼接。
///
/// 与 [`resolve_sample_path`] 的**同一条解析语义**（`sample_path()` 原串、
/// `\\` 先归一成 `/`、相对路径相对 SFZ 所在目录），只差两点：
/// ① 锚点是**绑定路径**（渲染根相对）而不是磁盘路径 —— 根被约掉之后，
/// 保存侧与渲染侧算出同一个键；② 结果再经 [`collapse_embedded_path`] 词法折叠
/// （`.`/`..` 消解），因为渲染侧 `resolve_sample_path` 拼出的路径**不**折叠，
/// 而映射表里只存折叠后的那一份（缓存入口处统一折叠，见
/// [`EmbeddedSampleCache::get`]）。
///
/// 绝对路径（POSIX `/…` 或 Windows 盘符 `C:/…`）没有渲染根相对形态 ——
/// 原样（折叠后）作键：键只需在保存/渲染两侧算出同一个字符串，不必非是相对路径。
#[must_use]
pub(crate) fn embedded_sample_key(binding_path: &str, raw_sample: &str) -> String {
    let raw = raw_sample.replace('\\', "/");
    if raw.starts_with('/') || is_windows_drive_absolute(Path::new(&raw)) {
        return collapse_embedded_path(&raw);
    }
    let base = binding_path.replace('\\', "/");
    let base_dir = match base.rfind('/') {
        Some(index) => &base[..index],
        None => "",
    };
    if base_dir.is_empty() {
        collapse_embedded_path(&raw)
    } else {
        collapse_embedded_path(&format!("{base_dir}/{raw}"))
    }
}

/// 内嵌腿的 `sample=` 解析：绑定路径（渲染根相对）＋原串的词法拼接。
///
/// 与保存侧 [`embedded_sample_key`] **同一条语义**：绝对路径原样折叠、相对路径
/// 相对绑定目录、`..` 词法折叠；NUL 仍响亮拒绝
/// （[`yeban_sfz::SfzError::SampleInvalidPath`]）。
///
/// ⛔ 不做 `canonicalize`、不判逃逸：内嵌腿只查 CAS 映射表，折叠后的键
/// 只能命中保存时登记过的容器内资产，**到不了宿主文件系统** ——
/// 即使 `sample=` 里写了 `../../../etc/passwd`，折叠后也只是映射表里
/// 查不到的键，按缺样本响亮进 `sampleFailures`，不会读盘。
///
/// # Errors
///
/// `sample` 含 NUL。
pub(crate) fn resolve_embedded_sample_path(
    sfz_path: &Path,
    raw: &str,
) -> Result<PathBuf, yeban_sfz::SfzError> {
    if raw.contains('\0') {
        return Err(yeban_sfz::SfzError::SampleInvalidPath {
            path: raw.to_owned(),
        });
    }
    Ok(PathBuf::from(embedded_sample_key(
        &sfz_path.to_string_lossy(),
        raw,
    )))
}

/// 词法折叠一条 `/` 分隔路径：`.` 丢弃、`..` 弹一格（到顶为止）、空段丢弃；
/// 绝对路径（`/` 开头）保留前导 `/`。⛔ 不碰文件系统（无 symlink 解析），
/// 因此保存侧与渲染侧算出**同一个**字符串。
///
/// ⭐ Windows 分隔符先归一成 `/`：渲染侧的输入来自 `PathBuf::to_string_lossy()`
///（Windows 上是 `\`），而保存侧的键是字符串拼出的 `/` 形式 —— 归一必须
/// 发生在这里（两侧的唯一交汇点），否则 Windows 上查表永远失配
///（`assets/samples/kit\low.wav` 查不到 `assets/samples/kit/low.wav`）。
#[must_use]
fn collapse_embedded_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let absolute = normalized.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// 从 CAS 字节解码一份样本（与 [`read_sample_file`] 同一条格式口径，⛔ 不另写一份）。
///
/// * WAV（`wav` / `wave` 后缀）⇒ [`read_plain_wav_f32_from_bytes`]
///   （hound **保声道**腿，与盘上腿**逐位相同**）；
/// * 其余 ⇒ `yeban-decode` 按内容探测（与盘上非 WAV 腿同一条），交错样本原样
///   （⛔ 不再折声道 0；声道数 >2 与盘上腿同一条响亮拒绝）。
///
/// 单文件字节上限与盘上腿同一条（[`MAX_SAMPLE_FILE_BYTES`]，⛔ 不截断）；
/// 描述串用调用方给的 `display`（渲染根相对键，跨机稳定）。
/// 读不到 ⇒ 返回**人话原因**（调用方按"缺样本 ⇒ 静音 ＋ 计数"处理，⛔ 不让装载失败）。
pub(crate) fn decode_sample_bytes(
    bytes: &[u8],
    display: &str,
) -> Result<SampleFileReading, String> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_SAMPLE_FILE_BYTES {
        return Err(format!(
            "{display} 有 {len} 字节, 超过单文件上限 {MAX_SAMPLE_FILE_BYTES} 字节 (拒绝读取, ⛔ 不截断)"
        ));
    }
    let (pcm, channels, sample_rate, describe) = if is_plain_wav_suffix(Path::new(display)) {
        let (pcm, channels, sample_rate, describe) = read_plain_wav_f32_from_bytes(bytes, display)
            .map_err(|error| format!("{display}: {error:?}"))?;
        if channels > 2 {
            return Err(unsupported_channel_count(display, channels));
        }
        (pcm, channels, sample_rate, describe)
    } else {
        let asset = yeban_decode::decode_bytes(bytes, &yeban_decode::DecodeOptions::default())
            .map_err(|error| format!("{display}: {error}"))?;
        let channels = asset.channels();
        if channels > 2 {
            return Err(unsupported_channel_count(display, channels));
        }
        let pcm: Vec<f32> = asset.samples().to_vec();
        let describe = format!(
            "file({display} frames={} channels={} rate={})",
            pcm.len() / usize::from(channels.max(1)),
            channels,
            asset.sample_rate()
        );
        (pcm, channels, asset.sample_rate(), describe)
    };
    let frames = u64::try_from(pcm.len() / usize::from(channels.max(1))).unwrap_or(u64::MAX);
    Ok(SampleFileReading {
        pcm: Arc::new(pcm),
        channels,
        sample_hz: sample_rate as f32,
        frames,
        describe,
    })
}

/// 从会话 CAS 池读一份内嵌样本（`key` → 哈希 → 字节 → 解码）。
///
/// 键不在表里 / 哈希非法 / 资产不在池里 ⇒ 人话原因（调用方按缺样本处理）。
fn read_embedded_sample(
    map: &BTreeMap<String, String>,
    assets: &dyn super::render::AssetStore,
    key: &str,
) -> Result<SampleFileReading, String> {
    let hash_text = map
        .get(key)
        .ok_or_else(|| format!("内嵌映射表里没有样本 `{key}`（容器与映射表不一致）"))?;
    let hash = AssetHash::parse(hash_text)
        .map_err(|error| format!("内嵌映射表里样本 `{key}` 的哈希 `{hash_text}` 非法: {error}"))?;
    let bytes = assets.asset(&hash).ok_or_else(|| {
        format!("内嵌样本 `{key}` 的资产 `{hash}` 不在会话 CAS 池里（容器缺资产条目）")
    })?;
    decode_sample_bytes(bytes, key)
}

/// 内嵌样本缓存：[`SampleReads`] 的 CAS 实现。
///
/// 查表键是 [`load_with_resolved`] 经 [`SampleReads::resolve_sample`] 拼出的
/// 渲染根相对路径（`load_with_embedded` 传绑定路径当锚点，解析走
/// [`resolve_embedded_sample_path`]）—— 入口处先经
/// [`collapse_embedded_path`] 折叠，与保存侧 [`embedded_sample_key`] 的输出
/// **逐字相同**。记账（文件数 / 帧数 / 截断）与 [`SampleCache`] 共用
/// [`cache_get`]，⛔ 不另写一份。
pub(crate) struct EmbeddedSampleCache<'a> {
    map: &'a BTreeMap<String, String>,
    assets: &'a dyn super::render::AssetStore,
    entries: SampleEntries,
    frames_loaded: u64,
    truncated: bool,
    truncation: SampleTruncation,
    limits: SampleLimits,
}

impl<'a> EmbeddedSampleCache<'a> {
    /// 空缓存，指定预算（渲染实参透传的那一份，与盘上腿同一条）。
    #[must_use]
    pub(crate) fn with_limits(
        map: &'a BTreeMap<String, String>,
        assets: &'a dyn super::render::AssetStore,
        limits: SampleLimits,
    ) -> Self {
        Self {
            map,
            assets,
            entries: SampleEntries::new(),
            frames_loaded: 0,
            truncated: false,
            truncation: SampleTruncation::default(),
            limits,
        }
    }
}

impl SampleReads for EmbeddedSampleCache<'_> {
    fn resolve_sample(&self, sfz_path: &Path, raw: &str) -> Result<PathBuf, yeban_sfz::SfzError> {
        resolve_embedded_sample_path(sfz_path, raw)
    }

    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        // ⚠ 折叠必须发生在这里（而不是调用方）：`load_with_resolved` 拼出的路径
        // 不折叠 `..`，而映射表的键是折叠后的 —— 两侧的唯一交汇点就是这一行。
        let key = collapse_embedded_path(&path.to_string_lossy());
        let key_path = PathBuf::from(&key);
        // 共享引用是 `Copy` ⇒ 先拷出，再把 `&mut` 借给 `cache_get`（⛔ 不解构：
        // 解构 `&mut self` 会让 `map` / `assets` 变成 `&mut &…`，闭包里要再解一次）。
        let map = self.map;
        let assets = self.assets;
        cache_get(
            &key_path,
            &mut self.entries,
            &mut self.frames_loaded,
            &mut self.truncated,
            &mut self.truncation,
            self.limits,
            |resolved| read_embedded_sample(map, assets, &resolved.to_string_lossy()),
        )
    }

    fn entries(&self) -> &SampleEntries {
        &self.entries
    }

    fn truncated(&self) -> bool {
        self.truncated
    }

    fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    fn limits(&self) -> SampleLimits {
        self.limits
    }
}

/// 内嵌腿装载：SFZ 文本与样本字节**全部来自会话 CAS 池**，⛔ 不读盘。
///
/// `binding_path` 是工程里登记的绑定路径原样（渲染根相对）；`map` 是工程的
/// `embedded_samples` 表；`assets` 是会话 CAS 池。SFZ 文本由调用方
/// （`prepare_sampler_track`）按 `map[binding_path]` 从池里取出；`digest` 是
/// 该文本的 SHA-256（即表里的值）。
///
/// * `#include`：内嵌文本含 `#include` 时**响亮失败**（`samplerUnreadable` ——
///   保存侧从不内嵌这类 SFZ，因此它只可能来自手工拼的容器；展开需要磁盘解析器，
///   在无采样库的机器上没有可信的基准目录）。
/// * 缺样本：与盘上腿同一口径 —— 不进提供表 ⇒ 引擎按缺样本静音 ＋ 计数
///   （`missing_sample_paths`），⛔ 不发明替代内容；但**映射表本身悬空**
///   （键在表里、资产不在池里）是容器不一致 ⇒ `read_embedded_sample` 的失败
///   同样进 `sampleFailures`，由调用方按既有口径登记。
///
/// # Errors
///
/// 文本不是合法 UTF-8 / 含 `#include` / 文本非法 ⇒ [`Fault`]（消息含绑定路径）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_with_embedded(
    text: String,
    digest: String,
    binding_path: &str,
    map: &BTreeMap<String, String>,
    assets: &dyn super::render::AssetStore,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    limits: SampleLimits,
    wanted: Option<&DemandLoadFilter>,
) -> Result<(SfzLoad, SampledProviderTable), Fault> {
    let file_name = Path::new(binding_path)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            Fault::domain_with_data(
                CODE_IO,
                format!("内嵌采样器绑定路径没有文件名，无法装载: `{binding_path}`"),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": binding_path,
                }),
            )
        })?;
    if embedded_text_has_include(&text, file_name)? {
        return Err(Fault::domain_with_data(
            CODE_IO,
            format!(
                "内嵌采样器定义文件含 `#include`，无法只凭容器装载: `{binding_path}`（保存侧从不内嵌这类 SFZ；请用磁盘上的原文件渲染）"
            ),
            serde_json::json!({
                "reason": "samplerUnreadable",
                "path": binding_path,
            }),
        ));
    }
    let byte_len = u64::try_from(text.len()).unwrap_or(u64::MAX);
    let mut cache = EmbeddedSampleCache::with_limits(map, assets, limits);
    // 内嵌渲染路没有用户初始 CC 入口（容器里的定义按文件自身 `set_ccN`
    // 播种）⇒ 传空表，普查与种子表与改前逐字一致。
    load_with_resolved(
        text,
        byte_len,
        digest,
        Path::new(binding_path),
        None,
        sample_hz,
        assign_id,
        reused,
        &mut cache,
        wanted,
        &BTreeMap::new(),
    )
}

/// 探测一段 SFZ 文本是否含 `#include`：把文本写进一个**空**临时目录再走真实的
/// [`resolve_include_sources`] —— 有 include ⇒ 至少一条目标在空目录里找不到 ⇒
/// `issues` 非空（或 `sources` 多于根文件本身）；无 include ⇒ 两者皆空。
///
/// 判据：`sources.len() == 1 && issues.is_empty()` ⟺ 无 include（`sources[0]`
/// 是根文件；`resolve_inner` 的文件数"含入口本身"）。
///
/// # Errors
///
/// 临时目录建不出 / 文本写不出 / 解析器报结构性错误（成环 / 超深 / 沙箱逃逸）⇒ [`Fault`]。
fn embedded_text_has_include(text: &str, file_name: &str) -> Result<bool, Fault> {
    let dir = std::env::temp_dir().join(format!(
        "yeban-embed-include-probe-{}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).map_err(|error| {
        Fault::domain(CODE_IO, format!("建内嵌 `#include` 探测目录失败: {error}"))
    })?;
    let probe = dir.join(file_name);
    let outcome = (|| {
        std::fs::write(&probe, text).map_err(|error| {
            Fault::domain(CODE_IO, format!("写内嵌 `#include` 探测文件失败: {error}"))
        })?;
        let resolution = resolve_include_sources(text, &probe)?;
        Ok(resolution.is_some_and(|(sources, issues, _)| sources.len() > 1 || !issues.is_empty()))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// 本轨谱子实际触发的 `(sample= 原串, 内嵌键)` 去重排序集。
///
/// 复用引擎既有区域匹配逻辑：[`DemandLoadFilter::from_project_track`] 逐音算 ＋
/// [`DemandLoadFilter::wants`] 逐区域判定（⛔ 不另写一套匹配；力度缺省值
/// —— 音符力度取模型值、新音符缺省 `DEFAULT_VELOCITY = 100` —— 键位切换、CC 门控
/// 全部与渲染的按需装载同一口径；CC 触发的区域（`trigger_by_note == false`）
/// 不在本次范围，见 `wants` 的同一条判定）。
///
/// `sfz_disk_path = Some(disk)` ⇒ 磁盘 SFZ：`#include` 走真实展开；含 include
/// 时返回 `Ok(None)`（调用方跳过该轨的内嵌 —— 展开后的片段无法用单文件键索引，
/// 且保存时静默改写 SFZ 文本是禁区）。
/// `sfz_disk_path = None` ⇒ 已内嵌文本：含 include 时同样返回 `Ok(None)`。
///
/// 内建静音 `sample=*silence` 不是文件、⛔ 不进集；`sample=` 为空的区域同理。
///
/// # Errors
///
/// SFZ 文本非法 ⇒ `sfzParseFailed`（与 [`load_with`] 同一条）。
pub(crate) fn triggered_sample_keys(
    text: &str,
    sfz_disk_path: Option<&Path>,
    binding_path: &str,
    filter: &DemandLoadFilter,
) -> Result<Option<BTreeSet<(String, String)>>, Fault> {
    // ⚠ `resolution` 只活在 `Some` 分支里 —— `Instrument` 借它，因此触发集
    // 必须在**同一分支内**算完（⛔ 不能把 `instrument` 带出 match）。
    let triggered = |instrument: &Instrument<'_>| {
        // ⭐ set_ccN 离线播种（路线 a）：与 `load_with_resolved` 同一条并集 ——
        // 保存路径收集的样本集必须与渲染装载的命中集同口径（种子 ∪ 泳道，泳道赢）。
        let filter = filter.with_cc_seeds(instrument.cc_defaults());
        let mut out: BTreeSet<(String, String)> = BTreeSet::new();
        for region in instrument.regions().iter() {
            if !filter.wants(region) {
                continue;
            }
            if region.is_builtin_silence() {
                continue;
            }
            let raw = region.sample_path().into_owned();
            if raw.trim().is_empty() {
                continue;
            }
            out.insert((raw.clone(), embedded_sample_key(binding_path, &raw)));
        }
        out
    };
    match sfz_disk_path {
        Some(disk) => {
            let resolution = resolve_include_sources(text, disk)?;
            if let Some((sources, issues, _hits)) = &resolution
                && (sources.len() > 1 || !issues.is_empty())
            {
                return Ok(None);
            }
            let instrument = parse_expanded(
                text,
                resolution
                    .as_ref()
                    .map(|(sources, _, _)| sources.as_slice()),
            )?;
            Ok(Some(triggered(&instrument)))
        }
        None => {
            let file_name = Path::new(binding_path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if file_name.is_empty() || embedded_text_has_include(text, file_name)? {
                return Ok(None);
            }
            let instrument = parse(text)?;
            Ok(Some(triggered(&instrument)))
        }
    }
}

/// 一条区域的摘要（字段直接读 `yeban-sfz` 的公开字段，⛔ 不重写键/力度判定）。
fn summarize(index: usize, region: &Region<'_>) -> RegionSummary {
    RegionSummary {
        index,
        // ⚠ 读 `Region::sample`（`sample=` 的**原值**），⛔ 不读 `sample_path()`：
        // 后者拼了 `<control> default_path=` 前缀，而本字段的契约是"原样登记"。
        // 内建静音的判定同理判原值（`#217` 的裁决）。
        sample: region.sample.as_ref().to_owned(),
        key_low: region.lokey,
        key_high: region.hikey,
        velocity_low: region.lovel,
        velocity_high: region.hivel,
        pitch_keycenter: region.pitch_keycenter,
        filter_type: region.fil_type,
        filter_gain_db: region.fil_gain,
        trigger_by_note: region.trigger_by_note,
        loops: region
            .playback_spec(
                index_to_u8(region.pitch_keycenter),
                100,
                RenderRates::default(),
            )
            .loops(),
        builtin_silence: region.is_builtin_silence(),
        // 由 `load` 的读盘那一步填（`summarize` 只做纯解析摘要，⛔ 不碰文件系统）。
        sample_file_state: "notProbed".to_owned(),
        // ⭐ CC 门控与 amplitude 族调制：解析产物的原样抄录（普查在
        // [`cc_gate_census`] 里按整件乐器算，本摘要只携带逐区域原料）。
        cc_gates: region.cc_gates.clone(),
        cc_triggers: region.cc_triggers.clone(),
        amplitude: region.amplitude,
        amplitude_cc_mods: region
            .cc_modulations()
            .iter()
            .copied()
            .filter(|m| m.target == ModTarget::Amplitude)
            .collect(),
    }
}

/// `pitch_keycenter` 是 `i32`（规范允许 `key=-1` 这类极端写法），摘要只需要一个
/// 可用的音符号 ⇒ 夹到 `0..=127`。
fn index_to_u8(value: i32) -> u8 {
    u8::try_from(value.clamp(0, 127)).unwrap_or(60)
}

// ---------------------------------------------------------------------------
// ② yeban_render_sfz_wav
// ---------------------------------------------------------------------------

/// 一次已校验的 SFZ 导出请求（**还没有渲染**）。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzWavRequest {
    /// 会话内 instrumentId。
    pub instrument_id: u64,
    /// 输出路径。
    pub path: PathBuf,
    /// 输出总帧数（> 0）。
    pub frames: u64,
    /// 输出采样率（Hz）。
    pub sample_rate: u32,
    /// 整段统一的力度覆盖（0..=127）；`None` = 每个音符用工程里自己的力度。
    ///
    /// ⚠ 2026-10-28 前这里是 `u8`（缺省 100）但**从未到达渲染器**：`collect_notes`
    /// 不读它，于是响应回显一个数字、音频里却毫无变化（R142"静默永不生效"）。
    /// 现在它真的覆盖每个音符的力度 ⇒ 区域选择（`matches_velocity`）与增益都随之改变。
    pub velocity: Option<u8>,
    /// 内存正弦样本的频率（Hz）。
    pub tone_hz: f32,
    /// 只渲染这一个音高；`None` = 渲染活跃工程 MIDI 片段里的全部音符。
    pub note: Option<u8>,
}

impl SfzWavRequest {
    /// 诚实描述这次请求（响应里原样回显）。
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "instrumentId": self.instrument_id,
            "path": self.path.display().to_string(),
            "frames": self.frames,
            "sampleRate": self.sample_rate,
            "velocity": self.velocity,
            "toneHz": self.tone_hz,
            "note": self.note,
            "bitDepth": render::OUTPUT_BIT_DEPTH,
            "channels": render::MASTER_CHANNELS,
        })
    }
}

/// 解析并**校验** `yeban_render_sfz_wav` 的实参。
///
/// # Errors
///
/// 缺必填 / 类型不对 / 越界 / 帧数超上限 / 输出路径撞工程或锁文件
/// ⇒ 一律 `INVALID_PARAMETER_RANGE`（联集里的既有码，⛔ 不发明新码）。
pub fn validate(
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Result<SfzWavRequest, Fault> {
    let instrument_id = match arguments.get("instrumentId") {
        Some(value) => value.as_u64().filter(|id| *id >= 1).ok_or_else(|| {
            Fault::domain(
                CODE_RANGE,
                format!("`instrumentId` 必须是 >= 1 的整数, 实际收到 {value}"),
            )
        })?,
        None => {
            return Err(Fault::domain(
                CODE_RANGE,
                "缺少必填实参 `instrumentId` (先调 yeban_load_sfz)",
            ));
        }
    };
    let path = arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Fault::domain(CODE_RANGE, "`path` 必须是字符串 (输出 WAV 路径)"))?;
    if path.is_empty() {
        return Err(Fault::domain(CODE_RANGE, "`path` 不得为空串"));
    }
    let frames = match arguments.get("frames") {
        Some(value) => value.as_u64().filter(|frames| *frames > 0).ok_or_else(|| {
            Fault::domain(
                CODE_RANGE,
                format!("`frames` 必须是 > 0 的整数, 实际收到 {value}"),
            )
        })?,
        None => {
            return Err(Fault::domain(
                CODE_RANGE,
                "缺少必填实参 `frames` (输出总帧数)",
            ));
        }
    };
    if frames > render::MAX_RENDER_FRAMES {
        return Err(Fault::domain_with_data(
            CODE_RANGE,
            format!(
                "`frames` 超出单次上限 ({} 帧 = 1 小时 @48 kHz), 实际 {frames}",
                render::MAX_RENDER_FRAMES
            ),
            serde_json::json!({
                "reason": "framesExceedCap",
                "frames": frames,
                "maxFrames": render::MAX_RENDER_FRAMES,
            }),
        ));
    }
    let sample_rate = match arguments.get("sampleRate") {
        None => DEFAULT_SAMPLE_RATE,
        Some(value) => value
            .as_u64()
            .and_then(|rate| u32::try_from(rate).ok())
            .filter(|rate| *rate > 0)
            .ok_or_else(|| {
                Fault::domain(
                    CODE_RANGE,
                    format!("`sampleRate` 必须是 > 0 的整数 (Hz), 实际收到 {value}"),
                )
            })?,
    };
    let velocity = match arguments.get("velocity") {
        None => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|velocity| u8::try_from(velocity).ok())
                .filter(|velocity| *velocity <= 127)
                .ok_or_else(|| {
                    Fault::domain(
                        CODE_RANGE,
                        format!("`velocity` 必须是 0..=127 的整数, 实际收到 {value}"),
                    )
                })?,
        ),
    };
    let tone_hz = match arguments.get("toneHz") {
        None => DEFAULT_TONE_HZ,
        Some(value) => {
            let hz = value.as_f64().ok_or_else(|| {
                Fault::domain(CODE_RANGE, format!("`toneHz` 必须是数字, 实际收到 {value}"))
            })? as f32;
            if !hz.is_finite() || hz <= 0.0 {
                return Err(Fault::domain(
                    CODE_RANGE,
                    format!("`toneHz` 必须是有限正数 (Hz), 实际收到 {hz}"),
                ));
            }
            hz
        }
    };
    let note = match arguments.get("note") {
        None => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|note| u8::try_from(note).ok())
                // ⚠ `u8::try_from` 只挡住 0..=255：`note: 200` 会**通过**它然后
                // 安静地不命中任何区域（"看起来成功、其实什么都没渲染"）。
                // MIDI 音高的上界是 127（与 `velocity` 同一条口径）。
                .filter(|note| *note <= 127)
                .ok_or_else(|| {
                    Fault::domain(
                        CODE_RANGE,
                        format!("`note` 必须是 0..=127 的整数, 实际收到 {value}"),
                    )
                })?,
        ),
    };
    Ok(SfzWavRequest {
        instrument_id,
        path: PathBuf::from(path),
        frames,
        sample_rate,
        velocity,
        tone_hz,
        note,
    })
}

/// 一次导出的产物（`plan` 里渲染 + 量化完成；`apply` 只落盘）。
#[derive(Clone, Debug)]
pub struct SfzWavArtifact {
    /// 请求（响应里原样回显）。
    pub request: SfzWavRequest,
    /// 输出路径（与 `request.path` 相同；单独存一份便于 `apply` 直接用）。
    pub path: PathBuf,
    /// 24-bit WAV 字节（由 `render::write_master_container` 编码 ⇒ 与
    /// `yeban_render_master` **同一份**实现，唯一差别是这里 `with_bext = false`）。
    pub bytes: Vec<u8>,
    /// 容器头字节数（编码器的读数）。
    pub header_bytes: usize,
    /// 载荷字节数（= 帧 × 声道 × 3）。
    pub payload_bytes: usize,
    /// 渲染出的帧数（**实测**，不是估算）。
    pub frames: u64,
    /// 浮点母带的峰值（抖动之前）。
    pub peak: f32,
    /// 工程里被排程的音符数（`note` 过滤之后）。
    pub notes_scheduled: u64,
    /// 区域选择**没有命中**的音符数（合法：该音高在这份 SFZ 里不发声）。
    pub notes_unmatched: u64,
    /// 命中的区域下标（去重升序）。
    pub regions_used: Vec<usize>,
    /// 工程 MIDI 里被概率判为不触发的音符数（读数）。
    pub notes_silenced: u64,
    /// 是否有音符落在要求的循环区域上（本实现**不**展开循环 ⇒ 该音符只响一遍）。
    pub notes_looping: u64,
    /// ⭐ 落在**内建静音**区域（`sample=*silence`）上的音符数（任务单 `#218`）。
    ///
    /// 这些音符**不读盘**、⛔ 不计入 [`Self::notes_using_sine_fallback`]，写零帧。
    pub notes_using_builtin_silence: u64,
    /// 用**文件样本**发声的音符数。
    pub notes_using_file_sample: u64,
    /// 回退到**内存正弦**的音符数。
    pub notes_using_sine_fallback: u64,
    /// 真的读到的样本文件来源（升序去重）。
    pub sample_sources: Vec<String>,
    /// 读失败的样本文件（升序去重）。
    pub sample_failures: Vec<String>,
    /// 是否命中过读盘上界。
    pub sample_reads_truncated: bool,
    /// ⭐ 因上限被跳过的结构化记账（渲染恒用缺省预算 ⇒ 按缺省值回显上限）。
    pub sample_truncation: SampleTruncation,
    /// 累计解码帧数。
    pub sample_frames_loaded: u64,
    // ⭐ `#223`：四类**已知但不生效**的区域参数。⚠ **只有本工具**
    // （`yeban_render_sfz_wav`）的音源走 [`note_wave`] ⇒ 只有它不应用它们；
    // `yeban_render_master` 自 `#274` 起只经 [`survey_sampler`]（⛔ 不渲染）取读数，
    // 发声由引擎的 SFZ 支路完成 ⇒ 那边 `sfzSampleSpan` / `sfzRegionLayering` **已退役**。
    // 键名与 `render::KNOWN_UNSUPPORTED_KEYS` 的同一族逐字相同；这里按**音符数**计。
    /// 命中区域声明了 `amplitude` 一族的音符数。
    pub notes_with_amplitude: u64,
    /// 命中区域声明了 `tune` 的 CC 调制的音符数。
    pub notes_with_tune_cc: u64,
    /// 命中区域声明了 `volume` 的 CC 调制的音符数。
    pub notes_with_volume_cc: u64,
    /// 命中区域声明了 `offset` / `end` 播放区间的音符数。
    pub notes_with_sample_span: u64,
    /// ⭐ `#273`：**多于一条区域命中**同一音符的音符数（本工具只取第一条，引擎叠加全部）。
    pub notes_with_multiple_regions: u64,
    /// ⭐ 本轮：带**非中性 `pan`** 的音符数（`> 0` ⇒ 登记 `sfzPan`）。
    pub notes_with_pan: u64,
    /// ⭐ 活跃工程 MIDI 片段里的**原始音符数**（⛔ 未过 `note` 音高过滤、未过概率门）。
    ///
    /// 只在 [`Self::notes_scheduled`] 为 0 时才有诊断价值：它区分"工程里根本没有 MIDI"
    /// 与"有 MIDI 但没有这个音高"（见 [`Self::empty_schedule_reason`]）。
    pub notes_in_project: u64,
    /// ⭐ 排程里**真的落在输出窗口内**（`start_frame < frames`）的音符数。
    ///
    /// 窗口外音符不发声：`notesScheduled` 很大而 `peak` 恰为 0.0 的唯一常见原因就是
    /// 全部音符都从窗口之后开始（例如工程第一句在 32 s，而 `frames` 只给了 2 s）。
    pub notes_in_window: u64,
    /// ⭐ 输出窗口内**一个发声音符都没有**时的结构化原因（`None` = 窗口内有音符）。
    pub empty_schedule_reason: Option<&'static str>,
}

impl SfzWavArtifact {
    /// 本次渲染**明确没做**的键（⛔ 不报已经做到的键）。
    #[must_use]
    pub fn unsupported_keys(&self) -> Vec<&'static str> {
        // ⭐ `0006` 起 `sfzLoopExpansion` / `sfzRegionLayering` 都撤出：循环窗口真的展开
        // （`loop_expanded_pcm`）、每条命中区域都真的叠加（[`note_wave_at`] 遍历全部候选）。
        // 剩下两条是**真正的**缺口：设备链 DSP 与自动化车道不由 SFZ 渲染承担。
        let mut keys = vec!["deviceChainDsp", "automationLanes"];
        // 只有**一个音符都没用上**文件样本时，才登记"样本文件解码没做"。
        if self.notes_using_file_sample == 0 {
            keys.insert(0, "samplerFileDecode");
        }
        // ⭐ `#223`：四条与 `yeban_render_master` **同名**的已知不支持项。
        // 只在真的命中时登记（与那个工具的动态口径同一条纪律：⛔ 不无条件报）。
        if self.notes_with_amplitude > 0 {
            keys.push("sfzAmplitude");
        }
        // ⭐ `sfzSampleSpan` 已撤：`offset` / `end` 现在真的切片（见 [`note_wave`] 的
        // `sample_span_bounds`），与引擎 `reduce_span` 同一口径。
        // ⭐ `#273`：有多于一条区域命中同一音符 ⇒ 本工具只取第一条、引擎叠加全部。
        // ⭐ `0006`：多条区域现在**真的叠加** ⇒ 不再登记 gap；`notes_with_multiple_regions`
        // 仍是读数（"这个音符有几层"），不是缺口。
        // ⭐ 本轮：`pan` 这一层**真的**按等功率定律分左右，而引擎摊平表不携带 `pan`
        // ⇒ 只有库里**真的**用了非中性声相时才登记，把"离线比监听更完整"这件事
        // 说成一条读数，⛔ 不静默，也⛔ 不无条件报（居中库照旧不出现）。
        if self.notes_with_pan > 0 {
            keys.push("sfzPan");
        }
        keys
    }

    /// 音源**汇总文案**（如实：有文件样本就点名，全回退就说回退，内建静音单独点名）。
    #[must_use]
    pub fn sample_source(&self) -> String {
        let silence_note = if self.notes_using_builtin_silence > 0 {
            format!("; {} 个音符内建静音", self.notes_using_builtin_silence)
        } else {
            String::new()
        };
        match (self.sample_sources.first(), self.sample_failures.first()) {
            (Some(first), _) => format!(
                "{first}{}{}{silence_note}",
                if self.sample_sources.len() > 1 {
                    format!("; 另 {} 个见 sampleSources", self.sample_sources.len() - 1)
                } else {
                    String::new()
                },
                if self.notes_using_sine_fallback > 0 {
                    format!("; {} 个音符回退内存正弦", self.notes_using_sine_fallback)
                } else {
                    String::new()
                }
            ),
            (None, Some(reason)) => {
                format!("{SAMPLE_SOURCE} (回退: {reason}){silence_note}")
            }
            // ⭐ 只有内建静音（⛔ 不说成 `in-memory-sine`：没有回退，是设计如此）。
            (None, None) if self.notes_using_builtin_silence > 0 => {
                BUILTIN_SILENCE_SOURCE.to_owned()
            }
            (None, None) => SAMPLE_SOURCE.to_owned(),
        }
    }

    /// `dryRun` 预览（同一批实测数字 + `wouldWrite`；**不落盘**）。
    #[must_use]
    pub fn preview(&self) -> serde_json::Value {
        serde_json::json!({
            "renderer": "yeban-render",
            "request": self.request.to_value(),
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleTruncation": self.sample_truncation.to_value(SampleLimits::default()),
            "sampleFramesLoaded": self.sample_frames_loaded,
            "notesUsingFileSample": self.notes_using_file_sample,
            "notesUsingBuiltinSilence": self.notes_using_builtin_silence,
            "notesUsingSineFallback": self.notes_using_sine_fallback,
            "notesScheduled": self.notes_scheduled,
            "notesUnmatched": self.notes_unmatched,
            "notesSilenced": self.notes_silenced,
            "notesLooping": self.notes_looping,
            "regionsUsed": self.regions_used,
            "peak": self.peak,
            "wouldWrite": {
                "path": self.path.display().to_string(),
                "format": "wav",
                "frames": self.frames,
                "bytes": self.bytes.len(),
                "headerBytes": self.header_bytes,
                "payloadBytes": self.payload_bytes,
                "sha256": AssetHash::of_bytes(&self.bytes).as_str(),
                "bitDepth": render::OUTPUT_BIT_DEPTH,
                "channels": render::MASTER_CHANNELS,
            },
        })
    }

    /// 真调用响应的 `data`。
    #[must_use]
    pub fn response_data(&self) -> serde_json::Value {
        let mut data = serde_json::json!({
            "rendered": true,
            "renderer": "yeban-render",
            "request": self.request.to_value(),
            "path": self.path.display().to_string(),
            "format": "wav",
            "bitDepth": render::OUTPUT_BIT_DEPTH,
            "channels": render::MASTER_CHANNELS,
            "sampleRate": self.request.sample_rate,
            "frames": self.frames,
            "bytes": self.bytes.len(),
            "headerBytes": self.header_bytes,
            "payloadBytes": self.payload_bytes,
            "sha256": AssetHash::of_bytes(&self.bytes).as_str(),
            "peak": self.peak,
            "notesScheduled": self.notes_scheduled,
            "notesUnmatched": self.notes_unmatched,
            "notesSilenced": self.notes_silenced,
            "notesLooping": self.notes_looping,
            "regionsUsed": self.regions_used,
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleTruncation": self.sample_truncation.to_value(SampleLimits::default()),
            "sampleFramesLoaded": self.sample_frames_loaded,
            "notesUsingFileSample": self.notes_using_file_sample,
            "notesUsingBuiltinSilence": self.notes_using_builtin_silence,
            "notesUsingSineFallback": self.notes_using_sine_fallback,
            "dither": "TPDF (ARCH-FMT-001)",
            "bwf": false,
            "bext": "none (本工具不写 bext/时间戳 ⇒ 同一请求逐字节可复现)",
            "atomic": true,
            "strategy": "同目录 .tmp-{ulid} + File::sync_all + rename (ARCH-SEC-004)",
            // ⚠ `samplerFileDecode` **只在真的没有音符用上文件样本时**才登记 ——
            // 报一个已经做到的键就是假话（与 `render.rs` 撤掉 `noteProbability` 同一条纪律）。
            "unsupported": self.unsupported_keys(),
        });
        // ⭐ 一个音符都没排程 ⇒ 输出必然是合法的全静音 WAV。以前 `peak: 0.0` +
        // `notesScheduled: 0` 看不出"为什么"（工程里没 MIDI？音高不在这份库里？
        // 概率门全关？），调用方只能去猜。这里只在**真的空排程**时登记，
        // 有音符的正常路径一个键都不加（逐字节与加这个补丁之前相同）。
        if self.notes_in_window == 0 {
            let reason = self.empty_schedule_reason.unwrap_or("noNotesInWindow");
            if let Some(obj) = data.as_object_mut() {
                obj.insert(
                    "notesEmpty".to_string(),
                    serde_json::json!({
                        "reason": reason,
                        "notesInProject": self.notes_in_project,
                        "notesScheduled": self.notes_scheduled,
                        "notesInWindow": self.notes_in_window,
                        "frames": self.frames,
                        "noteFilter": self.request.note,
                        "silencedByProbability": self.notes_silenced,
                        "hint": concat!(
                            "本工具导出的是**活跃工程里已排程的 MIDI 音符**；`note` 是音高过滤器，不是单音试听器。",
                            "工程里没有 MIDI、没有该音高的音符、或音符都排在输出窗口之后时，",
                            "输出仍是合法 WAV，但全部为零帧（peak 0.0）。",
                            "要试听单音，请先在工程里建一条带这个音高音符的 MIDI 轨；要听整曲片段，请把 `frames` 给到覆盖首句。",
                        ),
                    }),
                );
            }
        }
        // ⭐ T-FIX-1086：排程音符全无声 ⇒ 成功回执仍报 `rendered: true`，但必须显式标记。
        // 以前只有 `peak: 0.0` + 计数能看出"没声"（`notesScheduled: 1` +
        // `notesUsingFileSample: 0` 看不出"为什么"：是落在 `*silence` 区域上、还是根本
        // 没有区域命中），调用方只能去猜。这里只在**真的全静音**时登记（与 `notesEmpty`
        // 同一条纪律：有音符出声的正常路径一个键都不加，逐字节与加这个补丁之前相同）。
        //
        // 条件（与 `6611c454` 的拒绝判据同一组计数，⛔ 不重复算）：
        // * `notes_scheduled > 0` —— 空排程由 `notesEmpty` 管；
        // * `notes_in_window > 0` —— 全在窗口外由 `notesEmpty` 的
        //   `allScheduledNotesOutsideWindow` 管；
        // * `notes_using_file_sample == 0 && notes_using_sine_fallback == 0` ——
        //   任一音符用文件样本或正弦回退发声 ⇒ 不是全静音。
        //
        // ⚠ 边界（逐条是有意的）：
        // * 纯 `sample=*silence` 乐器（用户明确要静音）**也会**贴标记：标记陈述的是
        //   "本次渲染没有声音"这一事实，不是"静音是错的"；`6611c454` 的拒绝
        //   （要求确有样本失败）仍不触发 —— 两者不冲突；
        // * 静音轨（`track.mute` / 音量 0）上的文件样本音符仍计 `notesUsingFileSample`
        //   ⇒ 不贴标记：标记只看**样本来源**，不看轨增益（静音轨的静音是用户的显式
        //   动作，工程里可见，不由本工具再断言）；
        // * `preview()`（dryRun）⛔ 不跟进 —— 与 `notesEmpty` 同一条口径：预览是另一份
        //   形状，只报"会写什么"，诊断只在真调用的回执里。
        // * `reason` 只有两值：`fault_vocabulary` 的扫描器只认两分支 `if/else`
        //   字面量绑定 ⇒ 三值会掉进动态盲区登记表；第三种情形（全无命中 / 混合）
        //   由 `hint` 的三段文案区分，`notesUsingBuiltinSilence` / `notesUnmatched`
        //   两个计数也在同一对象里。
        if self.notes_scheduled > 0
            && self.notes_in_window > 0
            && self.notes_using_file_sample == 0
            && self.notes_using_sine_fallback == 0
        {
            let all_builtin_silence = self.notes_using_builtin_silence == self.notes_scheduled;
            let silent_reason = if all_builtin_silence {
                "allNotesBuiltinSilence"
            } else {
                "allNotesSilent"
            };
            let hint = if all_builtin_silence {
                "全部排程音符都落在 sample=*silence 区域上：输出是合法的全静音 WAV（peak 0.0）。\
                 要出声请改用带文件样本的区域，或把音符移到有样本的音高上。"
            } else if self.notes_unmatched == self.notes_scheduled {
                "全部排程音符都没有区域命中：这份 SFZ 不覆盖这些音高，输出是合法的全静音 \
                 WAV（peak 0.0）。要出声请补区域，或把音符移到已有区域的音高上。"
            } else {
                "排程音符全部无声（部分落在 sample=*silence 区域上、其余没有区域命中）：\
                 输出是合法的全静音 WAV（peak 0.0）。要出声请补区域，或把音符移到有文件样本的音高上。"
            };
            if let Some(obj) = data.as_object_mut() {
                obj.insert(
                    "silentRender".to_string(),
                    serde_json::json!({
                        "reason": silent_reason,
                        "notesScheduled": self.notes_scheduled,
                        "notesInWindow": self.notes_in_window,
                        "notesUsingBuiltinSilence": self.notes_using_builtin_silence,
                        "notesUnmatched": self.notes_unmatched,
                        "notesSilenced": self.notes_silenced,
                        "noteFilter": self.request.note,
                        "hint": hint,
                    }),
                );
            }
        }
        data
    }
}

/// 一条已经排程的音符（帧区间 + 音高 + 力度 + 该音符的左右增益）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SfzNote {
    /// 起始帧（含）。
    pub start_frame: u64,
    /// 时值（帧；至少 1）。
    pub frames: u64,
    /// 音高 0..=127。
    pub pitch: u8,
    /// 力度 0..=127。
    pub velocity: u8,
    /// 左声道增益（音轨音量 × 等功率声相；mute/solo 已折进 0）。
    pub gain_l: f32,
    /// 右声道增益。
    pub gain_r: f32,
}

/// ⭐ 活跃工程 MIDI 片段里的**原始音符数**（⛔ 不过 `note` 音高过滤、⛔ 不掷概率门）。
///
/// 只用于诊断口径：`yeban_render_sfz_wav` 的 `note` 是**过滤器**而非单音试听器，
/// 工程里没有 MIDI（或没有该音高）时输出必然是全静音，扣在 `notesEmpty` 里说清原因。
#[must_use]
pub fn count_project_midi_notes(project: &YebanProjectV1) -> u64 {
    let mut total = 0u64;
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if let Some(clip) = project.clip_pool.get(&placement.clip_id)
                && let ClipContent::Midi { notes } = &clip.content
            {
                total = total.saturating_add(notes.len() as u64);
            }
        }
    }
    total
}

/// 从活跃工程收集 MIDI 音符（**与 `render_master` 同一份格点公式**）。
///
/// - 概率触发走模型层 `MidiNote::triggers`（本层不掷骰子、不引入熵源）；
/// - 连击按整数除法等分成 `ratchet` 个脉冲、余数不补（与实时引擎同一裁决）；
/// - 微时值偏移按 `render_math::note_frame_span` 换算；
/// - `only_note` 给了就只收那一个音高；
/// - `velocity` 给了就**覆盖每个音符的力度**（⛔ 默认值：不给 = 每个音符自己的力度），
///   于是区域选择与增益都按这个力度算 —— 这是 `yeban_render_sfz_wav.velocity` 的消费点；
/// - 被曲目 mute / solo 门控掉的音轨 ⇒ 增益 0（它**仍**在排程里，读数因此看得见）。
///
/// 返回 `(音符列表, 被概率判为不触发的音符数)`。
#[must_use]
pub fn collect_notes(
    project: &YebanProjectV1,
    sample_rate: u32,
    only_note: Option<u8>,
    velocity: Option<u8>,
) -> (Vec<SfzNote>, u64) {
    let mut notes: Vec<SfzNote> = Vec::new();
    let mut silenced = 0u64;
    let any_solo = project.any_solo_excluding_master();
    // `#339`：排程的 tick → 帧换算读工程的速度点（空表 = 恒定 BPM，逐位不变）。
    let tempo = project.tempo();
    for track in project.tracks.values() {
        let audible = !track.mute && (!any_solo || track.solo || track.solo_safe);
        let track_gain = if audible {
            db_to_linear(track.volume_db)
        } else {
            0.0
        };
        let (gain_l, gain_r) = if track.pan.is_finite() && track.pan != 0.0 {
            let (left, right) = render::pan_gains(track.pan);
            (track_gain * left, track_gain * right)
        } else {
            (track_gain, track_gain)
        };
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            let Some(clip) = project.clip_pool.get(&placement.clip_id) else {
                // 悬空引用由 `render_master` 响亮拒绝（`RENDER_FAILED`）。本工具在
                // **收集**阶段跳过它：响应里的 `notesScheduled` 会如实体现差异，
                // ⛔ 不为导出路径再造第二条错误出口。
                continue;
            };
            let ClipContent::Midi { notes: content } = &clip.content else {
                continue;
            };
            for note in content.values() {
                if !note.triggers(project.rng_seed) {
                    silenced = silenced.saturating_add(1);
                    continue;
                }
                if let Some(only) = only_note
                    && note.pitch != only
                {
                    continue;
                }
                let micro = i64::from(note.micro_timing_ticks.unwrap_or(0));
                let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
                let step = (note.duration_ticks / ratchet).max(1);
                let base_tick = placement.start_tick.saturating_add(note.start_tick);
                for pulse in 0..ratchet {
                    let (start, end) = math::note_frame_span_with_tempo(
                        base_tick.saturating_add(pulse.saturating_mul(step)),
                        step,
                        micro,
                        PPQ,
                        &tempo,
                        sample_rate,
                    );
                    let start_frame = u64::try_from(start.max(0)).unwrap_or(0);
                    let end_frame = u64::try_from(end.max(0)).unwrap_or(start_frame);
                    notes.push(SfzNote {
                        start_frame,
                        frames: end_frame.saturating_sub(start_frame).max(1),
                        pitch: note.pitch,
                        velocity: velocity.unwrap_or(note.velocity),
                        gain_l,
                        gain_r,
                    });
                }
            }
        }
    }
    // 浮点求和不满足结合律 [ARCH-DET-002]：排程必须是**全序**且与输入顺序无关。
    notes.sort_by(|a, b| {
        a.start_frame
            .cmp(&b.start_frame)
            .then(a.frames.cmp(&b.frames))
            .then(a.pitch.cmp(&b.pitch))
            .then(a.velocity.cmp(&b.velocity))
            .then(a.gain_l.to_bits().cmp(&b.gain_l.to_bits()))
            .then(a.gain_r.to_bits().cmp(&b.gain_r.to_bits()))
    });
    (notes, silenced)
}

/// 内存样本源（`sample=` 指向的文件本仓不读 ⇒ 数据由调用方给）。
#[derive(Clone, Debug)]
pub struct InMemorySfzSample {
    /// 单声道 PCM（归一化到 `[-1, 1]`）。
    pub pcm: Vec<f32>,
    /// 原始采样率（Hz）。
    pub sample_hz: f32,
}

impl InMemorySfzSample {
    /// 极短正弦：`frames` 个采样点 @ `sample_hz`。
    ///
    /// 相位由**绝对采样点下标**算出（与引擎音源同一条口径：
    /// 不累加相位 ⇒ 与块边界无关、逐位可复现）。
    #[must_use]
    pub fn sine(freq_hz: f32, sample_hz: f32, frames: usize) -> Self {
        let pcm = (0..frames)
            .map(|index| {
                let phase = core::f32::consts::TAU * freq_hz * (index as f32) / sample_hz;
                // ⚠ `libm::sinf` 而不是 `phase.sin()`：`ARCH-DET-001` 要求
                // "统一启用纯 Rust libm"，禁止落到宿主 libm —— 否则同一份工程
                // 导出的母带会随平台差 LSB。本 crate 的判据
                // `probe_authenticity::the_crates_own_transcendental_call_sites_are_the_registered_list`
                // 会**当场**把 std 的 `.sin()` 抓出来（本线第一版就是这么红的）。
                libm::sinf(phase) * 0.5
            })
            .collect();
        Self { pcm, sample_hz }
    }
}

/// 一次 SFZ 渲染的读数汇总。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzRenderOutcome {
    /// 交织的立体声浮点母带（`frames * 2` 个样本）。
    pub samples: Vec<f32>,
    /// 帧数。
    pub frames: u64,
    /// 峰值（抖动之前）。
    pub peak: f32,
    /// 排程的音符数。
    pub notes_scheduled: u64,
    /// 区域选择没命中的音符数。
    pub notes_unmatched: u64,
    /// 命中的区域下标（升序）。
    pub regions_used: Vec<usize>,
    /// 落在**要求循环**的区域上的音符数（本实现不展开循环 ⇒ 只响一遍）。
    pub notes_looping: u64,
    /// ⭐ 落在**内建静音**区域（`sample=*silence`）上的音符数（任务单 `#218`）。
    ///
    /// 这些音符 ⛔ 不读盘、⛔ 不回退内存正弦，写入的样本恒为 0。
    pub notes_using_builtin_silence: u64,
    /// 用**文件样本**发声的音符数。
    pub notes_using_file_sample: u64,
    /// 回退到**内存正弦**的音符数（何时非 0 见
    /// [`SfzWavArtifact::notes_using_sine_fallback`] 的逐条定义）。
    pub notes_using_sine_fallback: u64,
    /// 本次渲染**真的读到**的样本文件来源（升序去重）。
    pub sample_sources: Vec<String>,
    /// 读失败的样本文件（升序去重）。
    pub sample_failures: Vec<String>,
    /// 是否命中过读盘上界。
    pub sample_reads_truncated: bool,
    /// ⭐ 因上限被跳过的结构化记账（本渲染器恒用缺省预算，见 [`render`]）。
    pub sample_truncation: SampleTruncation,
    /// 累计解码帧数。
    pub sample_frames_loaded: u64,
    /// ⭐ `#223`：命中区域声明了 `amplitude` 一族的音符数（本渲染器不应用）。
    pub notes_with_amplitude: u64,
    /// ⭐ `#223`：命中区域声明了 `tune` 的 CC 调制的音符数（本层没有 CC 状态）。
    pub notes_with_tune_cc: u64,
    /// ⭐ `#223`：命中区域声明了 `volume` 的 CC 调制的音符数（本层没有 CC 状态）。
    pub notes_with_volume_cc: u64,
    /// ⭐ `#223`：命中区域声明了 `offset` / `end` 播放区间的音符数（不按 span 切片）。
    pub notes_with_sample_span: u64,
    /// ⭐ `#273`：**多于一条区域命中**同一音符的音符数（本渲染器只取第一条，引擎叠加全部）。
    ///
    /// 只数**真的发声**的音符（[`note_wave`] 选出了区域）；`> 0` ⇒
    /// `yeban_render_sfz_wav` 登记 `sfzRegionLayering`。计数本身⛔ 不改变区域选择。
    pub notes_with_multiple_regions: u64,
    /// ⭐ 本轮：带**非中性 `pan`** 的音符数。
    ///
    /// 这一层**真的**按引擎的等功率定律把左右分开（[`region_pan_gains`]），
    /// 而引擎的摊平表（`PreparedRegion`）**不携带** `pan` ⇒ 监听/母带那条路仍是居中。
    /// `> 0` ⇒ `yeban_render_sfz_wav` 登记 `sfzPan`（把这条差异说成读数，⛔ 不假装对齐）。
    pub notes_with_pan: u64,
}

/// 是否必须拒绝一次“全静音且没有任何真实/正弦声源”的 SFZ 试听渲染。
///
/// 纯 `sample=*silence` 的乐器可以合法地静音（用户明确要静音）；但**声明了
/// `sample=` 文件、实际一条也没读到，命中区域又全是内建静音**时，成功回执
/// 会误导调用方以为“已经出声”。这条判据只在有排程音符、零文件样本、零正弦
/// 回退、确有样本失败、且命中内建静音时成立；⛔ 不误伤纯 `*silence` 夹具，
/// 也不误伤明确走内存正弦回退的试听路径。
const fn all_silent_render_without_sources(
    notes_scheduled: u64,
    notes_using_builtin_silence: u64,
    notes_using_file_sample: u64,
    notes_using_sine_fallback: u64,
    sample_failure_count: usize,
    loaded_sample_failure_count: usize,
) -> bool {
    notes_scheduled > 0
        && notes_using_builtin_silence > 0
        && notes_using_file_sample == 0
        && notes_using_sine_fallback == 0
        && (sample_failure_count > 0 || loaded_sample_failure_count > 0)
}

/// 全静音假成功的**响亮拒绝**（试听导出与 `plan_render_sfz_wav` 共用同一条判据）。
///
/// `loaded_sample_failure_count` 由调用方按 **装载报告** 传：`yeban_load_sfz` 的
/// `sample_sources` 为空时，`sampleFailures` 的条数；> 0 ⇒ 这份乐器一条样本也没读到。
pub(crate) fn no_source_render_fault(
    outcome: &SfzRenderOutcome,
    loaded_sample_failure_count: usize,
) -> Option<Fault> {
    if !all_silent_render_without_sources(
        outcome.notes_scheduled,
        outcome.notes_using_builtin_silence,
        outcome.notes_using_file_sample,
        outcome.notes_using_sine_fallback,
        outcome.sample_failures.len(),
        loaded_sample_failure_count,
    ) {
        return None;
    }
    Some(Fault::domain_with_data(
        CODE_RENDER,
        "SFZ 渲染没有可用声源：排程音符全部落到内建静音，且声明的 sample 文件一条也没读到；\
         拒绝写出全零 WAV（这不是可听的试听结果）",
        serde_json::json!({
            "notesScheduled": outcome.notes_scheduled,
            "notesUsingBuiltinSilence": outcome.notes_using_builtin_silence,
            "notesUsingFileSample": outcome.notes_using_file_sample,
            "notesUsingSineFallback": outcome.notes_using_sine_fallback,
            "sampleFilesFailedCount": outcome.sample_failures.len(),
            "loadedSampleFilesFailedCount": loaded_sample_failure_count,
            "sampleFailures": outcome.sample_failures.iter().take(5).collect::<Vec<_>>(),
            "hint": "先修 sample= 相对路径并确认样本字节已按 assets/samples/manifest.json 外取；\
                     用 yeban_load_sfz 的 regionDetails.sampleFileState / sampleFailures 核对",
        }),
    ))
}

/// 把工程里的音符经一份**已解析**的 SFZ 渲染成交织立体声浮点母带。
///
/// 语义（每条都刻意可判据化）：
///
/// - **每个音符整段一次**：区域选择 / 速率 / 增益都只算一次，然后在目标帧区间上写一遍；
/// - **块无关**：样本波形由绝对采样点下标算出 ⇒ 同一输入逐位相同；
/// - **首尾淡出**：末尾 [`NOTE_FADE_FRAMES`] 帧线性淡出（去咔哒），淡入不做
///   （SFZ 的起音包络不在本切片内，如实登记）；
/// - 越出输出长度的部分**截断**（不写、不报错；`frames` 是调用方要的时长）。
///
/// # Errors
///
/// `sample_rate == 0` ⇒ `RENDER_FAILED`（除零在这里是明确拒绝，不是钳位）。
pub fn render(
    instrument: &Instrument<'_>,
    notes: &[SfzNote],
    tone_hz: f32,
    frames: u64,
    sample_rate: u32,
    sfz_path: Option<&Path>,
    initial_cc: &BTreeMap<u8, u8>,
) -> Result<SfzRenderOutcome, Fault> {
    if sample_rate == 0 {
        return Err(Fault::domain(CODE_RENDER, "输出采样率不得为 0"));
    }
    let channels = render::MASTER_CHANNELS;
    let total = usize::try_from(frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(channels);
    let mut samples = vec![0.0_f32; total];
    let engine_hz = sample_rate as f32;
    // 这对采样率只服务**两个**用途：① 区域选择后的 gate / 增益 / 循环
    // （`total_gain()` 与 `loops()` 都不吃 `sample_hz`）；② **内存正弦回退** ——
    // 下面的 `InMemorySfzSample::sine(tone_hz, engine_hz, ..)` 就是在 `engine_hz`
    // 上生成的，所以它的步进比恰好是 `pitch_ratio * engine_hz / engine_hz`。
    // ⛔ **文件样本不走这对**：它有自己的采样率（`SampleFileReading::sample_hz`），
    // 见 [`note_wave`] 里的 `file_rate` —— 拿 `engine_hz` 当 `sample_hz` 会让
    // 44.1 kHz 样本在 48 kHz 输出上快 48/44.1 ≈ 8.8%（≈ +1.47 半音）并提前耗尽。
    let mut regions_used: BTreeSet<usize> = BTreeSet::new();
    let mut notes_unmatched = 0u64;
    let mut notes_looping = 0u64;
    let mut notes_using_builtin_silence = 0u64;
    let mut notes_using_file_sample = 0u64;
    let mut notes_using_sine_fallback = 0u64;
    // ⭐ `#223`：区域参数读数（`prepare_sampler` 已退休；判据函数与
    //    `render::survey_sampler` **同一份**，`yeban_render_sfz_wav` 仍用本函数）。
    let mut notes_with_amplitude = 0u64;
    let mut notes_with_tune_cc = 0u64;
    let mut notes_with_volume_cc = 0u64;
    let mut notes_with_sample_span = 0u64;
    // ⭐ `#273`：多于一条区域命中同一音符的音符数（区域选择仍是"第一条"）。
    let mut notes_with_multiple_regions = 0u64;
    let mut notes_with_pan = 0u64;
    // ⭐ 只在库真的声明了 `trigger=release` / `release_key` 时才跑第二遍（否则零开销）。
    let release_regions = instrument.regions().iter().any(|region| {
        region
            .trigger
            .responds_to(TriggerEvent::NoteOff { pedal_down: false })
    });
    let mut cache = SampleCache::new();
    // ⭐ 触发上下文与独占组/复音限制的结束帧都先在排程上算定：关断会改写**更早**
    // 音符的音尾，必须发生在任何样本被写进输出之前。
    let context = note_trigger_context(notes);
    let cuts = voice_end_frames(instrument, notes, &context, initial_cc, engine_hz);
    for (index, note) in notes.iter().enumerate() {
        let (occurrence, held) = context[index];
        let mut note = *note;
        note.frames = note
            .frames
            .min(cuts[index].end.saturating_sub(note.start_frame))
            .max(1);
        let cut_fade = cuts[index].fade;
        // ⭐ `#221`：区域选择 / 速率 / 增益 / 样本来源**只有一份实现**（[`note_wave`]）。
        // ⚠ 走这条路**发声**的只有 `yeban_render_sfz_wav`；`yeban_render_master` 自
        // `#274` 起不经这里发声（它只调 [`survey_sampler`] 取读数，音频由引擎的
        // SFZ 支路渲染，钉住这条的判据是 `tests/sampler_source_single_path.rs`）。
        let Some(wave) = note_wave_at_with_cuts(
            instrument,
            &note,
            tone_hz,
            engine_hz,
            sfz_path,
            &mut cache,
            initial_cc,
            occurrence,
            Some(held),
            TriggerEvent::NoteOn,
            0.0,
            &cuts[index].layers,
        ) else {
            notes_unmatched = notes_unmatched.saturating_add(1);
            continue;
        };
        regions_used.insert(wave.region_index);
        // ⭐ `#273`：这个音符被**多于一条**区域命中 ⇒ 引擎会叠加全部，本渲染器只取第一条。
        // 只数发声的音符；`wave.layered` 由 [`note_wave`] 在**同一次**选择里顺手算出。
        if wave.layered {
            notes_with_multiple_regions = notes_with_multiple_regions.saturating_add(1);
        }
        if wave.panned_layers > 0 {
            notes_with_pan = notes_with_pan.saturating_add(1);
        }
        // ⭐ `#223`：四类已知但不生效的区域参数，逐音符数出来（键进 `unsupported`）。
        if let Some(region) = instrument.regions().get(wave.region_index) {
            // ⭐ 静态 `amplitude` 与 `amplitude_onccN` **现在都真的应用了**
            // （见 [`note_wave`] 的最外层乘子）⇒ 只有"曲线解不出"（`unresolved > 0`）
            // 才登记 `sfzAmplitude`，否则这个键就是假话。
            if wave.amplitude_unresolved > 0 {
                notes_with_amplitude = notes_with_amplitude.saturating_add(1);
            }
            if region_declares_cc_target(region, ModTarget::Tune) {
                notes_with_tune_cc = notes_with_tune_cc.saturating_add(1);
            }
            if region_declares_cc_target(region, ModTarget::Volume) {
                notes_with_volume_cc = notes_with_volume_cc.saturating_add(1);
            }
            if region_declares_sample_span(region) {
                notes_with_sample_span = notes_with_sample_span.saturating_add(1);
            }
        }
        if wave.looping {
            notes_looping = notes_looping.saturating_add(1);
        }
        match wave.kind {
            NoteSampleKind::BuiltinSilence => {
                notes_using_builtin_silence = notes_using_builtin_silence.saturating_add(1);
            }
            NoteSampleKind::FileSample => {
                notes_using_file_sample = notes_using_file_sample.saturating_add(1);
            }
            NoteSampleKind::SineFallback => {
                notes_using_sine_fallback = notes_using_sine_fallback.saturating_add(1);
            }
        }
        let span = usize::try_from(note.frames.max(1)).unwrap_or(0);
        let mono = &wave.mono;
        let written = wave.written;
        let start = usize::try_from(note.start_frame).unwrap_or(usize::MAX);
        if start >= samples.len() / channels {
            continue;
        }
        let limit = span.min(written);
        let fade_frames = cut_fade.max(NOTE_FADE_FRAMES);
        // ⭐ 声相：区域 `pan` 已经把左右分开累进 `mono` / `mono_r`；没有声相的层
        // `mono_r == None` ⇒ 右声道复用左声道（⛔ 不是"右声道静音"）。
        let right_channel: &[f32] = wave.mono_r.as_deref().unwrap_or(mono);
        for (offset, sample) in mono.iter().enumerate().take(limit) {
            let frame = start + offset;
            if frame >= frames as usize {
                break;
            }
            // 末尾线性淡出（只在音符自己的时值内，不影响别的音符）。
            // ⭐ 被关断的音符按 `off_mode=time` 的 `off_time` 秒数淡出（引擎 `#331`
            // 同一条口径：长度 = `off_time × 采样率`）；其余沿用 64 帧去咔哒。
            let remaining = limit.saturating_sub(offset) as u64;
            let envelope = if remaining <= fade_frames {
                remaining as f32 / fade_frames as f32
            } else {
                1.0
            };
            let value = sample * envelope;
            let right_value = right_channel.get(offset).copied().unwrap_or(*sample) * envelope;
            let base = frame * channels;
            samples[base] += value * note.gain_l;
            samples[base + 1] += right_value * note.gain_r;
        }
        // ⭐ `trigger=release` / `release_key`：音符的结束帧当作 note-off，从这里开始
        // 播释放采样。离线没有踏板状态 ⇒ 用 `NoteOff { pedal_down: false }`（规范里
        // `release` 与 `release_key` 在这一档都发声）。`rt_decay` 按**按住时长**衰减。
        if release_regions {
            let tail = (RELEASE_TAIL_SECONDS * engine_hz) as u64;
            let note_off = note.start_frame.saturating_add(note.frames);
            let release_note = SfzNote {
                start_frame: note_off,
                frames: tail.max(1),
                ..note
            };
            let held_seconds = note.frames as f32 / engine_hz;
            if let Some(release_wave) = note_wave_at(
                instrument,
                &release_note,
                tone_hz,
                engine_hz,
                sfz_path,
                &mut cache,
                initial_cc,
                occurrence,
                Some(0),
                TriggerEvent::NoteOff { pedal_down: false },
                held_seconds,
            ) {
                let release_start = usize::try_from(note_off).unwrap_or(usize::MAX);
                if release_start < frames as usize {
                    let room = frames as usize - release_start;
                    let release_limit = release_wave.written.min(release_wave.mono.len()).min(room);
                    let release_right: &[f32] =
                        release_wave.mono_r.as_deref().unwrap_or(&release_wave.mono);
                    for (offset, sample) in release_wave.mono.iter().enumerate().take(release_limit)
                    {
                        let remaining = release_limit.saturating_sub(offset) as u64;
                        let envelope = if remaining <= NOTE_FADE_FRAMES {
                            remaining as f32 / NOTE_FADE_FRAMES as f32
                        } else {
                            1.0
                        };
                        let right_value =
                            release_right.get(offset).copied().unwrap_or(*sample) * envelope;
                        let base = (release_start + offset) * channels;
                        samples[base] += sample * envelope * note.gain_l;
                        samples[base + 1] += right_value * note.gain_r;
                    }
                }
            }
        }
    }
    let peak = math::peak_of(&samples);
    let outcome = SfzRenderOutcome {
        samples,
        frames,
        peak,
        notes_scheduled: u64::try_from(notes.len()).unwrap_or(u64::MAX),
        notes_unmatched,
        regions_used: regions_used.into_iter().collect(),
        notes_looping,
        notes_using_builtin_silence,
        notes_using_file_sample,
        notes_using_sine_fallback,
        sample_sources: {
            let mut sources: Vec<String> = cache
                .entries_iter()
                .filter_map(|(_, entry)| {
                    entry.as_ref().ok().map(|reading| reading.describe.clone())
                })
                .collect();
            sources.sort_unstable();
            sources.dedup();
            sources
        },
        sample_failures: {
            let mut failures: Vec<String> = cache
                .entries_iter()
                .filter_map(|(path, entry)| {
                    entry
                        .as_ref()
                        .err()
                        .map(|reason| format!("unreadable({}): {reason}", path.display()))
                })
                .collect();
            failures.sort_unstable();
            failures.dedup();
            failures
        },
        sample_reads_truncated: cache.truncated(),
        sample_truncation: cache.truncation(),
        sample_frames_loaded: cache.frames_loaded(),
        notes_with_amplitude,
        notes_with_tune_cc,
        notes_with_volume_cc,
        notes_with_sample_span,
        notes_with_multiple_regions,
        notes_with_pan,
    };
    if let Some(fault) = no_source_render_fault(&outcome, 0) {
        return Err(fault);
    }
    Ok(outcome)
}

/// 一个音符的**样本来源裁决**（三种互斥出口；读数按它们分类计数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoteSampleKind {
    /// `sample=*silence`：按设计不产生采样输出（写零帧）。
    BuiltinSilence,
    /// 真的读到了文件样本并用它发声。
    FileSample,
    /// 读不到文件 ⇒ 回退到内存正弦（如实记账）。
    SineFallback,
}

/// 一个音符经采样器算出的**最终单声道波形**（已含区域增益）。
///
/// ⛔ 不含轨增益 / 声相 / 末尾淡出 —— 那三样是**调用方**的口径
/// （`yeban_render_sfz_wav` 乘音符自己的 `gain_l`/`gain_r` 并加淡出；
/// `yeban_render_master` 乘轨增益 `mute/solo × volume_db`）。
/// 区域 `pan`（**百分比**，`-100..=100`）→ 左右增益。
///
/// 与引擎**同一条**口径（`yeban-engine/src/mixer.rs` 的 `centered_pan_gains` ＋
/// `PanLaw::ConstantPowerMinus3dB`）：
///
/// * `pan == 0`（或非有限）⇒ `(1.0, 1.0)` —— **中心恒等**，⛔ 不许把居中内容无端压低 3 dB；
/// * 否则按等功率曲线 `(cos θ, sin θ)`，`θ = (p + 1) / 2 × π/2`。
///
/// ⚠ 引擎那条规则的 3.01 dB 台阶（`pan = 0` 与 `pan = ±ε` 之间）**照样继承**：
/// 两个实现必须逐位同款，否则离线导出与引擎监听会在中性声相上分叉。
#[must_use]
fn region_pan_gains(pan_percent: f32) -> (f32, f32) {
    if !pan_percent.is_finite() || pan_percent == 0.0 {
        return (1.0, 1.0);
    }
    let p = (pan_percent / 100.0).clamp(-1.0, 1.0);
    let angle = (p + 1.0) * 0.5 * std::f32::consts::FRAC_PI_2;
    // ⚠ `libm::cosf` / `libm::sinf` 而不是 `angle.cos()` / `angle.sin()`：
    // `ARCH-DET-001` 要求"统一启用纯 Rust libm"，禁止落到宿主 libm —— 否则同
    // 一份工程导出的母带会随平台差 LSB。本 crate 的判据
    // `probe_authenticity::the_crates_own_transcendental_call_sites_are_the_registered_list`
    // 会当场把 std 的 `.cos()` / `.sin()` 抓出来（v13 第一版就是这么红的；
    // 与本文件 `InMemorySfzSample::sine` 的 `libm::sinf` 同款修法）。纯 Rust
    // libm 在各平台逐位相同，且引擎侧 `mixer::pan_gains` 用的就是同一份
    // `libm::cosf` / `libm::sinf` ⇒ 两侧增益仍逐位同款，行为零变化。
    (libm::cosf(angle).max(0.0), libm::sinf(angle).max(0.0))
}

pub(super) struct NoteWave {
    /// 左声道波形（长度 = 该音符的时值帧；`written` 之后是 0）。
    ///
    /// ⚠ 名仍叫 `mono`（历史名）：**没有**任何区域带声相时它就是"两个声道共用的一份"，
    /// `mono_r == None` 即此意；一旦有层带声相，`mono_r` 才是右声道。
    pub mono: Vec<f32>,
    /// ⭐ 右声道（只有**至少一层**带非中性 `pan` 时才存在）。
    pub mono_r: Option<Vec<f32>>,
    /// ⭐ 带非中性 `pan` 的层数（0 ⇒ 两声道逐位相同）。
    pub panned_layers: usize,
    /// 实际写入的帧数（读到样本末尾就停）。
    pub written: usize,
    /// 命中的区域下标。
    pub region_index: usize,
    /// 该区域是否要求循环（本实现**不**展开循环，只响一遍）。
    pub looping: bool,
    /// ⭐ `#273`：**多于一条**区域命中这个音符（引擎叠加全部，本渲染器只取第一条）。
    pub layered: bool,
    /// 样本来源裁决。
    pub kind: NoteSampleKind,
    /// ⭐ `amplitude` 族里**曲线解不出**的调制项个数（0 = 已完整应用）。
    ///
    /// 只有 `> 0` 时 `sfzAmplitude` 才进 `unsupported`：静态值与能解出曲线的 CC
    /// 调制项现在都真的乘进了增益（见 [`note_wave`] 的 `amplitude_value_with_cc`）。
    pub amplitude_unresolved: usize,
}

/// ⭐ 离线侧的 `ampeg_*` 包络：**与引擎 [`yeban_engine`] 的 `AmpegRun` 同一形状**
/// （延迟 → 起音 → 保持 → 衰减 → 保持电平 → 末段释放），但只保留逐样本要用的量。
///
/// 为什么这里再写一份而不是直接引用引擎那个类型：`yeban-mcp` 的清单规则是
/// "轻量 crate：不拖音频栈进 MCP"（见 `Cargo.toml` 里 `yeban-midi` 那一段的注释），
/// 而 `AmpegRun` 定义在 `yeban-engine`。形状口径逐条抄自
/// `yeban-engine/src/sfz_instrument.rs` 的 `AmpegRun::level_at` 与 `release_scale`：
/// 段内**线性**、`sustain` 是**百分比 ÷ 100** 的线性电平、释放段乘 `(R − k) / R`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AmpegCurve {
    delay_end: u32,
    attack_end: u32,
    hold_end: u32,
    decay_end: u32,
    start: f32,
    sustain: f32,
    release_frames: u32,
}

impl AmpegCurve {
    /// 自音符起点第 `t` 帧、音符总长 `len` 帧处的线性电平（含末段释放）。
    fn level(&self, t: u32, len: u32) -> f32 {
        let base = if t < self.delay_end {
            self.start
        } else if t < self.attack_end {
            self.start
                + (1.0 - self.start)
                    * ((t - self.delay_end) as f32 / (self.attack_end - self.delay_end) as f32)
        } else if t < self.hold_end {
            1.0
        } else if t < self.decay_end {
            1.0 - (1.0 - self.sustain)
                * ((t - self.hold_end) as f32 / (self.decay_end - self.hold_end) as f32)
        } else {
            self.sustain
        };
        if self.release_frames == 0 {
            return base;
        }
        let release_start = len.saturating_sub(self.release_frames);
        if t < release_start {
            return base;
        }
        let walked = t - release_start;
        if walked >= self.release_frames {
            return 0.0;
        }
        base * ((self.release_frames - walked) as f32 / self.release_frames as f32)
    }
}

/// 秒 → 帧（与引擎 `seconds_to_frames` 同一条口径：**四舍五入**、非有限/非正记 0、饱和不 panic）。
fn seconds_to_frames(seconds: f32, engine_hz: f32) -> u32 {
    let raw = f64::from(seconds) * f64::from(engine_hz);
    if !raw.is_finite() || raw <= 0.0 {
        0
    } else if raw >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        raw.round() as u32
    }
}

/// ⭐ 把一个区域的 `ampeg_*`（**逐参数**过 CC 探针求值，含 `ampeg_*onccN`）归约成
/// [`AmpegCurve`]；七个参数都在透明缺省 ⇒ `None`（＝ 一个浮点运算都不加，逐位不变）。
fn offline_ampeg(
    instrument: &Instrument<'_>,
    region: &Region<'_>,
    probe: &dyn Fn(u8) -> u8,
    engine_hz: f32,
) -> Option<AmpegCurve> {
    let probe_some: Option<&dyn Fn(u8) -> u8> = Some(probe);
    let (attack, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Attack, probe_some);
    let (hold, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Hold, probe_some);
    let (decay, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Decay, probe_some);
    let (sustain, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Sustain, probe_some);
    let (release, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Release, probe_some);
    let (delay, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Delay, probe_some);
    let (start, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Start, probe_some);
    // 透明缺省：各段 0 秒、sustain 100 %、delay 0、start 0 %。
    if attack == 0.0
        && hold == 0.0
        && decay == 0.0
        && sustain == 100.0
        && release == 0.0
        && delay == 0.0
        && start == 0.0
    {
        return None;
    }
    let delay_frames = seconds_to_frames(delay, engine_hz);
    let attack_frames = seconds_to_frames(attack, engine_hz);
    let hold_frames = seconds_to_frames(hold, engine_hz);
    let decay_frames = seconds_to_frames(decay, engine_hz);
    let release_frames = seconds_to_frames(release, engine_hz);
    // 段边界饱和到 `u32::MAX` 不会 panic（`saturating_add`），与引擎同一形态。
    let attack_end = delay_frames.saturating_add(attack_frames);
    let hold_end = attack_end.saturating_add(hold_frames);
    let decay_end = hold_end.saturating_add(decay_frames);
    Some(AmpegCurve {
        delay_end: delay_frames,
        attack_end,
        hold_end,
        decay_end,
        start: (start / 100.0).clamp(0.0, 1.0),
        sustain: (sustain / 100.0).clamp(0.0, 1.0),
        release_frames,
    })
}

/// 源采样区间 `[offset, end)` 的**归约**（与引擎 `reduce_span` 同一口径：
/// 半开区间、终点 `min(end, pcm 长度)`、起点越界 ⇒ 空区间）。
fn sample_span_bounds(region: &Region<'_>, pcm_len: usize, rand: f32) -> (usize, usize) {
    let Some(span) = region.playback_span_with_rand(rand) else {
        // `end=-1`（`SampleEnd::Silent`）：区域**仍被触发**，但不产出采样。
        return (0, 0);
    };
    let total = pcm_len as u64;
    let from = span.start.min(total);
    let to = span.end.unwrap_or(total).min(total).max(from);
    (from as usize, to as usize)
}

/// **唯一的**"一个音符怎么响"实现：区域选择 → 播放速率 → 总增益 → 样本来源。
///
/// 返回 `None` 的唯一情形是"这个音符在这份 SFZ 里不发声"：没有区域匹配它的
/// 键/力度，或区域的播放速率/增益不可用（沿用既有的那一条守卫）。
///
/// 为什么抽出来（`#221`）：`yeban_render_master` 现在**真的消费**
/// `TrackV3.sampler`，而它必须与 `yeban_render_sfz_wav` 用的是**同一条**音源路径。
/// 如果各自写一遍区域选择，两条路会在"哪个样本、多快、多响"上漂移 —— 那正是
/// "监听/导出的不是同一个作品"那一族缺陷。
/// ⭐ **本轮（0006）**：这个函数不再"只取第一条命中区域"——
/// 遍历**全部**命中区域，逐条渲染后叠加（＝引擎 `render_note_into` 的多声部），
/// 逐条过 `lorand` / `hirand` 随机门与 `seq_*` 轮替，逐条按自己的 `loop_start/loop_end`
/// **展开循环**。任一条不发声（随机门关、轮替没选中、速率不可用、增益 0）只跳过它自己，
/// ⛔ 不连坐整个音符。`occurrence` 缺省取 `0`（＝第一条轮替变体）。
#[cfg(test)]
pub(super) fn note_wave(
    instrument: &Instrument<'_>,
    note: &SfzNote,
    tone_hz: f32,
    engine_hz: f32,
    sfz_path: Option<&Path>,
    cache: &mut SampleCache,
    initial_cc: &BTreeMap<u8, u8>,
) -> Option<NoteWave> {
    note_wave_at(
        instrument,
        note,
        tone_hz,
        engine_hz,
        sfz_path,
        cache,
        initial_cc,
        0,
        Some(0),
        TriggerEvent::NoteOn,
        0.0,
    )
}

/// [`note_wave`] 的**带触发序号**版本：`occurrence` 是该音高的第几次 note-on（从 0 起），
/// 与引擎 `seq_occurrence[note]` 同一条语义，用来选 `seq_*` 轮替变体。
#[allow(clippy::too_many_arguments)]
pub(super) fn note_wave_at(
    instrument: &Instrument<'_>,
    note: &SfzNote,
    tone_hz: f32,
    engine_hz: f32,
    sfz_path: Option<&Path>,
    cache: &mut SampleCache,
    initial_cc: &BTreeMap<u8, u8>,
    occurrence: u64,
    held_notes: Option<u32>,
    event: TriggerEvent,
    held_seconds: f32,
) -> Option<NoteWave> {
    note_wave_at_with_cuts(
        instrument,
        note,
        tone_hz,
        engine_hz,
        sfz_path,
        cache,
        initial_cc,
        occurrence,
        held_notes,
        event,
        held_seconds,
        &[],
    )
}

/// [`note_wave_at`] ＋**逐层关断表**（`(区域下标, 结束帧, 淡出帧数)`）：
/// 被 `off_by` / `note_polyphony` 掐掉的**那一层**在这里被截断并淡出，
/// 同一个音符的其它层不受影响（＝引擎逐声部退休）。
#[allow(clippy::too_many_arguments)]
pub(super) fn note_wave_at_with_cuts(
    instrument: &Instrument<'_>,
    note: &SfzNote,
    tone_hz: f32,
    engine_hz: f32,
    sfz_path: Option<&Path>,
    cache: &mut SampleCache,
    initial_cc: &BTreeMap<u8, u8>,
    occurrence: u64,
    held_notes: Option<u32>,
    event: TriggerEvent,
    held_seconds: f32,
    layer_cuts: &[(usize, u64, u64)],
) -> Option<NoteWave> {
    let rates = RenderRates::new(engine_hz, engine_hz);
    let cc_probe = |cc: u8| -> u8 { initial_cc.get(&cc).copied().unwrap_or(0) };
    // 同一次触发的**一个**随机数：`lorand` / `hirand` / `amp_random` / `offset_random`
    // 共用它（规范对四族都写 "computed when the note is triggered"）。
    let rand = trigger_rand(note.start_frame, note.pitch, 1);
    let span = usize::try_from(note.frames.max(1)).unwrap_or(0);
    let mut mono = vec![0.0_f32; span];
    // ⭐ 右声道只有"至少一层带声相"时才分配（否则 `mono_r == None` ⇒ 两声道共用 `mono`）。
    let mut mono_r: Option<Vec<f32>> = None;
    let mut panned_layers = 0usize;
    let mut written = 0usize;
    let mut region_index = 0usize;
    let mut regions_hit = 0usize;
    let mut looping = false;
    let mut amplitude_unresolved = 0usize;
    let mut saw_file_sample = false;
    let mut saw_sine_fallback = false;
    let mut saw_silence = false;

    let candidates: Vec<(usize, &Region<'_>)> =
        select_regions(instrument, note, initial_cc, occurrence, held_notes, event)
            .into_iter()
            .filter_map(|index| {
                instrument
                    .regions()
                    .get(index)
                    .map(|region| (index, region))
            })
            .collect();

    for (index, region) in candidates {
        if regions_hit == 0 {
            region_index = index;
        }
        regions_hit += 1;
        let spec = region.playback_spec(note.pitch, note.velocity, rates);
        let (amplitude_value, unresolved) = instrument.amplitude_value_with_cc(region, &cc_probe);
        amplitude_unresolved += unresolved;
        let baked = bake_cc_mods(region.cc_modulations(), |curve_index| {
            instrument
                .curve(curve_index)
                .cloned()
                .or_else(|| yeban_sfz::curve::Curve::built_in(curve_index))
        });
        let volume_ratio = volume_ratio_with_baked(&baked, Some(&cc_probe));
        let tune_ratio = tune_ratio_with_baked(&baked, Some(&cc_probe));
        let ampeg = offline_ampeg(instrument, region, &cc_probe, engine_hz);
        let random_gain = amp_random_gain(region.amp_random, rand);
        // ⭐ `rt_decay`（dB/秒，只作用于 `trigger=release` 一族）：按住越久，释放采样越轻。
        let rt_decay = if matches!(event, TriggerEvent::NoteOff { .. }) {
            rt_decay_gain(region.rt_decay, held_seconds)
        } else {
            1.0
        };
        let gain = spec.total_gain()
            * (amplitude_value / AMPLITUDE_DEFAULT_PERCENT)
            * volume_ratio
            * random_gain
            * rt_decay;
        let rate = region.playback_rate(note.pitch, rates) * tune_ratio;
        // 单条区域不可用（速率/增益）⇒ 只跳过它自己（引擎也是逐声部退休）。
        if !(rate.is_finite() && rate > 0.0) || gain == 0.0 {
            continue;
        }
        looping |= spec.loops();
        let builtin_silence = region.is_builtin_silence();
        let file_sample = if builtin_silence {
            None
        } else {
            sfz_path.and_then(|sfz| {
                let raw = region.sample_path();
                if raw.trim().is_empty() {
                    return None;
                }
                let resolved = resolve_sample_path(sfz, &raw).ok()?;
                cache.get(&resolved).ok()
            })
        };
        let mut layer = vec![0.0_f32; span];
        let (mut layer_written, _layer_kind) = if builtin_silence {
            saw_silence = true;
            (span, NoteSampleKind::BuiltinSilence)
        } else if let Some(reading) = &file_sample {
            saw_file_sample = true;
            let file_rate = region
                .playback_rate(note.pitch, RenderRates::new(reading.sample_hz, engine_hz))
                * tune_ratio;
            // ⭐ 本渲染器（`yeban_render_sfz_wav` 试听／读数路）的层模型是
            // **单声道波形＋区域声像** ⇒ 多声道样本在这里**显式取声道 0**
            // （与改前折声道 0 的读数逐位一致）。⛔ 不是静默折叠：装载读数的
            // `describe` 如实带 `channels=<n>`；真立体声走 `yeban_render_master`
            // 的引擎支路（保声道提供表 ⇒ 引擎立体声通路，台账 §15.8）。
            let mono_storage: Vec<f32>;
            let sample_pcm: &[f32] = if reading.channels > 1 {
                mono_storage = reading
                    .pcm
                    .iter()
                    .step_by(usize::from(reading.channels))
                    .copied()
                    .collect();
                &mono_storage
            } else {
                &reading.pcm
            };
            let (from, to) = sample_span_bounds(region, sample_pcm.len(), rand);
            // ⭐ 循环展开：引擎把 `loop_mode` 区域按 `[loop_start, loop_end)` 反复读到
            // 音符结束；离线此前只响一遍 ⇒ 长音在第一个循环长度处就断。
            let source: Vec<f32> = if spec.loops() {
                loop_expanded_pcm(
                    &sample_pcm[from..to],
                    spec.loop_window,
                    from as u64,
                    span,
                    file_rate,
                )
            } else {
                sample_pcm[from..to].to_vec()
            };
            let pcm = if spec.direction == PlayDirection::Reverse {
                let mut reversed = source;
                reversed.reverse();
                reversed
            } else {
                source
            };
            (
                render_pcm_into(&pcm, file_rate, gain, &mut layer),
                NoteSampleKind::FileSample,
            )
        } else {
            saw_sine_fallback = true;
            let want = note.frames.saturating_add(NOTE_FADE_FRAMES).max(1);
            let sample_frames = usize::try_from(want.min(8_000_000)).unwrap_or(0).max(2);
            let sample = InMemorySfzSample::sine(tone_hz, engine_hz, sample_frames);
            (
                render_pcm_into(&sample.pcm, rate, gain, &mut layer),
                NoteSampleKind::SineFallback,
            )
        };
        // ⭐ 包络**逐层**施加（叠加之后再乘会张冠李戴）。
        if let Some(curve) = ampeg {
            let len = layer_written as u32;
            for (sample_index, value) in layer.iter_mut().enumerate().take(layer_written) {
                *value *= curve.level(sample_index as u32, len);
            }
        }
        // ⭐ **逐层关断**：这一层被 `off_by` / `note_polyphony` 掐掉 ⇒ 只截这一层并淡出，
        // 同音符的其它层继续响（引擎关的是声部，⛔ 不是整个音符）。
        if let Some(&(_, end, fade)) = layer_cuts.iter().find(|(region, _, _)| *region == index) {
            let relative =
                usize::try_from(end.saturating_sub(note.start_frame)).unwrap_or(usize::MAX);
            let limit = layer_written.min(relative);
            if limit < layer_written {
                let fade_frames = fade.max(NOTE_FADE_FRAMES).max(1) as usize;
                for (sample_index, value) in layer.iter_mut().enumerate().take(limit) {
                    let remaining = limit - sample_index;
                    if remaining < fade_frames {
                        *value *= remaining as f32 / fade_frames as f32;
                    }
                }
                layer_written = limit;
            }
        }
        let (pan_l, pan_r) = region_pan_gains(spec.pan);
        if (pan_l, pan_r) == (1.0, 1.0) {
            for (sample_index, value) in layer.iter().enumerate().take(layer_written) {
                mono[sample_index] += value;
            }
            if let Some(right) = mono_r.as_mut() {
                for (sample_index, value) in layer.iter().enumerate().take(layer_written) {
                    right[sample_index] += value;
                }
            }
        } else {
            panned_layers += 1;
            // 第一次需要右声道时，把"此前那些中性层"已累加的内容整份复制过去
            // （它们本来就该在两个声道同值）。
            let right = mono_r.get_or_insert_with(|| mono.clone());
            for (sample_index, value) in layer.iter().enumerate().take(layer_written) {
                mono[sample_index] += value * pan_l;
                right[sample_index] += value * pan_r;
            }
        }
        written = written.max(layer_written);
    }
    if regions_hit == 0 {
        return None;
    }
    let kind = if saw_file_sample {
        NoteSampleKind::FileSample
    } else if saw_sine_fallback {
        NoteSampleKind::SineFallback
    } else {
        debug_assert!(saw_silence);
        NoteSampleKind::BuiltinSilence
    };
    Some(NoteWave {
        mono,
        mono_r,
        panned_layers,
        written,
        region_index,
        looping,
        layered: regions_hit > 1,
        kind,
        amplitude_unresolved,
    })
}

/// ⭐ **循环窗口展开**：把 `[loop_start, loop_end)` 反复接到音头之后，够这个音符用完。
///
/// * `slice` 是**已按 `offset` / `end` 裁过**的源采样；`from` 是那段的起点（源采样点），
///   用来把窗口的绝对坐标换算成切片内坐标。
/// * `need` 由 `span × rate`（这个音符在**源帧**上要用到的长度）推出，多留 2 帧给线性插值的右邻。
/// * 窗口解不出（越界 / 空 / 单帧）⇒ **原样返回切片**（＝ 不展开，与引擎"窗口无效 ⇒
///   不循环"同一条），⛔ 不造死循环。
/// * 长度上限 `8_000_000` 源帧（与正弦回退的上限同一口径）⇒ 病态窗口不会吃爆内存。
#[must_use]
fn loop_expanded_pcm(
    slice: &[f32],
    window: Option<LoopWindow>,
    from: u64,
    span: usize,
    rate: f32,
) -> Vec<f32> {
    let Some(window) = window else {
        return slice.to_vec();
    };
    let loop_start = usize::try_from(u64::from(window.start).saturating_sub(from)).unwrap_or(0);
    let loop_end = usize::try_from(u64::from(window.end).saturating_sub(from)).unwrap_or(0);
    let body_start = loop_start.min(slice.len());
    let body_end = loop_end.min(slice.len());
    if body_end <= body_start + 1 {
        return slice.to_vec();
    }
    let wanted = (span as f32 * rate.max(0.0)).ceil() as usize + 2;
    let need = wanted.min(8_000_000).max(body_end);
    let mut out = Vec::with_capacity(need);
    out.extend_from_slice(&slice[..body_start]);
    let body = &slice[body_start..body_end];
    while out.len() < need {
        out.extend_from_slice(body);
    }
    out
}

/// 一条采样器轨的**只读读数**（⭐ `#274`：发声改由引擎的 SFZ 支路负责，
/// 本层**不再**逐音符烘 PCM ⇒ `prepare_sampler`／`PreparedSampler` 已退休）。
///
/// 为什么还留这一组读数：`data.sources[].sampler` 的字段是响应契约的一部分
/// （既有判据逐条读它们），而且"这条轨命中了什么"与"引擎会怎么响"是**同一份**
/// 已解析区域表上的两个投影 —— 读数从区域表来，⛔ 不是第二份音源。
///
/// ⚠ 与引擎口径的**差别如实登记**：区域选择用 `matches_key && matches_velocity`
/// ＋ **事件门控** `Trigger::responds_to(NoteOn)`（与 `#221` 的 `note_wave` 和引擎摊平门控
/// 同一条），仍**不含**通道 / keyswitch / CC 门控
/// —— 那些由引擎在摊平期烧进掩码。因此"读数说命中、引擎不出声"的情形只可能出现在
/// 那些门控上；`sfzAmplitude` 只在**曲线解不出**时登记。`sfzTuneCcModulation` /
/// `sfzVolumeCcModulation` 两个键已撤：`volume` / `tune` 族的 CC 调制现在真的乘进
/// 增益与播放速率（与引擎 `render_note_into_with_cc` 同一处施加点、同一份求值）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SamplerSurvey {
    /// 排程音符数（含没匹配到区域的）。
    pub notes_total: u64,
    /// 没匹配到任何区域的音符数。
    pub notes_unmatched: u64,
    /// 至少有一条命中区域要求循环的音符数（引擎**真的**展开循环）。
    pub notes_looping: u64,
    /// 至少有一条命中区域的样本**真的解码成功**的音符数。
    pub notes_using_file_sample: u64,
    /// 命中区域**只有**内建静音（`*silence`）的音符数。
    pub notes_using_builtin_silence: u64,
    /// 有命中区域、但**没有任何已解码样本**的音符数
    /// （引擎按"缺样本 ⇒ 静音 ＋ 计数"处理，⛔ 不回退正弦）。
    pub notes_without_sample: u64,
    /// 命中区域里**声明了 `ampeg_*`**（非缺省）的个数（引擎**应用**它，读数仍如实给出）。
    pub regions_with_envelope: u64,
    /// 命中区域里声明了 **`amplitude_oncc*`**（CC 调制）的个数。
    ///
    /// ⭐ `#274`：静态 `amplitude` 已由引擎应用 ⇒ **不再**计入这个键；只有 CC 那一半
    /// （本层没有 CC 状态）仍登记 `sfzAmplitude`。
    pub notes_with_amplitude_cc: u64,
    /// 命中区域里声明了 **`tune` 的 CC 调制**的个数（读数保留；渲染已由
    /// `with_cc(project)` 真的消费，⛔ 不再登记 `sfzTuneCcModulation`）。
    pub notes_with_tune_cc: u64,
    /// 命中区域里声明了 **`volume` 的 CC 调制**的个数（读数保留；渲染已由
    /// `with_cc(project)` 真的消费，⛔ 不再登记 `sfzVolumeCcModulation`）。
    pub notes_with_volume_cc: u64,
    /// **多于一条**区域命中同一音符的音符数（引擎叠加全部 —— ⭐ `#274` 起不再是
    /// "已知分叉"，只是读数）。
    pub notes_with_multiple_regions: u64,
}

/// 在**已解析**的区域表上投影出 [`SamplerSurvey`]（`#274`；⛔ 不渲染、⛔ 不读盘）。
///
/// `decoded` 是本轨**真的解码成功**的 `sample=` 原样字符串集合
/// （由 `render.rs` 的 provider 从同一份区域表 + `SampleCache` 得到）。
///
/// `notes` 是 `(起始帧, 时值帧, 音高, 力度)`；只有后两项参与读数。
pub(super) fn survey_sampler(
    instrument: &Instrument<'_>,
    notes: &[(u64, u64, u8, u8)],
    decoded: &BTreeSet<String>,
) -> SamplerSurvey {
    let mut survey = SamplerSurvey {
        notes_total: u64::try_from(notes.len()).unwrap_or(u64::MAX),
        ..SamplerSurvey::default()
    };
    for &(_start, _frames, pitch, velocity) in notes {
        // ⭐ 事件门控与 `note_wave` **同一条**（本片）：读数是"引擎会怎么响"的投影，
        // 而引擎的摊平门控按 note-on 事件清零 release 族的键掩码 ⇒ 这里⛔ 不能把
        // `trigger=release` 区域算成"这个 note-on 命中"。
        let mut matching = instrument.regions().iter().filter(|region| {
            region.matches_key(pitch)
                && region.matches_velocity(velocity)
                && region.trigger.responds_to(TriggerEvent::NoteOn)
        });
        let Some(first) = matching.next() else {
            survey.notes_unmatched = survey.notes_unmatched.saturating_add(1);
            continue;
        };
        let mut layered = matching.next().is_some();
        let mut looping = first
            .playback_spec(pitch, velocity, RenderRates::default())
            .loops();
        let mut has_file_sample = {
            let raw = first.sample_path();
            !first.is_builtin_silence() && decoded.contains(raw.as_ref())
        };
        let mut has_builtin_silence = first.is_builtin_silence();
        let envelope = region_declares_envelope(first);
        let amplitude_cc = region_declares_cc_target(first, ModTarget::Amplitude);
        let tune_cc = region_declares_cc_target(first, ModTarget::Tune);
        let volume_cc = region_declares_cc_target(first, ModTarget::Volume);
        // 其余命中的区域只参与"有没有文件样本 / 内建静音 / 循环"这四条读数：
        // 引擎会把**每一条**命中区域都建成声部 ⇒ 判定必须看全集（⛔ 只看第一条）。
        for region in matching {
            layered = true;
            looping |= region
                .playback_spec(pitch, velocity, RenderRates::default())
                .loops();
            let raw = region.sample_path();
            has_file_sample |= !region.is_builtin_silence() && decoded.contains(raw.as_ref());
            has_builtin_silence |= region.is_builtin_silence();
            // ⚠ 包络 / CC 三条仍按**第一条**数（与 `#221` 的读数口径**逐位不变**）；
            //    它们不是"引擎会不会响"的判据，而是"作者写了什么"的逐音符计数。
        }
        if layered {
            survey.notes_with_multiple_regions =
                survey.notes_with_multiple_regions.saturating_add(1);
        }
        if looping {
            survey.notes_looping = survey.notes_looping.saturating_add(1);
        }
        if has_file_sample {
            survey.notes_using_file_sample = survey.notes_using_file_sample.saturating_add(1);
        } else if has_builtin_silence {
            survey.notes_using_builtin_silence =
                survey.notes_using_builtin_silence.saturating_add(1);
        } else {
            survey.notes_without_sample = survey.notes_without_sample.saturating_add(1);
        }
        if envelope {
            survey.regions_with_envelope = survey.regions_with_envelope.saturating_add(1);
        }
        if amplitude_cc {
            survey.notes_with_amplitude_cc = survey.notes_with_amplitude_cc.saturating_add(1);
        }
        if tune_cc {
            survey.notes_with_tune_cc = survey.notes_with_tune_cc.saturating_add(1);
        }
        if volume_cc {
            survey.notes_with_volume_cc = survey.notes_with_volume_cc.saturating_add(1);
        }
    }
    survey
}

/// 该区域是否**声明了** SFZ 的幅度包络（`ampeg_*` 非缺省值）。
///
/// 缺省值由 `yeban-sfz` 的 `AMPEG_*` 常量钉住：attack/hold/decay/release 全 `0`、
/// sustain `100`（= 全程保持）⇒ 那是"没有包络"，⛔ 不算声明。
#[must_use]
fn region_declares_envelope(region: &Region<'_>) -> bool {
    region.ampeg_attack > 0.0
        || region.ampeg_hold > 0.0
        || region.ampeg_decay > 0.0
        || region.ampeg_release > 0.0
        || region.ampeg_sustain < 100.0
}

/// 该区域是否声明了**某个目标**的 CC 调制项（`ccN` / `_ccN` / `_onccN` / `_curveccN`）。
///
/// ⚠ 只数"声明"，⛔ 不按 `delta == 0` 过滤：本渲染器没有 CC 状态，任何一条声明都
/// 无法求值；而"作者写了 `delta=0`"与"作者没写"是两件事（与 `off_time` 的
/// `None` / `Some(0.0)` 同一条区分口径）。
#[must_use]
fn region_declares_cc_target(region: &Region<'_>, target: ModTarget) -> bool {
    region.cc_mods.iter().any(|item| item.target == target)
}

/// 该区域是否声明了 **`offset` / `end`**（播放区间会被归约，而本渲染器不切片）。
///
/// 缺省是 `offset = 0` ＋ `end = unspecified`（播到样本末尾）—— 那恰好是本渲染器的
/// 行为，因此**只有**偏离这对缺省值才算"声明了区间"。
#[must_use]
fn region_declares_sample_span(region: &Region<'_>) -> bool {
    region.offset != 0 || !matches!(region.end, SampleEnd::Unspecified)
}

/// 把**一个**区域渲染进 `out`（`+=` 叠加），返回实际写入的帧数。
///
/// 与 `yeban-engine` 的 `SfzInstrument::render_note_into` 同一条语义（区域由调用方
/// 选好；线性插值；读到样本末尾就停）。为什么不直接调引擎那一个：那会把
/// `yeban-engine`（默认带 `cpal`）拖进本 crate，而 `yeban-mcp` 的清单注释明文写着
/// "轻量 crate：不拖音频栈进 MCP"。本函数只依赖 `yeban-sfz` 的公开读数。
fn render_pcm_into(pcm: &[f32], rate: f32, gain: f32, out: &mut [f32]) -> usize {
    if pcm.is_empty() {
        return 0;
    }
    let mut position = 0.0f32;
    let mut written = 0usize;
    for slot in out.iter_mut() {
        let index = position as usize;
        if index + 1 >= pcm.len() {
            break;
        }
        let frac = position - index as f32;
        let value = pcm[index] * (1.0 - frac) + pcm[index + 1] * frac;
        *slot += value * gain;
        position += rate;
        written += 1;
    }
    written
}

/// dB → 线性增益（与 `render.rs` 同一个公式与同一个 `libm` 口径）。
fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 0.0;
    }
    if db <= -120.0 {
        return 0.0;
    }
    libm::powf(10.0, db / 20.0)
}

/// 一条音符在本次触发下**真正命中**的区域下标（含 `seq_*` 兜底）。
///
/// 与 [`note_wave_at`] 用**同一份**谓词：叠加/轮替/门控与独占组/复音限制必须看到
/// 同一组候选区域，否则两条结论会互相打架。
pub(super) fn select_regions(
    instrument: &Instrument<'_>,
    note: &SfzNote,
    initial_cc: &BTreeMap<u8, u8>,
    occurrence: u64,
    held_notes: Option<u32>,
    event: TriggerEvent,
) -> Vec<usize> {
    let cc_probe = |cc: u8| -> u8 { initial_cc.get(&cc).copied().unwrap_or(0) };
    let rand = trigger_rand(note.start_frame, note.pitch, 1);
    let matches = |region: &Region<'_>| {
        region.trigger.held_notes_ok(held_notes)
            && region.matches_channel(1)
            && region.matches_key(note.pitch)
            && region.matches_velocity(note.velocity)
            && region.accepts_rand(rand)
            && region.cc_gates_ok(cc_probe)
            && region.cc_triggers_ok(cc_probe)
            && region.trigger.responds_to(event)
    };
    let seq_selects = |region: &Region<'_>| {
        let length = u64::from(region.seq_length);
        length <= 1 || u64::from(region.seq_position) == occurrence % length + 1
    };
    let mut indices: Vec<usize> = instrument
        .regions()
        .iter()
        .enumerate()
        .filter(|(_, region)| matches(region) && seq_selects(region))
        .map(|(index, _)| index)
        .collect();
    if indices.is_empty()
        && let Some((index, _)) = instrument
            .regions()
            .iter()
            .enumerate()
            .find(|(_, region)| matches(region))
    {
        indices.push(index);
    }
    indices
}

/// 每个音符的触发上下文：`(occurrence, held_notes)`。
pub(super) fn note_trigger_context(notes: &[SfzNote]) -> Vec<(u64, u32)> {
    let mut counters: BTreeMap<u8, u64> = BTreeMap::new();
    notes
        .iter()
        .enumerate()
        .map(|(index, note)| {
            let slot = counters.entry(note.pitch).or_insert(0);
            let occurrence = *slot;
            *slot = slot.saturating_add(1);
            let held = u32::try_from(
                notes
                    .iter()
                    .enumerate()
                    .filter(|(other, candidate)| {
                        *other != index
                            && candidate.start_frame < note.start_frame
                            && candidate.start_frame.saturating_add(candidate.frames)
                                > note.start_frame
                    })
                    .count(),
            )
            .unwrap_or(u32::MAX);
            (occurrence, held)
        })
        .collect()
}

/// 一个音符的**关断裁决**：真实结束帧 ＋ 关断淡出的帧数 ＋ 逐层关断表。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct VoiceCut {
    /// 实际结束帧（含）。
    pub end: u64,
    /// 末尾淡出帧数（`off_mode=time` ⇒ `off_time` 秒 × 采样率；其余沿用 64 帧去咔哒）。
    pub fade: u64,
    /// ⭐ **逐声部**的关断：`(区域下标, 结束帧, 淡出帧数)`。
    ///
    /// 引擎关断的是**声部**（一条区域在一次触发里的一份发声），⛔ 不是整个音符：
    /// 同一个音符的多层里被掐掉一层，其余层照样响。这里如实记下每一层的死期，
    /// 由渲染端按层截断（`end` 只在**所有层**都被掐掉时才提前）。
    pub layers: Vec<(usize, u64, u64)>,
}

#[derive(Clone, Copy)]
struct ActiveVoice {
    note: usize,
    /// 这条声部对应的区域下标（＝一层）。
    region: usize,
    group: u32,
    /// 这个声部被关断时的淡出帧数（`off_mode=time` ⇒ `off_time`，否则 0）。
    off_fade: u64,
    off_by: u32,
    key: u8,
    velocity: u8,
    end: u64,
    order: u64,
}

/// 独占组（`group` / `off_by`）与同键复音限制（`note_polyphony` / `note_selfmask`）
/// 的离线排程：返回每个音符的**实际结束帧**（被关掉的音符提前收尾）。
pub(super) fn voice_end_frames(
    instrument: &Instrument<'_>,
    notes: &[SfzNote],
    context: &[(u64, u32)],
    initial_cc: &BTreeMap<u8, u8>,
    engine_hz: f32,
) -> Vec<VoiceCut> {
    let mut cuts: Vec<VoiceCut> = notes
        .iter()
        .map(|note| VoiceCut {
            end: note.start_frame.saturating_add(note.frames.max(1)),
            fade: 0,
            layers: Vec::new(),
        })
        .collect();
    let selected: Vec<Vec<usize>> = notes
        .iter()
        .zip(context)
        .map(|(note, &(occurrence, held))| {
            select_regions(
                instrument,
                note,
                initial_cc,
                occurrence,
                Some(held),
                TriggerEvent::NoteOn,
            )
        })
        .collect();
    let mut order = 0u64;
    let mut active: Vec<ActiveVoice> = Vec::new();
    let mut indices: Vec<usize> = (0..notes.len()).collect();
    indices.sort_by_key(|&index| (notes[index].start_frame, index));
    for index in indices {
        let note = &notes[index];
        let start = note.start_frame;
        active.retain(|voice| voice.end > start);
        // ⭐ **触发者不自掐**（引擎 `trigger_note` 的口径）：只有**本次触发之前**就活着的
        // 声部才是候选 victim —— 同一个音符的多条区域互相之间不许 `off_by` 掐掉自己，
        // 否则 `group=1` ＋ `off_by=1` 的标准写法会被自己立刻打断（发不出声）。
        let existing = active.len();
        for &region_index in &selected[index] {
            let Some(region) = instrument.regions().get(region_index) else {
                continue;
            };
            if region.group != 0 {
                let group = region.group;
                for voice in active.iter_mut().take(existing) {
                    if voice.off_by == group {
                        voice.end = start;
                        // ⭐ 掐的是**这一层**，不是整个音符。
                        record_layer_cut(
                            &mut cuts[voice.note],
                            voice.region,
                            start,
                            voice.off_fade,
                        );
                    }
                }
            }
            let policy = region.note_polyphony;
            if !policy.is_unlimited() {
                let polyphony_group = region.group;
                loop {
                    let mut candidates: Vec<usize> = active
                        .iter()
                        .enumerate()
                        .filter(|(slot, voice)| {
                            *slot < existing
                                && voice.key == note.pitch
                                && voice.group == polyphony_group
                                && (!policy.self_mask || voice.velocity <= note.velocity)
                        })
                        .map(|(index, _)| index)
                        .collect();
                    if candidates.len() < policy.limit as usize {
                        break;
                    }
                    candidates.sort_by_key(|&voice| (active[voice].order, active[voice].note));
                    let Some(&victim) = candidates.first() else {
                        break;
                    };
                    let victim_note = active[victim].note;
                    record_layer_cut(
                        &mut cuts[victim_note],
                        active[victim].region,
                        start,
                        active[victim].off_fade,
                    );
                    active[victim].end = start;
                    active.retain(|voice| voice.end > start);
                }
            }
            let off_fade = match region.off_mode {
                OffMode::Time => {
                    let frames = (region.effective_off_time() * engine_hz).round();
                    if frames.is_finite() && frames > 0.0 {
                        frames as u64
                    } else {
                        0
                    }
                }
                _ => 0,
            };
            active.push(ActiveVoice {
                note: index,
                region: region_index,
                off_fade,
                group: region.group,
                off_by: region.off_by,
                key: note.pitch,
                velocity: note.velocity,
                end: cuts[index].end,
                order,
            });
            order = order.saturating_add(1);
        }
    }
    // 只有**这个音符的所有层**都被掐掉，音符本身才提前收尾；否则存活层会自然响到底。
    for (index, cut) in cuts.iter_mut().enumerate() {
        if cut.layers.is_empty() || cut.layers.len() < selected[index].len() {
            continue;
        }
        let latest = cut.layers.iter().max_by_key(|(_, end, _)| *end);
        if let Some(&(_, end, fade)) = latest {
            cut.end = cut.end.min(end);
            cut.fade = fade;
        }
    }
    cuts
}

/// 记一条逐层关断（同一层被重复掐 ⇒ 取更早/更短的那次，⛔ 不重复登记）。
fn record_layer_cut(cut: &mut VoiceCut, region: usize, end: u64, fade: u64) {
    if let Some(existing) = cut.layers.iter_mut().find(|(r, _, _)| *r == region) {
        if end < existing.1 {
            existing.1 = end;
            existing.2 = fade;
        }
        return;
    }
    cut.layers.push((region, end, fade));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `yeban_load_sfz.sampleHz` 的**形状校验**（[`parse_load_arguments`]）。
    ///
    /// 为什么这条判据在本模块而不在 `tests/sfz_tools.rs`：工具注册表先拒非法类型
    /// （`ParamSpec` 声明 `number` ⇒ 非数字走 JSON-RPC `-32602`），因此
    /// "必须是数字"这一支**经 `tools/call` 不可达**，集成判据到不了。
    /// 三支在这里一次钉住：缺省值 / 非数字 / 非正数；非正数的 MCP 侧回执
    /// 另由集成判据 `the_sample_hz_argument_is_honoured_and_bad_values_are_rejected` 断言。
    #[test]
    fn load_arguments_take_a_default_sample_hz_and_reject_bad_values() {
        let arguments = |value: Option<serde_json::Value>| {
            let mut map = serde_json::Map::new();
            map.insert(
                "path".to_owned(),
                serde_json::Value::String("/tmp/never-read.sfz".to_owned()),
            );
            if let Some(value) = value {
                map.insert("sampleHz".to_owned(), value);
            }
            map
        };
        assert_eq!(
            parse_load_arguments(&arguments(None), None)
                .expect("缺省组合法")
                .1,
            DEFAULT_SAMPLE_HZ,
            "缺省 ⇒ {DEFAULT_SAMPLE_HZ}"
        );
        assert_eq!(
            parse_load_arguments(&arguments(Some(serde_json::json!(44_100))), None)
                .expect("数字合法")
                .1,
            44_100.0
        );

        let Fault::Domain { code, message, .. } =
            parse_load_arguments(&arguments(Some(serde_json::json!("fast"))), None)
                .expect_err("非数字必须被拒")
        else {
            panic!("必须是领域失败");
        };
        assert_eq!(code, ErrorCode::InvalidParameterRange);
        assert!(
            message.contains("必须是数字"),
            "文案必须点名形状错误: {message}"
        );

        for bad in [0.0, -1.0] {
            let Fault::Domain { code, message, .. } =
                parse_load_arguments(&arguments(Some(serde_json::json!(bad))), None)
                    .expect_err("非正数必须被拒")
            else {
                panic!("必须是领域失败");
            };
            assert_eq!(code, ErrorCode::InvalidParameterRange);
            assert!(
                message.contains("必须是有限正数 (Hz)"),
                "文案必须点名要求: {message}"
            );
        }
    }

    /// E4：文件数上限是 [`MAX_SAMPLE_FILES_READ`]，且再多一个**响亮拒绝**
    /// 而不是静默丢弃。
    ///
    /// 用**不存在的路径**当探针：条目表按"不同路径"计数（失败也记一条，读成功的帧数
    /// 另算），因此不必真的造上千个 WAV 就能钉住上限。真实大库的动机见
    /// [`MAX_SAMPLE_FILES_READ`] 的文档。
    #[test]
    fn the_sample_cache_accepts_up_to_the_file_limit_and_refuses_the_next() {
        let base = std::env::temp_dir().join(format!("yeban-mcp-sfz-cap-{}", std::process::id()));
        let mut cache = SampleCache::new();
        for index in 0..MAX_SAMPLE_FILES_READ {
            let path = base.join(format!("missing-{index}.wav"));
            assert!(cache.get(&path).is_err(), "不存在的文件必须如实报错");
        }
        assert_eq!(cache.files_failed(), MAX_SAMPLE_FILES_READ);
        assert!(!cache.truncated(), "正好到上限还没触发截断");

        let overflow = base.join("missing-overflow.wav");
        let reason = cache.get(&overflow).expect_err("超过上限的一个必须被拒绝");
        assert!(
            reason.contains(&MAX_SAMPLE_FILES_READ.to_string()),
            "拒绝文案必须点名上限 {}: {reason}",
            MAX_SAMPLE_FILES_READ
        );
        assert!(cache.truncated(), "上限命中必须被记账");
    }

    /// ⭐ 截断分类器读**真实构造点**的文案（三条上限各一条）＋非上限失败不误判，
    /// 且三条命中都在缓存的结构化记账里分计。
    ///
    /// 文案与标记的契约靠这条钉：任一侧漂移（改文案不改标记、或反之）即红。
    #[test]
    fn the_truncation_classifier_reads_all_three_limit_reasons() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        // 非上限失败（文件不存在）⇒ None，且不记账、不置截断位。
        let mut cache = SampleCache::new();
        let missing = cache
            .get(Path::new("/nonexistent-dir-xyz/nope.wav"))
            .expect_err("不存在的文件必须失败");
        assert_eq!(classify_sample_failure(&missing), None, "{missing}");
        assert!(!cache.truncated());
        assert_eq!(cache.truncation(), SampleTruncation::default());

        // 文件数上限：预算只许 1 个不同文件，第二个（同样不存在）被上限拦下。
        let mut cache = SampleCache::with_limits(SampleLimits {
            max_files: 1,
            max_frames: 0,
        });
        let _ = cache.get(Path::new("/a.wav")).expect_err("不存在");
        let reason = cache
            .get(Path::new("/b.wav"))
            .expect_err("第二个必须被文件数上限拒绝");
        assert_eq!(
            classify_sample_failure(&reason),
            Some(TruncationCause::FileCount),
            "{reason}"
        );
        assert_eq!(cache.truncation().files_at_file_limit, 1);
        assert!(cache.truncated());

        // 帧数上限：两份 480 帧真文件，预算 500 帧 ⇒ 第二份被拒。
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-trunc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let w1 = dir.join("w1.wav");
        let w2 = dir.join("w2.wav");
        for path in [&w1, &w2] {
            write_plain_wav(
                path,
                &PcmFormat::float(1, 48_000, 32),
                &PcmBuffer::Float32(vec![0.25; 480]),
            )
            .expect("写夹具 WAV");
        }
        let mut cache = SampleCache::with_limits(SampleLimits {
            max_files: 0,
            max_frames: 500,
        });
        cache.get(&w1).expect("第一份装得下");
        let reason = cache.get(&w2).expect_err("第二份必须被帧数上限拒绝");
        assert_eq!(
            classify_sample_failure(&reason),
            Some(TruncationCause::FrameTotal),
            "{reason}"
        );
        assert_eq!(cache.truncation().files_at_frame_limit, 1);
        assert!(cache.truncated());

        // 单文件字节上限：稀疏文件（只拉长度、不写内容）⇒ 元数据先行拒绝。
        let big = dir.join("big.wav");
        let file = std::fs::File::create(&big).expect("建稀疏文件");
        file.set_len(MAX_SAMPLE_FILE_BYTES + 1).expect("拉长");
        drop(file);
        let mut cache = SampleCache::new();
        let reason = cache.get(&big).expect_err("超限文件必须被拒绝");
        assert_eq!(
            classify_sample_failure(&reason),
            Some(TruncationCause::FileBytes),
            "{reason}"
        );
        assert_eq!(cache.truncation().files_over_size_limit, 1);
        assert!(
            cache.truncated(),
            "单文件上限命中也必须置截断位（修前恒 false）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ 装载级：预算截断的四要素在回执里齐全，且与「文件缺失」分开点名——
    /// 文件都在盘上时 `sfzSamplesUnreadable` 不得出现（它的改法是外取，
    /// 对预算截断是误导），改由 `sfzSampleBudgetTruncated` 点名。
    #[test]
    fn a_budget_truncated_load_reports_all_four_elements() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-budgetwarn-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        for name in ["a.wav", "b.wav", "c.wav"] {
            write_plain_wav(
                dir.join(name),
                &PcmFormat::float(1, 48_000, 32),
                &PcmBuffer::Float32(vec![0.25; 96]),
            )
            .expect("写夹具 WAV");
        }
        let path = dir.join("three.sfz");
        std::fs::write(
            &path,
            "<region> sample=a.wav key=60\n<region> sample=b.wav key=61\n<region> sample=c.wav key=62\n",
        )
        .expect("写夹具 SFZ");
        // 预算只许 2 个文件 ⇒ 第三个区域的样本被文件数上限跳过。
        let limits = SampleLimits {
            max_files: 2,
            max_frames: 0,
        };
        let loaded = load(&path, 48_000.0, 7, false, limits, &BTreeMap::new()).expect("装载");
        assert!(loaded.sample_reads_truncated);
        assert_eq!(
            loaded.sample_truncation.files_at_file_limit, 1,
            "{:?}",
            loaded.sample_truncation
        );
        assert_eq!(loaded.budget_silent_regions, 1);
        assert_eq!(loaded.silent_regions, 1);
        assert!(
            loaded.samples_warning().is_none(),
            "文件都在盘上 ⇒ 不得发外取提示: {:?}",
            loaded.samples_warning()
        );
        let warning = loaded
            .budget_truncation_warning()
            .expect("必须有预算截断警告");
        assert_eq!(warning["code"], "sfzSampleBudgetTruncated");
        assert_eq!(warning["filesSkipped"], 1);
        assert_eq!(warning["filesSkippedByFileLimit"], 1);
        assert_eq!(warning["silentRegions"], 1);
        assert_eq!(warning["hits"][0]["limit"], "maxSampleFiles");
        assert_eq!(warning["hits"][0]["limitValue"], 2);
        let hint = warning["hint"].as_str().expect("hint 是字符串");
        assert!(hint.contains("maxSampleFiles"), "{hint}");
        assert!(hint.contains("`0` = 不限"), "{hint}");
        // 回执结构化字段与警告装配。
        let data = loaded.response_data();
        assert_eq!(data["sampleTruncation"]["filesSkipped"], 1);
        assert_eq!(
            data["sampleTruncation"]["hits"][0]["limit"],
            "maxSampleFiles"
        );
        assert_eq!(data["budgetSilentRegionCount"], 1);
        let codes: Vec<&str> = data["warnings"]
            .as_array()
            .expect("warnings 是数组")
            .iter()
            .map(|warning| warning["code"].as_str().expect("code 是字符串"))
            .collect();
        assert_eq!(codes, ["sfzSampleBudgetTruncated"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ `#276` 判据 6 的**解码次数那一半**：共享池让同一份样本只解码一次，
    /// 而每条轨的预算记账与 [`SampleCache`] 逐条相同（帧数照记）。
    ///
    /// 判法：读完第一条轨的样本后**把文件删掉** —— 第二条轨仍然能拿到同一份 PCM
    /// ⇒ 它**不可能**是重新解码出来的。负对照用两个独立缓存：文件已删 ⇒ 必须失败，
    /// 证明"文件真的没了"，因此正腿不是空转。
    #[test]
    fn a_shared_store_decodes_a_sample_once_and_a_second_track_reads_the_pool() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-shared-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("tone.wav");
        write_plain_wav(
            &path,
            &PcmFormat::float(1, 48_000, 32),
            &PcmBuffer::Float32(vec![0.25; 480]),
        )
        .expect("写夹具 WAV");

        let mut store = SampleStore::new();
        let first = {
            let mut track = TrackSampleCache::new(&mut store);
            let reading = track.get(&path).expect("第一条轨必须读到文件");
            assert_eq!(track.frames_loaded(), 480, "第一条轨照旧记账");
            assert!(!track.truncated(), "第一条轨没有命中任何上界");
            reading
        };
        assert_eq!(first.frames, 480);

        // ⚠ 删掉文件：第二次若重新解码就必然失败 ⇒ "只解码一次"于是可判。
        std::fs::remove_file(&path).expect("删夹具 WAV");
        let second = {
            let mut track = TrackSampleCache::new(&mut store);
            let reading = track
                .get(&path)
                .expect("第二条轨必须命中共享池（⛔ 不再读盘）");
            // 记账口径不变：命中共享池仍按该轨的预算记一次帧数（与修前逐条相同）。
            assert_eq!(track.frames_loaded(), 480, "第二条轨同样记账");
            assert!(!track.truncated(), "命中共享池不触发上界");
            reading
        };
        assert_eq!(second.frames, 480, "同一份 PCM 的帧数必须相同");
        assert_eq!(store.decoded_files(), 1, "同一文件只解码一次");

        // 负对照（修前的形状）：两个独立缓存 ⇒ 第二次读不到刚被删掉的文件。
        let mut independent = SampleCache::new();
        let err = independent
            .get(&path)
            .expect_err("文件已删，独立缓存必须读失败");
        assert!(
            err.contains("tone.wav"),
            "失败原因必须点名路径（证明对照真的在说这个文件）: {err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1 单测共用：26 位 ULID（与本模块既有测试同一拼法）。
    fn demand_uid(n: u128) -> EntityId {
        use std::str::FromStr as _;
        EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8{n:04}")).expect("合法 ULID")
    }

    /// P1 单测共用：含一条 MIDI 片段（给定音高/力度）的最小工程。
    fn demand_project(track_id: EntityId, notes: &[(u8, u8)]) -> YebanProjectV1 {
        let mut project = YebanProjectV1::default();
        let clip_id = demand_uid(9001);
        let mut midi_notes = BTreeMap::new();
        for (i, &(pitch, velocity)) in notes.iter().enumerate() {
            let id = demand_uid(9100 + i as u128);
            let mut note = yeban_model::MidiNote::new(id, (i as u64) * 960, pitch, 960);
            note.velocity = velocity;
            midi_notes.insert(id, note);
        }
        project.clip_pool.insert(
            clip_id,
            yeban_model::ClipPoolEntry {
                id: clip_id,
                name: "t".to_owned(),
                content: ClipContent::Midi { notes: midi_notes },
            },
        );
        let mut track = yeban_model::TrackV3 {
            id: track_id,
            ..yeban_model::TrackV3::default()
        };
        let placement_id = demand_uid(9200);
        track.clips.insert(
            placement_id,
            yeban_model::ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960 * notes.len().max(1) as u64,
                loop_config: yeban_model::LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(track_id, track);
        project
    }

    /// P1 单测共用：给本轨加一条 MidiCc 泳道（点值即原始 7 位值）。
    fn demand_cc_lane(
        project: &mut YebanProjectV1,
        track_id: EntityId,
        controller: u8,
        points: &[(u64, f32)],
        read_enabled: bool,
    ) {
        let target = AutomationTarget::MidiCc {
            track_id,
            controller,
            channel: None,
        };
        let mut lane_points = BTreeMap::new();
        for (i, &(tick, value)) in points.iter().enumerate() {
            let id = demand_uid(9300 + i as u128);
            lane_points.insert(
                id,
                yeban_model::AutomationPoint {
                    id,
                    tick,
                    value,
                    curve: yeban_model::CurveType::Linear,
                },
            );
        }
        let track = project.tracks.get_mut(&track_id).expect("轨在");
        track.automation_lanes.insert(
            target,
            yeban_model::AutomationLane {
                target,
                points: lane_points,
                read_enabled,
                write_mode: yeban_model::AutomationWriteMode::Off,
                domain: None,
            },
        );
    }

    /// P1：Attack 区域按键/力度命中，范围外不命中。
    #[test]
    fn demand_load_attack_region_hit_by_matching_note_only() {
        let track_id = demand_uid(1001);
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60\n<region> sample=b.wav key=61\n<region> sample=c.wav key=60 lovel=101\n<region> sample=d.wav key=60 hivel=99\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(filter.wants(&regions[0]), "键 60 力度 100 命中");
        assert!(!filter.wants(&regions[1]), "键 61 不命中");
        assert!(!filter.wants(&regions[2]), "力度下界 101 不命中");
        assert!(!filter.wants(&regions[3]), "力度上界 99 不命中");
    }

    /// ⭐ 第五份报告 A-2：样本处置三档互斥 —— **未加载**（按需装载未触达）、
    /// **不存在**（文件没有）、**读不动**（格式不受支持）分开记，`missing`
    /// 口径（`not_found_sample_paths`）只收不存在。
    ///
    /// 夹具四条区域同键位安排：`hit.wav`（真文件、命中）、`skipped.wav`
    /// （真文件、键 61 不命中 ⇒ 未加载）、`gone.wav`（无文件、命中 ⇒ 不存在）、
    /// `fake.xyz`（文本文件、命中 ⇒ 格式不受支持）。
    ///
    /// 注入（实测红）：处置表若把跳过区域也记成失败、或把失败一律记
    /// `NotFound` ⇒ 对应断言红；无过滤器重装一格守"未加载只来自过滤器"。
    #[test]
    fn sample_dispositions_split_not_loaded_not_found_and_unreadable() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-disposition-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        for name in ["hit.wav", "skipped.wav"] {
            write_plain_wav(
                dir.join(name),
                &PcmFormat::float(1, 48_000, 32),
                &PcmBuffer::Float32(vec![0.25; 480]),
            )
            .expect("写夹具 WAV");
        }
        std::fs::write(dir.join("fake.xyz"), b"this is not an audio container\n")
            .expect("写假容器");
        let sfz_path = dir.join("choir.sfz");
        std::fs::write(
            &sfz_path,
            "<region> sample=hit.wav key=60\n\
             <region> sample=skipped.wav key=61\n\
             <region> sample=gone.wav key=60\n\
             <region> sample=fake.xyz key=60\n",
        )
        .expect("写 SFZ 夹具");

        let track_id = demand_uid(2001);
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let mut cache = SampleCache::new();
        let (load, _provider) = load_with(
            &sfz_path,
            48_000.0,
            1,
            false,
            &mut cache,
            Some(&filter),
            &BTreeMap::new(),
        )
        .expect("装载必须成功（读不到不是错误）");
        assert_eq!(
            load.sample_dispositions.get("hit.wav"),
            Some(&SampleDisposition::Loaded),
            "命中且读到的样本必须是 Loaded: {:?}",
            load.sample_dispositions
        );
        assert_eq!(
            load.sample_dispositions.get("skipped.wav"),
            Some(&SampleDisposition::NotLoaded),
            "文件在但按需装载未触达必须是 NotLoaded（⛔ 不是 missing）: {:?}",
            load.sample_dispositions
        );
        assert_eq!(
            load.sample_dispositions.get("gone.wav"),
            Some(&SampleDisposition::NotFound),
            "文件不存在必须是 NotFound: {:?}",
            load.sample_dispositions
        );
        assert_eq!(
            load.sample_dispositions.get("fake.xyz"),
            Some(&SampleDisposition::Unsupported),
            "容器认不出必须是 Unsupported: {:?}",
            load.sample_dispositions
        );
        assert_eq!(load.not_found_sample_paths(), ["gone.wav".to_owned()]);
        assert_eq!(load.not_loaded_sample_paths(), ["skipped.wav".to_owned()]);
        assert_eq!(
            load.unreadable_counts(),
            (1, 0),
            "unsupported 1 条、other 0 条"
        );

        // 无过滤器重装：`skipped.wav` 真读 ⇒ NotLoaded 清空。
        let mut cache = SampleCache::new();
        let (full, _provider) = load_with(
            &sfz_path,
            48_000.0,
            2,
            false,
            &mut cache,
            None,
            &BTreeMap::new(),
        )
        .expect("全量装载");
        assert!(
            full.not_loaded_sample_paths().is_empty(),
            "没有过滤器时不该有未加载: {:?}",
            full.sample_dispositions
        );
        assert_eq!(
            full.sample_dispositions.get("skipped.wav"),
            Some(&SampleDisposition::Loaded)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1：通道门固定为 1（采样器路径不传通道）。
    #[test]
    fn demand_load_channel_gate_is_fixed_to_one() {
        let track_id = demand_uid(1002);
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 lochan=2 hichan=2\n<region> sample=b.wav key=60 lochan=1 hichan=16\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(!filter.wants(&regions[0]), "不含通道 1 的区域不命中");
        assert!(filter.wants(&regions[1]), "含通道 1 的区域命中");
    }

    /// P1：键位切换摊平规则（`keyswitch_ok(None, |_| false)`）。
    #[test]
    fn demand_load_keyswitch_flatten_rule() {
        let track_id = demand_uid(1003);
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 sw_last=60\n<region> sample=b.wav key=60 sw_last=60 sw_default=60\n<region> sample=c.wav key=60 sw_last=60 sw_default=61\n<region> sample=d.wav key=60 sw_down=61\n<region> sample=e.wav key=60 sw_up=61\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(!filter.wants(&regions[0]), "sw_last 无缺省 ⇒ 假");
        assert!(filter.wants(&regions[1]), "sw_last == sw_default ⇒ 过");
        assert!(!filter.wants(&regions[2]), "sw_last != sw_default ⇒ 假");
        assert!(!filter.wants(&regions[3]), "sw_down ⇒ 永假");
        assert!(filter.wants(&regions[4]), "sw_up 不挡（down 恒假）");
    }

    /// P1：CC 门控跟离线探针（无探针 ⇒ 控制器取缺省 0；有探针 ⇒ 无泳道控制器恒 0）。
    #[test]
    fn demand_load_cc_gates_follow_offline_probe() {
        let track_id = demand_uid(1004);
        // 无任何泳道 ⇒ 无探针 ⇒ 每一路控制器取缺省值 0 ⇒ 含 0 的门过、不含 0 的门假。
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 locc1=0 hicc1=127\n\
                    <region> sample=b.wav key=60 locc105=64 hicc105=127\n\
                    <region> sample=c.wav key=60 hicc105=63\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(filter.wants(&regions[0]), "缺省 0 落在 [0,127] ⇒ 发声");
        assert!(
            !filter.wants(&regions[1]),
            "缺省 0 不在 [64,127] ⇒ 不发声（这是 cithara 的上层奏法）"
        );
        assert!(
            filter.wants(&regions[2]),
            "缺省 0 落在 [..,63] ⇒ 发声（这是 cithara 的默认奏法）"
        );
        // 有一条 CC2 泳道 ⇒ 探针存在；CC1 无泳道 ⇒ 恒 0。
        let mut project = demand_project(track_id, &[(60, 100)]);
        demand_cc_lane(&mut project, track_id, 2, &[(0, 64.0)], true);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 locc1=0 hicc1=0\n<region> sample=b.wav key=60 locc1=1 hicc1=127\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(filter.wants(&regions[0]), "无泳道控制器恒 0 ⇒ 含 0 的门过");
        assert!(
            !filter.wants(&regions[1]),
            "无泳道控制器恒 0 ⇒ 不含 0 的门假"
        );
        // CC1 泳道值域 [10, 20] ⇒ 交集判定。
        let mut project = demand_project(track_id, &[(60, 100)]);
        demand_cc_lane(&mut project, track_id, 1, &[(0, 10.0), (960, 20.0)], true);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 locc1=15 hicc1=25\n<region> sample=b.wav key=60 locc1=30 hicc1=40\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(filter.wants(&regions[0]), "值域 [10,20] 与 [15,25] 相交");
        assert!(!filter.wants(&regions[1]), "值域 [10,20] 与 [30,40] 不交");
        // 泳道被关掉 ⇒ 不算曲线 ⇒ 该控制器退回缺省 0。
        let mut project = demand_project(track_id, &[(60, 100)]);
        demand_cc_lane(&mut project, track_id, 1, &[(0, 10.0)], false);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 locc1=0 hicc1=127\n\
                    <region> sample=b.wav key=60 locc1=64 hicc1=127\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(
            filter.wants(&regions[0]),
            "关掉的泳道 ⇒ 退回缺省 0 ⇒ 含 0 过"
        );
        assert!(
            !filter.wants(&regions[1]),
            "关掉的泳道 ⇒ 退回缺省 0 ⇒ 不含 0 假"
        );
    }

    /// P1（路线 a）：`set_ccN` 种子并入可达集 —— 无泳道时种子值就是可达集；
    /// 有泳道时**泳道赢**，种子不得把已由泳道决定的可达集撑大；
    /// 空种子表逐条不变。
    #[test]
    fn demand_load_cc_gates_include_set_cc_seeds() {
        let track_id = demand_uid(1006);
        let text = "<region> sample=a.wav key=60 locc1=64 hicc1=127\n\
                    <region> sample=b.wav key=60 hicc1=63\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        let mut seeds = BTreeMap::new();
        seeds.insert(1u16, 64u8);

        // 无泳道：并入前按缺省 0 判定（a 假、b 真）；并入种子 64 后翻转（a 真、b 假）。
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        assert!(!filter.wants(&regions[0]), "并入前：0 不在 [64,127]");
        assert!(filter.wants(&regions[1]), "并入前：0 在 [..,63]");
        let filter = filter.with_cc_seeds(&seeds);
        assert!(filter.wants(&regions[0]), "种子 64 在 [64,127] ⇒ 发声");
        assert!(!filter.wants(&regions[1]), "种子 64 不在 [..,63] ⇒ 该层熄");

        // 有泳道（值域单点 0）：可达集已有条目 ⇒ 种子不并入 ⇒ 判定不变（泳道赢）。
        let mut project = demand_project(track_id, &[(60, 100)]);
        demand_cc_lane(&mut project, track_id, 1, &[(0, 0.0)], true);
        let filter = DemandLoadFilter::from_project_track(&project, track_id).with_cc_seeds(&seeds);
        assert!(!filter.wants(&regions[0]), "泳道 0 赢：种子不得撑开可达集");
        assert!(filter.wants(&regions[1]), "泳道 0 赢：[..,63] 仍命中");

        // 空种子表：逐条不变。
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id)
            .with_cc_seeds(&BTreeMap::new());
        assert!(!filter.wants(&regions[0]), "空种子 ⇒ 与并入前一致");
        assert!(filter.wants(&regions[1]), "空种子 ⇒ 与并入前一致");
    }

    /// P1：宏级联进离线探针（偏移值域 ＝ depth × 宏曲线值域；全零点 ⇒ 级联为零）。
    #[test]
    fn demand_load_macro_cascade_feeds_cc_probe() {
        let track_id = demand_uid(1005);
        let mut project = demand_project(track_id, &[(60, 100)]);
        let track = project.tracks.get_mut(&track_id).expect("轨在");
        track.macros.push(yeban_model::MacroParameter {
            name: "m".to_owned(),
            value: 0.5,
            mappings: vec![yeban_model::MacroMapping {
                target: AutomationTarget::MidiCc {
                    track_id,
                    controller: 1,
                    channel: None,
                },
                depth: 10.0,
            }],
        });
        let macro_target = AutomationTarget::Macro {
            track_id,
            macro_index: 0,
        };
        let mut points = BTreeMap::new();
        for (i, &(tick, value)) in [(0, 0.0), (960, 1.0)].iter().enumerate() {
            let id = demand_uid(9400 + i as u128);
            points.insert(
                id,
                yeban_model::AutomationPoint {
                    id,
                    tick,
                    value,
                    curve: yeban_model::CurveType::Linear,
                },
            );
        }
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨在")
            .automation_lanes
            .insert(
                macro_target,
                yeban_model::AutomationLane {
                    target: macro_target,
                    points,
                    read_enabled: true,
                    write_mode: yeban_model::AutomationWriteMode::Off,
                    domain: None,
                },
            );
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 locc1=5 hicc1=15\n<region> sample=b.wav key=60 locc1=20 hicc1=30\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(
            filter.wants(&regions[0]),
            "宏偏移值域 [0,10] 与 [5,15] 相交"
        );
        assert!(
            !filter.wants(&regions[1]),
            "宏偏移值域 [0,10] 与 [20,30] 不交"
        );
        // 全零宏点 ⇒ 级联为零 ⇒ 无探针 ⇒ 门控假。
        let mut project = demand_project(track_id, &[(60, 100)]);
        let track = project.tracks.get_mut(&track_id).expect("轨在");
        track.macros.push(yeban_model::MacroParameter {
            name: "m".to_owned(),
            value: 0.0,
            mappings: vec![yeban_model::MacroMapping {
                target: AutomationTarget::MidiCc {
                    track_id,
                    controller: 1,
                    channel: None,
                },
                depth: 10.0,
            }],
        });
        let mut points = BTreeMap::new();
        for (i, &(tick, value)) in [(0, 0.0), (960, 0.0)].iter().enumerate() {
            let id = demand_uid(9500 + i as u128);
            points.insert(
                id,
                yeban_model::AutomationPoint {
                    id,
                    tick,
                    value,
                    curve: yeban_model::CurveType::Linear,
                },
            );
        }
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨在")
            .automation_lanes
            .insert(
                macro_target,
                yeban_model::AutomationLane {
                    target: macro_target,
                    points,
                    read_enabled: true,
                    write_mode: yeban_model::AutomationWriteMode::Off,
                    domain: None,
                },
            );
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        // 全零宏级联 ⇒ 该控制器不进探针 ⇒ 取值退回缺省 0（⛔ 不是"整件不发声"）。
        let text = "<region> sample=a.wav key=60 locc1=0 hicc1=127\n\
                    <region> sample=b.wav key=60 locc1=64 hicc1=127\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(filter.wants(&regions[0]), "全零级联 ⇒ 缺省 0 ⇒ 含 0 的门过");
        assert!(
            !filter.wants(&regions[1]),
            "全零级联 ⇒ 缺省 0 ⇒ 不含 0 的门假"
        );
    }

    /// P1：First / Legato 的 held 规则（单音 ⇒ First 过、Legato 假；双音 ⇒ Legato 过）。
    #[test]
    fn demand_load_first_and_legato_held_rules() {
        let track_id = demand_uid(1006);
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 trigger=first\n<region> sample=b.wav key=60 trigger=legato\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(filter.wants(&regions[0]), "首音起音时 held==0 ⇒ First 过");
        assert!(
            !filter.wants(&regions[1]),
            "单音不可能有 held>0 ⇒ Legato 假"
        );
        let project = demand_project(track_id, &[(60, 100), (64, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        assert!(filter.wants(&regions[1]), "双音 ⇒ Legato 可能（多算安全）");
    }

    /// P1：释放族按匹配音符保守计入；`key=-1` 永不命中。
    #[test]
    fn demand_load_release_family_and_key_minus_one() {
        let track_id = demand_uid(1007);
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60 trigger=release\n<region> sample=b.wav key=61 trigger=release\n<region> sample=c.wav key=60 trigger=release_key\n<region> sample=d.wav key=-1\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let regions = instrument.regions();
        assert!(filter.wants(&regions[0]), "匹配音符的 release 计入");
        assert!(!filter.wants(&regions[1]), "不匹配音符的 release 不计入");
        assert!(filter.wants(&regions[2]), "匹配音符的 release_key 计入");
        assert!(!filter.wants(&regions[3]), "key=-1 永不命中");
    }

    /// ⭐ **读数侧的事件门控**（本片）：`survey_sampler` 是"引擎会怎么响"的投影 ⇒
    /// `trigger=release` 区域⛔ 不能被算成 note-on 命中（否则报告说"用了样本"，
    /// 引擎却不发声）。判定量：`notes_unmatched` / `notes_with_multiple_regions`。
    #[test]
    fn survey_does_not_count_a_release_region_as_a_note_on_hit() {
        let notes = [(0u64, 64u64, 60u8, 100u8)];
        let decoded = std::collections::BTreeSet::new();
        let text = "<region> sample=rel.wav key=60 trigger=release\n\
                    <region> sample=att.wav key=60\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let survey = survey_sampler(&instrument, &notes, &decoded);
        assert_eq!(survey.notes_total, 1);
        assert_eq!(survey.notes_unmatched, 0, "起音区域仍然命中");
        assert_eq!(
            survey.notes_with_multiple_regions, 0,
            "释放区域被事件门控排除 ⇒ 只剩一条 ⇒ ⛔ 不算层叠"
        );
        let only_release = parse_text(
            "<region> sample=rel.wav key=60 trigger=release",
            &ParseLimits::default(),
        )
        .expect("解析");
        let survey = survey_sampler(&only_release, &notes, &decoded);
        assert_eq!(survey.notes_unmatched, 1, "只有 release ⇒ note-on 不命中");
    }
    /// ⭐ **预听的区域选择必须做事件门控**（本片）：`yeban_render_sfz_wav` 只渲染
    /// note-on 事件，而 `note_wave` 此前只按键/力度取**第一条**匹配 ⇒ 一条写在前面
    /// 的 `trigger=release` 区域会被"按下"预听选中，把松键噪声当音头发出来。
    ///
    /// 判定量：选中的 `region_index`（区域下标）与"只有释放区域时"的 `None`。
    #[test]
    fn preview_note_on_never_selects_a_release_region() {
        let note = SfzNote {
            start_frame: 0,
            frames: 64,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        // 释放区域在前、起音区域在后：按"键/力度第一条"会选错。
        let text = "<region> sample=rel.wav key=60 trigger=release\n\
                    <region> sample=att.wav key=60\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let mut cache = SampleCache::new();
        let wave = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("起音区域必须被选中");
        assert_eq!(
            wave.region_index, 1,
            "必须选起音区域（下标 1），⛔ 不是释放区域（下标 0）"
        );
        // 反面腿：只有释放区域 ⇒ 按下时该音符**不发声**（与引擎的 note-on 门控同结论）。
        let only_release = parse_text(
            "<region> sample=rel.wav key=60 trigger=release",
            &ParseLimits::default(),
        )
        .expect("解析");
        assert!(
            note_wave(
                &only_release,
                &note,
                440.0,
                48_000.0,
                None,
                &mut cache,
                &BTreeMap::new(),
            )
            .is_none(),
            "只有 trigger=release 区域时，note-on 预听必须静音"
        );
        // 起音族不受影响（`trigger=attack` / 缺省同一支）。
        let attack = parse_text(
            "<region> sample=att.wav key=60 trigger=attack",
            &ParseLimits::default(),
        )
        .expect("解析");
        assert_eq!(
            note_wave(
                &attack,
                &note,
                440.0,
                48_000.0,
                None,
                &mut cache,
                &BTreeMap::new(),
            )
            .expect("起音区域必须发声")
            .region_index,
            0
        );
    }

    #[test]
    fn probe_volume_and_tune_ratios_from_a_pitch_and_volume_cc_region() {
        use yeban_sfz::curve::Curve;
        use yeban_sfz::modulation::{bake_cc_mods, tune_ratio_with_baked, volume_ratio_with_baked};
        let instrument = parse_text(
            "<region> sample=a.wav key=60 volume_oncc100=-12 pitch_oncc100=1200",
            &ParseLimits::default(),
        )
        .expect("解析");
        let region = &instrument.regions()[0];
        eprintln!("cc_mods = {:?}", region.cc_modulations());
        let baked = bake_cc_mods(region.cc_modulations(), |index| {
            instrument
                .curve(index)
                .cloned()
                .or_else(|| Curve::built_in(index))
        });
        let probe = |_cc: u8| 127u8;
        eprintln!(
            "volume_ratio = {} tune_ratio = {}",
            volume_ratio_with_baked(&baked, Some(&probe)),
            tune_ratio_with_baked(&baked, Some(&probe))
        );
        assert!((volume_ratio_with_baked(&baked, Some(&probe)) - 0.251).abs() < 0.01);
        assert!((tune_ratio_with_baked(&baked, Some(&probe)) - 2.0).abs() < 0.01);
    }

    /// ⭐⭐ `volume` / `tune` 族的 CC 调制在同一层验证（本轮补口）。
    ///
    /// 用**内存正弦回退**（`sample=` 指向不存在的文件）造一条干净正弦：这样 f0 只能来自
    /// `rate`，不受样本天然谐波干扰。判据是"零穿越率翻倍"，即 `pitch_oncc100=1200`
    /// 在 CC100=127 处把音高抬一个八度。
    #[test]
    fn volume_and_tune_cc_modulation_reach_the_offline_wave() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 volume_oncc100=-12 pitch_oncc100=1200",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 2048,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        // 未播种（CC100 = 0）⇒ 两个乘子都是 1.0 ⇒ 与"没有这两条 opcode"逐位相同。
        let plain = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("正弦回退必须发声");
        let plain_peak = math::peak_of(&plain.mono);
        let plain_zc = zero_crossings(&plain.mono[..plain.written]);

        let mut seeded: BTreeMap<u8, u8> = BTreeMap::new();
        seeded.insert(100, 127);
        let modulated = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &seeded,
        )
        .expect("播种后必须发声");

        // 音量腿：−12 dB ⇒ 峰值 ≈ 0.251 × 原峰值。
        let ratio = math::peak_of(&modulated.mono) / plain_peak;
        assert!(
            (ratio - 0.251).abs() < 0.02,
            "volume_oncc100=-12 在 CC=127 处必须把峰值压到约四分之一，实得 {ratio}"
        );
        // 音高腿：+1200 音分 ⇒ **单位长度上的**零穿越率恰翻倍（八度）。
        // ⚠ 只在 `written` 以内数：正弦样本按音符时值造，速率翻倍会让 `written` 减半，
        // 拿整段（含尾部 0）数会把结论稀释回 ~1.0。
        let zc_ratio = (zero_crossings(&modulated.mono[..modulated.written]) as f64
            / modulated.written as f64)
            / (plain_zc as f64 / plain.written as f64);
        assert!(
            (zc_ratio - 2.0).abs() < 0.06,
            "pitch_oncc100=1200 在 CC=127 处必须把音高抬一个八度，实得零穿越比 {zc_ratio}"
        );
    }

    #[test]
    fn tune_cc_shifts_the_file_sample_rate_too() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        // 自带夹具：临时目录里现写一份真实 WAV（48 kHz 单声道正弦，100_000 帧），
        // 不依赖任何本机绝对路径——原版写死作者本机路径，文件不在场时 note_wave
        // 按设计回退正弦、kind 断言必红，CI 上同样不可移植。
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-tunecc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let wav_path = dir.join("tone.wav");
        let frames: Vec<f32> = (0..100_000)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        write_plain_wav(
            &wav_path,
            &PcmFormat::float(1, 48_000, 32),
            &PcmBuffer::Float32(frames),
        )
        .expect("写夹具 WAV");
        let text = "<region> sample=tone.wav key=60 pitch_oncc100=1200";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 200_000,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let sfz = dir.join("x.sfz");
        let sfz = sfz.as_path();
        let plain = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            Some(sfz),
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("文件样本必须发声");
        let mut seeded: BTreeMap<u8, u8> = BTreeMap::new();
        seeded.insert(100, 127);
        let tuned = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            Some(sfz),
            &mut cache,
            &seeded,
        )
        .expect("播种后必须发声");
        eprintln!(
            "plain written = {} tuned written = {}",
            plain.written, tuned.written
        );
        assert_eq!(plain.kind, NoteSampleKind::FileSample);
        let ratio = plain.written as f64 / tuned.written as f64;
        assert!(
            (ratio - 2.0).abs() < 0.15,
            "音高抬一个八度 ⇒ 同样的样本只能用一半的时值，实得 {ratio}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ `offset` / `end` 真的切片：同一条样本，声明 `[1000, 1999]` 后只能用约 1000 个源帧。
    #[test]
    fn offset_and_end_slice_the_offline_file_sample() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        // 自带夹具：临时目录里现写一份真实 WAV（48 kHz 单声道正弦，240_000 帧），
        // 不依赖任何本机绝对路径——原版写死作者本机路径，CI 上不可移植。
        // 48 kHz 与引擎同采样率 ⇒ playback_rate = 1.0，1000 个源帧即 1000 个输出帧，
        // 仍落在原断言区间 [900, 1100] 内。
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-span-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let wav_path = dir.join("tone.wav");
        let frames: Vec<f32> = (0..240_000)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        write_plain_wav(
            &wav_path,
            &PcmFormat::float(1, 48_000, 32),
            &PcmBuffer::Float32(frames),
        )
        .expect("写夹具 WAV");
        let wav = "tone.wav";
        let plain_text = format!("<region> sample={wav} key=60");
        let sliced_text = format!("<region> sample={wav} key=60 offset=1000 end=1999");
        let plain_inst = parse_text(&plain_text, &ParseLimits::default()).expect("解析");
        let sliced_inst = parse_text(&sliced_text, &ParseLimits::default()).expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 200_000,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let sfz = dir.join("x.sfz");
        let sfz = sfz.as_path();
        let mut cache = SampleCache::new();
        let plain = note_wave(
            &plain_inst,
            &note,
            440.0,
            48_000.0,
            Some(sfz),
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("整段样本");
        let mut cache2 = SampleCache::new();
        let sliced = note_wave(
            &sliced_inst,
            &note,
            440.0,
            48_000.0,
            Some(sfz),
            &mut cache2,
            &BTreeMap::new(),
        )
        .expect("切片后仍必须发声");
        eprintln!(
            "plain written = {} sliced written = {}",
            plain.written, sliced.written
        );
        // `end` 含端点 ⇒ 源帧 1000 个，按 playback_rate（44.1k → 48k，约 0.919）换算到输出帧。
        assert!(
            (900..=1100).contains(&sliced.written),
            "offset=1000 end=1999 只能播约 1000 个源帧，实得 {}",
            sliced.written
        );
        assert!(plain.written > sliced.written * 100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ `ampeg_*` 包络（静态值）真的被施加：起音段电平必须显著低于稳态。
    #[test]
    fn ampeg_envelope_shapes_the_offline_wave() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 ampeg_attack=0.05 ampeg_decay=0.1 ampeg_sustain=50",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 9600,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let wave = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("正弦回退必须发声");
        let head: f32 = wave.mono[..240].iter().map(|v| v.abs()).sum::<f32>() / 240.0;
        // 起音 0.05 s ＝ 2400 帧 ⇒ 第 2000..2400 帧已接近满幅。
        let body: f32 = wave.mono[2000..2400].iter().map(|v| v.abs()).sum::<f32>() / 400.0;
        eprintln!("head = {head} body = {body}");
        {
            let region = &instrument.regions()[0];
            let probe = |_cc: u8| 0u8;
            let dbg = offline_ampeg(&instrument, region, &probe, 48_000.0);
            eprintln!(
                "raw ampeg_attack={} sustain={} decay={} -> {dbg:?}",
                region.ampeg_attack, region.ampeg_sustain, region.ampeg_decay
            );
        }
        assert!(
            body > head * 10.0,
            "起音段必须从 0 爬升（head={head} 应远小于 body={body}）"
        );
        // 稳态后是 50 % 电平：末期（衰减已走完）应约为前段的四分之一能量（差分后绿）。
        let tail: f32 = wave.mono[8000..9000].iter().map(|v| v.abs()).sum::<f32>() / 1000.0;
        assert!(
            tail < body,
            "sustain=50 必须让稳态低于 1.0（tail={tail} 应小于 body={body}）"
        );
    }

    /// ⭐ `ampeg_attack_onccN`：CC 调制真的进包络（同一个音符，播种后音头明显更长）。
    #[test]
    fn ampeg_cc_modulation_reaches_the_offline_envelope() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 ampeg_attack_oncc100=0.1",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 9600,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let unseeded = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("未播种也要发声");
        let mut seeded: BTreeMap<u8, u8> = BTreeMap::new();
        seeded.insert(100, 127);
        let seeded_wave = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &seeded,
        )
        .expect("播种后也要发声");
        let early = |w: &NoteWave| w.mono[..600].iter().map(|v| v.abs()).sum::<f32>() / 600.0;
        let a = early(&unseeded);
        let b = early(&seeded_wave);
        eprintln!("unseeded head = {a} seeded head = {b}");
        // 未播种（CC100=0）⇒ 无起音；播种 127 ⇒ 0.1 s 起音 ⇒ 前 600 帧几乎为 0。
        assert!(
            a > b * 10.0,
            "ampeg_attack_oncc100=0.1 在 CC=127 处必须把音头拉长（{a} 应远大于 {b}）"
        );
    }

    /// ⭐ `direction=reverse`：反向播放**逐帧等于**"把区间倒序后按正向播放"
    /// （引擎 `reduce_travel` 的等价性判据 S95，此处作为离线侧的独立参照）。
    #[test]
    fn reverse_direction_mirrors_the_forward_wave() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        // 自带夹具：临时目录里现写一份真实 WAV（44.1 kHz 单声道正弦，150_000 帧），
        // 不依赖任何本机绝对路径——原版写死作者本机路径，文件不在场时 note_wave
        // 按设计回退正弦、镜像断言必红，CI 上同样不可移植。
        // 44.1 kHz 与下方 engine_hz 相同 ⇒ 步进恰为 1；且源长（150_000）须 < 音符长
        // （200_000）：written 由源长封顶（= 源长 − 1），下方镜像枢轴 written 恰为
        // 源末帧下标，镜像判据才成立（见下方注记）。
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-reverse-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let wav_path = dir.join("tone.wav");
        let frames: Vec<f32> = (0..150_000)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin() * 0.5)
            .collect();
        write_plain_wav(
            &wav_path,
            &PcmFormat::float(1, 44_100, 32),
            &PcmBuffer::Float32(frames),
        )
        .expect("写夹具 WAV");
        let wav = "tone.wav";
        let fwd_text = format!("<region> sample={wav} key=60");
        let rev_text = format!("<region> sample={wav} key=60 direction=reverse");
        let fwd_inst = parse_text(&fwd_text, &ParseLimits::default()).expect("解析");
        let rev_inst = parse_text(&rev_text, &ParseLimits::default()).expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 200_000,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let sfz = dir.join("x.sfz");
        let sfz = sfz.as_path();
        // ⚠ 判据只在**步进恰为 1** 时可用：`engine_hz = 样本采样率`（44.1 kHz）⇒
        // `playback_rate` 的 `sample_hz / engine_hz` 恰 1 ⇒ 反向读与正向读落在同一批
        // 整数源帧上，`rev[i]` 必须逐位等于 `fwd[written − 1 − i]`。
        // （步进 ≠ 1 时两侧读的是**不同**源帧序列，镜像比对不成立 —— 那是测量口径问题。）
        let mut cache = SampleCache::new();
        let fwd = note_wave(
            &fwd_inst,
            &note,
            440.0,
            44_100.0,
            Some(sfz),
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("正向");
        let mut cache2 = SampleCache::new();
        let rev = note_wave(
            &rev_inst,
            &note,
            440.0,
            44_100.0,
            Some(sfz),
            &mut cache2,
            &BTreeMap::new(),
        )
        .expect("反向");
        assert_eq!(
            fwd.written, rev.written,
            "同一区间的两个方向必须用掉同样多的源帧"
        );
        let n = fwd.written.min(20_000);
        let mut worst: f32 = 0.0;
        // ⚠ 起点偏一格：反向从区间**最后一格**（`end − 1`）起步，而正向在
        // `index + 1 < len` 的守卫下永远读不到那一格 ⇒ `rev[i]` 对应 `fwd[written − i]`
        // （`i = 0` 那一格没有正向对应，跳过）。这是引擎 `reduce_travel` 的既有口径。
        for i in 1..n {
            let diff = (rev.mono[i] - fwd.mono[fwd.written - i]).abs();
            if diff > worst {
                worst = diff;
            }
        }
        eprintln!("reverse vs mirrored forward, worst |diff| = {worst}");
        assert!(
            worst < 1e-4,
            "反向波必须逐帧等于正向波的镜像（最大差 {worst}）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ `amp_random`：与引擎**共用** [`trigger_rand`] 派生 ⇒ 单极衰减，比值可预算。
    #[test]
    fn amp_random_scales_the_offline_gain_deterministically() {
        let plain_inst = parse_text(
            "<region> sample=definitely-missing.wav key=60",
            &ParseLimits::default(),
        )
        .expect("解析");
        let random_inst = parse_text(
            "<region> sample=definitely-missing.wav key=60 amp_random=12",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 4321,
            frames: 9600,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let plain = note_wave(
            &plain_inst,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("无随机");
        let random = note_wave(
            &random_inst,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("有随机");
        // 与实现同一份派生：`occurrence` ＝ 起始帧（见 `note_wave` 的口径注记）。
        let expected = amp_random_gain(12.0, trigger_rand(note.start_frame, note.pitch, 1));
        let ratio = math::peak_of(&random.mono) / math::peak_of(&plain.mono);
        eprintln!("amp_random ratio = {ratio} expected = {expected}");
        assert!(
            (ratio - expected).abs() < 1e-3,
            "amp_random=12 的乘子必须是 {expected}，实得 {ratio}"
        );
        assert!(ratio < 1.0, "amp_random 是**单极衰减**，只能变轻不能变响");
    }

    /// ⭐ `offset_random`：位移是 `floor(rand × N)` 的**单极**非负位移（与引擎同一算术）。
    #[test]
    fn offset_random_shifts_the_source_start() {
        let inst = parse_text(
            "<region> sample=x.wav key=60 offset_random=10000 end=50000",
            &ParseLimits::default(),
        )
        .expect("解析");
        let region = &inst.regions()[0];
        let (from, to) = sample_span_bounds(region, 100_000, 0.5);
        eprintln!("offset_random: from = {from} to = {to}");
        assert!(
            (4_000..=6_000).contains(&from),
            "offset_random=10000 在 rand=0.5 处应位移约 5000 帧，实得 {from}"
        );
        assert_eq!(to, 50_001, "`end` 含端点 ⇒ 半开区间终点是 end+1");
    }

    /// ⭐ 多条区域命中 ⇒ **逐条渲染后叠加**（引擎把每条命中区域都建成声部）。
    #[test]
    fn every_matching_region_layers_into_the_offline_note() {
        let one = parse_text(
            "<region> sample=definitely-missing.wav key=60",
            &ParseLimits::default(),
        )
        .expect("解析");
        let two = parse_text(
            "<region> sample=definitely-missing.wav key=60\n<region> sample=definitely-missing.wav key=60",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 4800,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let single = note_wave(
            &one,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("单层");
        let mut cache2 = SampleCache::new();
        let doubled = note_wave(
            &two,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache2,
            &BTreeMap::new(),
        )
        .expect("双层");
        let ratio = math::peak_of(&doubled.mono) / math::peak_of(&single.mono);
        eprintln!(
            "single.layered={} doubled.layered={} ratio={ratio}",
            single.layered, doubled.layered
        );
        assert!(
            !single.layered && doubled.layered,
            "`layered` 必须如实反映层数"
        );
        assert!(
            (ratio - 2.0).abs() < 0.05,
            "两条相同区域叠加必须约为单层的两倍，实得 {ratio}"
        );
    }

    /// ⭐ `seq_*` 轮替：`seq_length=2` 的两条变体**轮流**发声（⛔ 不是一起叠）。
    #[test]
    fn seq_round_robin_selects_one_variant_per_trigger() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 seq_length=2 seq_position=1\n\
             <region> sample=definitely-missing.wav key=60 seq_length=2 seq_position=2",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 4800,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let first = note_wave_at(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
            0,
            Some(0),
            TriggerEvent::NoteOn,
            0.0,
        )
        .expect("第 1 次触发");
        let second = note_wave_at(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
            1,
            Some(0),
            TriggerEvent::NoteOn,
            0.0,
        )
        .expect("第 2 次触发");
        eprintln!(
            "occurrence 0 -> region {} ; occurrence 1 -> region {}",
            first.region_index, second.region_index
        );
        assert_eq!(first.region_index, 0, "第 1 次触发应选 seq_position=1");
        assert_eq!(second.region_index, 1, "第 2 次触发应选 seq_position=2");
        assert!(!first.layered && !second.layered, "轮替变体之间不许叠加");
    }

    /// ⭐ 随机门 `lorand` / `hirand`：同一音符的一条区域被门掉时**只跳过它自己**。
    #[test]
    fn random_gates_skip_only_the_gated_region() {
        let open = parse_text(
            "<region> sample=definitely-missing.wav key=60",
            &ParseLimits::default(),
        )
        .expect("解析");
        let all_closed = parse_text(
            "<region> sample=definitely-missing.wav key=60 lorand=1",
            &ParseLimits::default(),
        )
        .expect("解析");
        let mixed = parse_text(
            "<region> sample=definitely-missing.wav key=60 lorand=1\n<region> sample=definitely-missing.wav key=60",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 4800,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let open_wave = note_wave(
            &open,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("缺省门恒开");
        assert!(
            note_wave(
                &all_closed,
                &note,
                440.0,
                48_000.0,
                None,
                &mut cache,
                &BTreeMap::new()
            )
            .is_none(),
            "`lorand=1` 的区域必须一条都不发声"
        );
        let mixed_wave = note_wave(
            &mixed,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("还有一条门是开的 ⇒ 音符必须照常发声");
        let ratio = math::peak_of(&mixed_wave.mono) / math::peak_of(&open_wave.mono);
        eprintln!("mixed ratio = {ratio}");
        assert!(
            (ratio - 1.0).abs() < 0.05,
            "被门掉的那条不许连坐：峰值必须等于单层，实得 {ratio}"
        );
    }

    /// ⭐ 循环展开：`loop_start/loop_end` 区域必须填满整个音符，而不是响一遍就断。
    #[test]
    fn loop_window_is_expanded_to_the_note_length() {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;

        // 自带夹具：临时目录里现写一份真实 WAV（48 kHz 单声道正弦，100_000 帧），
        // 不依赖任何本机绝对路径——原版写死作者本机路径，文件不在场时 note_wave
        // 按设计回退正弦、written 断言必红，CI 上同样不可移植。
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-loop-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let wav_path = dir.join("tone.wav");
        let frames: Vec<f32> = (0..100_000)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        write_plain_wav(
            &wav_path,
            &PcmFormat::float(1, 48_000, 32),
            &PcmBuffer::Float32(frames),
        )
        .expect("写夹具 WAV");
        let wav = "tone.wav";
        let plain_text = format!("<region> sample={wav} key=60");
        let loop_text = format!(
            "<region> sample={wav} key=60 loop_start=10000 loop_end=20000 loop_mode=loop_continuous"
        );
        let plain_inst = parse_text(&plain_text, &ParseLimits::default()).expect("解析");
        let loop_inst = parse_text(&loop_text, &ParseLimits::default()).expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 200_000,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let sfz = dir.join("x.sfz");
        let sfz = sfz.as_path();
        let mut cache = SampleCache::new();
        let plain = note_wave(
            &plain_inst,
            &note,
            440.0,
            48_000.0,
            Some(sfz),
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("不循环");
        let mut cache2 = SampleCache::new();
        let looped = note_wave(
            &loop_inst,
            &note,
            440.0,
            48_000.0,
            Some(sfz),
            &mut cache2,
            &BTreeMap::new(),
        )
        .expect("循环");
        eprintln!(
            "plain written = {} looped written = {} (span = 200000)",
            plain.written, looped.written
        );
        assert!(!plain.looping && looped.looping, "`looping` 必须如实");
        assert!(
            plain.written < 190_000,
            "不循环时必须停在样本末尾，实得 {}",
            plain.written
        );
        assert_eq!(looped.written, 200_000, "展开循环必须填满整个音符");
        let tail: f32 = looped.mono[198_000..199_500]
            .iter()
            .map(|value| value.abs())
            .sum();
        assert!(tail > 0.0, "展开后音符尾部必须仍有信号（不许提前静音）");
    }

    /// ⭐ `trigger=first` / `legato`：按"其它按住的音符数"互斥（⛔ 两类一起叠）。
    #[test]
    fn first_and_legato_triggers_are_mutually_exclusive() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 trigger=first\n\
             <region> sample=definitely-missing.wav key=60 trigger=legato",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 4800,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let first = note_wave_at(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
            0,
            Some(0),
            TriggerEvent::NoteOn,
            0.0,
        )
        .expect("没有别的音按着 ⇒ `first` 发声");
        assert_eq!(first.region_index, 0, "`held=0` 只许选 `trigger=first`");
        assert!(!first.layered, "两类 trigger ⛔ 不许同时响");
        let legato = note_wave_at(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
            0,
            Some(1),
            TriggerEvent::NoteOn,
            0.0,
        )
        .expect("有别的音按着 ⇒ `legato` 发声");
        assert_eq!(legato.region_index, 1, "`held=1` 只许选 `trigger=legato`");
        assert!(!legato.layered);
        // `None`（调用方给不出上下文）⇒ 两族都不许偷偷发声。
        assert!(
            note_wave_at(
                &instrument,
                &note,
                440.0,
                48_000.0,
                None,
                &mut cache,
                &BTreeMap::new(),
                0,
                None,
                TriggerEvent::NoteOn,
                0.0,
            )
            .is_none(),
            "给不出按住数时，`first` / `legato` 必须不发声"
        );
    }

    /// ⭐ `group` / `off_by`：新区域触发时把"同组"的在场声部关掉（鼓机 choking 那一条）。
    #[test]
    fn off_by_chokes_the_earlier_note_at_the_trigger() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 off_by=1\n\
             <region> sample=definitely-missing.wav key=62 group=1\n\
             <region> sample=definitely-missing.wav key=62",
            &ParseLimits::default(),
        )
        .expect("解析");
        let notes = [
            SfzNote {
                start_frame: 0,
                frames: 48_000,
                pitch: 60,
                velocity: 100,
                gain_l: 1.0,
                gain_r: 1.0,
            },
            SfzNote {
                start_frame: 24_000,
                frames: 48_000,
                pitch: 62,
                velocity: 100,
                gain_l: 1.0,
                gain_r: 1.0,
            },
        ];
        let context = note_trigger_context(&notes);
        let cuts = voice_end_frames(&instrument, &notes, &context, &BTreeMap::new(), 48_000.0);
        assert_eq!(
            cuts[0].end, 24_000,
            "`group=1` 的新区域 ⇒ 关掉声明的 `off_by=1` 声部"
        );
        assert_eq!(cuts[1].end, 72_000, "关断方自己的音尾不许被改");
    }

    /// ⭐ `note_polyphony`：同键同时发声上限，超限时结束**最早**的那一条。
    #[test]
    fn note_polyphony_keeps_only_the_latest_voice_per_key() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 note_polyphony=1",
            &ParseLimits::default(),
        )
        .expect("解析");
        let notes = [0u64, 24_000, 48_000].map(|start| SfzNote {
            start_frame: start,
            frames: 48_000,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        });
        let context = note_trigger_context(&notes);
        let cuts = voice_end_frames(&instrument, &notes, &context, &BTreeMap::new(), 48_000.0);
        assert_eq!(cuts[0].end, 24_000, "第一条被第二条顶掉");
        assert_eq!(cuts[1].end, 48_000, "第二条被第三条顶掉");
        assert_eq!(cuts[2].end, 96_000, "最后一条唱完自己的时值");
    }

    /// ⭐ `note_selfmask=on`（缺省）：只许"力度更低"的在场声部被结束 ⇒ 轻声不许切掉大声。
    #[test]
    fn note_selfmask_never_lets_a_quieter_note_cut_a_louder_one() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 note_polyphony=1 note_selfmask=on",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = |start: u64, velocity: u8| SfzNote {
            start_frame: start,
            frames: 48_000,
            pitch: 60,
            velocity,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        // 先大后小：100 不许被 60 结束（`self_mask` 只放任"力度不高于新声部"的被结束）。
        let quiet_after_loud = [note(0, 100), note(24_000, 60)];
        let context = note_trigger_context(&quiet_after_loud);
        let cuts = voice_end_frames(
            &instrument,
            &quiet_after_loud,
            &context,
            &BTreeMap::new(),
            48_000.0,
        );
        assert_eq!(cuts[0].end, 48_000, "轻声不许切掉大声");
        // 反方向：60 被 100 结束 ⇒ 上限真的生效。
        let loud_after_quiet = [note(0, 60), note(24_000, 100)];
        let context = note_trigger_context(&loud_after_quiet);
        let cuts = voice_end_frames(
            &instrument,
            &loud_after_quiet,
            &context,
            &BTreeMap::new(),
            48_000.0,
        );
        assert_eq!(cuts[0].end, 24_000, "大声可以结束轻声");
    }

    /// ⭐ `trigger=release` / `release_key`：**只在 note-off 发声**，⛔ 不许在按下时打出来。
    #[test]
    fn release_regions_sound_only_at_the_note_off() {
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60\n\
             <region> sample=definitely-missing.wav key=60 trigger=release\n\
             <region> sample=definitely-missing.wav key=60 trigger=release_key",
            &ParseLimits::default(),
        )
        .expect("解析");
        let note = SfzNote {
            start_frame: 0,
            frames: 48_000,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let mut cache = SampleCache::new();
        let at_on = note_wave_at(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
            0,
            Some(0),
            TriggerEvent::NoteOn,
            0.0,
        )
        .expect("按下时 attack 发声");
        assert_eq!(at_on.region_index, 0, "按下时⛔ 不许选 release 一族");
        assert!(!at_on.layered, "release 区域不许叠进 note-on");
        let at_off = note_wave_at(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
            0,
            Some(0),
            TriggerEvent::NoteOff { pedal_down: false },
            0.5,
        )
        .expect("note-off 时 release 发声");
        assert!(at_off.region_index >= 1, "note-off 必须选到 release 一族");
        assert!(
            at_off.layered,
            "`release` 与 `release_key` 在 `pedal_down=false` 这一档都发声 ⇒ 两条叠加"
        );
    }

    /// ⭐ 区域 `pan`：左右分得开，且 `pan=0` 时**两个声道逐位相同**（中心恒等）。
    #[test]
    fn region_pan_splits_channels_and_center_stays_identity() {
        let note = SfzNote {
            start_frame: 0,
            frames: 4_800,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let peak = |pcm: &[f32]| pcm.iter().fold(0.0_f32, |acc, v| acc.max(v.abs()));
        // 右偏 100% ⇒ 右声道明显大于左，且两层不相干（不是"右声道静音"那类错法）。
        let right = parse_text(
            "<region> sample=definitely-missing.wav key=60 pan=100",
            &ParseLimits::default(),
        )
        .map(|instrument| {
            let mut cache = SampleCache::new();
            note_wave_at(
                &instrument,
                &note,
                440.0,
                48_000.0,
                None,
                &mut cache,
                &BTreeMap::new(),
                0,
                Some(0),
                TriggerEvent::NoteOn,
                0.0,
            )
        })
        .ok()
        .flatten();
        if let Some(wave) = right {
            assert_eq!(wave.panned_layers, 1, "`pan=100` 必须被记成一层带声相");
            let r = wave.mono_r.as_deref().expect("带声相 ⇒ 右声道必须存在");
            assert!(peak(r) > 1e-6, "右偏 100% ⇒ 右声道必须有内容");
            assert!(
                peak(r) > peak(&wave.mono) * 10.0,
                "右偏 100% ⇒ 右声道应显著大于左声道（左 {:.4} / 右 {:.4}）",
                peak(&wave.mono),
                peak(r)
            );
        }
        // 中心：`pan` 缺省 ⇒ 右声道不存在（两声道复用同一份）。
        let center = parse_text(
            "<region> sample=definitely-missing.wav key=60",
            &ParseLimits::default(),
        )
        .map(|instrument| {
            let mut cache = SampleCache::new();
            note_wave_at(
                &instrument,
                &note,
                440.0,
                48_000.0,
                None,
                &mut cache,
                &BTreeMap::new(),
                0,
                Some(0),
                TriggerEvent::NoteOn,
                0.0,
            )
        })
        .ok()
        .flatten();
        if let Some(wave) = center {
            assert_eq!(wave.panned_layers, 0, "居中不许被记成带声相");
            assert!(wave.mono_r.is_none(), "居中 ⇒ 右声道复用左声道");
        }
    }

    /// ⭐ `off_mode=time` ＋ `off_time`：关断的淡出长度按秒数折算，⛔ 不是固定 64 帧。
    #[test]
    fn off_time_controls_the_choke_fade_length() {
        let note = |start: u64, pitch: u8| SfzNote {
            start_frame: start,
            frames: 48_000,
            pitch,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        // 掐人的那条必须用**另一个键**，否则同一个音符会把两条区域都触发 ⇒ 只有一层被掐，
        // 音符靠另一层还能响（这正是逐层关断的语义，见下一条判据）。
        let notes = [note(0, 60), note(24_000, 62)];
        let context = note_trigger_context(&notes);
        // 缺省（`off_mode=fast`）⇒ 淡出 0（沿用 64 帧去咔哒）。
        let fast = parse_text(
            "<region> sample=definitely-missing.wav key=60 off_by=1\n\
             <region> sample=definitely-missing.wav key=62 group=1",
            &ParseLimits::default(),
        )
        .expect("解析");
        let cuts = voice_end_frames(&fast, &notes, &context, &BTreeMap::new(), 48_000.0);
        assert_eq!(cuts[0].end, 24_000);
        assert_eq!(cuts[0].fade, 0, "`fast` 不留 `off_time` 淡出");
        // `off_mode=time off_time=0.05` ⇒ 0.05 s × 48 kHz = 2400 帧。
        let timed = parse_text(
            "<region> sample=definitely-missing.wav key=60 off_by=1 off_mode=time off_time=0.05\n\
             <region> sample=definitely-missing.wav key=62 group=1",
            &ParseLimits::default(),
        )
        .expect("解析");
        let cuts = voice_end_frames(&timed, &notes, &context, &BTreeMap::new(), 48_000.0);
        assert_eq!(cuts[0].end, 24_000);
        assert_eq!(cuts[0].fade, 2_400, "`off_time=0.05` @ 48 kHz ⇒ 2400 帧");
    }

    /// ⭐ **逐层关断**：同一个音符命中两条区域，其中一层被 `off_by` 掐掉时，
    /// ⛔ 不许连坐整个音符 —— 另一层要照常响到底（引擎关的是声部，不是音符）。
    #[test]
    fn choke_cuts_only_the_victim_layer() {
        let note = |start: u64, pitch: u8| SfzNote {
            start_frame: start,
            frames: 48_000,
            pitch,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let notes = [note(0, 60), note(24_000, 62)];
        let context = note_trigger_context(&notes);
        let instrument = parse_text(
            "<region> sample=definitely-missing.wav key=60 off_by=1 tune=0\n\
             <region> sample=definitely-missing.wav key=60 tune=100\n\
             <region> sample=definitely-missing.wav key=62 group=1",
            &ParseLimits::default(),
        )
        .expect("解析");
        let cuts = voice_end_frames(&instrument, &notes, &context, &BTreeMap::new(), 48_000.0);
        assert_eq!(cuts[0].layers.len(), 1, "只有 `off_by=1` 那一层该被掐掉");
        let (region, end, _fade) = cuts[0].layers[0];
        assert_eq!(region, 0, "被掐的是第 0 条区域");
        assert_eq!(end, 24_000, "死期＝掐人者的触发帧");
        assert_eq!(
            cuts[0].end, 48_000,
            "另一层还活着 ⇒ 音符本身**不许**提前收尾"
        );

        // 渲染端：被掐的那一层在 24000 帧后消失，另一层（`tune=100`）继续。
        let mut cache = SampleCache::new();
        let wave = note_wave_at_with_cuts(
            &instrument,
            &notes[0],
            220.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
            0,
            Some(0),
            TriggerEvent::NoteOn,
            0.0,
            &cuts[0].layers,
        )
        .expect("两层都该发声");
        let energy = |from: usize, to: usize| -> f32 {
            wave.mono[from..to].iter().map(|v| v * v).sum::<f32>() / (to - from) as f32
        };
        let before = energy(4_000, 12_000);
        let after = energy(30_000, 38_000);
        assert!(
            after < before * 0.75,
            "被掐掉一层后能量该明显下降：before={before} after={after}"
        );
        // ⚠ 正弦回退的源长按 `tune` 升高后提前耗尽（≈45389），只要"接近整音符"即可。
        assert!(
            wave.written > 45_000,
            "存活层仍要几乎写满整个音符：written={}",
            wave.written
        );
    }

    fn zero_crossings(pcm: &[f32]) -> usize {
        pcm.windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count()
    }

    /// ⭐ 本轮补口：`amplitude`（线性百分比）与 `amplitude_onccN` **真的乘进增益**，
    /// 且 `locc100` 这类 **CC 门**在离线导出里**真的被判定**。
    ///
    /// 修前两条都缺：`gain` 只取 `playback_spec().total_gain()`（volume/velocity/键位/
    /// 交叉淡化四段），`amplitude` 与 CC 门被整段忽略 ⇒ 导出会比引擎**更响**
    /// （门关着的区域照样发声），而 `unsupported` 里却写着 `sfzAmplitude` —— 一句话两头都不诚实。
    #[test]
    fn amplitude_scales_offline_gain_and_cc_gates_are_enforced() {
        let note = SfzNote {
            start_frame: 0,
            frames: 512,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        let text = "<region> sample=a.wav key=60 amplitude=100\n\
                    <region> sample=b.wav key=61 amplitude=50\n\
                    <region> sample=c.wav key=62 locc100=64\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let mut cache = SampleCache::new();

        // 腿 1：amplitude=100（缺省）⇒ 乘子 1.0，峰值即正弦样本本身。
        let wave = note_wave(
            &instrument,
            &note,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("amplitude=100 必须发声");
        let full = math::peak_of(&wave.mono);

        // 腿 2：amplitude=50 ⇒ 峰值恰为一半（−6.02 dB）。
        let note50 = SfzNote { pitch: 61, ..note };
        let half = note_wave(
            &instrument,
            &note50,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &BTreeMap::new(),
        )
        .expect("amplitude=50 必须发声")
        .mono;
        let half_peak = math::peak_of(&half);
        assert!(
            (half_peak / full - 0.5).abs() < 1e-3,
            "amplitude=50 的峰值必须恰是 amplitude=100 的一半，实得 ratio = {}",
            half_peak / full
        );

        // 腿 3：`locc100=64` 而 CC100 未播种（缺省 0）⇒ 门外 ⇒ 该音符不发声。
        let note62 = SfzNote { pitch: 62, ..note };
        assert!(
            note_wave(
                &instrument,
                &note62,
                440.0,
                48_000.0,
                None,
                &mut cache,
                &BTreeMap::new(),
            )
            .is_none(),
            "CC100=0 时 `locc100=64` 的区域必须不命中（与引擎的门控同结论）"
        );

        // 腿 4：播下 CC100=64 ⇒ 门打开 ⇒ 同一区域发声。
        let mut seeded: BTreeMap<u8, u8> = BTreeMap::new();
        seeded.insert(100, 64);
        let opened = note_wave(
            &instrument,
            &note62,
            440.0,
            48_000.0,
            None,
            &mut cache,
            &seeded,
        )
        .expect("CC100=64 时门必须打开");
        assert_eq!(opened.region_index, 2);
    }

    /// P1：与引擎自身判定的一致性（无 CC 门控的 Attack 区域：`wants` ⟺ 存在音符使
    /// `matches_query` 成立；后者是引擎控制侧查询的同一谓词）。
    #[test]
    fn demand_load_agrees_with_engine_query_on_plain_attack_regions() {
        use yeban_sfz::instrument::RegionQuery;
        let track_id = demand_uid(1008);
        let notes = [(60, 100), (64, 80), (72, 127)];
        let project = demand_project(track_id, &notes);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let text = "<region> sample=a.wav key=60\n<region> sample=b.wav key=61\n<region> sample=c.wav key=60 lovel=101\n<region> sample=d.wav key=64 lovel=80 hivel=80\n<region> sample=e.wav key=72 hivel=126\n<region> sample=f.wav key=60 sw_last=60\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        for region in instrument.regions() {
            let query_hit = notes
                .iter()
                .any(|&(pitch, velocity)| region.matches_query(&RegionQuery::new(pitch, velocity)));
            assert_eq!(
                filter.wants(region),
                query_hit,
                "区域 sample={} 的 wants 必须等于存在音符使 matches_query 成立",
                region.sample.as_ref()
            );
        }
    }

    /// 内嵌键：绑定目录 + `sample=` 原串的词法拼接（`\` 归一、`.`/`..` 折叠）。
    #[test]
    fn embedded_sample_key_joins_binding_dir_and_collapses_segments() {
        let binding = "assets/samples/kit/001.sfz";
        assert_eq!(
            embedded_sample_key(binding, "tone60.wav"),
            "assets/samples/kit/tone60.wav"
        );
        assert_eq!(
            embedded_sample_key(binding, "sub\\tone60.wav"),
            "assets/samples/kit/sub/tone60.wav"
        );
        assert_eq!(
            embedded_sample_key(binding, "../shared/kick.wav"),
            "assets/samples/shared/kick.wav"
        );
        assert_eq!(
            embedded_sample_key(binding, "./tone60.wav"),
            "assets/samples/kit/tone60.wav"
        );
        // `sample_path()` 含 `default_path=` 前缀时照原串拼（前缀就是路径的一段）。
        assert_eq!(
            embedded_sample_key(binding, "samples/tone60.wav"),
            "assets/samples/kit/samples/tone60.wav"
        );
        // 无目录的绑定 ⇒ 键就是原串本身。
        assert_eq!(embedded_sample_key("001.sfz", "a.wav"), "a.wav");
        // 绝对路径没有渲染根相对形态 —— 原样（折叠后）作键。
        assert_eq!(
            embedded_sample_key(binding, "/abs/kick.wav"),
            "/abs/kick.wav"
        );
        assert_eq!(
            embedded_sample_key(binding, "C:/lib/kick.wav"),
            "C:/lib/kick.wav"
        );
        assert_eq!(
            embedded_sample_key(binding, "sub/../tone60.wav"),
            "assets/samples/kit/tone60.wav"
        );
    }

    /// 渲染侧查表键：`EmbeddedSampleCache::get` 收到的是 `PathBuf::to_string_lossy()`
    /// 的结果 —— Windows 上是 `\` 分隔符。`collapse_embedded_path` 必须先把 `\`
    /// 归一成 `/`，否则查不到保存侧的正斜杠键（Windows CI 独败，Linux/macOS 全过）。
    #[test]
    fn collapse_embedded_path_normalises_windows_separators() {
        assert_eq!(
            collapse_embedded_path("assets\\samples\\kit\\low.wav"),
            "assets/samples/kit/low.wav"
        );
        assert_eq!(
            collapse_embedded_path("assets\\samples\\kit\\..\\shared\\kick.wav"),
            "assets/samples/shared/kick.wav"
        );
        assert_eq!(
            collapse_embedded_path("assets/samples/kit/low.wav"),
            "assets/samples/kit/low.wav"
        );
    }

    /// T-FIX-2005350：内嵌腿解析与保存侧键同一条语义（绑定目录 + 原串折叠），
    /// 且**不**碰文件系统 —— 绑定路径在盘上不存在时也必须解析成功
    /// （宿主沙箱的 `canonicalize` 在这条腿上不许出现）。
    #[test]
    fn resolve_embedded_sample_path_is_lexical_and_matches_save_side_key() {
        let binding = Path::new("assets/samples/kit/001.sfz");
        // 相对路径：相对绑定目录拼接（与 `embedded_sample_key` 逐字相同）。
        assert_eq!(
            resolve_embedded_sample_path(binding, "low.wav").expect("相对路径必须解析"),
            PathBuf::from("assets/samples/kit/low.wav")
        );
        assert_eq!(
            resolve_embedded_sample_path(binding, "../shared/kick.wav").expect("`..` 词法折叠"),
            PathBuf::from("assets/samples/shared/kick.wav")
        );
        // 绝对路径：原样（折叠后）作键 —— 查表失配时由 `get` 按缺样本响亮登记。
        assert_eq!(
            resolve_embedded_sample_path(binding, "/abs/kick.wav").expect("绝对路径原样作键"),
            PathBuf::from("/abs/kick.wav")
        );
        // NUL：唯一响亮拒绝（与宿主腿的 `SampleInvalidPath` 同一码）。
        assert!(
            resolve_embedded_sample_path(binding, "a\0b.wav").is_err(),
            "含 NUL 的样本路径必须被拒绝"
        );
        // 盘上腿的默认实现仍守沙箱：`..` 逃逸必须被拒绝（与改前逐字相同）。
        let disk = SampleCache::new();
        let sfz = Path::new("assets/samples/kit/001.sfz");
        assert!(
            disk.resolve_sample(sfz, "../etc/passwd").is_err(),
            "盘上腿的 `..` 逃逸必须仍被拒绝"
        );
    }

    /// `#include` 探测：无 include ⇒ `false`；行首与行中 include ⇒ `true`。
    ///
    /// 探测走真实的 `resolve_include_sources`（空目录当沙箱），不是子串扫描：
    /// 行中 include（`<group> #include "…"`）同样能被认出。
    #[test]
    fn embedded_text_has_include_detects_only_real_includes() {
        let plain = "<region> sample=a.wav key=60\n<region> sample=b.wav key=61\n";
        assert!(
            !embedded_text_has_include(plain, "001.sfz").expect("探测"),
            "无 include 的文本必须报 false"
        );
        let with_include =
            "<region> sample=a.wav key=60\n#include \"sub.sfz\"\n<region> sample=b.wav key=61\n";
        assert!(
            embedded_text_has_include(with_include, "001.sfz").expect("探测"),
            "行首 include 必须报 true"
        );
        let mid_line =
            "<group> #include \"data/vel.txt\" lovel=1 hivel=26\n<region> sample=a.wav key=60\n";
        assert!(
            embedded_text_has_include(mid_line, "001.sfz").expect("探测"),
            "行中 include 必须报 true"
        );
    }

    /// 逐音触发集：只收音符命中区域的样本（多力度层只收触发到的层），
    /// 内建静音与未命中区域不收；磁盘腿与内嵌文本腿同一份集。
    #[test]
    fn triggered_sample_keys_collects_only_note_hit_regions() {
        let track_id = demand_uid(1010);
        let project = demand_project(track_id, &[(60, 100), (72, 32)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let binding = "assets/samples/kit/001.sfz";
        let text = "<region> sample=a.wav key=60\n\
                    <region> sample=b.wav key=61\n\
                    <region> sample=c.wav key=60 lovel=101\n\
                    <region> sample=shared.wav key=72 lovel=0 hivel=63\n\
                    <region> sample=shared.wav key=72 lovel=64 hivel=127\n\
                    <region> sample=*silence key=60\n";
        // 内嵌文本腿（`None`）：无磁盘路径。
        let from_text = triggered_sample_keys(text, None, binding, &filter)
            .expect("解析")
            .expect("无 include ⇒ 必须有集");
        // 磁盘腿（`Some`）：SFZ 写进临时目录，`#include` 走真实展开（无 include）。
        let dir = std::env::temp_dir().join(format!(
            "yeban-embed-triggered-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let disk_path = dir.join("001.sfz");
        std::fs::write(&disk_path, text).expect("写 SFZ 夹具");
        let from_disk = triggered_sample_keys(text, Some(&disk_path), binding, &filter)
            .expect("解析")
            .expect("无 include ⇒ 必须有集");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(from_text, from_disk, "磁盘腿与内嵌文本腿的触发集必须相同");
        let expected: BTreeSet<(String, String)> = [
            ("a.wav".to_owned(), "assets/samples/kit/a.wav".to_owned()),
            (
                "shared.wav".to_owned(),
                "assets/samples/kit/shared.wav".to_owned(),
            ),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            from_text, expected,
            "只收命中项：a（60/100）与 shared（72/32 低力度层）；b（61 无音符）、c（60 但力度 101 未触发）、*silence 都不收"
        );
    }

    /// 含 `#include` 的 SFZ：磁盘腿与内嵌文本腿都返回 `None`（调用方跳过该轨内嵌）。
    #[test]
    fn triggered_sample_keys_skips_sfz_with_includes() {
        let track_id = demand_uid(1011);
        let project = demand_project(track_id, &[(60, 100)]);
        let filter = DemandLoadFilter::from_project_track(&project, track_id);
        let binding = "assets/samples/kit/001.sfz";
        let dir = std::env::temp_dir().join(format!(
            "yeban-embed-triggered-inc-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        std::fs::write(dir.join("sub.sfz"), "<region> sample=a.wav key=60\n")
            .expect("写 include 目标");
        let text = "<region> sample=b.wav key=61\n#include \"sub.sfz\"\n";
        let disk_path = dir.join("001.sfz");
        std::fs::write(&disk_path, text).expect("写 SFZ 夹具");
        assert!(
            triggered_sample_keys(text, Some(&disk_path), binding, &filter)
                .expect("解析")
                .is_none(),
            "磁盘腿：含 include ⇒ None"
        );
        assert!(
            triggered_sample_keys(text, None, binding, &filter)
                .expect("解析")
                .is_none(),
            "内嵌文本腿：含 include ⇒ None"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ CC 门控普查：门控与振幅两族按缺省 CC（全 0）分计，并集只计一次。
    ///
    /// 夹具逐条：a 门控不含 0 ⇒ gate；b 门控含 0 ⇒ 不计；c `amplitude=0` ⇒
    /// amplitude（无 CC 涉及）；d 只写 `amplitude_oncc7=100`、基值缺省 100 ⇒
    /// **不计**（曲线 0 在 0 处为 0 ⇒ 有效值仍 100、增益 1.0）；e 基值 0 ＋
    /// `amplitude_oncc7=100` ⇒ CC=0 处有效值 0 ⇒ amplitude、涉及 CC7；
    /// f 门控 ＋ 振幅双中 ⇒ 两族各计一次、总数只计一次；g 无门控 ⇒ 不计。
    #[test]
    fn cc_gate_census_counts_gate_and_amplitude_at_default_cc() {
        let text = "<region> sample=a.wav key=60 locc1=64 hicc1=127\n\
                    <region> sample=b.wav key=61 hicc1=63\n\
                    <region> sample=c.wav key=62 amplitude=0\n\
                    <region> sample=d.wav key=63 amplitude_oncc7=100\n\
                    <region> sample=e.wav key=64 amplitude=0 amplitude_oncc7=100\n\
                    <region> sample=f.wav key=65 locc2=10 amplitude=0\n\
                    <region> sample=g.wav key=66\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let census = cc_gate_census(&instrument);
        assert_eq!(census.silent_regions, 4, "并集 = a/c/e/f: {census:?}");
        assert_eq!(census.gate_silent_regions, 2, "门控 = a/f: {census:?}");
        assert_eq!(
            census.amplitude_silent_regions, 3,
            "振幅 = c/e/f: {census:?}"
        );
        assert_eq!(
            census.cc_numbers,
            vec![1, 2, 7],
            "涉及 CC 升序去重: {census:?}"
        );
        // 回执形态同值。
        let value = census.to_value();
        assert_eq!(value["silentAtDefaultCc"], 4);
        assert_eq!(value["byGate"], 2);
        assert_eq!(value["byAmplitude"], 3);
        assert_eq!(value["ccNumbers"], serde_json::json!([1, 2, 7]));
    }

    /// ⭐ CC 门控普查（路线 a）：探针取**乐器初值** —— `set_cc1=64` 让
    /// `locc1=64` 的区域离开静音集；种子落在门外的区域仍计静音；振幅臂同样
    /// 按初值求值（`set_cc7=127` 让 `amplitude=0 amplitude_oncc7=100` 的区域
    /// 有效值离开 0）。与离线播种同口径：普查说静音 ⇔ 无泳道时离线不发声。
    #[test]
    fn cc_gate_census_uses_set_cc_initial_values() {
        let text = "<control> set_cc1=64 set_cc7=127\n\
                    <region> sample=a.wav key=60 locc1=64 hicc1=127\n\
                    <region> sample=b.wav key=61 locc1=100 hicc1=127\n\
                    <region> sample=c.wav key=62 amplitude=0 amplitude_oncc7=100\n\
                    <region> sample=d.wav key=63 amplitude=0\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let census = cc_gate_census(&instrument);
        assert_eq!(census.silent_regions, 2, "并集 = b/d: {census:?}");
        assert_eq!(
            census.gate_silent_regions, 1,
            "门控 = b（种子 64 < 100）: {census:?}"
        );
        assert_eq!(
            census.amplitude_silent_regions, 1,
            "振幅 = d（c 被种子 127 抬离 0）: {census:?}"
        );
        assert_eq!(
            census.cc_numbers,
            vec![1],
            "只有 b 的门控 CC 进名册: {census:?}"
        );
    }

    /// ⭐ 带用户初始 CC 的普查按**生效种子**算：探针 = 用户值 ?? 文件
    /// `set_ccN` ?? 0；缺省普查按文件 `set_ccN` 种子算（未声明者 0）。
    #[test]
    fn cc_gate_census_seeded_uses_effective_seed_values() {
        let text = "<control> set_cc1=10 set_cc2=32\n\
                    <region> sample=a.wav key=60 locc1=64 hicc1=127\n\
                    <region> sample=b.wav key=61 locc2=10 hicc2=127\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        // 缺省普查按文件种子算：CC1=10 仍关（a 静音）、CC2=32 已开（b 发声）。
        let plain = cc_gate_census(&instrument);
        assert_eq!(plain.silent_regions, 1, "{plain:?}");
        assert_eq!(plain.cc_numbers, vec![1]);
        // 用户只给无关的 CC3：CC1 探针 = 文件初值 10（仍关）、CC2 = 文件
        // 初值 32（开）⇒ 只剩 a 静音。
        let seeded = cc_gate_census_seeded(&instrument, &BTreeMap::from([(3u8, 5u8)]));
        assert_eq!(seeded.silent_regions, 1, "{seeded:?}");
        assert_eq!(seeded.gate_silent_regions, 1);
        assert_eq!(seeded.cc_numbers, vec![1]);
        // 用户覆盖 CC1=100 ⇒ a 也打开 ⇒ 全不静音。
        let opened = cc_gate_census_seeded(&instrument, &BTreeMap::from([(1u8, 100u8)]));
        assert_eq!(opened, CcGateCensus::default(), "{opened:?}");
    }

    /// ⭐ `initialCc` 解析的两段拒绝分工（照 `MidiCc` 写入口先例）：
    /// 形状层拒非对象 / 键非十进制整数 / 值非整数 / 负数 / `> 255`；
    /// 域层（与预制 `cc` 段共享的校验）拒 `128..=255`。都不钳位。
    #[test]
    fn parse_initial_cc_shape_and_domain_layers() {
        let args = |value: serde_json::Value| {
            let mut map = serde_json::Map::new();
            map.insert("path".to_owned(), serde_json::json!("x.sfz"));
            map.insert("initialCc".to_owned(), value);
            map
        };
        // 未给 / null ⇒ 空表。
        let mut bare = serde_json::Map::new();
        bare.insert("path".to_owned(), serde_json::json!("x.sfz"));
        assert!(parse_initial_cc(&bare).expect("未给").is_empty());
        assert!(
            parse_initial_cc(&args(serde_json::Value::Null))
                .expect("null")
                .is_empty()
        );
        // 合法（含边界 0 与 127）。
        let ok = parse_initial_cc(&args(serde_json::json!({"1": 64, "11": 0, "127": 127})))
            .expect("合法");
        assert_eq!(ok, BTreeMap::from([(1u8, 64u8), (11, 0), (127, 127)]));
        // 形状层。
        for bad in [
            serde_json::json!([1, 2]),
            serde_json::json!({"x": 1}),
            serde_json::json!({"1.5": 1}),
            serde_json::json!({"1": 1.5}),
            serde_json::json!({"1": -1}),
            serde_json::json!({"-1": 1}),
            serde_json::json!({"256": 1}),
            serde_json::json!({"1": 256}),
            serde_json::json!({"1": "64"}),
        ] {
            assert!(
                parse_initial_cc(&args(bad.clone())).is_err(),
                "形状层须拒 {bad}"
            );
        }
        // 域层：128..=255 装得进 u8、出 CC 域。
        for bad in [
            serde_json::json!({"128": 1}),
            serde_json::json!({"1": 128}),
            serde_json::json!({"200": 200}),
        ] {
            assert!(
                parse_initial_cc(&args(bad.clone())).is_err(),
                "域层须拒 {bad}"
            );
        }
    }

    /// ⭐ 装载带 `initialCc`：生效种子表 = 文件 ⊕ 用户（用户覆盖）、普查按
    /// 生效种子算、回执回显 `initialCc`；不带参时三处与改前逐字一致。
    #[test]
    fn load_with_initial_cc_seeds_merges_and_reports() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfz-initialcc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("gated.sfz");
        std::fs::write(
            &path,
            "<control> set_cc1=10\n<region> sample=*silence key=60 locc1=64 hicc1=127\n",
        )
        .expect("写夹具 SFZ");
        let limits = parse_sample_limits(&serde_json::Map::new()).expect("缺省预算");

        // 不带参：种子表 = 文件原值；普查 = 缺省口径（门控关着 ⇒ 1 条）；
        // 回执无 initialCc 键。
        let plain = load(&path, 48_000.0, 1, false, limits, &BTreeMap::new()).expect("装载");
        assert!(plain.initial_cc.is_empty());
        assert_eq!(plain.cc_seed_defaults, BTreeMap::from([(1u16, 10u8)]));
        assert_eq!(plain.cc_census.silent_regions, 1, "{:?}", plain.cc_census);
        let plain_data = plain.response_data();
        assert!(
            plain_data.get("initialCc").is_none(),
            "不带参回执不得出现 initialCc: {plain_data}"
        );
        assert_eq!(plain_data["ccGateCensus"]["silentAtDefaultCc"], 1);

        // 带 {1: 100}：种子表被用户值覆盖；普查按生效种子 ⇒ 门控打开、
        // 0 条静音；回执回显 initialCc。
        let seeded = load(
            &path,
            48_000.0,
            2,
            false,
            limits,
            &BTreeMap::from([(1u8, 100u8)]),
        )
        .expect("带参装载");
        assert_eq!(seeded.initial_cc, BTreeMap::from([(1u8, 100u8)]));
        assert_eq!(seeded.cc_seed_defaults, BTreeMap::from([(1u16, 100u8)]));
        assert_eq!(seeded.cc_census.silent_regions, 0, "{:?}", seeded.cc_census);
        let seeded_data = seeded.response_data();
        assert_eq!(seeded_data["initialCc"], serde_json::json!({"1": 100}));
        assert_eq!(seeded_data["ccGateCensus"]["silentAtDefaultCc"], 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⭐ CC 门控普查：无门控库普查为 0（摘要仍带原料字段，值为空/缺省）。
    #[test]
    fn cc_gate_census_is_zero_for_a_plain_library() {
        let text =
            "<region> sample=a.wav key=60\n<region> sample=b.wav key=64 amplitude_oncc7=100\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("解析");
        let census = cc_gate_census(&instrument);
        assert_eq!(census, CcGateCensus::default(), "无门控 ⇒ 全 0: {census:?}");
        // 逐区域摘要的原料：无门控区域 cc_gates 为空、amplitude 为缺省 100。
        let plain = summarize(0, &instrument.regions()[0]);
        assert!(plain.cc_gates.is_empty());
        assert_eq!(plain.amplitude, AMPLITUDE_DEFAULT_PERCENT);
        assert!(plain.amplitude_cc_mods.is_empty());
        let modulated = summarize(1, &instrument.regions()[1]);
        assert_eq!(modulated.amplitude_cc_mods.len(), 1);
        assert_eq!(modulated.amplitude_cc_mods[0].cc, 7);
    }

    #[test]
    fn sample_paths_are_contained_in_the_sfz_root_and_rejections_are_reported() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("sfz-sample-root-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&root).expect("根目录");
        let outside =
            std::env::temp_dir().join(format!("sfz-sample-outside-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&outside).expect("外部目录");
        std::fs::write(outside.join("x.wav"), b"RIFF").expect("外部样本");

        let sfz = root.join("root.sfz");
        for bad in ["/etc/passwd.wav", "../x.wav", "C:/Windows/x.wav"] {
            let error = resolve_sample_path(&sfz, bad).expect_err("must be rejected");
            assert!(
                matches!(
                    error,
                    yeban_sfz::SfzError::SampleAbsolutePath { .. }
                        | yeban_sfz::SfzError::SampleEscape { .. }
                ),
                "unexpected verdict for {bad}: {error:?}"
            );
        }
        // ⭐ T-FIX-2012702：`resolve_sample_under_roots` 先 canonicalize `base`/`root`
        // 再拼接，返回**规范化真路径**：macOS 的 `/var` 是 `/private/var` 的符号链接，
        // Windows 的 `canonicalize` 还带 `\\?\` 前缀并把 `temp_dir()` 里的 `ADMINI~1`
        // 还原成长文件名。判据必须按**同一规范化口径**构造期望值（sibling 判据
        // `yeban-app::sfz_load::a_backslash_in_a_sample_path_is_a_separator` 同样先
        // canonicalize 夹具目录），⛔ 不许退化成只比后缀 —— 规范化前缀就是
        // containment 的承重部分。
        let root_canon = root.canonicalize().expect("规范化根目录");
        let normal = resolve_sample_path(&sfz, "sub\\x.wav").expect("relative path");
        assert_eq!(normal, root_canon.join("sub/x.wav"));
        assert!(
            normal.starts_with(&root_canon),
            "根内相对路径必须规范化落在根内: {}",
            normal.display()
        );
        // 已存在的样本走 canonicalize 全路径分支（macOS 上同样只能落在 `/private/var/…`）。
        std::fs::create_dir_all(root.join("present")).expect("样本子目录");
        std::fs::write(root.join("present").join("y.wav"), b"RIFF").expect("根内样本");
        let existing = resolve_sample_path(&sfz, "present/y.wav").expect("根内已存在样本");
        assert_eq!(existing, root_canon.join("present/y.wav"));

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("escape")).expect("symlink");
            let error = resolve_sample_path(&sfz, "escape/x.wav")
                .expect_err("symlink escape must be rejected");
            assert!(matches!(error, yeban_sfz::SfzError::SampleEscape { .. }));
        }

        // 装载报告：拒绝必须出现在 sampleFailures 与区域状态里，不能被当作“文件不存在”。
        std::fs::write(
            &sfz,
            "<region> sample=/etc/passwd.wav key=60\n<region> sample=sub/x.wav key=61\n",
        )
        .expect("写 SFZ");
        let limits = parse_sample_limits(&serde_json::Map::new()).expect("缺省预算");
        let load = load(&sfz, 48_000.0, 1, false, limits, &BTreeMap::new()).expect("装载");
        assert!(
            load.sample_failures
                .iter()
                .any(|failure| failure.contains("rejected") && failure.contains("absolute")),
            "sampleFailures 必须点名绝对路径拒绝: {:?}",
            load.sample_failures
        );
        assert!(
            load.regions[0]
                .sample_file_state
                .contains("rejected(samplePathOutsideRoot)"),
            "区域状态必须点名拒绝: {}",
            load.regions[0].sample_file_state
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// 假成功判据：排程音符全落内建静音、零文件样本、零正弦回退，且确有
    /// `sample=` 读取失败 ⇒ 必须拒绝；纯 `*silence` 或明确正弦回退 ⛔ 不误伤。
    #[test]
    fn silent_render_without_file_or_sine_sources_is_refused() {
        assert!(all_silent_render_without_sources(559, 390, 0, 0, 4466, 0));
        assert!(
            all_silent_render_without_sources(559, 390, 0, 0, 0, 4466),
            "装载报告显示一条样本都没读到、且命中区域全是内建静音 ⇒ 也要拒绝"
        );
        assert!(
            !all_silent_render_without_sources(2, 2, 0, 0, 0, 0),
            "纯内建静音（没有声明失败的样本）是合法静音，不得误伤"
        );
        assert!(
            !all_silent_render_without_sources(2, 2, 0, 2, 1, 0),
            "明确走正弦回退的试听有真实信号，不得误伤"
        );
        assert!(
            !all_silent_render_without_sources(0, 0, 0, 0, 3, 0),
            "没有排程音符的空渲染保持既有语义"
        );
        assert!(
            !all_silent_render_without_sources(2, 0, 2, 0, 0, 0),
            "读到文件样本时正常出声"
        );
    }

    /// 判据（T-FIX-1015）：`yeban-render` 的 `WavReadBudget::default()` 必须与
    /// `yeban-decode` 的 `PcmBudget::default()` **逐字段相等**。
    ///
    /// 渲染侧 ⛔ 不能依赖解码侧（`#270`：`symphonia`／`rubato` 不得进渲染栈），
    /// 因此预算数值只能以镜像形式存在于两处；本判据是**唯一**防止两边漂移的钉子 ——
    /// 改一边不改另一边会在这里红。`max_input_bytes` 不在比较之列：WAV 整文件腿
    /// 没有"输入字节"闸门（输入字节已由调用方的 `MAX_SAMPLE_FILE_BYTES` 格式护栏卡，
    /// 且字节腿的输入调用时已在内存里），`WavReadBudget` 因此不设该字段。
    #[test]
    fn wav_read_budget_mirrors_the_decode_pcm_budget() {
        let render = yeban_render::wav::WavReadBudget::default();
        let decode = yeban_decode::limits::PcmBudget::default();
        assert_eq!(
            render.max_channels, decode.max_channels,
            "声道数上限必须与 PcmBudget 一致"
        );
        assert_eq!(
            render.max_sample_rate, decode.max_sample_rate,
            "采样率上限必须与 PcmBudget 一致"
        );
        assert_eq!(
            render.max_duration_secs, decode.max_duration_secs,
            "时长上限必须与 PcmBudget 一致"
        );
        assert_eq!(
            render.max_pcm_bytes, decode.max_pcm_bytes,
            "PCM 字节上限必须与 PcmBudget 一致"
        );
        assert_eq!(
            render.interleaved_samples_limit(),
            decode.interleaved_samples_limit(),
            "交错样本数上限必须与 PcmBudget 一致"
        );
    }
}
