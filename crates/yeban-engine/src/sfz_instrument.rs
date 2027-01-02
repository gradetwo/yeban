//! SFZ 乐器的**适配层**（`yeban-sfz` → 引擎）。[ROAD-M2-005, ROAD-M3-004]

//! # ⭐ 播放方向（`direction`，任务单 `#113`）

//! ## 规范逐字（<https://sfzformat.com/opcodes/loccN/>，`hiccN` 是同一页的另一行）

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use yeban_dsp::pitch_bandlimit::{
    BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD, SFZ_ONSET_FADE_SECONDS, SFZ_UPWARD_CUTOFF,
    attenuated_energy_fraction, onset_fade_gain,
};
use yeban_dsp::voice_filter::{
    ThreeBandEq, ThreeBandEqBand, ThreeBandEqKind, VoiceFilter, VoiceFilterKind,
};
use yeban_sfz::crossfade::{Crossfade, XfAxis, XfCurve, XfDirection, XfRange};
use yeban_sfz::effect::EffectBus;
use yeban_sfz::eg::EgDef;
use yeban_sfz::error::SfzError;
use yeban_sfz::instrument::{
    CcGate, DelayCc, EqBand, EqBandType, FilterType, Instrument, KeycenterSpelling, KeyswitchGate,
    LoopMode, NotePolyphony, OffMode, PlayDirection, Polyphony, Region, RegionQuery, Trigger,
    is_builtin_silence_sample,
};
use yeban_sfz::modulation::{
    AMPEG_MOD_CAP, AmpegParam, BakedCcMod, BakedVariableMod, ModTarget, VarTarget, bake_cc_mods,
    bake_variable_mods, cc_value_with_baked, cc_value_with_baked_and_vel2, pan_value_with_baked,
    position_value_with_baked, tune_ratio_from_cents, tune_ratio_with_baked, variable_cents_ratio,
    variable_db_ratio, variable_offset_with, volume_ratio_with_baked, width_value_with_baked,
};
use yeban_sfz::notation::{NotationDetection, NotationEvidence, detect_notation_shift};
use yeban_sfz::parser::{
    IncludeHit, IncludeIssue, ParseLimits, SfzSource, parse_sources,
    parse_sources_with_external_shift, parse_text, parse_text_with_external_shift,
};
use yeban_sfz::pitch_eg::PitchEg;
use yeban_sfz::playback::{LoopWindow, RenderRates, SampleSpan};

mod bus_bank;
mod envelope;
mod fade;
mod lfo;
mod voice_pool;

pub(crate) use bus_bank::BusBank;
pub use envelope::{
    AmpegRun, AmpegStage, EgRun, EgSpan, EgVoiceState, ModEgRun, ampeg_run_from, eg_run_from,
    eg_run_from_with_cc, seconds_to_frames,
};
pub(crate) use fade::EnvRun;
pub use fade::{FADE_KNOTS, FadeRamp};
pub use lfo::{LFO_OSC_CAP, LfoDef, LfoSpan, LfoVoiceState, ModLfoRun};
pub use voice_pool::{SFZ_VOICES_PER_TRACK, STEREO_CHUNK_FRAMES, SfzVoice, SfzVoicePool};

use envelope::ENV_STAGE_IDLE;
use lfo::{lfo_span_from_defs, push_region_lfo_defs, region_lfo_defs};

/// ⭐ **`amplitude` 的百分比刻度**（任务单 `#115`）：`amplitude` 的单位是 **%**，
pub const AMPLITUDE_PERCENT_SCALE: f32 = 100.0;

/// 单条 region 供 [`SfzInstrument::adapt_notation`] 复用的轻量自有元数据（免重复解析）。
#[derive(Debug, Clone, Copy)]
struct NotationRegionMeta {
    /// 未加外部移位时的 `pitch_keycenter`。
    pitch_keycenter: i32,
    /// 根音拼写出处。
    spelling: KeycenterSpelling,
    /// 指向 `SfzInstrument::referenced_sample_paths` 的下标；`u32::MAX` 表示内置静音样本。
    sample_path_index: u32,
}

/// 从构造期已解析的 [`Instrument`] 一次提取的自有元数据集合。
struct CachedInstrumentMeta {
    referenced_sample_paths: Vec<String>,
    key_range_unshifted: Option<(i32, i32)>,
    has_disabled_key_bound: bool,
    notation_regions: Vec<NotationRegionMeta>,
}

fn extract_cached_meta(parsed: &Instrument<'_>) -> CachedInstrumentMeta {
    let regions = parsed.regions();
    let mut path_set = std::collections::BTreeSet::new();
    let mut key_range_unshifted: Option<(i32, i32)> = None;
    let mut has_disabled_key_bound = false;
    for region in regions {
        path_set.insert(region.sample_path().into_owned());
        if region.trigger_by_note {
            if region.lokey < 0 || region.hikey < 0 {
                has_disabled_key_bound = true;
            }
            key_range_unshifted = Some(match key_range_unshifted {
                None => (region.lokey, region.hikey),
                Some((low, high)) => (low.min(region.lokey), high.max(region.hikey)),
            });
        }
    }
    let referenced_sample_paths: Vec<String> = path_set.into_iter().collect();
    let mut notation_regions = Vec::with_capacity(regions.len());
    for region in regions {
        let raw_path = region.sample_path();
        let sample_path_index = if is_builtin_silence_sample(&raw_path) {
            u32::MAX
        } else {
            referenced_sample_paths
                .binary_search_by(|s| s.as_str().cmp(raw_path.as_ref()))
                .ok()
                .and_then(|idx| u32::try_from(idx).ok())
                .unwrap_or(u32::MAX)
        };
        notation_regions.push(NotationRegionMeta {
            pitch_keycenter: region.pitch_keycenter,
            spelling: region.pitch_keycenter_spelling,
            sample_path_index,
        });
    }
    CachedInstrumentMeta {
        referenced_sample_paths,
        key_range_unshifted,
        has_disabled_key_bound,
        notation_regions,
    }
}

/// 已加载的 SFZ 乐器：**文本 + 元数据**（⛔ 不含借用式解析结果）。
#[derive(Debug, Clone)]
pub struct SfzInstrument {
    /// 根 SFZ 文件原文（自己持有 ⇒ 无生命周期参数）。
    text: String,
    /// `Some` ⇒ 已展开 `#include` 的片段（`parse_sources` 的输入）；
    sources: Option<Arc<[SfzSource]>>,
    /// 容错展开时被跳过的 `#include`（每条都带行号与路径）。
    include_issues: Vec<IncludeIssue>,
    /// 成功命中的 `#include`（含实际落盘路径与入口/Programs 基准）。
    include_hits: Vec<IncludeHit>,
    /// 构造期解析得到的**区域数**（元数据，供控制侧快速查询）。
    region_count: usize,
    /// ⭐ **stage 23**：解析期的**非致命警告**（`yeban_sfz::Warning`）。
    warnings: Vec<yeban_sfz::Warning>,
    /// ⭐ **外部移位**（半音；阶段 2 记法适配的施加值，缺省 0）。
    external_shift: i32,
    /// ⭐ 最近一次 (b) 记法检测的结构化报告（`None` ＝ 未跑过检测，
    notation_detection: Option<NotationDetection>,
    /// 构造期提取的去重排序样本路径表（不受 `external_shift` 影响）。
    referenced_sample_paths: Vec<String>,
    /// 构造期（`external_shift == 0`）提取的键位覆盖范围。
    key_range_unshifted: Option<(i32, i32)>,
    /// 是否存在 `lokey < 0 || hikey < 0` 的音符触发区域（影响非零外部移位快路径）。
    has_disabled_key_bound: bool,
    /// 构造期提取的记法检测证据元数据（免 `adapt_notation` 重复解析）。
    notation_regions: Vec<NotationRegionMeta>,
    /// 已解析的所有权版 [`Instrument`] 缓存（与 `external_shift` 同步，克隆 O(1) 共享，
    /// 避免每次 `with_instrument` / 离线单音渲染重新词法解析整个 SFZ 文件）。
    parsed_cache: Arc<std::sync::OnceLock<Instrument<'static>>>,
    /// REQ-04: 项目级默认 `amp_veltrack` 覆盖（`None` = 保留 SFZ 规范默认 100）。
    default_amp_veltrack_override: Option<f32>,
}

/// ⭐ 一次记法适配的**施加来源**（阶段 2；徽标与回执据此区分三种移位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotationShiftSource {
    /// 没有外部移位生效（(b) 未命中且无 (c) 覆盖）。
    None,
    /// (b) 自动检测命中并施加。
    AutoDetected,
    /// (c) 工程手动覆盖（优先于 (b)：在场即停跑检测，含显式 0）。
    ManualOverride,
}

/// ⭐ [`SfzInstrument::adapt_notation`] 的结论（装载回执原样携带）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotationAdaptation {
    /// 实际施加的**外部**移位（半音；不含文件自带 (a)）。
    pub applied_shift: i32,
    /// 施加来源（见 [`NotationShiftSource`]）。
    pub source: NotationShiftSource,
    /// (b) 的结构化检测报告；被 (c) 短路时为 `None`（检测没有跑）。
    pub detection: Option<NotationDetection>,
}

impl SfzInstrument {
    /// 构造期解析一次：**校验**文本并记下元数据。
    pub fn load(text: String, limits: &ParseLimits) -> Result<Self, SfzError> {
        let parsed = parse_text(&text, limits)?;
        let region_count = parsed.regions().len();
        let warnings = parsed.warnings().to_vec();
        let cached = extract_cached_meta(&parsed);
        let parsed_cache = Arc::new(std::sync::OnceLock::new());
        let _ = parsed_cache.set(parsed.into_owned());
        Ok(Self {
            text,
            sources: None,
            include_issues: Vec::new(),
            include_hits: Vec::new(),
            region_count,
            warnings,
            external_shift: 0,
            notation_detection: None,
            referenced_sample_paths: cached.referenced_sample_paths,
            key_range_unshifted: cached.key_range_unshifted,
            has_disabled_key_bound: cached.has_disabled_key_bound,
            notation_regions: cached.notation_regions,
            parsed_cache,
            default_amp_veltrack_override: None,
        })
    }

    /// ⭐ 构造期**展开 `#include`** 再解析（任务单 `#206`）。
    pub fn load_with_includes(
        text: String,
        base_dir: &Path,
        entry: &str,
        limits: &ParseLimits,
    ) -> Result<Self, SfzError> {
        let resolver = yeban_sfz::IncludeResolver::new(base_dir, *limits)?;
        let resolution = resolver.resolve_text_lossy(entry, &text)?;
        let parsed = parse_sources(&resolution.sources, limits)?;
        let region_count = parsed.regions().len();
        // ISS-MYAOAV2S-74832E：被跳过的 #include 必须进 warnings 点名，
        // ⛔ 不得只躺在 include_issues 里让装载看起来无警告成功。
        let warnings: Vec<yeban_sfz::Warning> = resolution
            .issues
            .iter()
            .map(IncludeIssue::to_warning)
            .chain(parsed.warnings().iter().cloned())
            .collect();
        let cached = extract_cached_meta(&parsed);
        let parsed_cache = Arc::new(std::sync::OnceLock::new());
        let _ = parsed_cache.set(parsed.into_owned());
        Ok(Self {
            text,
            sources: Some(Arc::from(resolution.sources)),
            include_issues: resolution.issues,
            include_hits: resolution.hits,
            region_count,
            warnings,
            external_shift: 0,
            notation_detection: None,
            referenced_sample_paths: cached.referenced_sample_paths,
            key_range_unshifted: cached.key_range_unshifted,
            has_disabled_key_bound: cached.has_disabled_key_bound,
            notation_regions: cached.notation_regions,
            parsed_cache,
            default_amp_veltrack_override: None,
        })
    }

    /// 容错展开时被跳过的 `#include`（空 ⇒ 全部目标都读到了）。
    #[must_use]
    pub fn include_issues(&self) -> &[IncludeIssue] {
        &self.include_issues
    }

    /// 成功命中的 `#include`（含实际落盘路径与所用基准）。
    #[must_use]
    pub fn include_hits(&self) -> &[IncludeHit] {
        &self.include_hits
    }

    /// 区域数（规范里的 `region` 条目个数）。
    #[must_use]
    pub fn region_count(&self) -> usize {
        self.region_count
    }

    /// ⭐ **stage 23**：解析期的**非致命警告**（引擎路径上的可读副本）。
    #[must_use]
    pub fn warnings(&self) -> &[yeban_sfz::Warning] {
        &self.warnings
    }

    /// 原始文本（根文件；调用方可能需要原样回写/哈希）。
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 优先命中已解析缓存，仅在外部移位变更后的首次访问按需重解析一次并缓存。
    pub fn with_instrument<R>(&self, f: impl FnOnce(&Instrument<'_>) -> R) -> Result<R, SfzError> {
        if let Some(cached) = self.parsed_cache.get() {
            return Ok(f(cached));
        }
        let limits = ParseLimits::default();
        let instrument = match self.sources.as_deref() {
            Some(sources) => {
                parse_sources_with_external_shift(sources, &limits, self.external_shift)?
            }
            None => parse_text_with_external_shift(&self.text, &limits, self.external_shift)?,
        };
        let mut owned = instrument.into_owned();
        if let Some(veltrack) = self.default_amp_veltrack_override {
            let _ = owned.apply_default_amp_veltrack(veltrack);
        }
        let cached = self.parsed_cache.get_or_init(|| owned);
        Ok(f(cached))
    }

    /// 当前**外部移位**（半音；文件自带 (a) 之外的那份，见 [`Self::external_shift`] 字段）。
    #[must_use]
    pub fn external_shift(&self) -> i32 {
        self.external_shift
    }

    /// 最近一次 (b) 记法检测的结构化报告（`None` ＝ 未跑过，或被 (c) 短路）。
    #[must_use]
    pub fn notation_detection(&self) -> Option<&NotationDetection> {
        self.notation_detection.as_ref()
    }

    /// 直接设置外部移位（半音）。不清检测报告（报告描述的是**检测**，
    pub fn set_external_shift(&mut self, shift: i32) {
        if self.external_shift != shift {
            self.external_shift = shift;
            self.parsed_cache = Arc::new(std::sync::OnceLock::new());
        }
    }

    /// REQ-04: 覆盖所有未显式声明 `amp_veltrack` 的 region 的默认力度灵敏度，返回受影响的 region 数。
    pub fn apply_default_amp_veltrack(&mut self, default_veltrack: f32) -> usize {
        self.default_amp_veltrack_override = Some(default_veltrack);
        self.parsed_cache = Arc::new(std::sync::OnceLock::new());
        self.default_amp_veltrack_applied_regions()
    }

    /// REQ-04: 统计本乐器中未显式声明 `amp_veltrack`（应用了默认力度灵敏度）的 region 数。
    #[must_use]
    pub fn default_amp_veltrack_applied_regions(&self) -> usize {
        self.with_instrument(|inst| {
            inst.regions()
                .iter()
                .filter(|region| region.amp_veltrack_default_applied)
                .count()
        })
        .unwrap_or(0)
    }

    /// ⭐ **装载侧记法适配**（阶段 2，设计 §14.4）：在控制侧装载期跑一次。
    pub fn adapt_notation(
        &mut self,
        root_of: &dyn Fn(&str) -> Option<i32>,
        override_shift: Option<i32>,
    ) -> Result<NotationAdaptation, SfzError> {
        if let Some(shift) = override_shift {
            self.set_external_shift(shift);
            self.notation_detection = None;
            return Ok(NotationAdaptation {
                applied_shift: shift,
                source: NotationShiftSource::ManualOverride,
                detection: None,
            });
        }
        let evidence: Vec<NotationEvidence> = self
            .notation_regions
            .iter()
            .map(|meta| {
                let root = if meta.sample_path_index == u32::MAX {
                    None
                } else {
                    self.referenced_sample_paths
                        .get(meta.sample_path_index as usize)
                        .and_then(|path| root_of(path))
                };
                NotationEvidence {
                    keycenter_written: meta.pitch_keycenter,
                    spelling: meta.spelling,
                    root,
                }
            })
            .collect();
        let detection = detect_notation_shift(&evidence);
        let applied_shift = detection.applied_shift.unwrap_or(0);
        self.set_external_shift(applied_shift);
        let source = if detection.is_hit() {
            NotationShiftSource::AutoDetected
        } else {
            NotationShiftSource::None
        };
        self.notation_detection = Some(detection.clone());
        Ok(NotationAdaptation {
            applied_shift,
            source,
            detection: Some(detection),
        })
    }

    /// ⭐ **移位后实际覆盖键位范围**（阶段 2 切片 S4 的显示数据源）：
    pub fn key_range(&self) -> Result<Option<(i32, i32)>, SfzError> {
        if self.external_shift == 0 {
            return Ok(self.key_range_unshifted);
        }
        if !self.has_disabled_key_bound {
            return Ok(match self.key_range_unshifted {
                None => None,
                Some((low, high)) => match (
                    low.checked_add(self.external_shift),
                    high.checked_add(self.external_shift),
                ) {
                    (Some(lo), Some(hi)) => Some((lo, hi)),
                    _ => return self.key_range_slow(),
                },
            });
        }
        self.key_range_slow()
    }

    fn key_range_slow(&self) -> Result<Option<(i32, i32)>, SfzError> {
        self.with_instrument(|instrument| {
            let mut range: Option<(i32, i32)> = None;
            for region in instrument.regions() {
                if !region.trigger_by_note {
                    continue;
                }
                range = Some(match range {
                    None => (region.lokey, region.hikey),
                    Some((low, high)) => (low.min(region.lokey), high.max(region.hikey)),
                });
            }
            range
        })
    }

    /// 在给定 `note`/`velocity` 下**选中**的区域（控制侧的查询口径）。
    pub fn regions_matching(&self, note: u8, velocity: u8) -> Result<Vec<usize>, SfzError> {
        self.with_instrument(|instrument| {
            let query = RegionQuery::new(note, velocity);
            if note < 128 {
                let regions = instrument.regions();
                instrument
                    .key_bucket_indices(note)
                    .iter()
                    .map(|&idx| idx as usize)
                    .filter(|&idx| regions[idx].matches_query(&query))
                    .collect::<Vec<usize>>()
            } else {
                instrument
                    .regions()
                    .iter()
                    .enumerate()
                    .filter(|(_, region)| region.matches_query(&query))
                    .map(|(index, _)| index)
                    .collect::<Vec<usize>>()
            }
        })
    }

    /// ⭐ **这条 SFZ 到底引用哪些样本路径**（排序 ＋ 去重 ⇒ 确定性顺序）。
    pub fn referenced_sample_paths(&self) -> Result<Vec<String>, SfzError> {
        Ok(self.referenced_sample_paths.clone())
    }
}

/// **只在内存里的样本源**（本切片的"样本源"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleLoop {
    /// 循环起点（采样帧，含）。
    pub start: u32,
    /// 循环终点（采样帧，**不含** ⇒ `smpl` 的 `dwEnd + 1`）。
    pub end: u32,
}

/// 单个采样（**已归一化**的 PCM ＋ 声道数 ＋ 它自己的采样率 ＋ 文件自带的循环点）。
#[derive(Debug, Clone)]
pub struct InMemorySample {
    /// 交错 PCM（归一化到 `[-1, 1]`；帧数 ＝ `len / channels`）。
    pub pcm: Arc<Vec<f32>>,
    /// 声道数（`1` ＝ 单声道、`2` ＝ 立体声；解码侧只产出这两档）。
    pub channels: u16,
    /// 该 PCM 的原始采样率（Hz）—— 换算交给 `yeban-sfz` 的 `RenderRates`。
    pub sample_hz: f32,
    /// ⭐ **文件自带的循环点**（任务单 `#331`；`None` ＝ 文件里没有 loop，
    pub loop_points: Option<SampleLoop>,
    /// ⭐ **磁盘流式读取（DFD）元数据**（`None` ＝ 全量驻留内存；`Some` ＝ 仅头部预载在 `pcm`，
    /// 超过 `preload_frames` 的区段由实时 DFD 流式读取器按需从磁盘流式供数）。
    pub dfd: Option<Arc<crate::dfd::DfdSampleDesc>>,
}

impl InMemorySample {
    /// 造一条**极短正弦**（判据/体验用的最小样本源）：`cycles` 个周期 @ `sample_hz`。
    #[must_use]
    pub fn sine(freq_hz: f32, sample_hz: f32, frames: usize) -> Self {
        let pcm = (0..frames)
            .map(|index| {
                let phase = core::f32::consts::TAU * freq_hz * (index as f32) / sample_hz;
                libm::sinf(phase) * 0.5
            })
            .collect();
        Self {
            pcm: Arc::new(pcm),
            channels: 1,
            sample_hz,
            loop_points: None,
            dfd: None,
        }
    }

    /// 帧数（DFD 样本返回磁盘总帧数；全量内存样本返回 `pcm.len() / channels`）。
    #[must_use]
    pub fn frames(&self) -> usize {
        if let Some(ref dfd) = self.dfd {
            dfd.total_frames()
        } else {
            self.pcm.len() / usize::from(self.channels.max(1))
        }
    }

    /// ⭐ **挂上文件自带的循环点**（构造期链式调用；`#331`）。
    #[must_use]
    pub fn with_loop_points(mut self, loop_points: Option<SampleLoop>) -> Self {
        self.loop_points = loop_points;
        self
    }

    /// ⭐ **挂上磁盘流式读取（DFD）元数据**（构造期链式调用）。
    #[must_use]
    pub fn with_dfd(mut self, dfd: Arc<crate::dfd::DfdSampleDesc>) -> Self {
        self.dfd = Some(dfd);
        self
    }
}

/// ⭐ **离线渲染的一组入参**（本片新增，任务 `#310`）。
struct NoteInputs<'a> {
    /// 单份样本（旧语义：所有匹配区域共用）。
    source: Option<&'a InMemorySample>,
    /// region 级样本表（键 ＝ `region.sample_path()` 原样字符串）。
    samples: Option<&'a BTreeMap<String, InMemorySample>>,
    /// 音高。
    note: u8,
    /// 力度。
    velocity: u8,
    /// CC 探针（`None` ⇒ 走严格策略与基准值）。
    cc: Option<&'a dyn Fn(u8) -> u8>,
    /// note-off 帧（引擎绝对帧，`out[0]` 记作第 0 帧）；`None` ⇒ 无 note-off。
    held_frames: Option<u64>,
    /// 轮替序号（第几次触发同一音高）；`None` ⇒ 不启用互斥。
    occurrence: Option<u32>,
    /// ⭐ **源声道**（立体声样本的离线/一次性渲染）：`0` ＝ 左（旧入口逐位不变的缺省），
    source_channel: usize,
    /// 轨级调律偏移（音分；B8）。`0.0` ⇒ 乘子恰 `1.0` ⇒ 速率逐位不变。
    tune_cents: f32,
    /// ⭐ **事件族**（本片）：`NoteOn`（缺省所有旧入口）/ `NoteOff { pedal_down: false }`。
    event: yeban_sfz::instrument::TriggerEvent,
    /// ⭐ **本次写入在 `out` 里的起点帧**（本片；释放采样从 note-off 帧起）。
    frame_offset: u64,
    /// ⭐ **`rt_decay` 的按住帧数**（本片）：只对 note-off 有意义；`None` ⇒ 0 秒。
    rt_decay_held_frames: Option<u64>,
}

impl SfzInstrument {
    /// **离线**渲染一个音符到 `out`（`+=` 叠加），返回写入的帧数。
    pub fn render_note_into(
        &self,
        source: &InMemorySample,
        note: u8,
        velocity: u8,
        out: &mut [f32],
        engine_hz: f32,
    ) -> Result<usize, SfzError> {
        self.render_note_into_with_cc(source, note, velocity, None, 0.0, out, engine_hz)
    }

    /// ⭐ **离线渲染 ＋ CC 探针**（任务单 `#104`）：与 [`Self::render_note_into`]
    #[allow(clippy::too_many_arguments)]
    pub fn render_note_into_with_cc(
        &self,
        source: &InMemorySample,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
        tune_cents: f32,
        out: &mut [f32],
        engine_hz: f32,
    ) -> Result<usize, SfzError> {
        self.render_note_with(
            NoteInputs {
                source: Some(source),
                samples: None,
                note,
                velocity,
                cc,
                held_frames: None,
                occurrence: None,
                source_channel: 0,
                tune_cents,
                event: yeban_sfz::instrument::TriggerEvent::NoteOn,
                frame_offset: 0,
                rt_decay_held_frames: None,
            },
            out,
            engine_hz,
        )
    }

    /// ⭐⭐ **离线渲染 ＋ region 级样本表 ＋ note-off ＋ 轮替**（任务 `#310`）。
    #[allow(clippy::too_many_arguments)]
    pub fn render_note_into_from_samples(
        &self,
        samples: &BTreeMap<String, InMemorySample>,
        note: u8,
        velocity: u8,
        held_frames: Option<u64>,
        occurrence: Option<u32>,
        out: &mut [f32],
        engine_hz: f32,
    ) -> Result<usize, SfzError> {
        self.render_note_into_from_samples_with_cc(
            samples,
            note,
            velocity,
            held_frames,
            occurrence,
            out,
            engine_hz,
            None,
        )
    }

    /// [`Self::render_note_into_from_samples`] ＋ **CC 探针**（`set_ccN` 初值）。
    #[allow(clippy::too_many_arguments)]
    pub fn render_note_into_from_samples_with_cc(
        &self,
        samples: &BTreeMap<String, InMemorySample>,
        note: u8,
        velocity: u8,
        held_frames: Option<u64>,
        occurrence: Option<u32>,
        out: &mut [f32],
        engine_hz: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Result<usize, SfzError> {
        self.render_note_with(
            NoteInputs {
                source: None,
                samples: Some(samples),
                note,
                velocity,
                cc,
                held_frames,
                occurrence,
                source_channel: 0,
                tune_cents: 0.0,
                event: yeban_sfz::instrument::TriggerEvent::NoteOn,
                frame_offset: 0,
                rt_decay_held_frames: None,
            },
            out,
            engine_hz,
        )
    }

    /// 分声道离线渲染（region 级样本表 ＋ note-off ＋ 轮替）：左遍取源声道 0、
    #[allow(clippy::too_many_arguments)]
    pub fn render_note_into_from_samples_stereo_with_cc(
        &self,
        samples: &BTreeMap<String, InMemorySample>,
        note: u8,
        velocity: u8,
        held_frames: Option<u64>,
        occurrence: Option<u32>,
        left: &mut [f32],
        right: &mut [f32],
        engine_hz: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Result<usize, SfzError> {
        let written_l = self.render_note_with(
            NoteInputs {
                source: None,
                samples: Some(samples),
                note,
                velocity,
                cc,
                held_frames,
                occurrence,
                source_channel: 0,
                tune_cents: 0.0,
                event: yeban_sfz::instrument::TriggerEvent::NoteOn,
                frame_offset: 0,
                rt_decay_held_frames: None,
            },
            left,
            engine_hz,
        )?;
        let written_r = self.render_note_with(
            NoteInputs {
                source: None,
                samples: Some(samples),
                note,
                velocity,
                cc,
                held_frames,
                occurrence,
                source_channel: 1,
                tune_cents: 0.0,
                event: yeban_sfz::instrument::TriggerEvent::NoteOn,
                frame_offset: 0,
                rt_decay_held_frames: None,
            },
            right,
            engine_hz,
        )?;
        Ok(written_l.max(written_r))
    }

    /// 分声道离线渲染释放族：与 [`Self::render_note_into_from_samples_stereo_with_cc`]
    #[allow(clippy::too_many_arguments)]
    pub fn render_release_into_from_samples_stereo_with_cc(
        &self,
        samples: &BTreeMap<String, InMemorySample>,
        note: u8,
        velocity: u8,
        held_frames: u64,
        occurrence: Option<u32>,
        left: &mut [f32],
        right: &mut [f32],
        engine_hz: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Result<usize, SfzError> {
        let written_l = self.render_note_with(
            NoteInputs {
                source: None,
                samples: Some(samples),
                note,
                velocity,
                cc,
                held_frames: None,
                occurrence,
                source_channel: 0,
                tune_cents: 0.0,
                event: yeban_sfz::instrument::TriggerEvent::NoteOff { pedal_down: false },
                frame_offset: held_frames,
                rt_decay_held_frames: Some(held_frames),
            },
            left,
            engine_hz,
        )?;
        let written_r = self.render_note_with(
            NoteInputs {
                source: None,
                samples: Some(samples),
                note,
                velocity,
                cc,
                held_frames: None,
                occurrence,
                source_channel: 1,
                tune_cents: 0.0,
                event: yeban_sfz::instrument::TriggerEvent::NoteOff { pedal_down: false },
                frame_offset: held_frames,
                rt_decay_held_frames: Some(held_frames),
            },
            right,
            engine_hz,
        )?;
        Ok(written_l.max(written_r))
    }

    /// 三条离线入口的**唯一实现**（⛔ 不许第二份：本仓"同一口径只有一个实现"的纪律）。
    #[allow(clippy::too_many_arguments)]
    pub fn render_release_into_from_samples(
        &self,
        samples: &BTreeMap<String, InMemorySample>,
        note: u8,
        velocity: u8,
        held_frames: u64,
        occurrence: Option<u32>,
        out: &mut [f32],
        engine_hz: f32,
    ) -> Result<usize, SfzError> {
        self.render_release_into_from_samples_with_cc(
            samples,
            note,
            velocity,
            held_frames,
            occurrence,
            out,
            engine_hz,
            None,
        )
    }

    /// [`Self::render_release_into_from_samples`] ＋ **CC 探针**（`set_ccN` 初值）。
    #[allow(clippy::too_many_arguments)]
    pub fn render_release_into_from_samples_with_cc(
        &self,
        samples: &BTreeMap<String, InMemorySample>,
        note: u8,
        velocity: u8,
        held_frames: u64,
        occurrence: Option<u32>,
        out: &mut [f32],
        engine_hz: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Result<usize, SfzError> {
        self.render_note_with(
            NoteInputs {
                source: None,
                samples: Some(samples),
                note,
                velocity,
                cc,
                held_frames: None,
                occurrence,
                source_channel: 0,
                tune_cents: 0.0,
                event: yeban_sfz::instrument::TriggerEvent::NoteOff { pedal_down: false },
                frame_offset: held_frames,
                rt_decay_held_frames: Some(held_frames),
            },
            out,
            engine_hz,
        )
    }
    fn render_note_with(
        &self,
        inp: NoteInputs<'_>,
        out: &mut [f32],
        engine_hz: f32,
    ) -> Result<usize, SfzError> {
        let NoteInputs {
            source: fixed_source,
            samples,
            note,
            velocity,
            cc,
            held_frames,
            occurrence,
            source_channel,
            tune_cents,
            event,
            frame_offset,
            rt_decay_held_frames,
        } = inp;
        let offset = usize::try_from(frame_offset).unwrap_or(usize::MAX);
        if offset >= out.len() {
            return Ok(0);
        }
        let out = &mut out[offset..];
        let query = RegionQuery::new(note, velocity).with_event(event);
        let query = match cc {
            Some(probe) => query.with_cc(probe),
            None => query,
        };
        self.with_instrument(|instrument| {
            let mut written = 0usize;
            let rand =
                occurrence.map(|k| yeban_sfz::instrument::trigger_rand(u64::from(k), note, 1));
            let regions = instrument.regions();
            let bucket_indices = if note < 128 {
                Some(instrument.key_bucket_indices(note))
            } else {
                None
            };
            let iter_len = bucket_indices.map_or(regions.len(), |b| b.len());
            for pos in 0..iter_len {
                let region = match bucket_indices {
                    Some(b) => &regions[b[pos] as usize],
                    None => &regions[pos],
                };
                if !region.matches_query(&query) {
                    continue;
                }
                if let Some(occurrence) = occurrence
                    && region.seq_length > 1
                    && region.seq_position != occurrence % region.seq_length + 1
                {
                    continue;
                }
                if let Some(rand) = rand
                    && !region.accepts_rand(rand)
                {
                    continue;
                }
                let source: &InMemorySample = match (samples, fixed_source) {
                    (Some(table), _) => {
                        let path = region.sample_path();
                        let path: &str = path.as_ref();
                        match table.get(path) {
                            Some(sample) => sample,
                            None => continue,
                        }
                    }
                    (None, Some(sample)) => sample,
                    (None, None) => continue,
                };
                let pcm_len = source.frames();
                let rates = RenderRates::new(source.sample_hz, engine_hz);
                if region.is_builtin_silence() {
                    continue;
                }
                let baked = cc.map(|_| {
                    bake_cc_mods(region.cc_modulations(), |index| {
                        instrument.modulation_curve(index)
                    })
                });
                let baked_vars = cc.map(|_| {
                    bake_variable_mods(&region.var_mods, |index| instrument.modulation_curve(index))
                });
                let vars = baked_vars.as_deref().unwrap_or(&[]);
                let variable_pitch = match cc {
                    Some(probe) if !vars.is_empty() => {
                        variable_cents_ratio(variable_offset_with(VarTarget::Pitch, vars, probe))
                    }
                    _ => 1.0,
                };
                let rate = region.playback_rate(note, rates)
                    * tune_ratio_with_baked(baked.as_deref().unwrap_or(&[]), cc)
                    * variable_pitch
                    * tune_ratio_from_cents(tune_cents);
                let amplitude_gain = cc_value_with_baked_and_vel2(
                    region.amplitude,
                    ModTarget::Amplitude,
                    baked.as_deref().unwrap_or(&[]),
                    None,
                    0,
                    cc,
                )
                .0 / AMPLITUDE_PERCENT_SCALE;
                let volume_ratio = volume_ratio_with_baked(baked.as_deref().unwrap_or(&[]), cc);
                let variable_volume = match cc {
                    Some(probe) if !vars.is_empty() => {
                        variable_db_ratio(variable_offset_with(VarTarget::Volume, vars, probe))
                    }
                    _ => 1.0,
                };
                let rt_decay = match event {
                    yeban_sfz::instrument::TriggerEvent::NoteOff { .. }
                    | yeban_sfz::instrument::TriggerEvent::PedalUp => rt_decay_held_frames
                        .map(|held| region.rt_decay_gain(held as f32 / engine_hz.max(1.0)))
                        .unwrap_or(1.0),
                    yeban_sfz::instrument::TriggerEvent::NoteOn
                    | yeban_sfz::instrument::TriggerEvent::ControlChange { .. } => 1.0,
                };
                let gain = region.playback_spec_with(&query, rates).total_gain()
                    * amplitude_gain
                    * volume_ratio
                    * variable_volume
                    * region.amp_random_gain(rand.unwrap_or(0.0))
                    * rt_decay;
                if !rate_is_usable(rate) || pcm_len == 0 {
                    continue;
                }
                let Some((start, source_end)) =
                    reduce_span(region.playback_span_with_rand(rand.unwrap_or(0.0)), pcm_len)
                else {
                    continue;
                };
                let loop_window = reduce_loop_window(
                    region.effective_loop_mode(),
                    region.loop_start,
                    region.loop_end,
                    source.loop_points,
                    source_end,
                    pcm_len,
                );
                let (mut position, rate, source_end) =
                    reduce_travel(region.direction, rate, start, source_end);
                let mut fade = FadeRamp::NONE;
                let mut loop_wraps = 0u32;
                let mut count_plays = 0u32;
                let value = |param: AmpegParam| {
                    cc_value_with_baked_and_vel2(
                        region.ampeg_base(param),
                        ModTarget::Ampeg(param),
                        baked.as_deref().unwrap_or(&[]),
                        region.ampeg_vel2(param),
                        velocity,
                        cc,
                    )
                    .0
                };
                let (attack, hold, decay, sustain, release, delay, start) = (
                    value(AmpegParam::Attack),
                    value(AmpegParam::Hold),
                    value(AmpegParam::Decay),
                    value(AmpegParam::Sustain),
                    value(AmpegParam::Release),
                    value(AmpegParam::Delay),
                    value(AmpegParam::Start),
                );
                let loop_during_release = loop_window.is_some()
                    && region.effective_loop_mode() == LoopMode::LoopContinuous;
                let held = if region.effective_loop_mode() == LoopMode::OneShot {
                    None
                } else {
                    held_frames
                };
                let delay_frames = seconds_to_frames(region.delay_seconds_at(cc), engine_hz);
                let delay_frames_usize = usize::try_from(delay_frames).unwrap_or(usize::MAX);
                if event == yeban_sfz::instrument::TriggerEvent::NoteOn
                    && held_frames.is_some_and(|end| {
                        end < frame_offset.saturating_add(u64::from(delay_frames))
                    })
                {
                    continue;
                }
                if delay_frames_usize >= out.len() {
                    continue;
                }
                let delayed_base = frame_offset.saturating_add(u64::from(delay_frames));
                let run = ampeg_run_from(
                    attack, hold, decay, sustain, release, delay, start, engine_hz,
                )
                .or_else(|| {
                    held.and_then(|_| {
                        ampeg_run_from(0.0, 0.0, 0.0, 100.0, f32::EPSILON, 0.0, 0.0, engine_hz)
                    })
                });
                let mut env = run.map(|run| {
                    EnvRun::new(
                        run,
                        ENV_STAGE_IDLE,
                        0,
                        held.unwrap_or(u64::MAX),
                        delayed_base,
                        loop_during_release,
                    )
                });
                let base_hz = region.filter_cutoff(note, velocity);
                let cutoff_delta_hz = match (base_hz, cc) {
                    (Some(base), Some(probe)) => {
                        let cc_delta = yeban_sfz::modulation::cutoff_hz_with_baked(
                            base,
                            baked.as_deref().unwrap_or(&[]),
                            Some(probe),
                        ) - base;
                        let ratio = if vars.is_empty() {
                            1.0
                        } else {
                            variable_cents_ratio(variable_offset_with(
                                VarTarget::Cutoff,
                                vars,
                                probe,
                            ))
                        };
                        base * ratio - base + cc_delta
                    }
                    _ => 0.0,
                };
                let eg_frame = held.unwrap_or(u64::MAX);
                let mut egs = EgSpan {
                    fil: base_hz.and_then(|_| {
                        eg_run_from_with_cc(
                            &region.fileg,
                            velocity,
                            engine_hz,
                            baked.as_deref().unwrap_or(&[]),
                            cc,
                        )
                        .map(|run| ModEgRun::new(run, eg_frame, delayed_base))
                    }),
                    pitch: eg_run_from_with_cc(
                        &region.pitcheg,
                        velocity,
                        engine_hz,
                        baked.as_deref().unwrap_or(&[]),
                        cc,
                    )
                    .map(|run| ModEgRun::new(run, eg_frame, delayed_base)),
                    base_cutoff_hz: base_hz.unwrap_or(0.0),
                };
                let mut filter = match base_hz {
                    Some(hz) => configured_voice_filter(
                        region.fil_type,
                        hz,
                        region.resonance,
                        region.fil_gain,
                        engine_hz,
                    ),
                    None => VoiceFilter::BYPASSED,
                };
                let mut filter2 = match region.filter_cutoff2(note, velocity) {
                    Some(hz) => configured_voice_filter(
                        region.fil2_type,
                        hz,
                        region.resonance2,
                        region.fil2_gain,
                        engine_hz,
                    ),
                    None => VoiceFilter::BYPASSED,
                };
                let mut eq = ThreeBandEq::BYPASSED;
                eq.configure(eq_dsp_bands_from(&region.eq, velocity, cc), engine_hz);
                let lfo_defs = region_lfo_defs(region);
                let mut lfos = lfo_span_from_defs(
                    &lfo_defs,
                    cc,
                    engine_hz,
                    base_hz,
                    region.resonance,
                    LfoVoiceState::INERT,
                );
                let restart_position = position;
                let region_written = mix_span_into(
                    &source.pcm,
                    usize::from(source.channels.max(1)),
                    source_channel.min(usize::from(source.channels.max(1)) - 1),
                    None,
                    &mut position,
                    rate,
                    rate,
                    gain,
                    source_end,
                    loop_window,
                    region.loop_count,
                    seconds_to_frames(region.loop_crossfade, source.sample_hz),
                    &mut loop_wraps,
                    region.effective_count().unwrap_or(1),
                    restart_position,
                    &mut count_plays,
                    &mut fade,
                    &mut env,
                    &mut filter,
                    &mut filter2,
                    &mut eq,
                    &mut egs,
                    &mut lfos,
                    base_hz.unwrap_or(0.0),
                    cutoff_delta_hz,
                    match cc {
                        Some(probe) => {
                            yeban_sfz::modulation::cc_value_with_baked(
                                region.resonance,
                                ModTarget::Resonance,
                                baked.as_deref().unwrap_or(&[]),
                                probe,
                            )
                            .0 - region.resonance
                        }
                        None => 0.0,
                    },
                    Filter2Modulation::from_raw_region(
                        region,
                        baked.as_deref().unwrap_or(&[]),
                        note,
                        velocity,
                        cc,
                    ),
                    None,
                    0,
                    engine_hz,
                    &mut out[delay_frames_usize..],
                );
                written = written.max(delay_frames_usize.saturating_add(region_written));
            }
            written
        })
    }
}

/// ⭐⭐ T-FIX-2003217：第二级滤波的**逐块 CC 调制包**。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Filter2Modulation {
    base_hz: f32,
    base_resonance_db: f32,
    cutoff_delta_hz: f32,
    resonance_delta_db: f32,
    active: bool,
}

impl Filter2Modulation {
    const NONE: Self = Self {
        base_hz: 0.0,
        base_resonance_db: 0.0,
        cutoff_delta_hz: 0.0,
        resonance_delta_db: 0.0,
        active: false,
    };

    fn from_region(
        region: &PreparedRegion,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Self {
        let Some(base_hz) = region.base_cutoff2_hz(note, velocity) else {
            return Self::NONE;
        };
        let probe = some_or_return!(cc, Self::NONE);
        let mods = region.cc_modulations();
        if !mods
            .iter()
            .any(|m| matches!(m.target, ModTarget::Cutoff2 | ModTarget::Resonance2))
        {
            return Self::NONE;
        }
        Self {
            base_hz,
            base_resonance_db: region.resonance2,
            cutoff_delta_hz: yeban_sfz::modulation::cutoff2_hz_with_baked(
                base_hz,
                mods,
                Some(probe),
            ) - base_hz,
            resonance_delta_db: yeban_sfz::modulation::cc_value_with_baked(
                region.resonance2,
                ModTarget::Resonance2,
                mods,
                probe,
            )
            .0 - region.resonance2,
            active: true,
        }
    }

    fn from_raw_region(
        region: &yeban_sfz::Region<'_>,
        baked: &[BakedCcMod],
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Self {
        let base_hz = some_or_return!(region.filter_cutoff2(note, velocity), Self::NONE);
        let probe = some_or_return!(cc, Self::NONE);
        if !baked
            .iter()
            .any(|m| matches!(m.target, ModTarget::Cutoff2 | ModTarget::Resonance2))
        {
            return Self::NONE;
        }
        Self {
            base_hz,
            base_resonance_db: region.resonance2,
            cutoff_delta_hz: yeban_sfz::modulation::cutoff2_hz_with_baked(
                base_hz,
                baked,
                Some(probe),
            ) - base_hz,
            resonance_delta_db: yeban_sfz::modulation::cc_value_with_baked(
                region.resonance2,
                ModTarget::Resonance2,
                baked,
                probe,
            )
            .0 - region.resonance2,
            active: true,
        }
    }

    fn apply(self, filter: &mut VoiceFilter) {
        if !self.active || self.base_hz <= 0.0 {
            return;
        }
        let cutoff = (self.base_hz + self.cutoff_delta_hz).max(0.0);
        let resonance = self.base_resonance_db + self.resonance_delta_db;
        filter.retune(cutoff, resonance);
    }
}

/// ⭐ **`span`（`offset`/`end`）归约的唯一实现**：离线 [`SfzInstrument::render_note_into`]、
#[must_use]
pub fn reduce_span(span: Option<SampleSpan>, pcm_len: usize) -> Option<(f32, u64)> {
    let span = span?;
    let pcm_len = pcm_len as u64;
    let end = span.end.unwrap_or(pcm_len).min(pcm_len);
    if end <= span.start {
        return None;
    }
    Some((span.start as f32, end))
}

/// ⭐ **播放方向归约的唯一实现**（任务单 `#113`）：离线
#[must_use]
pub fn reduce_travel(direction: PlayDirection, rate: f32, start: f32, end: u64) -> (f32, f32, u64) {
    match direction {
        PlayDirection::Forward => (start, rate, end),
        PlayDirection::Reverse => ((end - 1) as f32, -rate, start as u64),
    }
}

/// ⭐⭐ **速率可用性谓词**（任务单 `#117`）：三条渲染路**唯一**的速率守卫。
#[must_use]
pub fn rate_is_usable(rate: f32) -> bool {
    rate.is_finite() && rate != 0.0
}

/// ⭐ **循环窗口归约的唯一实现**（本单新增）：离线 [`SfzInstrument::render_note_into`]、
#[must_use]
pub fn reduce_loop_window(
    loop_mode: LoopMode,
    loop_start: u32,
    loop_end: u32,
    sample_loop: Option<SampleLoop>,
    source_end: u64,
    pcm_len: usize,
) -> Option<LoopWindow> {
    if !matches!(loop_mode, LoopMode::LoopContinuous | LoopMode::LoopSustain) {
        return None;
    }
    let (loop_start, loop_end) = match sample_loop {
        Some(found) if loop_end == 0 => (found.start, found.end),
        _ => (loop_start, loop_end),
    };
    let end: u64 = if loop_end == 0 || u64::from(loop_end) > source_end {
        source_end
    } else {
        u64::from(loop_end)
    };
    let end = end.min(pcm_len as u64);
    let start = u64::from(loop_start);
    if end <= start {
        return None;
    }
    if start >= pcm_len as u64 {
        return None;
    }
    Some(LoopWindow {
        start: loop_start,
        end: u32::try_from(end).unwrap_or(u32::MAX),
    })
}

/// ⭐ **每区域的 CC 轴交叉淡化段数上界**（任务单 `#108`；摊平表的**定长**容器）。
pub const CC_CROSSFADE_CAP: usize = 256;

/// ⭐ **每区域的 CC 门控（`loccN`/`hiccN`）条数上界**（任务单 `#109`；摊平表的**定长**容器）。
pub const CC_GATE_CAP: usize = 128;

/// ⭐ **`set_ccN` 的播种表**（任务单 `#110`）：一条 SFZ 在**加载时**声明的 CC 初值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CcSeedTable {
    /// CC 号 → 初值（`0..=127`；只有掩码置位的位置有意义）。
    values: [u8; crate::cc_state::CONTROL_CHANGE_COUNT],
    /// "这个 CC 有 `set_ccN` 初值"的位图（字 0 = `0..=63`，字 1 = `64..=127`）。
    present: [u64; 2],
    /// **域外**（`N > 127`）的声明条数：⛔ 不进表、⛔ 不别名，只当读数。
    out_of_domain: usize,
}

impl CcSeedTable {
    /// 空表（没有任何初值）。`const` ⇒ 可在常量/构造期用。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            values: [0; crate::cc_state::CONTROL_CHANGE_COUNT],
            present: [0; 2],
            out_of_domain: 0,
        }
    }

    /// 从解析层的 `cc_defaults()` **建表**（控制侧；`BTreeMap` 的键序确定 [MODEL-AST-003]）。
    #[must_use]
    pub fn from_cc_defaults(defaults: &BTreeMap<u16, u8>) -> Self {
        let mut table = Self::new();
        for (cc, value) in defaults {
            table.insert(*cc, *value);
        }
        table
    }

    /// 写入一条声明：`cc ≤ 127` ⇒ 进表（同一 CC 后者覆盖前者）；否则只计数。
    pub fn insert(&mut self, cc: u16, value: u8) {
        match u8::try_from(cc) {
            Ok(cc) if usize::from(cc) < crate::cc_state::CONTROL_CHANGE_COUNT => {
                let index = usize::from(cc);
                self.values[index] = value & 0x7F;
                self.present[index / 64] |= 1u64 << (index % 64);
            }
            _ => self.out_of_domain = self.out_of_domain.saturating_add(1),
        }
    }

    /// 这个 CC 有没有声明初值（`false` ⇒ ⛔ 不播种：空表 ⇒ 一个字节都不动）。
    #[must_use]
    pub const fn has(&self, cc: u8) -> bool {
        let index = (cc & 0x7F) as usize;
        self.present[index / 64] & (1u64 << (index % 64)) != 0
    }

    /// 这个 CC 的初值（没声明 ⇒ `None`）。
    #[must_use]
    pub const fn value(&self, cc: u8) -> Option<u8> {
        if self.has(cc) {
            Some(self.values[(cc & 0x7F) as usize])
        } else {
            None
        }
    }

    /// **整张表是否为空**（＝ 这份文件一个 `set_ccN` 都没声明）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.present[0] == 0 && self.present[1] == 0
    }

    /// 表里的初值条数（分母 128）。
    #[must_use]
    pub const fn len(&self) -> u32 {
        self.present[0].count_ones() + self.present[1].count_ones()
    }

    /// **域外**（`N > 127`）被计数、⛔ 未进表的声明条数。
    #[must_use]
    pub const fn out_of_domain(&self) -> usize {
        self.out_of_domain
    }

    /// 升序遍历全部初值（`cc` 升序 ⇒ 确定性；`BTreeMap` 来源顺序的机械再现）。
    pub fn for_each(&self, mut f: impl FnMut(u8, u8)) {
        for index in 0..crate::cc_state::CONTROL_CHANGE_COUNT {
            if self.present[index / 64] & (1u64 << (index % 64)) != 0 {
                #[allow(clippy::cast_possible_truncation)]
                f(index as u8, self.values[index]);
            }
        }
    }
}

impl Default for CcSeedTable {
    fn default() -> Self {
        Self::new()
    }
}

/// 摊平表里 CC 段数组的**惰性填充**（只有 `..cc_crossfade_count` 会被读 ⇒ 取值无关）。
const INERT_CC_CROSSFADE: Crossfade = Crossfade {
    axis: XfAxis::Cc(0),
    direction: XfDirection::In,
    range: XfRange::FADE_IN_DEFAULT,
    curve: XfCurve::Gain,
};

/// 摊平表里 CC 门控数组的**惰性填充**（只有 `..cc_gate_count` 会被读 ⇒ 取值无关）。
const INERT_CC_GATE: CcGate = CcGate {
    cc: 0,
    lo: 0,
    hi: 0,
};

/// 键/力度的可播性、以及**全部静态门控**（通道 / `trigger` 事件 / keyswitch / CC）
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedRegion {
    /// ⭐ **弯音范围（`bend_up` / `bend_down`，音分；本单新增）**。
    bend_up_cents: i32,
    /// ⭐ **向下弯音范围（音分）**；语义见 `bend_up_cents`。
    bend_down_cents: i32,
    /// ⭐ **效果发送量**（`effect1..4`，百分比 `0..=100`；`ADR-0077` D2）。
    effect_sends: [f32; 4],
    /// 键掩码：第 `n` 位为 1 表示该区域接受 `note == n`（门控不过时全 0）。
    key_mask: [u64; 2],
    /// 力度掩码：第 `v` 位为 1 表示该区域接受 `velocity == v`（门控不过时全 0）。
    vel_mask: [u64; 2],
    /// ⭐ **释放族的键掩码**（`trigger=release` / `release_key`；本片）。
    release_key_mask: [u64; 2],
    /// ⭐ **释放族的力度掩码**（口径同 [`Self::release_key_mask`]）。
    release_vel_mask: [u64; 2],
    /// ⭐ **区域声相**（`pan`，百分比 -100..=100；0 ＝ 中性）。
    pan: f32,
    /// ⭐ **区域立体声像位置**（`position`，百分比 -100..=100；0 ＝ 中性；
    position: f32,
    /// ⭐ **区域立体声宽度**（`width`，百分比 -100..=100；**100** ＝ 中性
    width: f32,
    /// ⭐ **释放采样随按住时长衰减**（`rt_decay`，dB/秒；本片）。
    rt_decay: f32,
    /// ⭐ **区域起播延迟基值**（`delay`，SFZ v1，秒；缺省 `0.0`）。
    delay_seconds: f32,
    /// ⭐ **`delay_ccN` / `delay_onccN` 的归约表**（按 CC 号升序；空 ＝ 无调制）。
    delay_ccs: Vec<DelayCc>,
    /// ⭐ `#341`：`trigger` opcode 的取值。
    trigger: Trigger,
    /// 每个音符的播放速率（构造期由 `Region::playback_rate` 求值）。
    rate_per_note: [f32; 128],
    /// 键轴（`xf*_*key`）交叉淡化的每音符因子；无该轴时恒 `1.0`。
    key_crossfade: [f32; 128],
    /// 力度轴**淡入**（`xfin_*vel`）段的每力度因子；无该段时恒 `1.0`。
    velocity_fade_in: [f32; 128],
    /// 力度轴**淡出**（`xfout_*vel`）段的每力度因子；无该段时恒 `1.0`。
    velocity_fade_out: [f32; 128],
    /// `PlaybackSpec::gain`：`volume` 与三个层级静态音量（`global_volume`／
    volume_gain: f32,
    /// `PlaybackSpec::velocity_gain` 的**每力度**读数（⛔ 不再冻结在力度 100）。
    velocity_gain: [f32; 128],
    /// ⭐ **该区域用哪一份摊平样本**（[`PreparedSfz::samples`] 的下标）。
    sample_index: u16,
    /// ⭐ `offset` / `end` 归约出的**源采样区间**（半开 `[start, end)`，单位源采样帧）。
    span: Option<SampleSpan>,
    /// ⭐ **循环起点**（`loop_start`，源采样点；原样带出，⛔ 不夹、⛔ 不回填）。
    loop_start: u32,
    /// ⭐ **循环终点**（`loop_end`，源采样点；半开区间的**不含**端点）。
    loop_end: u32,
    /// ⭐ **生效循环模式**（`Region::effective_loop_mode`：`trigger=release` /
    loop_mode: LoopMode,
    /// ⭐ **循环重复次数**（T-FIX-282：`loop_count`，SFZ v2；`0` ＝ 无限循环，缺省 `0`）。
    loop_count: u32,
    /// ⭐ **整段重复次数**（T-FIX-645：`count`，SFZ v1；生效值见
    count: Option<u32>,
    /// ⭐ **循环接缝交叉淡化长度**（T-FIX-282：`loop_crossfade` 换算成的**帧**；
    loop_crossfade_frames: u32,
    /// ⭐ **起音时长**（`ampeg_attack`，**秒**；规范 Range 0..=100）。
    ampeg_attack: f32,
    /// ⭐ **保持段时长**（`ampeg_hold`，**秒**；规范 Range 0..=100）。
    ampeg_hold: f32,
    /// ⭐ **衰减段时长**（`ampeg_decay`，**秒**；从峰值降到 [`Self::ampeg_sustain`]）。
    ampeg_decay: f32,
    /// ⭐ **保持电平**（`ampeg_sustain`，**百分比** 0..=100；规范缺省 100）。
    ampeg_sustain: f32,
    /// ⭐ **释放段时长**（`ampeg_release`，**秒**；⚠ 本仓缺省 `0`，见 `yeban_sfz` 的
    ampeg_release: f32,
    /// ⭐ **延迟段时长**（`ampeg_delay`，**秒**；规范缺省 0；SFZ 包络族片）。
    ampeg_delay: f32,
    /// ⭐ **起始电平**（`ampeg_start`，**百分比** 0..=100；规范缺省 **0**）。
    ampeg_start: f32,
    /// ⭐ **`ampeg_dynamic`**（ARIA；缺省 `0`）：`true` ⇒ 每块按当前 CC 重算包络；
    ampeg_dynamic: bool,
    /// ⭐ **变量定义段起点**（[`PreparedSfz::var_defs`] 下标；`u16::MAX` ＝ 无）。
    var_first: u16,
    /// ⭐ **变量定义段条数**（`0` ＝ 无）。
    var_count: u16,
    /// ⭐ **CC 调制项**（任务单 `#104`；⭐ `#115` 起目标由 [`ModTarget`] 区分）：
    cc_mods: [BakedCcMod; AMPEG_MOD_CAP],
    /// ⭐ 上面那张表里**有效**的条数（`0..=AMPEG_MOD_CAP`）。
    cc_mod_count: u8,
    /// ⭐ **`amplitude` 基准值**（**线性百分比**；任务单 `#115`）。
    amplitude: f32,
    /// ⭐ **portamento 的 pitch 包络下标**（`u16::MAX` ＝ 该区域没有）。
    pitch_eg: u16,
    /// ⭐ **滤波包络的定义下标**（`u16::MAX` ＝ 该区域没有 `fileg_*`；SFZ 包络族片）。
    fileg_eg: u16,
    /// ⭐ **音高包络的定义下标**（`u16::MAX` ＝ 该区域没有 `pitcheg_*`）。
    pitcheg_eg: u16,
    /// ⭐ **LFO 定义段的起点**（[`PreparedSfz::lfo_defs`] 下标；SFZ LFO 片）。
    lfo_first: u16,
    /// ⭐ **LFO 定义段的条数**（`0` ＝ 该区域没有 LFO；SFZ LFO 片）。
    lfo_count: u16,
    /// ⭐ **`ampeg_*` 的力度调制量**（`ampeg_vel2attack` 一族；任务单 `#106`）。
    ampeg_vel2: [Option<f32>; AmpegParam::COUNT],
    /// ⭐ **CC 轴交叉淡化的几何**（任务单 `#108`）：`XfAxis::Cc(cc)` 的段**原样**
    cc_crossfades: [Crossfade; CC_CROSSFADE_CAP],
    /// ⭐ 上面那张表里**有效**的条数（`0..=CC_CROSSFADE_CAP`）。
    cc_crossfade_count: u16,
    /// ⭐ **CC 区域门控的几何**（任务单 `#109`）：`Region::cc_gates` 的 `loccN`/`hiccN`
    cc_gates: [CcGate; CC_GATE_CAP],
    /// ⭐ 上面那张表里**有效**的条数（`0..=CC_GATE_CAP`）。
    cc_gate_count: u8,
    /// ⭐ **keyswitch 门控几何**（T-FIX-2016973）：`sw_last/sw_down/sw_up` 不再
    /// 烘进键掩码，触发期按池的运行时状态动态判定（与 CC 门控同形态）。
    keyswitch: KeyswitchGate,
    /// ⭐ **该区域是否由 MIDI 音符触发**（`key=-1` ⇒ `false`；T-FIX-2006224）。
    trigger_by_note: bool,
    /// ⭐ **`on_loccN` / `on_hiccN` 原始触发门**（T-FIX-2006224）。
    cc_triggers: Vec<CcGate>,
    /// ⭐ **独占组号**（`group`，缺省 `0`；别名 `polyphony_group`）。
    group: u32,
    /// ⭐ **被谁关掉**（`off_by`，缺省 `0` ＝ **不关任何区域**；别名 `offby`）。
    off_by: u32,
    /// ⭐ **关断模式**（`off_mode`，缺省 [`OffMode::Fast`]）。
    off_mode: OffMode,
    /// ⭐ **`off_time`（秒）**（任务单 `#331`）：`off_mode=time` 关断时的淡出长度。
    off_time: f32,
    /// ⭐ **`off_curve`（stage 19）**：`off_mode=time` 淡出用的**曲线族**（原样，
    off_curve: i32,
    /// ⭐ **`off_shape`（stage 19）**：曲线系数（原样，缺省 `-10.3616`）。
    off_shape: f32,
    /// ⭐ **播放方向**（`direction`；任务单 `#113`）。
    direction: PlayDirection,
    /// ⭐ **同音同时发声数上限**（`note_polyphony` ＋ `note_selfmask`；任务单 `#100`）。
    note_polyphony: NotePolyphony,
    /// ⭐ **group 级跨音高复音上限**（`polyphony`，SFZ v2；T-FIX-2003149）。
    polyphony: Polyphony,
    /// ⭐ **轮替序号**（`seq_position`，缺省 1）。
    seq_position: u32,
    /// ⭐ **轮替长度**（`seq_length`，缺省 1）。
    seq_length: u32,
    /// ⭐ **随机轮替下界**（`lorand`，缺省 0）。
    lorand: f32,
    /// ⭐ **随机轮替上界**（`hirand`，缺省 1）。口径同 [`Self::lorand`]。
    hirand: f32,
    /// ⭐ **随机起始偏移**（`offset_random`，采样点，缺省 0；本片）。
    offset_random: u32,
    /// ⭐ **随机音量**（`amp_random`，dB，缺省 0；本片）。
    amp_random_db: f32,
    /// ⭐ **振幅键位跟踪量**（`amp_keytrack`，**dB/八度**，缺省 0）。
    amp_keytrack: f32,
    /// ⭐ **振幅键位跟踪中心键**（`amp_keycenter`，缺省 60）。口径同
    amp_keycenter: i32,
    /// ⭐ **滤波器类型**（`fil_type`，缺省 `lpf_2p`）。
    fil_type: FilterType,
    /// ⭐ **滤波截止频率**（`cutoff`，**Hz**；`None` ＝ 滤波禁用）。
    cutoff: Option<f32>,
    /// ⭐ **滤波谐振**（`resonance`，**dB**，缺省 0）。口径同
    resonance: f32,
    /// ⭐ **滤波增益**（`fil_gain`，**dB**，ARIA，缺省 0）。
    fil_gain: f32,
    /// ⭐ **滤波键位跟踪量**（`fil_keytrack`，**音分/键**，缺省 0）。
    fil_keytrack: i32,
    /// ⭐ **滤波键位跟踪中心键**（`fil_keycenter`，缺省 60）。
    fil_keycenter: i32,
    /// ⭐ **滤波力度跟踪量**（`fil_veltrack`，**音分**，缺省 0）。
    fil_veltrack: i32,

    fil2_type: yeban_sfz::instrument::FilterType,
    cutoff2: Option<f32>,
    resonance2: f32,
    fil2_keytrack: i32,
    fil2_keycenter: i32,
    fil2_veltrack: i32,
    fil2_gain: f32,
    /// ⭐ **ARIA 三段 EQ**（`eq1_*` / `eq2_*` / `eq3_*`）：静态中心/带宽/增益
    eq: [EqBand; 3],
}

impl PreparedRegion {
    /// ⭐ **7 位轮值 ⇒ 音分**（与 `yeban_sfz::instrument::Region::bend_cents` 同一算法；
    #[must_use]
    pub fn bend_cents(&self, wheel: u8) -> f32 {
        let wheel = i32::from(wheel & 0x7F);
        let cents = if wheel >= 64 {
            self.bend_up_cents * (wheel - 64) / 63
        } else {
            self.bend_down_cents * (64 - wheel) / 64
        };
        cents as f32
    }

    /// ⭐ 「没有样本」哨兵（[`Self::sample_index`] 的取值）：该区域**不产生采样输出**。
    pub const NO_SAMPLE: u16 = u16::MAX;

    /// 该区域是否接受 `(note, velocity)`（⭐ 纯位测试：无分配、无解析）。
    #[must_use]
    pub fn accepts(&self, note: u8, velocity: u8) -> bool {
        let n = note as usize;
        let v = velocity as usize;
        self.key_mask[n / 64] & (1u64 << (n % 64)) != 0
            && self.vel_mask[v / 64] & (1u64 << (v % 64)) != 0
    }

    /// 该区域接受的 `(lovel, hivel)` 速度界限（供按力度层独立推进 round-robin）。
    #[must_use]
    pub const fn velocity_bounds(&self) -> (u8, u8) {
        let mask = self.vel_mask;
        let lo = if mask[0] != 0 {
            mask[0].trailing_zeros() as u8
        } else if mask[1] != 0 {
            64 + mask[1].trailing_zeros() as u8
        } else {
            0
        };
        let hi = if mask[1] != 0 {
            127 - mask[1].leading_zeros() as u8
        } else if mask[0] != 0 {
            63 - mask[0].leading_zeros() as u8
        } else {
            127
        };
        (lo, hi)
    }

    /// 释放族接受的 `(lovel, hivel)` 速度界限。
    #[must_use]
    pub const fn release_velocity_bounds(&self) -> (u8, u8) {
        let mask = self.release_vel_mask;
        let lo = if mask[0] != 0 {
            mask[0].trailing_zeros() as u8
        } else if mask[1] != 0 {
            64 + mask[1].trailing_zeros() as u8
        } else {
            0
        };
        let hi = if mask[1] != 0 {
            127 - mask[1].leading_zeros() as u8
        } else if mask[0] != 0 {
            63 - mask[0].leading_zeros() as u8
        } else {
            127
        };
        (lo, hi)
    }

    /// ⭐ **释放族**是否接受 `(note, velocity)`（本片；纯位测试）。
    #[must_use]
    pub fn release_accepts(&self, note: u8, velocity: u8) -> bool {
        let n = note as usize;
        let v = velocity as usize;
        self.release_key_mask[n / 64] & (1u64 << (n % 64)) != 0
            && self.release_vel_mask[v / 64] & (1u64 << (v % 64)) != 0
    }

    /// ⭐ 本区域是否为释放族（`trigger=release` / `release_key`）。
    #[must_use]
    pub fn is_release_family(&self) -> bool {
        self.trigger.is_release_family()
    }

    /// ⭐ **`rt_decay` 的衰减乘子**（本片）：唯一实现
    #[must_use]
    pub fn rt_decay_gain(&self, held_seconds: f32) -> f32 {
        yeban_sfz::instrument::rt_decay_gain(self.rt_decay, held_seconds)
    }

    /// ⭐ **区域起播延迟的帧数**（`delay` ＋ `delay_ccN`；触发期一次）。
    #[must_use]
    pub fn delay_frames(&self, cc: Option<&dyn Fn(u8) -> u8>, engine_hz: f32) -> u32 {
        let mut seconds = self.delay_seconds;
        if let Some(probe) = cc {
            for modulation in &self.delay_ccs {
                seconds +=
                    modulation.seconds_per_full_scale * f32::from(probe(modulation.cc)) / 127.0;
            }
        }
        seconds_to_frames(seconds.max(0.0), engine_hz)
    }

    /// ⭐ 释放族键掩码的**只读副本**（判据用）。
    #[must_use]
    pub fn release_key_mask(&self) -> [u64; 2] {
        self.release_key_mask
    }

    /// ⭐ **CC 区域门控**（`loccN`/`hiccN`，任务单 `#109`）是否成立。
    #[must_use]
    pub fn cc_trigger_crosses(&self, controller: u8, old: u8, new: u8) -> bool {
        self.cc_triggers.iter().any(|gate| {
            gate.cc == controller
                && !(gate.lo..=gate.hi).contains(&old)
                && (gate.lo..=gate.hi).contains(&new)
        })
    }

    /// 本区域是否由 MIDI 音符触发（`key=-1` ⇒ `false`；T-FIX-2006224）。
    #[must_use]
    pub const fn trigger_by_note(&self) -> bool {
        self.trigger_by_note
    }

    /// `on_loccN` / `on_hiccN` 原始触发门（T-FIX-2006224；判据回读用）。
    #[must_use]
    pub fn cc_trigger_gates(&self) -> &[CcGate] {
        &self.cc_triggers
    }

    /// **零分配、零锁、零 I/O**：≤ [`CC_GATE_CAP`] 条定长数组读 ＋ 每条一次整数区间测试。
    /// 当轨道没有 `MidiCc` 通道自动化时（`cc == None`），按 SFZ 默认 CC 值 `0` 判定，
    /// 与 `yeban_render_sfz_wav` 保持同一语义 [P1-12]。
    #[must_use]
    pub fn cc_gates_ok(&self, cc: Option<&dyn Fn(u8) -> u8>) -> bool {
        if self.cc_gate_count == 0 {
            return true;
        }
        let active = &self.cc_gates[..usize::from(self.cc_gate_count)];
        match cc {
            Some(probe) => active
                .iter()
                .all(|gate| (gate.lo..=gate.hi).contains(&probe(gate.cc))),
            None => active.iter().all(|gate| (gate.lo..=gate.hi).contains(&0)),
        }
    }

    /// ⭐ **keyswitch 门控**（T-FIX-2016973）是否成立：判定唯一实现在
    /// [`KeyswitchGate::ok`]；`last` ＝ 池记录的最后按下 keyswitch 键
    /// （`None` ＝ 开机态），`down` ＝ 某键此刻是否按住。
    /// **零分配、零锁、零 I/O**：至多三次整数比较。
    #[must_use]
    pub fn keyswitch_ok(&self, last: Option<u8>, down: impl Fn(u8) -> bool) -> bool {
        self.keyswitch.ok(last, down)
    }

    /// ⭐ 摊平表里承载的 keyswitch 门控**只读副本**（判据用）。
    #[must_use]
    pub const fn keyswitch_gate(&self) -> KeyswitchGate {
        self.keyswitch
    }

    /// ⭐ 摊平表里承载的 CC 门控**只读副本**（判据用：必须与 `Region::cc_gates` 逐字相同）。
    #[must_use]
    pub fn cc_gates(&self) -> &[CcGate] {
        &self.cc_gates[..usize::from(self.cc_gate_count)]
    }

    /// 键掩码的**只读副本**（判据用：`trigger=release` 的区域必须为 `[0, 0]`）。
    #[must_use]
    pub fn key_mask(&self) -> [u64; 2] {
        self.key_mask
    }

    /// 力度掩码的**只读副本**（判据用）。
    #[must_use]
    pub fn velocity_mask(&self) -> [u64; 2] {
        self.vel_mask
    }

    /// ⭐ 该区域的**源采样区间**（`offset`/`end` 归约；`None` ＝ 不产生采样输出）。
    #[must_use]
    pub fn span(&self) -> Option<SampleSpan> {
        self.span
    }

    /// ⭐ 该区域**用哪一份摊平样本**（[`PreparedSfz::samples`] 的下标）。
    #[must_use]
    pub const fn sample_index(&self) -> u16 {
        self.sample_index
    }

    /// ⭐ 该区域**有没有**样本可播（`false` ＝ [`Self::NO_SAMPLE`]）。
    #[must_use]
    pub const fn has_sample(&self) -> bool {
        self.sample_index != Self::NO_SAMPLE
    }

    /// ⭐ 轮替序号（`seq_position`，缺省 1；`1..=seq_length`）。
    #[must_use]
    pub const fn seq_position(&self) -> u32 {
        self.seq_position
    }

    /// ⭐ 轮替长度（`seq_length`，缺省 1；`<= 1` ＝ 不参与轮替）。
    #[must_use]
    pub const fn seq_length(&self) -> u32 {
        self.seq_length
    }

    /// ⭐ 本次触发（第 `occurrence` 次，**0-based**）该不该由本区域发声。
    #[must_use]
    pub const fn selects_occurrence(&self, occurrence: u32) -> bool {
        if self.seq_length <= 1 {
            return true;
        }
        self.seq_position == occurrence % self.seq_length + 1
    }

    /// ⭐ **随机轮替下界**（`lorand`，缺省 0）。
    #[must_use]
    pub const fn lorand(&self) -> f32 {
        self.lorand
    }

    /// ⭐ **随机轮替上界**（`hirand`，缺省 1）。
    #[must_use]
    pub const fn hirand(&self) -> f32 {
        self.hirand
    }

    /// ⭐ **振幅键位跟踪量**（`amp_keytrack`，**dB/八度**，缺省 0；原样）。
    #[must_use]
    pub const fn amp_keytrack(&self) -> f32 {
        self.amp_keytrack
    }

    /// ⭐ **随机起始偏移**（`offset_random`，采样点，缺省 0；原样）。
    #[must_use]
    pub const fn offset_random(&self) -> u32 {
        self.offset_random
    }

    /// ⭐ **随机音量**（`amp_random`，dB，缺省 0；原样）。
    #[must_use]
    pub const fn amp_random_db(&self) -> f32 {
        self.amp_random_db
    }

    /// ⭐ **振幅键位跟踪中心键**（`amp_keycenter`，缺省 60；原样）。
    #[must_use]
    pub const fn amp_keycenter(&self) -> i32 {
        self.amp_keycenter
    }

    /// ⭐ 本区域在 `note` 上的**键位跟踪线性增益因子**：与离线
    #[must_use]
    pub fn keytrack_gain(&self, note: u8) -> f32 {
        yeban_sfz::playback::keytrack_gain_factor(self.amp_keytrack, self.amp_keycenter, note)
    }

    /// ⭐ **滤波器类型**（`fil_type`，原样）。
    #[must_use]
    pub const fn fil_type(&self) -> FilterType {
        self.fil_type
    }

    /// ⭐ **滤波截止频率**（`cutoff`，Hz，原样；`None` ＝ 未给出）。
    #[must_use]
    pub const fn cutoff(&self) -> Option<f32> {
        self.cutoff
    }

    /// ⭐ **滤波谐振**（`resonance`，dB，原样）。
    #[must_use]
    pub const fn resonance(&self) -> f32 {
        self.resonance
    }

    /// ⭐ **滤波增益**（`fil_gain`，dB，原样；缺省 0）。
    #[must_use]
    pub const fn fil_gain(&self) -> f32 {
        self.fil_gain
    }

    /// ⭐ **滤波键位跟踪量**（`fil_keytrack`，音分/键，原样）。
    #[must_use]
    pub const fn fil_keytrack(&self) -> i32 {
        self.fil_keytrack
    }

    /// ⭐ **滤波键位跟踪中心键**（`fil_keycenter`，原样）。
    #[must_use]
    pub const fn fil_keycenter(&self) -> i32 {
        self.fil_keycenter
    }

    /// ⭐ **滤波力度跟踪量**（`fil_veltrack`，音分，原样）。
    #[must_use]
    pub const fn fil_veltrack(&self) -> i32 {
        self.fil_veltrack
    }

    /// ⭐ 本区域在 `(note, velocity)` 上的一只**已配置**声部滤波器
    #[must_use]
    pub fn voice_filter(&self, sample_rate: f32, note: u8, velocity: u8) -> VoiceFilter {
        let hz = some_or_return!(self.base_cutoff_hz(note, velocity), VoiceFilter::BYPASSED);
        configured_voice_filter(
            self.fil_type,
            hz,
            self.resonance,
            self.fil_gain,
            sample_rate,
        )
    }

    /// T-FIX-279：**第二级**滤波器（SFZ v2 `fil2_*` 族）。`cutoff2` 缺失/0 ⇒
    #[must_use]
    pub fn voice_filter2(&self, sample_rate: f32, note: u8, velocity: u8) -> VoiceFilter {
        let hz = some_or_return!(
            yeban_sfz::playback::filter_cutoff2_hz(
                self.cutoff2,
                self.fil2_keytrack,
                self.fil2_keycenter,
                self.fil2_veltrack,
                note,
                velocity,
            ),
            VoiceFilter::BYPASSED
        );
        configured_voice_filter(
            self.fil2_type,
            hz,
            self.resonance2,
            self.fil2_gain,
            sample_rate,
        )
    }

    /// ⭐ **ARIA 三段 EQ 的 DSP 生效读数**（`eq1_*` / `eq2_*` / `eq3_*`）。
    pub(crate) fn eq_dsp_bands(
        &self,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> [ThreeBandEqBand; 3] {
        eq_dsp_bands_from(&self.eq, velocity, cc)
    }

    /// ⭐ 本区域在 (note, velocity) 上的**静态有效截止**（Hz；
    #[must_use]
    pub fn base_cutoff_hz(&self, note: u8, velocity: u8) -> Option<f32> {
        yeban_sfz::playback::filter_cutoff_hz(
            self.cutoff,
            self.fil_keytrack,
            self.fil_keycenter,
            self.fil_veltrack,
            note,
            velocity,
        )
    }

    /// ⭐⭐ **`cutoff` 调制的逐块增量**（本片 stage 5）：`Σ delta × curve(cc)`，单位 Hz。
    #[must_use]
    pub fn cutoff_cc_delta_hz(&self, note: u8, velocity: u8, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.cutoff_cc_delta_hz_with_vars(note, velocity, cc, &[])
    }

    /// ⭐ [`Self::cutoff_cc_delta_hz`] ＋ **ARIA 变量截止调制**（T-FIX-2012515）。
    pub fn cutoff_cc_delta_hz_with_vars(
        &self,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
        vars: &[BakedVariableMod],
    ) -> f32 {
        let base = some_or_return!(self.base_cutoff_hz(note, velocity), 0.0);
        let probe = match cc {
            Some(probe) => probe,
            None => return 0.0,
        };
        let cc_cutoff =
            yeban_sfz::modulation::cutoff_hz_with_baked(base, self.cc_modulations(), Some(probe));
        let var_ratio = if vars.is_empty() {
            1.0
        } else {
            variable_cents_ratio(variable_offset_with(VarTarget::Cutoff, vars, probe))
        };
        (base * var_ratio + (cc_cutoff - base)) - base
    }

    /// T-FIX-2003217：第二级静态有效截止（与 [`Self::voice_filter2`] 同一份折算）。
    #[must_use]
    pub fn base_cutoff2_hz(&self, note: u8, velocity: u8) -> Option<f32> {
        yeban_sfz::playback::filter_cutoff2_hz(
            self.cutoff2,
            self.fil2_keytrack,
            self.fil2_keycenter,
            self.fil2_veltrack,
            note,
            velocity,
        )
    }

    /// T-FIX-2003217：`cutoff2` 的逐块 CC 增量（Hz）。无静态第二级 ⇒ `0.0`。
    #[must_use]
    pub fn cutoff2_cc_delta_hz(
        &self,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> f32 {
        let base = some_or_return!(self.base_cutoff2_hz(note, velocity), 0.0);
        let probe = some_or_return!(cc, 0.0);
        yeban_sfz::modulation::cutoff2_hz_with_baked(base, self.cc_modulations(), Some(probe))
            - base
    }

    /// T-FIX-2003217：`resonance2` 的逐块 CC 增量（dB）。无静态第二级 ⇒ `0.0`。
    #[must_use]
    pub fn resonance2_cc_delta_db(
        &self,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> f32 {
        if self.base_cutoff2_hz(note, velocity).is_none() {
            return 0.0;
        }
        let probe = some_or_return!(cc, 0.0);
        let base = self.resonance2;
        yeban_sfz::modulation::cc_value_with_baked(
            base,
            ModTarget::Resonance2,
            self.cc_modulations(),
            probe,
        )
        .0 - base
    }

    /// ⭐⭐ **`resonance` 调制的逐块增量**（T-FIX-280）：`Σ delta × curve(cc)`，单位 dB。
    #[must_use]
    pub fn resonance_cc_delta_db(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        let probe = some_or_return!(cc, 0.0);
        let base = self.resonance;
        yeban_sfz::modulation::cc_value_with_baked(
            base,
            ModTarget::Resonance,
            self.cc_modulations(),
            probe,
        )
        .0 - base
    }

    /// ⭐ 本区域的**滤波包络**定义（`fileg_*`；SFZ 包络族片）。
    #[must_use]
    pub fn fileg_def(&self, plan: &PreparedSfz) -> Option<EgDef> {
        plan.eg_defs.get(usize::from(self.fileg_eg)).copied()
    }

    /// ⭐ 本区域的**音高包络**定义（`pitcheg_*`；与 [`Self::fileg_def`] 同形）。
    #[must_use]
    pub fn pitcheg_def(&self, plan: &PreparedSfz) -> Option<EgDef> {
        plan.eg_defs.get(usize::from(self.pitcheg_eg)).copied()
    }

    /// ⭐ 本区域的 **LFO 定义段**（v1 三族 ＋ `lfoN_*`；SFZ LFO 片）。
    #[must_use]
    pub fn lfo_defs<'p>(&self, plan: &'p PreparedSfz) -> &'p [LfoDef] {
        let first = usize::from(self.lfo_first);
        plan.lfo_defs
            .get(first..first + usize::from(self.lfo_count))
            .unwrap_or(&[])
    }

    /// ⭐ 本区域在给定音高/力度下的 **LFO 运行束**（SFZ LFO 片）：
    #[must_use]
    pub fn lfo_span<'p>(
        &self,
        plan: &'p PreparedSfz,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
        state: LfoVoiceState,
    ) -> LfoSpan<'p> {
        lfo_span_from_defs(
            self.lfo_defs(plan),
            cc,
            plan.engine_hz(),
            self.base_cutoff_hz(note, velocity),
            self.resonance,
            state,
        )
    }

    /// ⭐ 本区域在给定力度下的**滤波包络运行束**（[`eg_run_from`] 的唯一归约；
    #[must_use]
    pub fn fileg_run(
        &self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        engine_hz: f32,
    ) -> Option<EgRun> {
        self.base_cutoff_hz(note, velocity)?;
        self.fileg_def(plan)
            .and_then(|def| eg_run_from(&def, velocity, engine_hz))
    }

    /// ⭐ 本区域在给定力度下的**滤波包络运行束（含 CC）**（T-FIX-281C）：
    #[must_use]
    pub fn fileg_run_with_cc(
        &self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        engine_hz: f32,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> Option<EgRun> {
        self.base_cutoff_hz(note, velocity)?;
        self.fileg_def(plan).and_then(|def| {
            eg_run_from_with_cc(&def, velocity, engine_hz, self.cc_modulations(), probe)
        })
    }

    /// ⭐ 本区域在给定力度下的**音高包络运行束**（透明判定同 [`eg_run_from`]，
    #[must_use]
    pub fn pitcheg_run(&self, plan: &PreparedSfz, velocity: u8, engine_hz: f32) -> Option<EgRun> {
        self.pitcheg_def(plan)
            .and_then(|def| eg_run_from(&def, velocity, engine_hz))
    }

    /// ⭐ 本区域在给定力度下的**音高包络运行束（含 CC）**（T-FIX-281C）：
    #[must_use]
    pub fn pitcheg_run_with_cc(
        &self,
        plan: &PreparedSfz,
        velocity: u8,
        engine_hz: f32,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> Option<EgRun> {
        self.pitcheg_def(plan).and_then(|def| {
            eg_run_from_with_cc(&def, velocity, engine_hz, self.cc_modulations(), probe)
        })
    }

    /// ⭐ 本区域有没有**生效的**随机轮替门（与 `yeban-sfz` 的
    #[must_use]
    pub fn has_rand_gate(&self) -> bool {
        self.lorand > yeban_sfz::instrument::LORAND_DEFAULT
            || self.hirand < yeban_sfz::instrument::HIRAND_DEFAULT
    }

    /// ⭐ 本次触发的随机数 `rand` 该不该由本区域发声。
    #[must_use]
    pub const fn selects_rand(&self, rand: f32) -> bool {
        rand >= self.lorand && rand < self.hirand
    }

    /// ⭐ **`span` 的归约结果**：`(源起点, 源终点)`（半开）；`None` ＝ 不产生采样输出。
    #[must_use]
    pub fn span_bounds(&self, pcm_len: usize) -> Option<(f32, u64)> {
        reduce_span(self.span, pcm_len)
    }

    /// ⭐ **带上本次触发随机数的 `span` 归约**（`offset_random`；本片）。
    #[must_use]
    pub fn span_bounds_with_rand(&self, pcm_len: usize, rand: f32) -> Option<(f32, u64)> {
        let shift = yeban_sfz::instrument::offset_random_shift(self.offset_random, rand);
        let span = self.span.map(|span| SampleSpan {
            start: span.start.saturating_add(shift),
            end: span.end,
        });
        reduce_span(span, pcm_len)
    }

    /// ⭐ **随机音量乘子**（`amp_random`；本片）：唯一实现
    #[must_use]
    pub fn amp_random_gain(&self, rand: f32) -> f32 {
        yeban_sfz::instrument::amp_random_gain(self.amp_random_db, rand)
    }

    /// ⭐ **源采样起点**（`offset`，已归约）；`None` ＝ 不产生采样输出。
    #[must_use]
    pub fn source_start(&self, pcm_len: usize) -> Option<f32> {
        self.span_bounds(pcm_len).map(|(start, _)| start)
    }

    /// ⭐ **源采样终点（半开）**：`min(span 终点, 样本播完)`；`None` ＝ 不产生采样输出。
    #[must_use]
    pub fn source_end(&self, pcm_len: usize) -> Option<u64> {
        self.span_bounds(pcm_len).map(|(_, end)| end)
    }

    /// ⭐ 该区域的**循环起点**（`loop_start`，原样）。
    #[must_use]
    pub const fn loop_start(&self) -> u32 {
        self.loop_start
    }

    /// ⭐ 该区域的**循环终点**（`loop_end`，原样）。
    #[must_use]
    pub const fn loop_end(&self) -> u32 {
        self.loop_end
    }

    /// ⭐ **portamento 的 pitch 包络**；`None` ＝ 音高不随时间变化。
    #[must_use]
    pub fn pitch_eg(&self, plan: &PreparedSfz) -> Option<PitchEg> {
        plan.pitch_egs.get(usize::from(self.pitch_eg)).cloned()
    }

    /// ⭐ 该区域的**生效循环模式**（原样，除 `trigger=release` 家族被覆写成 `one_shot`）。
    #[must_use]
    pub const fn loop_mode(&self) -> LoopMode {
        self.loop_mode
    }

    /// ⭐ 该区域的**循环重复次数**（T-FIX-282：`loop_count` 原样；`0` ＝ 无限）。
    #[must_use]
    pub const fn loop_count(&self) -> u32 {
        self.loop_count
    }

    /// ⭐ 该区域的**整段重复次数**（T-FIX-645：`count` 的生效值；
    #[must_use]
    pub const fn count(&self) -> Option<u32> {
        self.count
    }

    /// ⭐ 该区域的**循环接缝交叉淡化长度**（T-FIX-282：`loop_crossfade` 换算成的帧数；`0` ＝ 硬切）。
    #[must_use]
    pub const fn loop_crossfade_frames(&self) -> u32 {
        self.loop_crossfade_frames
    }

    /// ⭐ **有效循环窗口**（本单的接线点）：半开 `[start, end)`；`None` ＝ 按不循环渲染。
    #[must_use]
    pub fn loop_window(
        &self,
        pcm_len: usize,
        sample_loop: Option<SampleLoop>,
    ) -> Option<LoopWindow> {
        let (_, source_end) = self.span_bounds(pcm_len)?;
        reduce_loop_window(
            self.loop_mode,
            self.loop_start,
            self.loop_end,
            sample_loop,
            source_end,
            pcm_len,
        )
    }

    /// ⭐ 该区域是否**忽略 note-off**（`loop_mode=one_shot`，鼓组常用）。
    #[must_use]
    pub const fn ignores_note_off(&self) -> bool {
        matches!(self.loop_mode, LoopMode::OneShot)
    }

    /// ⭐ 本区域**属于哪个独占组**（`group`，原样；缺省 `0`）。
    #[must_use]
    pub const fn group(&self) -> u32 {
        self.group
    }

    /// ⭐ 本区域**触发时去关掉哪个组**（`off_by`，原样；`0` ＝ **不关任何区域**）。
    #[must_use]
    pub const fn off_by(&self) -> u32 {
        self.off_by
    }

    /// ⭐ 本区域的**关断模式**（`off_mode`，原样；缺省 [`OffMode::Fast`]）。
    #[must_use]
    pub const fn off_mode(&self) -> OffMode {
        self.off_mode
    }

    /// ⭐ 本区域的 **`off_time`（秒）**（任务单 `#331`）：`off_mode=time` 关断时的淡出长度。
    #[must_use]
    pub const fn off_time_seconds(&self) -> f32 {
        self.off_time
    }

    /// ⭐ 本区域的淡出**曲线族**（`off_curve`，缺省 `10`；见 [`Self::off_curve`] 的域）。
    #[must_use]
    pub const fn off_curve(&self) -> i32 {
        self.off_curve
    }

    /// ⭐ 本区域的曲线**系数**（`off_shape`，缺省 `-10.3616`）。
    #[must_use]
    pub const fn off_shape(&self) -> f32 {
        self.off_shape
    }

    /// ⭐ 本区域的**同音同时发声数上限**（`note_polyphony` ＋ `note_selfmask`，原样）。
    #[must_use]
    pub const fn note_polyphony(&self) -> NotePolyphony {
        self.note_polyphony
    }

    /// ⭐ 本区域的 **group 级跨音高复音上限**（`polyphony`，原样；T-FIX-2003149）。
    #[must_use]
    pub const fn polyphony(&self) -> Polyphony {
        self.polyphony
    }

    /// ⭐ 本区域的**播放方向**（`direction`，原样；缺省 [`PlayDirection::Forward`]）。
    #[must_use]
    pub const fn direction(&self) -> PlayDirection {
        self.direction
    }

    /// 给定时点的**合并线性增益**（与离线 `PlaybackSpec::total_gain` 逐位相同）。
    #[must_use]
    pub fn gain_at(&self, note: u8, velocity: u8) -> f32 {
        self.gain_at_with_cc(note, velocity, None)
    }

    /// ⭐ **合并线性增益 ＋ CC 探针**（任务单 `#108`）：与离线
    #[must_use]
    pub fn gain_at_with_cc(&self, note: u8, velocity: u8, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.gain_at_with_cc_and_vars(note, velocity, cc, &[])
    }

    /// ⭐ [`Self::gain_at_with_cc`] ＋ **ARIA 变量音量调制**（T-FIX-2012515）。
    pub fn gain_at_with_cc_and_vars(
        &self,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
        vars: &[BakedVariableMod],
    ) -> f32 {
        let n = note as usize;
        let v = velocity as usize;
        let base = self.volume_gain * self.velocity_gain[v];
        let mut crossfade =
            (self.key_crossfade[n] * self.velocity_fade_in[v]) * self.velocity_fade_out[v];
        if let Some(probe) = cc {
            for baked in &self.cc_crossfades[..usize::from(self.cc_crossfade_count)] {
                if let XfAxis::Cc(controller) = baked.axis {
                    crossfade *= baked.gain_at(probe(controller));
                }
            }
        }
        let gain = (((base * crossfade) * self.keytrack_gain(note))
            * self.amplitude_gain_with_cc(cc))
            * self.volume_ratio_with_cc(cc);
        match cc {
            Some(probe) if !vars.is_empty() => {
                let db = variable_offset_with(VarTarget::Volume, vars, probe);
                gain * variable_db_ratio(db)
            }
            _ => gain,
        }
    }

    /// ⭐ 本区域承载的 CC 轴交叉淡化段数（判据用：`0` ＝ 这条区域没有该轴）。
    #[must_use]
    pub const fn cc_crossfade_count(&self) -> usize {
        self.cc_crossfade_count as usize
    }

    /// ⭐ 本区域承载的 CC 轴交叉淡化段的**只读副本**（判据用：逐段回读几何，
    #[must_use]
    pub fn cc_crossfades(&self) -> &[Crossfade] {
        &self.cc_crossfades[..usize::from(self.cc_crossfade_count)]
    }

    /// ⭐ `ampeg_attack`（**秒**，原样）。
    #[must_use]
    pub const fn ampeg_attack_seconds(&self) -> f32 {
        self.ampeg_attack
    }

    /// ⭐ `ampeg_hold`（**秒**，原样）。
    #[must_use]
    pub const fn ampeg_hold_seconds(&self) -> f32 {
        self.ampeg_hold
    }

    /// ⭐ `ampeg_decay`（**秒**，原样）。
    #[must_use]
    pub const fn ampeg_decay_seconds(&self) -> f32 {
        self.ampeg_decay
    }

    /// ⭐ `ampeg_sustain`（**百分比** 0..=100，原样 --- ⛔ 不是 0..1 的增益）。
    #[must_use]
    pub const fn ampeg_sustain_percent(&self) -> f32 {
        self.ampeg_sustain
    }

    /// ⭐ `ampeg_release`（**秒**，原样）。
    #[must_use]
    pub const fn ampeg_release_seconds(&self) -> f32 {
        self.ampeg_release
    }

    /// ⭐ **该区域是否"没有包络效应"**（透明包络）：五个值都恰好在各自的**透明缺省**上
    #[must_use]
    pub fn ampeg_is_transparent(&self) -> bool {
        self.ampeg_attack == 0.0
            && self.ampeg_hold == 0.0
            && self.ampeg_decay == 0.0
            && self.ampeg_sustain == 100.0
            && self.ampeg_release == 0.0
    }

    /// ⭐ **逐块归约**：把秒 / 百分比换算成**引擎帧**口径的分段线性参数（见 [`AmpegRun`]）。
    #[must_use]
    pub fn ampeg_run(&self, engine_hz: f32) -> Option<AmpegRun> {
        self.ampeg_run_with_cc(engine_hz, None)
    }

    /// ⭐ **该区域某 `ampeg_*` 参数的基准值**（不含 CC 调制）。
    #[must_use]
    pub const fn ampeg_base(&self, param: AmpegParam) -> f32 {
        match param {
            AmpegParam::Attack => self.ampeg_attack,
            AmpegParam::Hold => self.ampeg_hold,
            AmpegParam::Decay => self.ampeg_decay,
            AmpegParam::Sustain => self.ampeg_sustain,
            AmpegParam::Release => self.ampeg_release,
            AmpegParam::Delay => self.ampeg_delay,
            AmpegParam::Start => self.ampeg_start,
        }
    }

    /// ⭐ **该区域承载的 CC 调制项**（任务单 `#104`；⭐ `#115` 起带 [`ModTarget`]；
    #[must_use]
    pub fn cc_modulations(&self) -> &[BakedCcMod] {
        &self.cc_mods[..usize::from(self.cc_mod_count)]
    }

    /// ⚠ **沿革别名**（台账第 278 条）：`#104` 的登记名 `ampeg_modulations`；
    #[must_use]
    pub fn ampeg_modulations(&self) -> &[BakedCcMod] {
        self.cc_modulations()
    }

    /// ⭐ **`amplitude` 的基准值**（线性百分比；任务单 `#115`）。
    #[must_use]
    pub const fn amplitude(&self) -> f32 {
        self.amplitude
    }

    /// ⭐ **振幅的线性因子**（任务单 `#115`）：
    #[must_use]
    pub fn amplitude_gain_with_cc(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        let (value, _unresolved) = cc_value_with_baked_and_vel2(
            self.amplitude,
            ModTarget::Amplitude,
            self.cc_modulations(),
            None,
            0,
            cc,
        );
        value / AMPLITUDE_PERCENT_SCALE
    }

    /// ⭐ 表里**曲线无法解析**的调制项数（内建 `4..=6` 规范未给公式、`<curve>` 未定义、
    #[must_use]
    pub fn ampeg_unresolved_mods(&self) -> usize {
        self.ampeg_modulations()
            .iter()
            .filter(|item| !item.curve.is_resolved())
            .count()
    }

    /// ⭐⭐ **`tune` 调制的速率乘子**（任务单 `#116`）：
    #[must_use]
    pub fn tune_ratio_with_cc(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.tune_ratio_with_cc_and_vars(cc, &[])
    }

    /// ⭐ [`Self::tune_ratio_with_cc`] ＋ **ARIA 变量音高调制**（T-FIX-2012515）。
    pub fn tune_ratio_with_cc_and_vars(
        &self,
        cc: Option<&dyn Fn(u8) -> u8>,
        vars: &[BakedVariableMod],
    ) -> f32 {
        let base = tune_ratio_with_baked(self.cc_modulations(), cc);
        match cc {
            Some(probe) if !vars.is_empty() => {
                base * variable_cents_ratio(variable_offset_with(VarTarget::Pitch, vars, probe))
            }
            _ => base,
        }
    }

    /// ⭐⭐ **`pan` 调制的有效声相**（本片 stage 3）：`base ＋ Σ delta × curve(cc)`，钳 `±100`。
    #[must_use]
    pub fn pan_with_cc(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        pan_value_with_baked(self.pan, self.cc_modulations(), cc)
    }

    /// 本区域是否带**逐块可变**的 `pan`（`pan_onccN` 一族烘焙后仍在表里）。
    #[must_use]
    pub fn has_pan_modulation(&self) -> bool {
        self.cc_modulations()
            .iter()
            .any(|item| item.target == ModTarget::Pan)
    }

    /// ⭐⭐ **`position` 调制的有效声像位置**（声像族建模补全片）：
    #[must_use]
    pub fn position_with_cc(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        position_value_with_baked(self.position, self.cc_modulations(), cc)
    }

    /// 本区域是否带**逐块可变**的 `position`（`position_onccN` 一族）。
    #[must_use]
    pub fn has_position_modulation(&self) -> bool {
        self.cc_modulations()
            .iter()
            .any(|item| item.target == ModTarget::Position)
    }

    /// ⭐⭐ **`width` 调制的有效声场宽度**（声像族建模补全片）：
    #[must_use]
    pub fn width_with_cc(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        width_value_with_baked(self.width, self.cc_modulations(), cc)
    }

    /// 本区域是否带**逐块可变**的 `width`（`width_onccN` 一族）。
    #[must_use]
    pub fn has_width_modulation(&self) -> bool {
        self.cc_modulations()
            .iter()
            .any(|item| item.target == ModTarget::Width)
    }

    /// ⭐⭐ **`volume` 调制的线性增益乘子**（任务单 `#119`）：
    #[must_use]
    pub fn volume_ratio_with_cc(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        volume_ratio_with_baked(self.cc_modulations(), cc)
    }

    /// ⭐ **该区域某参数上的力度调制量**（`ampeg_vel2…`；任务单 `#106`）。
    #[must_use]
    pub const fn ampeg_vel2(&self, param: AmpegParam) -> Option<f32> {
        self.ampeg_vel2[param.index()]
    }

    /// ⭐ **求某参数在给定 CC 探针下的取值**：`base + Σ delta × curve(cc)`。
    #[must_use]
    pub fn ampeg_value_with_cc(
        &self,
        param: AmpegParam,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> (f32, usize) {
        let base = self.ampeg_base(param);
        let probe = some_or_return!(probe, (base, 0));
        cc_value_with_baked(base, ModTarget::Ampeg(param), self.cc_modulations(), probe)
    }

    /// ⭐ **逐块归约 ＋ CC 调制**（任务单 `#104`）：先按 CC 探针求五个参数，再走
    #[must_use]
    pub fn ampeg_run_with_cc(
        &self,
        engine_hz: f32,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> Option<AmpegRun> {
        if probe.is_none() {
            return ampeg_run_from(
                self.ampeg_attack,
                self.ampeg_hold,
                self.ampeg_decay,
                self.ampeg_sustain,
                self.ampeg_release,
                self.ampeg_delay,
                self.ampeg_start,
                engine_hz,
            );
        }
        let probe = probe?;
        let mut values = [0.0f32; AmpegParam::COUNT];
        for param in AmpegParam::ALL {
            values[param.index()] = self.ampeg_value_with_cc(param, Some(probe)).0;
        }
        ampeg_run_from(
            values[AmpegParam::Attack.index()],
            values[AmpegParam::Hold.index()],
            values[AmpegParam::Decay.index()],
            values[AmpegParam::Sustain.index()],
            values[AmpegParam::Release.index()],
            values[AmpegParam::Delay.index()],
            values[AmpegParam::Start.index()],
            engine_hz,
        )
    }

    /// ⭐ **该区域某 `ampeg_*` 参数在 CC 探针 ＋ 音符力度下的取值**（任务单 `#106`）：
    #[must_use]
    pub fn ampeg_value_with_cc_and_velocity(
        &self,
        param: AmpegParam,
        velocity: u8,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> (f32, usize) {
        cc_value_with_baked_and_vel2(
            self.ampeg_base(param),
            ModTarget::Ampeg(param),
            self.cc_modulations(),
            self.ampeg_vel2(param),
            velocity,
            probe,
        )
    }

    /// ⭐ **逐块归约 ＋ 力度调制 ＋ CC 调制**（任务单 `#106`）：先按**音符力度**与 CC
    #[must_use]
    pub fn ampeg_run_with_cc_and_velocity(
        &self,
        engine_hz: f32,
        velocity: u8,
        probe: Option<&dyn Fn(u8) -> u8>,
    ) -> Option<AmpegRun> {
        if probe.is_none() && self.ampeg_vel2.iter().all(Option::is_none) {
            return ampeg_run_from(
                self.ampeg_attack,
                self.ampeg_hold,
                self.ampeg_decay,
                self.ampeg_sustain,
                self.ampeg_release,
                self.ampeg_delay,
                self.ampeg_start,
                engine_hz,
            );
        }
        let mut values = [0.0f32; AmpegParam::COUNT];
        for param in AmpegParam::ALL {
            values[param.index()] = self
                .ampeg_value_with_cc_and_velocity(param, velocity, probe)
                .0;
        }
        ampeg_run_from(
            values[AmpegParam::Attack.index()],
            values[AmpegParam::Hold.index()],
            values[AmpegParam::Decay.index()],
            values[AmpegParam::Sustain.index()],
            values[AmpegParam::Release.index()],
            values[AmpegParam::Delay.index()],
            values[AmpegParam::Start.index()],
            engine_hz,
        )
    }
}

/// ✂️ **摊平后的乐器**：区域表 ＋ **样本表**，**构造期**建好，回调侧只读。
pub const BUS_COUNT: usize = 4;

/// 一条总线的三个旋钮读数（`size` / `damp` / `predelay`；`None` ＝ 该槽没配）。
pub type BusTone = (Option<f32>, Option<f32>, Option<f32>);

/// 一条总线的**静态计划**（器件标识与路由，⛔ 不含状态）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusEffect {
    /// 声明里的 `dsp_order`（缺省 `0`，越小越先跑）。
    order: u8,
    /// 器件种类（本片恒 `Reverb`）。
    kind: BusKind,
    /// `room/size`（`param1` 优先，否则 `<control> set_cc{offset}`，`0..127` 归一到 `0..1`）；
    size: Option<f32>,
    /// `damp`（`param2` 优先，否则 `set_cc{offset+1}`）；`None` ＝ 缺省。
    damp: Option<f32>,
    /// `predelay`（`param4` 优先，否则 `set_cc{offset+3}`，归一后乘 `0.1 s`）；`None` ＝ 缺省。
    predelay: Option<f32>,
    /// 旋钮基址（`param_offset`，已钳到 `u16`）。运行期 CC 热改要读它。
    offset: u16,
}

impl BusEffect {
    /// `dsp_order`（越小越先跑）。同一条总线有多条声明时，**最小者胜**。
    #[must_use]
    pub const fn order(&self) -> u8 {
        self.order
    }

    /// 器件种类（本片恒 [`BusKind::Reverb`]）。
    #[must_use]
    pub const fn kind(&self) -> BusKind {
        self.kind
    }

    /// 三个可调参数的读数（`(size, damp, predelay)`，`None` ＝ 既没给 `paramN`
    #[must_use]
    pub const fn tone(&self) -> BusTone {
        (self.size, self.damp, self.predelay)
    }

    /// 旋钮基址（`param_offset`；运行期 CC 热改按 `offset+0/1/3` 读）。
    #[must_use]
    pub const fn offset(&self) -> u16 {
        self.offset
    }
}

/// 总线器件种类（支持 `reverb`、`chorus`、`delay`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusKind {
    /// `yeban-dsp` 的 Freeverb 类混响。
    Reverb,
    /// `yeban-dsp` 的立体声合唱调制。
    Chorus,
    /// `yeban-dsp` 的立体声延迟线。
    Delay,
}

/// 摊平期预构建的按 MIDI 键位与 CC 触发分组的区域下标索引（升序）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct RegionKeyIndex {
    note_on_ranges: [(u32, u32); 128],
    note_on_indices: Vec<u16>,
    release_ranges: [(u32, u32); 128],
    release_indices: Vec<u16>,
    cc_indices: Vec<u16>,
    /// `off_by` 组 → 该组全部区域的键掩码并集（按 `group` 升序、二分查找）。
    choke_groups: Box<[(u32, [u64; 2])]>,
}

impl RegionKeyIndex {
    fn build(regions: &[PreparedRegion]) -> Self {
        let mut note_on_counts = [0u32; 128];
        let mut release_counts = [0u32; 128];
        let mut cc_indices = Vec::new();
        let mut groups: std::collections::BTreeMap<u32, [u64; 2]> =
            std::collections::BTreeMap::new();
        for (idx, region) in regions.iter().enumerate() {
            let Ok(idx_u16) = u16::try_from(idx) else {
                break;
            };
            let km = region.key_mask();
            for (half, mut word) in km.into_iter().enumerate() {
                let base = half * 64;
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    note_on_counts[base + bit] += 1;
                    word &= word - 1;
                }
            }
            let rkm = region.release_key_mask();
            if rkm != [0u64; 2] {
                for (half, mut word) in rkm.into_iter().enumerate() {
                    let base = half * 64;
                    while word != 0 {
                        let bit = word.trailing_zeros() as usize;
                        release_counts[base + bit] += 1;
                        word &= word - 1;
                    }
                }
            }
            if !region.cc_trigger_gates().is_empty() {
                cc_indices.push(idx_u16);
            }
            // SFZ spec: a region with `group = G` chokes active voices whose `off_by = G`.
            if region.off_by() != 0 {
                let entry = groups.entry(region.off_by()).or_insert([0; 2]);
                entry[0] |= km[0];
                entry[1] |= km[1];
            }
        }
        let mut note_on_ranges = [(0u32, 0u32); 128];
        let mut note_on_cursor = [0usize; 128];
        let mut total_note_on = 0u32;
        for key in 0..128 {
            let count = note_on_counts[key];
            note_on_ranges[key] = (total_note_on, total_note_on + count);
            note_on_cursor[key] = total_note_on as usize;
            total_note_on += count;
        }
        let mut release_ranges = [(0u32, 0u32); 128];
        let mut release_cursor = [0usize; 128];
        let mut total_release = 0u32;
        for key in 0..128 {
            let count = release_counts[key];
            release_ranges[key] = (total_release, total_release + count);
            release_cursor[key] = total_release as usize;
            total_release += count;
        }
        let mut note_on_indices = vec![0u16; total_note_on as usize];
        let mut release_indices = vec![0u16; total_release as usize];
        for (idx, region) in regions.iter().enumerate() {
            let Ok(idx_u16) = u16::try_from(idx) else {
                break;
            };
            let km = region.key_mask();
            for (half, mut word) in km.into_iter().enumerate() {
                let base = half * 64;
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    let key = base + bit;
                    let pos = note_on_cursor[key];
                    note_on_indices[pos] = idx_u16;
                    note_on_cursor[key] = pos + 1;
                    word &= word - 1;
                }
            }
            let rkm = region.release_key_mask();
            if rkm != [0u64; 2] {
                for (half, mut word) in rkm.into_iter().enumerate() {
                    let base = half * 64;
                    while word != 0 {
                        let bit = word.trailing_zeros() as usize;
                        let key = base + bit;
                        let pos = release_cursor[key];
                        release_indices[pos] = idx_u16;
                        release_cursor[key] = pos + 1;
                        word &= word - 1;
                    }
                }
            }
        }
        Self {
            note_on_ranges,
            note_on_indices,
            release_ranges,
            release_indices,
            cc_indices,
            choke_groups: groups.into_iter().collect(),
        }
    }

    #[inline]
    fn note_on_for(&self, note: u8) -> &[u16] {
        let (start, end) = self.note_on_ranges[usize::from(note & 0x7F)];
        &self.note_on_indices[start as usize..end as usize]
    }

    #[inline]
    fn release_for(&self, note: u8) -> &[u16] {
        let (start, end) = self.release_ranges[usize::from(note & 0x7F)];
        &self.release_indices[start as usize..end as usize]
    }

    #[inline]
    fn cc_triggers(&self) -> &[u16] {
        &self.cc_indices
    }

    /// `off_by` 组键掩码的并集（构造期预聚合；`group` 不存在 ⇒ 全 0）。
    #[inline]
    fn choke_victim_key_mask(&self, group: u32) -> [u64; 2] {
        self.choke_groups
            .binary_search_by_key(&group, |(id, _)| *id)
            .map_or([0; 2], |index| self.choke_groups[index].1)
    }
}

/// **摊平后的 SFZ 表**（实时回调唯一能读的形态；字段文档见各字段注释与模块头）。
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedSfz {
    regions: Vec<PreparedRegion>,
    /// 按键位与 CC 触发预建的候选区域下标表（Box 隔离，对 `PreparedSfz` 只加 8 字节）。
    key_index: Box<RegionKeyIndex>,
    /// ⭐ **去重后的样本表**：每个被区域引用的 `sample_path` 至多一份。
    samples: Vec<PreparedSample>,
    /// ⭐ **portamento 的 pitch 包络表**（区域用 `u16` 下标指进来）。
    pitch_egs: Vec<PitchEg>,
    /// ⭐ **调制包络定义表**（`fileg_*` / `pitcheg_*` 共用；SFZ 包络族片）。
    eg_defs: Vec<EgDef>,
    /// ⭐ **LFO 定义表**（v1 三族 ＋ `lfoN_*`；SFZ LFO 片）。
    lfo_defs: Vec<LfoDef>,
    /// ⭐ **ARIA 变量调制定义表**（`varNN_*`；T-FIX-2012515）。
    var_defs: Vec<BakedVariableMod>,
    /// 建表口径：`true` ⇒ 单样本重载 [`Self::prepare`] 的**广播**路径（⛔ 内容错，已登记）。
    buses: [Option<BusEffect>; BUS_COUNT],
    broadcast: bool,
    /// ⭐ **不产生采样输出**的区域数（**计数**，⛔ 不静默）。
    silent_regions: usize,
    /// ⭐ 缺样本的**路径**（排序 ＋ 去重 ⇒ 确定性顺序；报告/诊断用）。
    missing_samples: Vec<String>,
    /// ⭐ **摊平期采样率**（Hz）：`prepare` / `prepare_with_samples` 的第二参原样抄下。
    engine_hz: f32,
    /// ⭐ **`set_ccN` 的播种表**（任务单 `#110`）：摊平期从**同一次解析**的
    cc_seeds: CcSeedTable,
    /// ⭐ **本条乐器有没有轮替区域**（`seq_length > 1` 的条数 > 0）。
    has_round_robin: bool,
    /// ⭐ **本条乐器有没有随机轮替区域**（`lorand` / `hirand` 写窄了的条数 > 0）。
    has_rand: bool,
    /// ⭐ **本条乐器有没有释放族区域**（`trigger=release` / `release_key`；本片）。
    has_release: bool,
    /// ⭐ **keyswitch 键位并集**（T-FIX-2016973）：全部 `sw_last` 区域的
    /// `[sw_lokey, sw_hikey]` 并集；域内 note-on 更新池的"最后按下"记录。
    keyswitch_keys: [u64; 2],
    /// 构造期缓存：非中性 `pan` 区域数（实时每块免扫全部区域）。
    regions_with_pan: usize,
    /// 构造期缓存：含 `pan_onccN` 调制区域数（实时每块免扫全部区域）。
    regions_with_cc_pan: usize,
    /// 构造期缓存：去重样本表是否含多声道样本（实时每块免扫全部样本）。
    has_multichannel_samples: bool,
    /// 构造期预计算的 `off_mode=time` 淡出曲线（按 `region_index` 升序），避免实时线程跑 354 次 `pow`/`log`。
    off_fades: Vec<(u16, FadeRamp)>,
}

/// SFZ 向上移调时被带限 sinc 钳位/近静音的可测诊断读数（供 render warnings 使用）。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzBandlimitFinding {
    /// 被触发的 MIDI 音高（0..=127）。
    pub note: u8,
    /// 实际播放倍率（采样点/输出帧）。
    pub pitch_ratio: f32,
    /// 源频谱带限截止频率（Hz，按源采样率计）。
    pub cutoff_hz: f32,
    /// 样本原始采样率（Hz）。
    pub sample_hz: f32,
    /// 源 PCM 落在带限截止之上的能量占比（0..=1）。
    pub attenuated_energy_fraction: f64,
    /// 样本路径（去重键）。
    pub sample_path: String,
}

/// ✂️ **摊平后的一份样本**：路径（去重键）＋ PCM ＋ 声道数 ＋ 原始采样率。
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedSample {
    /// 去重键 ＝ [`yeban_sfz::instrument::Region::sample_path`] 的字符串（⛔ 不规范化、⛔ 不查文件）。
    path: String,
    /// 交错 PCM（归一化到 `[-1, 1]`；与调用方 `InMemorySample.pcm` **同一块内存**）。
    pcm: Arc<Vec<f32>>,
    /// 声道数（`1` ＝ 单声道、`2` ＝ 立体声；摊平期自 [`InMemorySample::channels`] 抄入）。
    channels: u16,
    /// 该 PCM 的原始采样率（Hz；摊平期已在 `Region::playback_rate` 里换算过）。
    sample_hz: f32,
    /// ⭐ **文件自带的循环点**（任务单 `#331`；`None` ＝ 没有）。
    loop_points: Option<SampleLoop>,
    /// ⭐ **磁盘流式读取（DFD）元数据**（`None` ＝ 全量驻留内存）。
    dfd: Option<Arc<crate::dfd::DfdSampleDesc>>,
}

impl PreparedSample {
    /// 去重键（`region.sample_path()` 的原样字符串；广播路径为空串）。
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// ⭐ 只读 PCM（**实时侧借用它**，⛔ 不 clone 这份 PCM；`Arc` 也不 clone）。
    #[must_use]
    pub fn pcm(&self) -> &[f32] {
        &self.pcm
    }

    /// 声道数（`1` ＝ 单声道、`2` ＝ 立体声）。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 原始采样率（Hz）。
    #[must_use]
    pub const fn sample_hz(&self) -> f32 {
        self.sample_hz
    }

    /// ⭐ **文件自带的循环点**（任务单 `#331`；`None` ＝ 没有）。
    #[must_use]
    pub const fn loop_points(&self) -> Option<SampleLoop> {
        self.loop_points
    }

    /// 样本逻辑总帧数（DFD 样本返回磁盘总帧数，全量样本返回 `pcm.len() / channels`）。
    #[must_use]
    pub fn frames(&self) -> usize {
        if let Some(ref dfd) = self.dfd {
            dfd.total_frames()
        } else {
            self.pcm.len() / usize::from(self.channels.max(1))
        }
    }

    /// 当前常驻内存的预载头部帧数（全量样本等于 `frames()`）。
    #[must_use]
    pub fn preload_frames(&self) -> usize {
        self.pcm.len() / usize::from(self.channels.max(1))
    }

    /// 是否启用了磁盘流式读取（DFD）。
    #[must_use]
    pub const fn is_dfd(&self) -> bool {
        self.dfd.is_some()
    }

    /// 获取 DFD 磁盘定位元数据（若启用）。
    #[must_use]
    pub fn dfd(&self) -> Option<&Arc<crate::dfd::DfdSampleDesc>> {
        self.dfd.as_ref()
    }

    /// PCM 字节数（⛔ 不含 `path` 文本）。
    #[must_use]
    pub fn pcm_bytes(&self) -> usize {
        core::mem::size_of::<f32>() * self.pcm.len()
    }

    /// 从调用方给的 [`InMemorySample`] **共享**一份（构造期；`path` 是去重键）。
    fn from_in_memory(path: String, source: &InMemorySample) -> Self {
        Self {
            path,
            pcm: Arc::clone(&source.pcm),
            channels: source.channels,
            sample_hz: source.sample_hz,
            loop_points: source.loop_points,
            dfd: source.dfd.as_ref().map(Arc::clone),
        }
    }
}

/// ✂️ **摊平表的字节预算**：三条**独立**上界（区域表 ／ PCM ／ 路径文本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SfzByteBudget {
    /// 区域表上界（字节）。
    max_region_bytes: usize,
    /// 全部样本 PCM 上界（字节；⛔ 不含路径文本）。
    max_pcm_bytes: usize,
    /// 全部样本路径文本上界（字节）。
    max_path_bytes: usize,
}

impl SfzByteBudget {
    /// 逐字段构造（控制侧给的任意上界）。
    #[must_use]
    pub const fn new(max_region_bytes: usize, max_pcm_bytes: usize, max_path_bytes: usize) -> Self {
        Self {
            max_region_bytes,
            max_pcm_bytes,
            max_path_bytes,
        }
    }

    /// ⭐ 由**声明的形状**反推一个预算：`regions` 条区域 ＋ `pcm_frames` 帧单声道 `f32` PCM
    #[must_use]
    pub const fn for_layout(regions: usize, pcm_frames: usize, path_bytes: usize) -> Self {
        Self {
            max_region_bytes: core::mem::size_of::<PreparedRegion>() * regions,
            max_pcm_bytes: core::mem::size_of::<f32>() * pcm_frames,
            max_path_bytes: path_bytes,
        }
    }

    /// 区域表上界（字节）。
    #[must_use]
    pub const fn max_region_bytes(&self) -> usize {
        self.max_region_bytes
    }

    /// 全部样本 PCM 上界（字节）。
    #[must_use]
    pub const fn max_pcm_bytes(&self) -> usize {
        self.max_pcm_bytes
    }

    /// 全部样本路径文本上界（字节）。
    #[must_use]
    pub const fn max_path_bytes(&self) -> usize {
        self.max_path_bytes
    }
}

/// ✂️ 摊平表的**逐项字节读数**（[`PreparedSfz::byte_usage`]）：区域表 ／ PCM ／ 路径文本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SfzByteUsage {
    region_bytes: usize,
    pcm_bytes: usize,
    path_bytes: usize,
}

impl SfzByteUsage {
    /// 逐项构造（判据可用于"不真的分配那份 PCM"的纯算术场景）。
    #[must_use]
    pub const fn new(region_bytes: usize, pcm_bytes: usize, path_bytes: usize) -> Self {
        Self {
            region_bytes,
            pcm_bytes,
            path_bytes,
        }
    }

    /// 区域表占用：`size_of::<PreparedRegion>() × 区域数`。
    #[must_use]
    pub const fn region_bytes(&self) -> usize {
        self.region_bytes
    }

    /// 全部样本 PCM 占用（去重后）：`4 × 总帧数`。
    #[must_use]
    pub const fn pcm_bytes(&self) -> usize {
        self.pcm_bytes
    }

    /// 全部样本**路径文本**占用（去重后）：`Σ path.len()`（⛔ 不含 `String` 容量余量）。
    #[must_use]
    pub const fn path_bytes(&self) -> usize {
        self.path_bytes
    }

    /// 总占用字节数（三项之和；＝ [`PreparedSfz::memory_bytes`]）。
    #[must_use]
    pub const fn total_bytes(&self) -> usize {
        self.region_bytes + self.pcm_bytes + self.path_bytes
    }

    /// ⭐ 对给定预算的**逐项超出量**（全 0 ⇒ 在预算内）。
    #[must_use]
    pub const fn overrun(&self, budget: &SfzByteBudget) -> SfzBudgetOverrun {
        SfzBudgetOverrun {
            region_bytes: self.region_bytes.saturating_sub(budget.max_region_bytes),
            pcm_bytes: self.pcm_bytes.saturating_sub(budget.max_pcm_bytes),
            path_bytes: self.path_bytes.saturating_sub(budget.max_path_bytes),
        }
    }
}

/// ✂️ **超预算读数**：逐项**超出上界的字节数**（⭐ 这是引擎对"超预算"唯一给出的东西）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SfzBudgetOverrun {
    region_bytes: usize,
    pcm_bytes: usize,
    path_bytes: usize,
}

impl SfzBudgetOverrun {
    /// 区域表超出量（字节）。
    #[must_use]
    pub const fn region_bytes(&self) -> usize {
        self.region_bytes
    }

    /// PCM 超出量（字节）。
    #[must_use]
    pub const fn pcm_bytes(&self) -> usize {
        self.pcm_bytes
    }

    /// 路径文本超出量（字节）。
    #[must_use]
    pub const fn path_bytes(&self) -> usize {
        self.path_bytes
    }

    /// 三项超出量之和（字节）。
    #[must_use]
    pub const fn total_bytes(&self) -> usize {
        self.region_bytes + self.pcm_bytes + self.path_bytes
    }

    /// ⭐ 是否**在预算内**（三项超出量全 0）＝ 预算判据 `bytes ≤ N`。
    #[must_use]
    pub const fn is_within(&self) -> bool {
        self.total_bytes() == 0
    }
}

/// 从已解析的 [`Instrument`] 里挑出**每条总线跑什么**（`ADR-0077` D1/D3 的静态半边）。
///
/// 判据锚点（ADR-0077）：同总线多条声明取 `dsp_order` 最小者（SFX-13），
/// 同序取先出现者且 `offset()` 可读（A09）；原 SFX-4「按 dsp_order 串链」
/// 已废弃——每条总线只接一台器件、排序不可观测（ADR §7.4.4），由 SFX-13 取代。
/// 旋钮初值走 `<control> set_ccN` 归一（SFX-22），显式 `paramN` 优先；
/// 未配旋钮的槽保持 `None` ⇒ 器件固定缺省、与无旋钮输出逐位一致（SFX-25）。
fn extract_bus_effects(parsed: &Instrument<'_>) -> [Option<BusEffect>; BUS_COUNT] {
    let mut buses: [Option<BusEffect>; BUS_COUNT] = [None; BUS_COUNT];
    for effect in parsed.effects() {
        let EffectBus::Fx(number) = effect.bus() else {
            continue;
        };
        let index = usize::from(number).saturating_sub(1);
        let Some(kind) = bus_kind_for(effect.type_name()) else {
            continue;
        };
        if index >= BUS_COUNT {
            continue;
        }
        let order = effect.dsp_order().unwrap_or(0);
        let offset = u16::try_from(effect.param_offset().unwrap_or(0).max(0)).unwrap_or(0);
        let knob = |slot: u16| {
            parsed
                .cc_default(offset.saturating_add(slot))
                .map(|value| f32::from(value) / 127.0)
        };
        let explicit = |number: u8| effect.param(number).map(|value| value.clamp(0.0, 1.0));
        let params = (
            explicit(1).or_else(|| knob(0)),
            explicit(2).or_else(|| knob(1)),
            explicit(4).or_else(|| knob(3)),
        );
        match buses[index] {
            Some(existing) if existing.order <= order => {}
            _ => {
                buses[index] = Some(BusEffect {
                    order,
                    kind,
                    size: params.0,
                    damp: params.1,
                    predelay: params.2,
                    offset,
                })
            }
        }
    }
    buses
}

/// 按 `type` 子串识别支持的总线 DSP 类型（大小写不敏感：`reverb` / `chorus` / `delay`）。
fn bus_kind_for(type_name: Option<&str>) -> Option<BusKind> {
    let lower = type_name?.to_ascii_lowercase();
    if lower.contains("reverb") {
        Some(BusKind::Reverb)
    } else if lower.contains("chorus") {
        Some(BusKind::Chorus)
    } else if lower.contains("delay") {
        Some(BusKind::Delay)
    } else {
        None
    }
}

impl PreparedSfz {
    /// **构造期**摊平（**单样本广播**）：把区域谓词、速率、增益与样本一次算好（⭐ 允许分配）。
    pub fn prepare(
        instrument: &SfzInstrument,
        source: &InMemorySample,
        engine_hz: f32,
    ) -> Result<Self, SfzError> {
        let samples = vec![PreparedSample::from_in_memory(String::new(), source)];
        let sample_hz = source.sample_hz;
        let (
            regions,
            cc_seeds,
            builtin_silent_regions,
            pitch_egs,
            eg_defs,
            lfo_defs,
            var_defs,
            buses,
        ) = flatten_regions(instrument, engine_hz, |_region| (0u16, sample_hz))?;
        let has_round_robin = regions.iter().any(|region| region.seq_length > 1);
        let has_release = regions
            .iter()
            .any(|region| region.is_release_family() && region.release_key_mask() != [0u64; 2]);
        let has_rand = regions.iter().any(|region| {
            region.has_rand_gate() || region.offset_random() > 0 || region.amp_random_db() > 0.0
        });
        let keyswitch_keys = keyswitch_key_mask(&regions);
        let key_index = Box::new(RegionKeyIndex::build(&regions));
        let regions_with_pan = regions.iter().filter(|region| region.pan != 0.0).count();
        let regions_with_cc_pan = regions
            .iter()
            .filter(|region| region.has_pan_modulation())
            .count();
        let has_multichannel_samples = samples.iter().any(|sample| sample.channels() > 1);
        let off_fades = precompute_off_fades(&regions, engine_hz);
        Ok(Self {
            regions,
            key_index,
            samples,
            pitch_egs,
            eg_defs,
            lfo_defs,
            var_defs,
            broadcast: true,
            silent_regions: builtin_silent_regions,
            missing_samples: Vec::new(),
            engine_hz,
            cc_seeds,
            buses,
            has_round_robin,
            has_rand,
            has_release,
            keyswitch_keys,
            regions_with_pan,
            regions_with_cc_pan,
            has_multichannel_samples,
            off_fades,
        })
    }

    /// ⭐ **构造期**摊平（**多采样**）：每个区域播**它自己的** `sample=`。
    pub fn prepare_with_samples(
        instrument: &SfzInstrument,
        provided_samples: &[(String, InMemorySample)],
        engine_hz: f32,
    ) -> Result<Self, SfzError> {
        let mut provided_index: BTreeMap<&str, usize> = BTreeMap::new();
        for (index, (path, _sample)) in provided_samples.iter().enumerate() {
            provided_index.entry(path.as_str()).or_insert(index);
        }
        let mut samples: Vec<PreparedSample> = Vec::new();
        let mut index_of: BTreeMap<String, u16> = BTreeMap::new();
        let mut missing: Vec<String> = Vec::new();
        let mut missing_regions = 0usize;
        let (
            regions,
            cc_seeds,
            builtin_silent_regions,
            pitch_egs,
            eg_defs,
            lfo_defs,
            var_defs,
            buses,
        ) = flatten_regions(instrument, engine_hz, |region| {
            let path = region.sample_path();
            if let Some(index) = index_of.get(path.as_ref()) {
                return (*index, samples[usize::from(*index)].sample_hz);
            }
            if let Some(provided) = provided_index.get(path.as_ref()).copied() {
                let (path, source) = &provided_samples[provided];
                let index = u16::try_from(samples.len()).unwrap_or(PreparedRegion::NO_SAMPLE - 1);
                samples.push(PreparedSample::from_in_memory(path.clone(), source));
                let sample_hz = samples[usize::from(index)].sample_hz;
                index_of.insert(path.clone(), index);
                return (index, sample_hz);
            }
            missing.push(path.clone().into_owned());
            missing_regions += 1;
            (PreparedRegion::NO_SAMPLE, engine_hz)
        })?;
        missing.sort();
        missing.dedup();
        let has_round_robin = regions.iter().any(|region| region.seq_length > 1);
        let has_release = regions
            .iter()
            .any(|region| region.is_release_family() && region.release_key_mask() != [0u64; 2]);
        let has_rand = regions.iter().any(|region| {
            region.has_rand_gate() || region.offset_random() > 0 || region.amp_random_db() > 0.0
        });
        let keyswitch_keys = keyswitch_key_mask(&regions);
        let key_index = Box::new(RegionKeyIndex::build(&regions));
        let regions_with_pan = regions.iter().filter(|region| region.pan != 0.0).count();
        let regions_with_cc_pan = regions
            .iter()
            .filter(|region| region.has_pan_modulation())
            .count();
        let has_multichannel_samples = samples.iter().any(|sample| sample.channels() > 1);
        let off_fades = precompute_off_fades(&regions, engine_hz);
        Ok(Self {
            regions,
            key_index,
            samples,
            pitch_egs,
            eg_defs,
            lfo_defs,
            var_defs,
            broadcast: false,
            silent_regions: missing_regions + builtin_silent_regions,
            missing_samples: missing,
            engine_hz,
            cc_seeds,
            buses,
            has_round_robin,
            has_rand,
            has_release,
            keyswitch_keys,
            regions_with_pan,
            regions_with_cc_pan,
            has_multichannel_samples,
            off_fades,
        })
    }

    /// ⭐ **区域表**占用的字节数（`size_of::<PreparedRegion>() × 区域数`）。
    #[must_use]
    pub fn region_bytes(&self) -> usize {
        core::mem::size_of::<PreparedRegion>() * self.regions.len()
    }

    /// ⭐ **摊平期采样率**（Hz）—— 把区域的 `ampeg_*` 秒换算成引擎帧的那一份事实源。
    #[must_use]
    pub const fn engine_hz(&self) -> f32 {
        self.engine_hz
    }

    /// ⭐ **`set_ccN` 的播种表**（任务单 `#110`）。
    #[must_use]
    pub const fn cc_seeds(&self) -> &CcSeedTable {
        &self.cc_seeds
    }

    /// ⭐ **全部样本路径文本**占用的字节数（去重后 `Σ path.len()`）。
    #[must_use]
    pub fn path_bytes(&self) -> usize {
        self.samples
            .iter()
            .map(|sample| sample.path.len())
            .sum::<usize>()
    }

    /// ⭐ **逐项字节读数**（区域表 ／ PCM ／ 路径文本）—— `needs-8` 的"现状拆开"读数。
    #[must_use]
    pub fn byte_usage(&self) -> SfzByteUsage {
        SfzByteUsage {
            region_bytes: self.region_bytes(),
            pcm_bytes: self.pcm_bytes(),
            path_bytes: self.path_bytes(),
        }
    }

    /// 摊平占用的**内存字节数**（读数用：区域表 ＋ 样本 PCM ＋ 样本路径文本）。
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        self.byte_usage().total_bytes()
    }

    /// ⭐⭐ **字节预算判据**（`needs-8` 的"可判"落地）：本摊平表对给定预算的**逐项超出读数**。
    #[must_use]
    pub fn budget_overrun(&self, budget: &SfzByteBudget) -> SfzBudgetOverrun {
        self.byte_usage().overrun(budget)
    }

    /// 区域数（摊平后）。
    #[must_use]
    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    /// 声明了**非中性**区域 `pan` 的区域条数（`0` ⇒ 整张表都不需要分声道）。
    #[must_use]
    pub const fn regions_with_pan(&self) -> usize {
        self.regions_with_pan
    }

    /// 本条乐器有没有**多声道**样本（去重样本表里任一 `channels > 1`）。
    #[must_use]
    pub const fn has_multichannel_samples(&self) -> bool {
        self.has_multichannel_samples
    }

    /// 区域声相（百分比；`0` ＝ 中性）。单声道通路不施加，分声道通路按它分左右。
    #[must_use]
    pub fn region_pan(&self, index: usize) -> f32 {
        self.regions.get(index).map_or(0.0, |region| region.pan)
    }

    /// 表里带 `pan_onccN` 的区域条数（`0` ⇒ 静态 `pan` 就是全部真相）。
    #[must_use]
    pub const fn regions_with_cc_pan(&self) -> usize {
        self.regions_with_cc_pan
    }

    /// 取构造期预计算的 `off_mode=time` 淡出斜坡（实时路径 O(log K)，零 `pow`/`log`）。
    #[must_use]
    fn precomputed_off_fade(&self, region_index: usize) -> Option<FadeRamp> {
        let key = u16::try_from(region_index).ok()?;
        let pos = self
            .off_fades
            .binary_search_by_key(&key, |(idx, _)| *idx)
            .ok()?;
        Some(self.off_fades[pos].1)
    }

    /// 预计算整张 SFZ 表的 128×128 `(pitch, velocity)` 命中位图：
    /// `cov[pitch] & (1u128 << velocity) != 0` 与 `regions.iter().any(|r| r.accepts(pitch, velocity))` 逐位等价。
    #[must_use]
    pub fn key_velocity_coverage(&self) -> [u128; 128] {
        let mut cov = [0u128; 128];
        for region in &self.regions {
            let vmask = u128::from(region.vel_mask[0]) | (u128::from(region.vel_mask[1]) << 64);
            if vmask == 0 {
                continue;
            }
            for (half, &mask) in region.key_mask.iter().enumerate() {
                let mut km = mask;
                let base = half * 64;
                while km != 0 {
                    let bit = km.trailing_zeros() as usize;
                    cov[base + bit] |= vmask;
                    km &= km - 1;
                }
            }
        }
        cov
    }

    /// ⭐⭐ **`cutoff` 调制的逐块增量**（stage 5）：按区域下标取
    #[must_use]
    pub fn region_cutoff_cc_delta_hz(
        &self,
        index: usize,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> f32 {
        let region = some_or_return!(self.regions.get(index), 0.0);
        region.cutoff_cc_delta_hz_with_vars(note, velocity, cc, self.region_var_mods(region))
    }

    /// ⭐⭐ **静态有效截止**（stage 5）：按区域下标取
    #[must_use]
    pub fn region_base_cutoff_hz(&self, index: usize, note: u8, velocity: u8) -> f32 {
        self.regions()
            .get(index)
            .and_then(|region| region.base_cutoff_hz(note, velocity))
            .unwrap_or(0.0)
    }

    /// ⭐⭐ **`resonance` 调制的逐块增量**（T-FIX-280）：按区域下标取
    #[must_use]
    pub fn region_resonance_cc_delta_db(&self, index: usize, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.regions()
            .get(index)
            .map_or(0.0, |region| region.resonance_cc_delta_db(cc))
    }

    /// ⭐ T-FIX-2003217：按区域下标取第二级滤波的 CC 调制包；越界/无第二级 ⇒
    #[must_use]
    pub(crate) fn region_filter2_modulation(
        &self,
        index: usize,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Filter2Modulation {
        self.regions()
            .get(index)
            .map_or(Filter2Modulation::NONE, |region| {
                Filter2Modulation::from_region(region, note, velocity, cc)
            })
    }

    /// ⭐ **本块有效的区域声相**（stage 3）：静态 `pan` ＋ `pan_onccN` 的逐块调制，
    #[must_use]
    pub fn region_pan_with_cc(&self, index: usize, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.regions
            .get(index)
            .map_or(0.0, |region| region.pan_with_cc(cc))
    }

    /// 声明了**非中性**区域 `position` 的区域条数（`0` ⇒ 立体声级的位置级
    #[must_use]
    pub fn regions_with_position(&self) -> usize {
        self.regions
            .iter()
            .filter(|region| region.position != 0.0)
            .count()
    }

    /// 区域立体声像位置（百分比；`0` ＝ 中性）。
    #[must_use]
    pub fn region_position(&self, index: usize) -> f32 {
        self.regions
            .get(index)
            .map_or(0.0, |region| region.position)
    }

    /// 表里带 `position_onccN` 的区域条数。
    #[must_use]
    pub fn regions_with_cc_position(&self) -> usize {
        self.regions
            .iter()
            .filter(|region| region.has_position_modulation())
            .count()
    }

    /// ⭐ **本块有效的区域声像位置**（声像族建模补全片）：静态 `position`
    #[must_use]
    pub fn region_position_with_cc(&self, index: usize, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.regions
            .get(index)
            .map_or(0.0, |region| region.position_with_cc(cc))
    }

    /// 声明了**非中性**区域 `width` 的区域条数（中性 ＝ **100**，⛔ 不是 0）。
    #[must_use]
    pub fn regions_with_width(&self) -> usize {
        self.regions
            .iter()
            .filter(|region| region.width != 100.0)
            .count()
    }

    /// 区域立体声宽度（百分比；`100` ＝ 中性 ＝ 立体声原样）。
    #[must_use]
    pub fn region_width(&self, index: usize) -> f32 {
        self.regions.get(index).map_or(100.0, |region| region.width)
    }

    /// 表里带 `width_onccN` 的区域条数。
    #[must_use]
    pub fn regions_with_cc_width(&self) -> usize {
        self.regions
            .iter()
            .filter(|region| region.has_width_modulation())
            .count()
    }

    /// ⭐ **本块有效的区域声场宽度**（声像族建模补全片）：静态 `width`
    #[must_use]
    pub fn region_width_with_cc(&self, index: usize, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.regions
            .get(index)
            .map_or(100.0, |region| region.width_with_cc(cc))
    }

    /// 摊平后的区域表（**只读**；判据与控制侧读数用）。
    #[must_use]
    /// ⭐ 本表有没有**可跑的总线器件**（`ADR-0077` D1/D3）。
    pub fn has_effect_buses(&self) -> bool {
        self.buses.iter().any(Option::is_some)
    }

    /// ⭐ 每条总线的 `dsp_order`（`None` ⇒ 该总线无器件）。
    pub(crate) fn bus_kinds(&self) -> [Option<BusKind>; BUS_COUNT] {
        std::array::from_fn(|index| self.buses[index].map(|effect| effect.kind))
    }

    pub(crate) fn bus_orders(&self) -> [Option<u8>; BUS_COUNT] {
        std::array::from_fn(|index| self.buses[index].map(|effect| effect.order))
    }

    /// 四条总线的三个旋钮（`BusBank` 重建判据要连它们一起比：换了参数
    pub(crate) fn bus_tone(&self) -> [Option<BusTone>; BUS_COUNT] {
        std::array::from_fn(|index| self.buses[index].map(|effect| effect.tone()))
    }

    /// 四条总线的旋钮基址（`None` ＝ 该总线没有器件）。
    pub(crate) fn bus_offsets(&self) -> [Option<u16>; BUS_COUNT] {
        std::array::from_fn(|index| self.buses[index].map(|effect| effect.offset()))
    }

    /// ⭐ 某区域的发送量（区域不存在 ⇒ 全 0，逐位不变）。
    pub(crate) fn region_effect_sends(&self, region_index: u16) -> [f32; 4] {
        self.regions
            .get(usize::from(region_index))
            .map_or([0.0; 4], |region| region.effect_sends)
    }

    /// 摊平后的区域表。
    pub fn regions(&self) -> &[PreparedRegion] {
        &self.regions
    }

    /// ⭐ **本区域的 ARIA 变量定义段**（T-FIX-2012515）。
    #[must_use]
    pub fn region_var_mods(&self, region: &PreparedRegion) -> &[BakedVariableMod] {
        if region.var_first == u16::MAX || region.var_count == 0 {
            return &[];
        }
        let start = usize::from(region.var_first);
        let end = start.saturating_add(usize::from(region.var_count));
        self.var_defs.get(start..end).unwrap_or(&[])
    }

    /// 某 MIDI 键的 note-on 候选区域下标（升序，零分配）。
    #[inline]
    fn note_on_region_indices(&self, note: u8) -> &[u16] {
        self.key_index.note_on_for(note)
    }

    /// 某 MIDI 键的 release 候选区域下标（升序，零分配）。
    #[inline]
    fn release_region_indices(&self, note: u8) -> &[u16] {
        self.key_index.release_for(note)
    }

    /// CC 触发候选区域下标（升序，零分配）。
    #[inline]
    fn cc_trigger_region_indices(&self) -> &[u16] {
        self.key_index.cc_triggers()
    }

    /// `off_by` 组键掩码的并集（构造期预聚合；`group` 不存在 ⇒ 全 0）。
    #[must_use]
    pub(crate) fn choke_victim_key_mask(&self, group: u32) -> [u64; 2] {
        self.key_index.choke_victim_key_mask(group)
    }

    /// ⭐ **该键是不是 keyswitch 键**（T-FIX-2016973）：落在任一 `sw_last`
    /// 区域的 `[sw_lokey, sw_hikey]` 内 ⇒ 按下它更新池的奏法记录。
    #[must_use]
    pub fn is_keyswitch_key(&self, note: u8) -> bool {
        self.keyswitch_keys[usize::from(note) / 64] & (1u64 << (note % 64)) != 0
    }

    /// ⭐ **参与轮替的区域数**（`seq_length > 1` 的条数；**现算**，O(区域数)）。
    #[must_use]
    pub fn round_robin_region_count(&self) -> usize {
        self.regions
            .iter()
            .filter(|region| region.seq_length > 1)
            .count()
    }

    /// ⭐ 这条乐器是否**有** round-robin（实时路径读的就是这一位）。
    #[must_use]
    pub const fn has_round_robin(&self) -> bool {
        self.has_round_robin
    }

    /// 第 `index` 条总线（`0` ＝ `fx1`）的静态计划；`None` ＝ 没声明或类型不支持。
    #[must_use]
    pub fn bus_effect(&self, index: usize) -> Option<BusEffect> {
        self.buses.get(index).copied().flatten()
    }

    /// ⭐ 这条乐器**本次触发要不要一个随机数**（实时路径读的就是这一位）。
    #[must_use]
    pub const fn has_rand(&self) -> bool {
        self.has_rand
    }

    /// ⭐ **本条乐器有没有释放族区域**（本片；`trigger_release` 的快路径开关）。
    #[must_use]
    pub const fn has_release_regions(&self) -> bool {
        self.has_release
    }

    /// 对一组已调度 `(note, velocity)` 计算 SFZ 向上移调带限诊断（去重后按音高升序）。
    /// 只检查真正命中的区域与向上抗混叠路径（`rate.abs() > 1.02`）；同一
    /// `(样本, 截止)` 只分析一次，正常低频素材不会进入结果。
    #[must_use]
    pub fn bandlimit_findings(&self, scheduled: &[(u8, u8)]) -> Vec<SfzBandlimitFinding> {
        let mut notes = [false; 128];
        for &(note, velocity) in scheduled {
            if velocity > 0 && note < 128 {
                notes[usize::from(note)] = true;
            }
        }
        let mut cache: BTreeMap<(u16, u32), f64> = BTreeMap::new();
        let mut findings: Vec<SfzBandlimitFinding> = Vec::new();
        for (note, wanted) in notes.into_iter().enumerate() {
            if !wanted {
                continue;
            }
            let note_u8 = note as u8;
            for &region_idx in self.key_index.note_on_for(note_u8) {
                let region = &self.regions[usize::from(region_idx)];
                if !scheduled
                    .iter()
                    .any(|&(n, velocity)| n == note_u8 && region.accepts(n, velocity))
                {
                    continue;
                }
                let sample = some_or_continue!(self.sample(region.sample_index));
                let rate = region.rate_per_note[note];
                if !rate.is_finite() || rate.abs() <= UPWARD_AA_RATE_THRESHOLD {
                    continue;
                }
                if findings
                    .iter()
                    .any(|finding| finding.note == note_u8 && finding.sample_path == sample.path())
                {
                    continue;
                }
                let cutoff_fraction = upward_bandlimit_cutoff(rate.abs());
                let key = (region.sample_index, cutoff_fraction.to_bits());
                let fraction = *cache.entry(key).or_insert_with(|| {
                    attenuated_energy_fraction(
                        sample.pcm(),
                        usize::from(sample.channels().max(1)),
                        cutoff_fraction,
                    )
                });
                if fraction < BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD {
                    continue;
                }
                findings.push(SfzBandlimitFinding {
                    note: note_u8,
                    pitch_ratio: rate.abs(),
                    cutoff_hz: cutoff_fraction * sample.sample_hz() * 0.5,
                    sample_hz: sample.sample_hz(),
                    attenuated_energy_fraction: fraction,
                    sample_path: sample.path().to_owned(),
                });
            }
        }
        findings
    }

    /// ⭐ 摊平后的**样本表**（去重后；**只读借用**：实时侧⛔ 不 clone）。
    #[must_use]
    pub fn samples(&self) -> &[PreparedSample] {
        &self.samples
    }

    /// ⭐ 单份样本（`sample_index` 之外 / `NO_SAMPLE` ⇒ `None`）。
    #[must_use]
    pub fn sample(&self, index: u16) -> Option<&PreparedSample> {
        if index == PreparedRegion::NO_SAMPLE {
            return None;
        }
        self.samples.get(usize::from(index))
    }

    /// ⭐ **样本数（去重后）＝ 摊平期的样本 clone 次数**（"解码次数"的机械读数）：
    #[must_use]
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// ⭐ **全部样本的 PCM 字节数**（去重后；⛔ 不含路径文本）。
    #[must_use]
    pub fn pcm_bytes(&self) -> usize {
        self.samples
            .iter()
            .map(PreparedSample::pcm_bytes)
            .sum::<usize>()
    }

    /// ⭐ 是否走**单样本广播**重载（[`Self::prepare`]）⇒ ⛔ 音色内容错（模块头 ⑨）。
    #[must_use]
    pub const fn is_broadcast(&self) -> bool {
        self.broadcast
    }

    /// ⭐ **不产生采样输出**的区域数：**缺样本 ＋ 内建静音**（见字段文档）。
    #[must_use]
    pub const fn silent_region_count(&self) -> usize {
        self.silent_regions
    }

    /// ⭐ 缺样本的**路径**（排序 ＋ 去重；⛔ 不含内建静音 `*silence`）。
    #[must_use]
    pub fn missing_sample_paths(&self) -> &[String] {
        &self.missing_samples
    }

    /// ⭐ **样本内容读数**（报告用）：
    #[must_use]
    pub fn sample_content_label(&self) -> String {
        let mut label = if self.broadcast {
            format!("broadcast({})", self.samples.len())
        } else {
            format!("distinct({})", self.samples.len())
        };
        if self.silent_regions > 0 {
            label.push_str(&format!("+silent({})", self.silent_regions));
        }
        label
    }

    /// ⭐ **回调侧渲染**：把一个音符混进 `out`，返回写入帧数。**零分配**（只读 + 原地写）。
    pub fn render_block_into(&self, note: u8, velocity: u8, out: &mut [f32]) -> usize {
        self.render_block_into_with_cc(note, velocity, None, 0.0, out)
    }

    /// ⭐ **回调侧渲染 ＋ CC 探针**（任务单 `#104`）：与 [`Self::render_block_into`]
    pub fn render_block_into_with_cc(
        &self,
        note: u8,
        velocity: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
        tune_cents: f32,
        out: &mut [f32],
    ) -> usize {
        let n = note as usize;
        let mut written = 0usize;
        let mut bank = if self.has_effect_buses() && !out.is_empty() {
            Some(BusBank::new(
                self.bus_kinds(),
                self.bus_orders(),
                self.bus_tone(),
                self.bus_offsets(),
                out.len(),
                self.engine_hz,
            ))
        } else {
            None
        };
        for &region_idx in self.key_index.note_on_for(note) {
            let region = &self.regions[usize::from(region_idx)];
            if !region.accepts(note, velocity) {
                continue;
            }
            if !region.cc_gates_ok(cc) {
                continue;
            }
            // 无状态一次性渲染（T-FIX-2016973）：keyswitch 取开机态
            // （last=None ⇒ sw_default 奏法；sw_down 静默；sw_up 发声）。
            if !region.keyswitch_ok(None, |_| false) {
                continue;
            }
            if !region.trigger.held_notes_ok(Some(0)) {
                continue;
            }
            let sample = some_or_continue!(self.sample(region.sample_index));
            let pcm = sample.pcm();
            let rate = region.rate_per_note[n]
                * region.tune_ratio_with_cc_and_vars(cc, self.region_var_mods(region))
                * tune_ratio_from_cents(tune_cents);
            if !rate_is_usable(rate) || pcm.is_empty() {
                continue;
            }
            let Some((start, source_end)) = region.span_bounds(sample.frames()) else {
                continue;
            };
            let gain =
                region.gain_at_with_cc_and_vars(note, velocity, cc, self.region_var_mods(region));
            let loop_window = region.loop_window(sample.frames(), sample.loop_points());
            let (mut position, rate, source_end) =
                reduce_travel(region.direction(), rate, start, source_end);
            let mut fade = FadeRamp::NONE;
            let mut env = region
                .ampeg_run_with_cc_and_velocity(self.engine_hz, velocity, cc)
                .map(|run| EnvRun::new(run, ENV_STAGE_IDLE, 0, u64::MAX, 0, false));
            let mut filter = region.voice_filter(self.engine_hz, note, velocity);
            let mut filter2 = region.voice_filter2(self.engine_hz, note, velocity);
            let mut eq = ThreeBandEq::BYPASSED;
            eq.configure(region.eq_dsp_bands(velocity, cc), self.engine_hz);
            let mut egs = EgSpan {
                fil: region
                    .fileg_run_with_cc(self, note, velocity, self.engine_hz, cc)
                    .map(|run| ModEgRun::new(run, u64::MAX, 0)),
                pitch: region
                    .pitcheg_run_with_cc(self, velocity, self.engine_hz, cc)
                    .map(|run| ModEgRun::new(run, u64::MAX, 0)),
                base_cutoff_hz: region.base_cutoff_hz(note, velocity).unwrap_or(0.0),
            };
            let mut lfos = region.lfo_span(self, note, velocity, cc, LfoVoiceState::INERT);
            let filter_base_hz = egs.base_cutoff_hz;
            let mut loop_wraps = 0u32;
            let mut count_plays = 0u32;
            let restart_position = position;
            let sends = self.region_effect_sends(region_idx);
            let mut bus_send = bank.as_mut().and_then(|b| b.send_for(sends, out.len()));
            let region_written = mix_span_into(
                pcm,
                usize::from(sample.channels().max(1)),
                0,
                None,
                &mut position,
                rate,
                rate,
                gain,
                source_end,
                loop_window,
                region.loop_count(),
                region.loop_crossfade_frames(),
                &mut loop_wraps,
                region.count().unwrap_or(1),
                restart_position,
                &mut count_plays,
                &mut fade,
                &mut env,
                &mut filter,
                &mut filter2,
                &mut eq,
                &mut egs,
                &mut lfos,
                filter_base_hz,
                region.cutoff_cc_delta_hz_with_vars(
                    note,
                    velocity,
                    cc,
                    self.region_var_mods(region),
                ),
                region.resonance_cc_delta_db(cc),
                Filter2Modulation::from_region(region, note, velocity, cc),
                bus_send.as_mut(),
                0,
                self.engine_hz,
                out,
            );
            written = written.max(region_written);
        }
        if let Some(mut bank) = bank {
            bank.tune(cc);
            bank.apply(out);
            if written > 0 {
                written = out.len();
            }
        }
        written
    }
}

/// ⭐ **区域摊平的唯一实现**（构造期）：把一条 SFZ 的每条区域变成 [`PreparedRegion`]。
type FlattenedRegions = (
    Vec<PreparedRegion>,
    CcSeedTable,
    usize,
    Vec<PitchEg>,
    Vec<EgDef>,
    Vec<LfoDef>,
    Vec<BakedVariableMod>,
    [Option<BusEffect>; BUS_COUNT],
);

fn precompute_off_fades(regions: &[PreparedRegion], engine_hz: f32) -> Vec<(u16, FadeRamp)> {
    let mut table = Vec::new();
    for (index, region) in regions.iter().enumerate() {
        if region.off_mode() != OffMode::Time {
            continue;
        }
        let Ok(key) = u16::try_from(index) else {
            break;
        };
        let frames = seconds_to_frames(region.off_time_seconds(), engine_hz);
        if frames > 0 {
            table.push((
                key,
                FadeRamp::new_shaped(frames, region.off_curve(), region.off_shape()),
            ));
        }
    }
    table
}

fn default_velocity_gain_table() -> &'static [f32; 128] {
    static DEFAULT_TABLE: std::sync::OnceLock<[f32; 128]> = std::sync::OnceLock::new();
    DEFAULT_TABLE.get_or_init(|| {
        let mut table = [0.0f32; 128];
        for (velocity, slot) in table.iter_mut().enumerate() {
            *slot = yeban_sfz::velocity::veltrack_gain(velocity as u8, 100.0);
        }
        table
    })
}

fn flatten_regions(
    instrument: &SfzInstrument,
    engine_hz: f32,
    mut resolve: impl FnMut(&Region<'_>) -> (u16, f32),
) -> Result<FlattenedRegions, SfzError> {
    instrument.with_instrument(|parsed| {
        let cc_seeds = CcSeedTable::from_cc_defaults(parsed.cc_defaults());
        let buses = extract_bus_effects(parsed);
        let mut regions = Vec::with_capacity(parsed.regions().len());
        let mut veltrack_cache: BTreeMap<u32, [f32; 128]> = BTreeMap::new();
        let mut pitch_egs: Vec<PitchEg> = Vec::new();
        let mut eg_defs: Vec<EgDef> = Vec::new();
        let mut lfo_defs: Vec<LfoDef> = Vec::new();
        let mut var_defs: Vec<BakedVariableMod> = Vec::new();
        let mut builtin_silent_regions = 0usize;
        for region in parsed.regions() {
            let (sample_index, sample_hz) = if region.is_builtin_silence() {
                builtin_silent_regions += 1;
                (PreparedRegion::NO_SAMPLE, engine_hz)
            } else {
                resolve(region)
            };
            let rates = RenderRates::new(sample_hz, engine_hz);
            let mut key_mask = [0u64; 2];
            let mut vel_mask = [0u64; 2];
            let mut rate_per_note = [0.0f32; 128];
            if region.cc_triggers.is_empty() {
                if region.trigger_by_note
                    && region.lokey <= region.hikey
                    && region.lokey <= 127
                    && region.hikey >= 0
                {
                    let lo = region.lokey.clamp(0, 127) as u8;
                    let hi = region.hikey.clamp(0, 127) as u8;
                    for note in lo..=hi {
                        let idx = usize::from(note);
                        key_mask[idx / 64] |= 1u64 << (idx % 64);
                        rate_per_note[idx] = region.playback_rate(note, rates);
                    }
                }
            } else {
                for note in 0u16..128 {
                    let note_u8 = note as u8;
                    if region.matches_key(note_u8) {
                        key_mask[note as usize / 64] |= 1u64 << (note % 64);
                    }
                    rate_per_note[note as usize] = region.playback_rate(note_u8, rates);
                }
            }
            if region.lovel <= region.hivel && region.lovel <= 127 {
                let lo = region.lovel;
                let hi = region.hivel.min(127);
                for velocity in lo..=hi {
                    let idx = usize::from(velocity);
                    vel_mask[idx / 64] |= 1u64 << (idx % 64);
                }
            }
            let (baked_cc_gates, baked_cc_gate_count) = merged_cc_gate_slots(region);
            let probe = first_set_bit(&key_mask).zip(first_set_bit(&vel_mask));
            let note_on_gate_open = probe.is_some_and(|(note, velocity)| {
                static_gates_open(
                    region,
                    note,
                    velocity,
                    yeban_sfz::instrument::TriggerEvent::NoteOn,
                )
            });
            let release_gate_open = probe.is_some_and(|(note, velocity)| {
                static_gates_open(
                    region,
                    note,
                    velocity,
                    yeban_sfz::instrument::TriggerEvent::NoteOff { pedal_down: false },
                )
            });
            let (raw_key_mask, raw_vel_mask) = (key_mask, vel_mask);
            if !note_on_gate_open {
                key_mask = [0u64; 2];
                vel_mask = [0u64; 2];
            }
            let (release_key_mask, release_vel_mask) = if release_gate_open {
                (raw_key_mask, raw_vel_mask)
            } else {
                ([0u64; 2], [0u64; 2])
            };

            let mut key_crossfade = [1.0f32; 128];
            let mut velocity_fade_in = [1.0f32; 128];
            let mut velocity_fade_out = [1.0f32; 128];
            let mut cc_crossfades = [INERT_CC_CROSSFADE; CC_CROSSFADE_CAP];
            let mut cc_crossfade_count = 0usize;
            for crossfade in &region.crossfades {
                match crossfade.axis {
                    XfAxis::Key => {
                        for (note, slot) in key_crossfade.iter_mut().enumerate() {
                            *slot *= crossfade.gain_at(note as u8);
                        }
                    }
                    XfAxis::Velocity => {
                        let table = match crossfade.direction {
                            XfDirection::In => &mut velocity_fade_in,
                            XfDirection::Out => &mut velocity_fade_out,
                        };
                        for (velocity, slot) in table.iter_mut().enumerate() {
                            *slot *= crossfade.gain_at(velocity as u8);
                        }
                    }
                    XfAxis::Cc(_) => {
                        cc_crossfades[cc_crossfade_count] = *crossfade;
                        cc_crossfade_count += 1;
                    }
                }
            }
            debug_assert!(
                cc_crossfade_count <= CC_CROSSFADE_CAP,
                "yeban-sfz 的 cc_in/cc_out 是按 `u8` CC 号索引的映射、且只收 cc ≤ 127 \
                 ⇒ 单区域的 CC 段 ≤ 2 × 128 = {CC_CROSSFADE_CAP}"
            );
            let pitch_eg_index = match &region.pitch_eg {
                Some(eg) if !eg.is_transparent() && pitch_egs.len() < usize::from(u16::MAX) => {
                    pitch_egs.push(eg.clone());
                    u16::try_from(pitch_egs.len() - 1).unwrap_or(u16::MAX)
                }
                _ => u16::MAX,
            };
            let fileg_eg_index =
                if !region.fileg.is_transparent() && eg_defs.len() < usize::from(u16::MAX) {
                    eg_defs.push(region.fileg);
                    u16::try_from(eg_defs.len() - 1).unwrap_or(u16::MAX)
                } else {
                    u16::MAX
                };
            let pitcheg_eg_index =
                if !region.pitcheg.is_transparent() && eg_defs.len() < usize::from(u16::MAX) {
                    eg_defs.push(region.pitcheg);
                    u16::try_from(eg_defs.len() - 1).unwrap_or(u16::MAX)
                } else {
                    u16::MAX
                };
            let (lfo_first, lfo_count) = if lfo_defs.len() < usize::from(u16::MAX) {
                let first = u16::try_from(lfo_defs.len()).unwrap_or(u16::MAX);
                let added = push_region_lfo_defs(region, &mut lfo_defs);
                if added == 0 {
                    (u16::MAX, 0)
                } else {
                    (first, u16::try_from(added).unwrap_or(u16::MAX))
                }
            } else {
                (u16::MAX, 0)
            };
            let velocity_gain = if region.velocity_curve.is_none()
                && region.amp_veltrack.to_bits() == 100.0_f32.to_bits()
            {
                *default_velocity_gain_table()
            } else if region.velocity_curve.is_none() {
                *veltrack_cache
                    .entry(region.amp_veltrack.to_bits())
                    .or_insert_with(|| {
                        let mut table = [0.0f32; 128];
                        for (velocity, slot) in table.iter_mut().enumerate() {
                            *slot = region.velocity_gain(velocity as u8);
                        }
                        table
                    })
            } else {
                let mut table = [0.0f32; 128];
                for (velocity, slot) in table.iter_mut().enumerate() {
                    *slot = region.velocity_gain(velocity as u8);
                }
                table
            };

            let (cc_mods, cc_mod_count) = if region.cc_modulations().is_empty() {
                ([BakedCcMod::EMPTY; AMPEG_MOD_CAP], 0u8)
            } else {
                let baked = bake_cc_mods(region.cc_modulations(), |index| {
                    parsed.modulation_curve(index)
                });
                debug_assert!(
                    baked.len() <= AMPEG_MOD_CAP,
                    "yeban-sfz caps at AMPEG_MOD_CAP"
                );
                let count = baked.len() as u8;
                let mut arr = [BakedCcMod::EMPTY; AMPEG_MOD_CAP];
                for (slot, item) in arr.iter_mut().zip(baked) {
                    *slot = item;
                }
                (arr, count)
            };
            let (var_first, var_count) = if region.var_mods.is_empty() {
                (u16::MAX, 0)
            } else {
                let baked_vars =
                    bake_variable_mods(&region.var_mods, |index| parsed.modulation_curve(index));
                if baked_vars.is_empty() {
                    (u16::MAX, 0)
                } else if var_defs.len().saturating_add(baked_vars.len()) <= usize::from(u16::MAX) {
                    let first = u16::try_from(var_defs.len()).unwrap_or(u16::MAX);
                    let count = u16::try_from(baked_vars.len()).unwrap_or(0);
                    var_defs.extend(baked_vars);
                    (first, count)
                } else {
                    (u16::MAX, 0)
                }
            };

            regions.push(PreparedRegion {
                bend_up_cents: region.bend_up,
                bend_down_cents: region.bend_down,
                key_mask,
                release_key_mask,
                release_vel_mask,
                pan: region.pan,
                position: region.position,
                width: region.width,
                rt_decay: region.rt_decay,
                delay_seconds: region.delay,
                delay_ccs: region.delay_ccs.clone(),
                vel_mask,
                trigger: region.trigger,
                rate_per_note,
                key_crossfade,
                velocity_fade_in,
                velocity_fade_out,
                volume_gain: region.linear_gain(),
                velocity_gain,
                sample_index,
                span: region.playback_span(),
                loop_start: region.loop_start,
                loop_end: region.loop_end,
                loop_mode: region.effective_loop_mode(),
                loop_count: region.loop_count,
                count: region.effective_count(),
                loop_crossfade_frames: seconds_to_frames(region.loop_crossfade, sample_hz),
                ampeg_attack: region.ampeg_attack,
                ampeg_hold: region.ampeg_hold,
                ampeg_decay: region.ampeg_decay,
                ampeg_sustain: region.ampeg_sustain,
                ampeg_release: region.ampeg_release,
                ampeg_delay: region.ampeg_delay,
                ampeg_start: region.ampeg_start,
                ampeg_dynamic: region.ampeg_dynamic,
                var_first,
                var_count,
                cc_mods,
                cc_mod_count,
                amplitude: region.amplitude,
                pitch_eg: pitch_eg_index,
                fileg_eg: fileg_eg_index,
                pitcheg_eg: pitcheg_eg_index,
                lfo_first,
                lfo_count,
                ampeg_vel2: region.ampeg_vel2,
                cc_crossfades,
                cc_crossfade_count: cc_crossfade_count as u16,
                cc_gates: baked_cc_gates,
                cc_gate_count: baked_cc_gate_count,
                keyswitch: region.keyswitch_gate(),
                trigger_by_note: region.trigger_by_note,
                cc_triggers: region.cc_triggers.clone(),
                group: region.group,
                off_by: region.off_by,
                off_mode: region.off_mode,
                off_time: region.effective_off_time(),
                off_curve: region.effective_off_curve(),
                off_shape: region.effective_off_shape(),
                note_polyphony: region.note_polyphony,
                polyphony: region.polyphony,
                direction: region.direction,
                seq_position: region.seq_position,
                seq_length: region.seq_length.max(1),
                lorand: region.lorand,
                hirand: region.hirand,
                offset_random: region.offset_random,
                amp_random_db: region.amp_random,
                amp_keytrack: region.amp_keytrack,
                amp_keycenter: region.amp_keycenter,
                fil_type: region.fil_type,
                cutoff: region.cutoff,
                resonance: region.resonance,
                fil_gain: region.fil_gain,
                fil_keytrack: region.fil_keytrack,
                fil_keycenter: region.fil_keycenter,
                fil_veltrack: region.fil_veltrack,
                fil2_type: region.fil2_type,
                cutoff2: region.cutoff2,
                resonance2: region.resonance2,
                fil2_keytrack: region.fil2_keytrack,
                fil2_keycenter: region.fil2_keycenter,
                fil2_veltrack: region.fil2_veltrack,
                fil2_gain: region.fil2_gain,
                eq: region.eq,
                effect_sends: region.effect_sends,
            });
        }
        (
            regions,
            cc_seeds,
            builtin_silent_regions,
            pitch_egs,
            eg_defs,
            lfo_defs,
            var_defs,
            buses,
        )
    })
}

/// ⭐ **keyswitch 键位并集**（T-FIX-2016973，构造期）：全部声明了 `sw_last`
/// 的区域的 `[sw_lokey, sw_hikey]` 并集。域外按键不更新"最后按下"记录，
/// 与 ARIA 的 keyswitch 音域语义一致。
fn keyswitch_key_mask(regions: &[PreparedRegion]) -> [u64; 2] {
    let mut mask = [0u64; 2];
    for region in regions {
        let gate = region.keyswitch_gate();
        if gate.sw_last.is_none() {
            continue;
        }
        for key in gate.sw_lokey..=gate.sw_hikey {
            mask[usize::from(key) / 64] |= 1u64 << (key % 64);
        }
    }
    mask
}

/// ⭐ **摊平期掩码用的静态门控谓词**（任务单 `#109`）：只判键/力度/通道/
/// `trigger` 事件。CC 门控与 keyswitch 门控（T-FIX-2016973）都是**运行时状态**，
/// 不烘进掩码，触发期动态判定（[`PreparedRegion::cc_gates_ok`] /
/// [`PreparedRegion::keyswitch_ok`]）。
#[inline]
fn static_gates_open(
    region: &Region<'_>,
    note: u8,
    velocity: u8,
    event: yeban_sfz::instrument::TriggerEvent,
) -> bool {
    region.matches_key(note)
        && region.matches_velocity(velocity)
        && region.matches_channel(1)
        && region.trigger.responds_to(event)
}

/// ⭐ 把区域的 CC 门控（`loccN`/`hiccN`）与 CC 触发门
fn merged_cc_gate_slots(region: &Region<'_>) -> ([CcGate; CC_GATE_CAP], u8) {
    if region.cc_triggers.is_empty() {
        return cc_gate_slots(&region.cc_gates);
    }
    let mut merged: Vec<CcGate> = region.cc_gates.clone();
    for trigger in &region.cc_triggers {
        if let Some(existing) = merged.iter_mut().find(|gate| gate.cc == trigger.cc) {
            existing.lo = existing.lo.max(trigger.lo);
            existing.hi = existing.hi.min(trigger.hi);
        } else {
            merged.push(*trigger);
        }
    }
    merged.sort_by_key(|gate| gate.cc);
    cc_gate_slots(&merged)
}

/// ⭐ 把区域归约好的 `loccN`/`hiccN` 门控搬进摊平表的**定长**槽位（任务单 `#109`）。
fn cc_gate_slots(gates: &[CcGate]) -> ([CcGate; CC_GATE_CAP], u8) {
    let mut slots = [INERT_CC_GATE; CC_GATE_CAP];
    for (slot, gate) in slots.iter_mut().zip(gates) {
        *slot = *gate;
    }
    let count = gates.len();
    debug_assert!(
        count <= CC_GATE_CAP,
        "yeban-sfz 的门控按 `u8` CC 号去重、且只收 cc ≤ 127 \
         ⇒ 单区域门控 ≤ {CC_GATE_CAP}"
    );
    (slots, count as u8)
}

/// ⭐ **滤波类型映射**（SFZ 滤波静态族）：`yeban-sfz` 的 [`FilterType`]
fn eq_dsp_bands_from(
    bands: &[EqBand; 3],
    velocity: u8,
    cc: Option<&dyn Fn(u8) -> u8>,
) -> [ThreeBandEqBand; 3] {
    std::array::from_fn(|index| {
        let reading = bands[index].reading(velocity, cc);
        ThreeBandEqBand {
            kind: match reading.kind {
                EqBandType::Peak => ThreeBandEqKind::Peak,
                EqBandType::LowShelf => ThreeBandEqKind::LowShelf,
                EqBandType::HighShelf => ThreeBandEqKind::HighShelf,
            },
            freq_hz: reading.freq_hz,
            bw_octaves: reading.bw_octaves,
            gain_db: reading.gain_db,
            active: reading.active,
        }
    })
}

fn voice_filter_kind(fil_type: FilterType) -> Option<VoiceFilterKind> {
    match fil_type {
        FilterType::Lowpass1p => Some(VoiceFilterKind::Lowpass1p),
        FilterType::Highpass1p => Some(VoiceFilterKind::Highpass1p),
        FilterType::Lowpass2p => Some(VoiceFilterKind::Lowpass2p),
        FilterType::Highpass2p => Some(VoiceFilterKind::Highpass2p),
        FilterType::Bandpass2p => Some(VoiceFilterKind::Bandpass2p),
        FilterType::Bandreject2p => Some(VoiceFilterKind::Bandreject2p),
        FilterType::Allpass1p => Some(VoiceFilterKind::Allpass1p),
        FilterType::Peak2p => Some(VoiceFilterKind::Peak2p),
        FilterType::Lowpass4p => Some(VoiceFilterKind::Lowpass4p),
        FilterType::Highpass4p => Some(VoiceFilterKind::Highpass4p),
        FilterType::Lowpass6p => Some(VoiceFilterKind::Lowpass6p),
        FilterType::Highpass6p => Some(VoiceFilterKind::Highpass6p),
        FilterType::LowShelf => Some(VoiceFilterKind::LowShelf),
        FilterType::HighShelf => Some(VoiceFilterKind::HighShelf),
        FilterType::Peaking => Some(VoiceFilterKind::Peaking),
        FilterType::Bpf1p => Some(VoiceFilterKind::Bandpass1p),
        FilterType::Brf1p => Some(VoiceFilterKind::Bandreject1p),
        FilterType::Lpf2pSv => Some(VoiceFilterKind::Lowpass2pSv),
        FilterType::Hpf2pSv => Some(VoiceFilterKind::Highpass2pSv),
        FilterType::Bpf2pSv => Some(VoiceFilterKind::Bandpass2pSv),
        FilterType::Brf2pSv => Some(VoiceFilterKind::Bandreject2pSv),
        FilterType::Comb => Some(VoiceFilterKind::Comb),
        FilterType::Pink => Some(VoiceFilterKind::Pink),
    }
}

/// ⭐ **滤波类型映射 ＋ 系数配置**（SFZ 滤波静态族）。
fn configured_voice_filter(
    fil_type: FilterType,
    cutoff_hz: f32,
    resonance_db: f32,
    gain_db: f32,
    sample_rate: f32,
) -> VoiceFilter {
    match voice_filter_kind(fil_type) {
        Some(kind) => VoiceFilter::configured(kind, cutoff_hz, resonance_db, gain_db, sample_rate),
        None => VoiceFilter::BYPASSED,
    }
}

/// ⭐ **全仓唯一的逐样本混音循环**（线性插值 ＋ 增益乘加 ＋ 源采样终点 ＋ 幅度包络）。
/// （触发期/构造期/块首定好），⛔ 不在逐样本路径上构造。
pub(crate) struct BusSend<'b> {
    pub targets: [&'b mut [f32]; BUS_COUNT],
    pub sends: [f32; BUS_COUNT],
}

/// ⭐ **本块的谐振是否"活着"**（T-FIX-280）——决定要不要借"0 音分"入口进调谐块。
fn resonance_cc_live(delta_db: f32, last_res_target: f32, base_db: f32) -> bool {
    delta_db != 0.0 || (last_res_target != f32::MAX && last_res_target != base_db)
}

/// ⭐ **本块要写给滤波器的谐振目标**（T-FIX-280）；`None` ＝ 不动谐振
fn resonance_target(
    lfo_res_db: Option<f32>,
    delta_db: f32,
    base_db: f32,
    last_res_target: f32,
) -> Option<f32> {
    match lfo_res_db {
        Some(db) if delta_db == 0.0 => Some(base_db + db),
        Some(db) => Some(base_db + db + delta_db),
        None if delta_db != 0.0 => Some(base_db + delta_db),
        None if last_res_target != f32::MAX && last_res_target != base_db => Some(base_db),
        None => None,
    }
}

/// `mix_span_into` 的可选 DFD 流式读取上下文（实时零分配）。
#[derive(Clone, Copy)]
pub(crate) struct DfdReadCtx<'a> {
    pub(crate) streamer: &'a crate::dfd::DfdStreamer,
    pub(crate) handle: crate::dfd::DfdStreamHandle,
    pub(crate) desc: &'a Arc<crate::dfd::DfdSampleDesc>,
}

/// 向上移调（`rate.abs() > 1.02`）启用抗混叠窗化 sinc 重采样的阈值。
const UPWARD_AA_RATE_THRESHOLD: f32 = 1.02;
/// 抗混叠 Blackman 窗化 sinc 单侧过零点数量（两侧共 8 瓣，阻带抑制 > 58 dB）。
const UPWARD_SINC_LOBES: usize = 4;
/// 一维对称窗化 sinc 查表分辨率（每瓣 256 点，线性插值精度 > 90 dB）。
const UPWARD_SINC_TABLE_LEN: usize = 1024;
/// 极端向上移调时的单侧最大抽头半径，确保实时音频线程 O(1) 有界开销。
const UPWARD_SINC_MAX_HALF_WIDTH: isize = 24;

/// 零堆分配静态一维 Blackman 窗化 sinc 表（`u in [0, UPWARD_SINC_LOBES]`）。
fn upward_sinc_table() -> &'static [f32; UPWARD_SINC_TABLE_LEN + 1] {
    static TABLE: std::sync::OnceLock<[f32; UPWARD_SINC_TABLE_LEN + 1]> =
        std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0.0f32; UPWARD_SINC_TABLE_LEN + 1];
        let lobes = UPWARD_SINC_LOBES as f64;
        let pi = core::f64::consts::PI;
        table[0] = 1.0;
        for (i, slot) in table.iter_mut().enumerate().skip(1) {
            let frac = i as f64 / UPWARD_SINC_TABLE_LEN as f64;
            let u = frac * lobes;
            let pi_u = pi * u;
            let sinc = libm::sin(pi_u) / pi_u;
            let c = libm::cos(pi * frac);
            let c2 = 2.0 * c * c - 1.0;
            let win = 0.42 + 0.5 * c + 0.08 * c2;
            *slot = (sinc * win) as f32;
        }
        table[UPWARD_SINC_TABLE_LEN] = 0.0;
        table
    })
}

/// 向上移调带限 sinc 的截止占源 Nyquist 比例（与诊断口径共用的唯一定义）。
fn upward_bandlimit_cutoff(rate_abs: f32) -> f32 {
    let lobes_f = UPWARD_SINC_LOBES as f32;
    let min_cutoff = lobes_f / UPWARD_SINC_MAX_HALF_WIDTH as f32;
    (SFZ_UPWARD_CUTOFF / rate_abs).clamp(min_cutoff, 0.98)
}

/// 向上移调抗混叠重采样：按 `0.88 / rate_abs` 动态缩放截止频率的 Blackman 窗化 sinc。
#[inline]
fn sample_bandlimited_sinc(
    read_sample: &impl Fn(usize) -> f32,
    index: usize,
    frac: f32,
    last_frame: usize,
    rate_abs: f32,
) -> f32 {
    let lobes_f = UPWARD_SINC_LOBES as f32;
    let cutoff = upward_bandlimit_cutoff(rate_abs);
    let half_w = ((lobes_f / cutoff).ceil() as isize).clamp(2, UPWARD_SINC_MAX_HALF_WIDTH);
    let table = upward_sinc_table();
    let scale_to_idx = cutoff * (UPWARD_SINC_TABLE_LEN as f32 / lobes_f);
    let base = index as isize;
    let last = last_frame as isize;
    let mut acc = 0.0f32;
    let mut weight_sum = 0.0f32;
    for k in -half_w..=half_w {
        let d = (k as f32 - frac).abs();
        let idx_f = d * scale_to_idx;
        if idx_f >= UPWARD_SINC_TABLE_LEN as f32 {
            continue;
        }
        let ti = idx_f as usize;
        let tf = idx_f - ti as f32;
        let w = table[ti] + (table[ti + 1] - table[ti]) * tf;
        let tap_idx = (base + k).clamp(0, last) as usize;
        acc += read_sample(tap_idx) * w;
        weight_sum += w;
    }
    if weight_sum.abs() > 1e-6 {
        acc / weight_sum
    } else {
        read_sample(index.min(last_frame))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mix_span_into<'a, 'b>(
    pcm: &[f32],
    src_channels: usize,
    src_channel: usize,
    dfd: Option<DfdReadCtx<'b>>,
    position: &mut f32,
    rate: f32,
    rate_end: f32,
    gain: f32,
    source_end: u64,
    loop_window: Option<LoopWindow>,
    loop_count: u32,
    loop_crossfade_frames: u32,
    loop_wraps: &mut u32,
    plays_total: u32,
    restart_position: f32,
    plays_done: &mut u32,
    fade: &mut FadeRamp,
    env: &mut Option<EnvRun>,
    filter: &mut VoiceFilter,
    filter2: &mut VoiceFilter,
    eq: &mut ThreeBandEq,
    egs: &mut EgSpan,
    lfos: &mut LfoSpan<'a>,
    filter_base_hz: f32,
    cutoff_delta_hz: f32,
    resonance_delta_db: f32,
    filter2_mod: Filter2Modulation,
    mut bus: Option<&mut BusSend<'_>>,
    onset_age_frames: u64,
    engine_hz: f32,
    out: &mut [f32],
) -> usize {
    filter2_mod.apply(filter2);
    let loop_bounds = loop_window.map(|window| (window.start as f32, window.len() as f32));
    let crossfade_frames = loop_window.map_or(0, |window| loop_crossfade_frames.min(window.len()));
    let crossfade_f = crossfade_frames as f32;
    let inv_crossfade_f = if crossfade_frames > 0 {
        1.0 / crossfade_f
    } else {
        0.0
    };
    let reverse = rate < 0.0;
    let travel_bound = source_end as f32;
    let stride = src_channels.max(1);
    let preload_frames = pcm.len() / stride;
    let frames = dfd.map_or(preload_frames, |ctx| ctx.desc.total_frames());
    let read_sample = |frame_idx: usize| -> f32 {
        if frame_idx < preload_frames {
            pcm[frame_idx * stride + src_channel]
        } else if let Some(ctx) = dfd {
            ctx.streamer
                .read_frame(ctx.handle, ctx.desc, frame_idx, src_channel)
                .unwrap_or(0.0)
        } else {
            0.0
        }
    };
    let tail_clamp = if reverse {
        frames.checked_sub(1)
    } else {
        loop_window
            .filter(|window| window.end as usize == frames)
            .and_then(|_| frames.checked_sub(1))
    };
    let rate_step = if out.is_empty() {
        0.0
    } else {
        (rate_end - rate) / out.len() as f32
    };
    let mut rate_now = rate;
    let lfo_active = !lfos.is_empty();
    let lfo_has_pitch = lfo_active && lfos.has_pitch();
    let mut last_fil_cents_bits: u32 = 0.0_f32.to_bits();
    let mut last_fil_mult: f32 = 1.0;
    let mut last_pitch_cents_bits: u32 = 0.0_f32.to_bits();
    let mut last_pitch_mult: f32 = 1.0;
    let onset_fade_frames =
        if rate.abs() > UPWARD_AA_RATE_THRESHOLD || rate_end.abs() > UPWARD_AA_RATE_THRESHOLD {
            seconds_to_frames(SFZ_ONSET_FADE_SECONDS, engine_hz).max(1)
        } else {
            0
        };
    if dfd.is_none()
        && !reverse
        && loop_bounds.is_none()
        && plays_total <= 1
        && !lfo_active
        && egs.fil.is_none()
        && egs.pitch.is_none()
        && cutoff_delta_hz == 0.0
        && resonance_delta_db == 0.0
        && filter.is_bypassed()
        && filter2.is_bypassed()
        && eq.is_bypassed()
        && !fade.fading
        && fade.gain == 1.0
        && bus.is_none()
        && rate.abs() <= UPWARD_AA_RATE_THRESHOLD
        && rate_end.abs() <= UPWARD_AA_RATE_THRESHOLD
    {
        let max_next = (source_end.min(frames as u64)).min(usize::MAX as u64) as usize;
        let mut pos = *position;
        let mut written = 0usize;
        let last_frame = max_next.saturating_sub(1);
        if let Some(run) = env.as_mut() {
            let abs_base = run.abs_base;
            for slot in out.iter_mut() {
                let index = pos as usize;
                let next = index.saturating_add(1);
                if next >= max_next {
                    break;
                }
                let Some(env_gain) = run.advance(abs_base + written as u64) else {
                    break;
                };
                let frac = pos - index as f32;
                let prev = index.saturating_sub(1);
                let next2 = next.saturating_add(1).min(last_frame);
                let sample = yeban_dsp::math::hermite4(
                    pcm[prev * stride + src_channel],
                    pcm[index * stride + src_channel],
                    pcm[next * stride + src_channel],
                    pcm[next2 * stride + src_channel],
                    frac,
                );
                *slot += sample * gain * env_gain;
                pos += rate_now;
                rate_now += rate_step;
                written += 1;
            }
        } else if stride == 1 && src_channel == 0 {
            for slot in out.iter_mut() {
                let index = pos as usize;
                let next = index.saturating_add(1);
                if next >= max_next {
                    break;
                }
                let frac = pos - index as f32;
                let prev = index.saturating_sub(1);
                let next2 = next.saturating_add(1).min(last_frame);
                let sample =
                    yeban_dsp::math::hermite4(pcm[prev], pcm[index], pcm[next], pcm[next2], frac);
                *slot += sample * gain;
                pos += rate_now;
                rate_now += rate_step;
                written += 1;
            }
        } else {
            for slot in out.iter_mut() {
                let index = pos as usize;
                let next = index.saturating_add(1);
                if next >= max_next {
                    break;
                }
                let frac = pos - index as f32;
                let prev = index.saturating_sub(1);
                let next2 = next.saturating_add(1).min(last_frame);
                let sample = yeban_dsp::math::hermite4(
                    pcm[prev * stride + src_channel],
                    pcm[index * stride + src_channel],
                    pcm[next * stride + src_channel],
                    pcm[next2 * stride + src_channel],
                    frac,
                );
                *slot += sample * gain;
                pos += rate_now;
                rate_now += rate_step;
                written += 1;
            }
        }
        *position = pos;
        return written;
    }
    let mut written = 0usize;
    for slot in out.iter_mut() {
        let abs_frame = env.as_ref().map_or(0, |run| run.abs_base + written as u64);
        if let Some((loop_start, loop_len)) = loop_bounds {
            if reverse {
                if *position < loop_start
                    && (loop_count == 0 || *loop_wraps < loop_count)
                    && env.as_ref().is_none_or(|run| run.may_wrap(abs_frame))
                {
                    *position = loop_start + loop_len - (loop_start - *position) % loop_len;
                    *loop_wraps = loop_wraps.saturating_add(1);
                }
            } else if *position >= loop_start + loop_len
                && (loop_count == 0 || *loop_wraps < loop_count)
                && env.as_ref().is_none_or(|run| run.may_wrap(abs_frame))
            {
                *position = loop_start + (*position - loop_start) % loop_len;
                *loop_wraps = loop_wraps.saturating_add(1);
            }
        }
        let locate = |position: f32| -> (usize, usize, bool) {
            let index = position as usize;
            let next = match tail_clamp {
                Some(last) => index.saturating_add(1).min(last),
                None => index.saturating_add(1),
            };
            let past_source_end = if reverse {
                position <= travel_bound
            } else if tail_clamp.is_some() {
                index as u64 >= source_end
            } else {
                (index as u64).saturating_add(1) >= source_end
            };
            (index, next, past_source_end)
        };
        let (mut index, mut next, mut past_source_end) = locate(*position);
        if past_source_end || next >= frames {
            if past_source_end && *plays_done < plays_total.saturating_sub(1) {
                *plays_done = plays_done.saturating_add(1);
                *position = restart_position;
                (index, next, past_source_end) = locate(*position);
                if past_source_end || next >= frames {
                    break;
                }
            } else {
                break;
            }
        }
        let env_gain = match env.as_mut() {
            Some(run) => match run.advance(abs_frame) {
                Some(level) => level,
                None => break,
            },
            None => 1.0,
        };
        let mut pitch_mult = 1.0f32;
        let mut lfo_gain = 1.0f32;
        let mut lfo_fil_cents: Option<f32> = None;
        let mut lfo_res_db: Option<f32> = None;
        if lfo_active {
            let (p, g, fil_c, res_db) = lfos.advance();
            pitch_mult = p;
            lfo_gain = g;
            lfo_fil_cents = fil_c;
            lfo_res_db = res_db;
        }
        let mut fil_cents: Option<f32> = None;
        if let Some(fil) = egs.fil.as_mut() {
            let level = fil.advance(fil.abs_base() + written as u64);
            fil_cents = Some(level * fil.depth());
        }
        if let Some(c) = lfo_fil_cents {
            fil_cents = Some(fil_cents.unwrap_or(0.0) + c);
        }
        if fil_cents.is_none() && lfo_res_db.is_some() {
            fil_cents = Some(0.0);
        }
        if fil_cents.is_none() && cutoff_delta_hz != 0.0 && filter_base_hz > 0.0 {
            fil_cents = Some(0.0);
        }
        if fil_cents.is_none()
            && resonance_cc_live(
                resonance_delta_db,
                lfos.last_res_target,
                lfos.base_resonance_db,
            )
            && filter_base_hz > 0.0
        {
            fil_cents = Some(0.0);
        }
        if let Some(cents) = fil_cents {
            let internal = if egs.fil.is_some() {
                egs.base_cutoff_hz
            } else {
                lfos.base_cutoff_hz.unwrap_or(0.0)
            };
            let base = if internal > 0.0 {
                internal
            } else {
                filter_base_hz
            };
            if base > 0.0 {
                let cents_bits = cents.to_bits();
                if cents_bits != last_fil_cents_bits {
                    last_fil_cents_bits = cents_bits;
                    last_fil_mult = libm::exp2f(cents / 1200.0);
                }
                let mut target = base * last_fil_mult;
                target += cutoff_delta_hz;
                if target < 0.0 {
                    target = 0.0;
                }
                let last = if let Some(fil) = &egs.fil {
                    fil.last_target()
                } else {
                    lfos.last_target
                };
                let res_target = resonance_target(
                    lfo_res_db,
                    resonance_delta_db,
                    lfos.base_resonance_db,
                    lfos.last_res_target,
                );
                if target != last || res_target.is_some_and(|r| r != lfos.last_res_target) {
                    match res_target {
                        Some(r) => {
                            filter.retune(target, r);
                            lfos.last_res_target = r;
                        }
                        None => filter.retune_cutoff(target),
                    }
                    if let Some(fil) = egs.fil.as_mut() {
                        fil.set_last_target(target);
                    }
                    lfos.last_target = target;
                }
            }
        }
        if let Some(pitch) = egs.pitch.as_mut() {
            let level = pitch.advance(pitch.abs_base() + written as u64);
            let pitch_cents = level * pitch.depth();
            let pitch_cents_bits = pitch_cents.to_bits();
            if pitch_cents_bits != last_pitch_cents_bits {
                last_pitch_cents_bits = pitch_cents_bits;
                last_pitch_mult = libm::exp2f(pitch_cents / 1200.0);
            }
            pitch_mult *= last_pitch_mult;
        }
        let eff_rate_abs = if egs.pitch.is_some() || lfo_has_pitch {
            (rate_now * pitch_mult).abs()
        } else {
            rate_now.abs()
        };
        let frac = *position - index as f32;
        let last_f = frames.saturating_sub(1);
        let sample = if eff_rate_abs > UPWARD_AA_RATE_THRESHOLD {
            sample_bandlimited_sinc(&read_sample, index, frac, last_f, eff_rate_abs)
        } else {
            yeban_dsp::math::hermite4(
                read_sample(index.saturating_sub(1)),
                read_sample(index),
                read_sample(next),
                read_sample(next.saturating_add(1).min(last_f)),
                frac,
            )
        };
        let sample = if crossfade_frames > 0
            && !reverse
            && let Some((loop_start, loop_len)) = loop_bounds
            && *position >= loop_start + loop_len - crossfade_f
            && *position < loop_start + loop_len
            && (loop_count == 0 || *loop_wraps < loop_count)
            && env.as_ref().is_none_or(|run| run.may_wrap(abs_frame))
        {
            let t = (*position - (loop_start + loop_len - crossfade_f)) * inv_crossfade_f;
            let head_pos = *position - loop_len;
            let head_index = head_pos as usize;
            let head_frac = head_pos - head_index as f32;
            let head_next = head_index.saturating_add(1).min(frames.saturating_sub(1));
            let head = if eff_rate_abs > UPWARD_AA_RATE_THRESHOLD {
                sample_bandlimited_sinc(&read_sample, head_index, head_frac, last_f, eff_rate_abs)
            } else {
                yeban_dsp::math::hermite4(
                    read_sample(head_index.saturating_sub(1)),
                    read_sample(head_index),
                    read_sample(head_next),
                    read_sample(head_next.saturating_add(1).min(last_f)),
                    head_frac,
                )
            };
            sample * libm::sqrtf(1.0 - t) + head * libm::sqrtf(t)
        } else {
            sample
        };
        let sample = if crossfade_frames > 0
            && reverse
            && let Some((loop_start, loop_len)) = loop_bounds
            && *position >= loop_start
            && *position <= loop_start + crossfade_f
            && (loop_count == 0 || *loop_wraps < loop_count)
            && env.as_ref().is_none_or(|run| run.may_wrap(abs_frame))
        {
            let t = (loop_start + crossfade_f - *position) * inv_crossfade_f;
            let tail_pos = (*position + loop_len).min(frames.saturating_sub(1) as f32);
            let tail_index = tail_pos as usize;
            let tail_frac = tail_pos - tail_index as f32;
            let tail_next = tail_index.saturating_add(1).min(frames.saturating_sub(1));
            let tail = if eff_rate_abs > UPWARD_AA_RATE_THRESHOLD {
                sample_bandlimited_sinc(&read_sample, tail_index, tail_frac, last_f, eff_rate_abs)
            } else {
                yeban_dsp::math::hermite4(
                    read_sample(tail_index.saturating_sub(1)),
                    read_sample(tail_index),
                    read_sample(tail_next),
                    read_sample(tail_next.saturating_add(1).min(last_f)),
                    tail_frac,
                )
            };
            sample * libm::sqrtf(1.0 - t) + tail * libm::sqrtf(t)
        } else {
            sample
        };
        let onset_gain = if onset_fade_frames == 0 {
            1.0
        } else {
            onset_fade_gain(
                onset_age_frames.saturating_add(written as u64),
                onset_fade_frames,
            )
        };
        let voice_out = eq.process(filter2.process(filter.process(sample)))
            * gain
            * fade.gain
            * env_gain
            * lfo_gain
            * onset_gain;
        *slot += voice_out;
        if let Some(bus) = bus.as_deref_mut() {
            for (target, send) in bus.targets.iter_mut().zip(bus.sends.iter()) {
                if *send == 0.0 {
                    continue;
                }
                if let Some(bus_slot) = target.get_mut(written) {
                    *bus_slot += voice_out * *send;
                }
            }
        }
        if egs.pitch.is_some() || lfo_has_pitch {
            *position += rate_now * pitch_mult;
        } else {
            *position += rate_now;
        }
        rate_now += rate_step;
        written += 1;
        if fade.fading && !fade.advance() {
            break;
        }
    }
    written
}

/// ⭐ **一条轨的"待摊平"SFZ 绑定**：只带路径、**零运行时对象**（任务单 `#78`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSfz {
    /// 采样器定义文件路径（逐字留痕；见本类型的模块级说明）。
    path: String,
    /// ⭐ 阶段 2：手动八度覆盖（半音；`SamplerBinding::effective_octave_override`
    octave_override: Option<i32>,
}

impl PendingSfz {
    /// 从一个路径建（控制侧投影用：把 `TrackV3.sampler.path` 原样搬过来）。
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            octave_override: None,
        }
    }

    /// ⭐ 从路径 + 八度覆盖建（快照投影用，见 `EngineSnapshot::from_project`）。
    #[must_use]
    pub fn with_octave_override(path: impl Into<String>, octave_override: Option<i32>) -> Self {
        Self {
            path: path.into(),
            octave_override,
        }
    }

    /// 路径（**逐字**，⛔ 未被规范化）。
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// 手动八度覆盖（半音；`None` ＝ 未设）。
    #[must_use]
    pub fn octave_override(&self) -> Option<i32> {
        self.octave_override
    }
}

/// ✂️ **一条轨的 SFZ 投影**：控制侧构造期建好、实时侧只读。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzPlan {
    /// 重数据：摊平后的区域表 ＋ PCM（控制侧构造、实时侧只读）。
    prepared: PreparedSfz,
}

impl SfzPlan {
    /// 控制侧摊平（**允许分配**）：见 [`PreparedSfz::prepare`] 的口径（**单样本广播**）。
    pub fn prepare(
        instrument: &SfzInstrument,
        source: &InMemorySample,
        engine_hz: f32,
    ) -> Result<Self, SfzError> {
        Ok(Self {
            prepared: PreparedSfz::prepare(instrument, source, engine_hz)?,
        })
    }

    /// ⭐ **控制侧多采样摊平**：把 `[(sample_path, 已解码样本)]` 交给
    pub fn prepare_with_samples(
        instrument: &SfzInstrument,
        samples: &[(String, InMemorySample)],
        engine_hz: f32,
    ) -> Result<Self, SfzError> {
        Ok(Self {
            prepared: PreparedSfz::prepare_with_samples(instrument, samples, engine_hz)?,
        })
    }

    /// 从**已经摊平**的表直接建（控制侧；判据与"摊平与控制侧分离"的场景用）。
    #[must_use]
    pub const fn from_prepared(prepared: PreparedSfz) -> Self {
        Self { prepared }
    }

    /// 实时侧只读的摊平表 —— `SynthEngine::render_track` 的 `sfz` 参数就是它。
    #[must_use]
    pub const fn prepared(&self) -> &PreparedSfz {
        &self.prepared
    }

    /// 区域数（控制侧读数）。
    #[must_use]
    pub fn region_count(&self) -> usize {
        self.prepared.region_count()
    }

    /// 摊平占用的**内存字节数**（读数用：区域表 ＋ **全部**样本 PCM ＋ 样本路径文本）。
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        self.prepared.memory_bytes()
    }

    /// ⭐ **逐项字节读数**（转交 [`PreparedSfz::byte_usage`]：区域表 ／ PCM ／ 路径文本）。
    #[must_use]
    pub fn byte_usage(&self) -> SfzByteUsage {
        self.prepared.byte_usage()
    }

    /// ⭐ **字节预算判据**（转交 [`PreparedSfz::budget_overrun`]）。
    #[must_use]
    pub fn budget_overrun(&self, budget: &SfzByteBudget) -> SfzBudgetOverrun {
        self.prepared.budget_overrun(budget)
    }
}

/// 掩码里**第一个置位**的下标（`[u64; 2]` 的低半在前）⇒ `0..=127`；全 0 时 `None`。
fn first_set_bit(mask: &[u64; 2]) -> Option<u8> {
    for (half, word) in mask.iter().enumerate() {
        if *word != 0 {
            let bit = word.trailing_zeros() as usize;
            return u8::try_from(half * 64 + bit).ok();
        }
    }
    None
}

#[cfg(test)]
mod upward_pitch_aa_tests {
    use super::*;
    use std::sync::Arc;
    use yeban_sfz::parser::ParseLimits;

    fn prepared_sine_sfz(freq: f32, frames: usize) -> PreparedSfz {
        let sr = 48_000.0_f32;
        let pcm: Vec<f32> = (0..frames)
            .map(|i| 0.5 * (core::f32::consts::TAU * freq * i as f32 / sr).sin())
            .collect();
        let sample = InMemorySample {
            pcm: Arc::new(pcm),
            channels: 1,
            sample_hz: sr,
            loop_points: None,
            dfd: None,
        };
        let sfz = "<region> sample=test.wav pitch_keycenter=60 lokey=0 hikey=127\n";
        let inst = SfzInstrument::load(sfz.to_owned(), &ParseLimits::default()).expect("parse");
        PreparedSfz::prepare(&inst, &sample, sr).expect("prepare")
    }

    #[test]
    fn upward_pitch_bandlimit_findings_flag_high_frequency_samples_only() {
        let scheduled = [(72u8, 127u8), (84, 127), (96, 127)];
        let prepared_15k = prepared_sine_sfz(15_000.0, 240_000);
        let findings = prepared_15k.bandlimit_findings(&scheduled);
        assert_eq!(
            findings.len(),
            3,
            "15 kHz x2/x4/x8 should all be reported: {findings:?}"
        );
        for (note, ratio) in [(72u8, 2.0f32), (84, 4.0), (96, 8.0)] {
            let finding = findings
                .iter()
                .find(|finding| finding.note == note)
                .expect("each triggered note must be present");
            assert!((finding.pitch_ratio - ratio).abs() < 1e-3);
            assert!(finding.attenuated_energy_fraction > 0.5);
            assert!(finding.cutoff_hz > 0.0 && finding.cutoff_hz < 24_000.0);
            assert_eq!(finding.sample_hz, 48_000.0);
        }

        let prepared_10k = prepared_sine_sfz(10_000.0, 240_000);
        let findings_10k = prepared_10k.bandlimit_findings(&scheduled);
        assert!(
            !findings_10k.iter().any(|finding| finding.note == 72),
            "10 kHz x2 cutoff fraction is below threshold: {findings_10k:?}"
        );
        assert!(findings_10k.iter().any(|finding| finding.note == 84));
        assert!(findings_10k.iter().any(|finding| finding.note == 96));

        let prepared_1k = prepared_sine_sfz(1_000.0, 240_000);
        assert!(
            prepared_1k.bandlimit_findings(&scheduled).is_empty(),
            "normal 1 kHz sample must not report band-limit findings"
        );
    }

    #[test]
    fn upward_pitch_bandlimited_onset_click_suppressed() {
        // Long sample keeps sample-end truncation far beyond the render window.
        for freq in [10_000.0_f32, 15_000.0_f32] {
            let prepared = prepared_sine_sfz(freq, 240_000);
            for note in [84u8, 96u8] {
                let mut out = vec![0.0_f32; 8192];
                let written = prepared.render_block_into(note, 127, &mut out);
                assert_eq!(written, out.len());
                let peak = out.iter().fold(0.0_f32, |max, &x| max.max(x.abs()));
                assert!(
                    peak <= 0.01,
                    "freq={freq} note={note} onset peak should be suppressed (got {peak:.5})"
                );
            }
        }
        let normal = prepared_sine_sfz(1_000.0, 240_000);
        let mut out = vec![0.0_f32; 8192];
        normal.render_block_into(72, 127, &mut out);
        let rms = (out
            .iter()
            .map(|&x| f64::from(x) * f64::from(x))
            .sum::<f64>()
            / out.len() as f64)
            .sqrt();
        assert!(
            rms > 0.15,
            "normal 1 kHz x2 audio must remain audible (rms={rms:.4})"
        );
    }

    #[test]
    fn upward_pitch_shift_suppresses_nyquist_aliasing() {
        let sr = 48_000.0_f32;
        let frames = 8192usize;
        let mut pcm = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / sr;
            // 1 kHz passband tone + 18 kHz tone (at +12st / 2x speed, 18 kHz -> 36 kHz,
            // which would fold back to 12 kHz without bandlimited anti-aliasing).
            let s = 0.5 * (core::f32::consts::TAU * 1_000.0 * t).sin()
                + 0.5 * (core::f32::consts::TAU * 18_000.0 * t).sin();
            pcm.push(s);
        }
        let sample = InMemorySample {
            pcm: Arc::new(pcm),
            channels: 1,
            sample_hz: sr,
            loop_points: None,
            dfd: None,
        };
        let sfz = "<region> sample=test.wav pitch_keycenter=60 lokey=48 hikey=84
";
        let inst = SfzInstrument::load(sfz.to_owned(), &ParseLimits::default()).expect("parse");
        let prepared = PreparedSfz::prepare(&inst, &sample, sr).expect("prepare");

        // Trigger +12 semitones (MIDI 72, rate = 2.0)
        let out_frames = 2048usize;
        let mut out = vec![0.0_f32; out_frames];
        let written = prepared.render_block_into(72, 127, &mut out);
        assert_eq!(written, out_frames);

        // Measure DFT magnitude on steady-state window [512..1536]
        let slice = &out[512..1536];
        let n = slice.len() as f64;
        let dft_mag = |freq_hz: f64| -> f64 {
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            for (i, &x) in slice.iter().enumerate() {
                let phase = core::f64::consts::TAU * freq_hz * (i as f64) / f64::from(sr);
                re += f64::from(x) * phase.cos();
                im -= f64::from(x) * phase.sin();
            }
            2.0 * (re * re + im * im).sqrt() / n
        };

        let passband_2k = dft_mag(2_000.0);
        let alias_12k = dft_mag(12_000.0);
        let suppression_db = 20.0 * (passband_2k / alias_12k.max(1e-12)).log10();
        assert!(
            passband_2k > 0.35,
            "passband 2 kHz tone should be preserved (got {passband_2k})"
        );
        assert!(
            suppression_db > 40.0,
            "18 kHz -> 12 kHz alias image should be suppressed by >40 dB (got {suppression_db:.2} dB, pass={passband_2k:.4}, alias={alias_12k:.6})"
        );
    }
}
