//! **实时**音频片段（`ClipContent::Audio`）的引擎侧适配层（任务单 `#135`）。
//!
//! ## 为什么需要它
//!
//! `EngineSnapshot::from_project` 的 [`crate::snapshot`] 投影此前把
//! `ClipContent::Audio` **整体跳过**（登记原文见 `snapshot.rs` 的
//! `project_schedules` 第 5 条与 `synth.rs` 模块文档 §4）⇒ 实时走带里音频摆放
//! **全程静音**。`#134` 只在**离线**渲染（`yeban-app` 的
//! `render_project_f32_with_assets` → `audio_clip::AudioClipSource`）里接通了它。
//! 本模块把同一条语义搬到**实时侧**，并**不复制**离线实现的任何代码：它只依赖
//! tick → 样本换算（[`crate::synth::samples_per_tick`] /
//! [`crate::synth::tick_to_sample`]，算式与 `round` 的唯一实现自 `#247` 起在
//! [`yeban_model::time_math::ticks_to_frames`]）与轨增益门
//! （[`crate::synth::track_gain_scale`]）。
//!
//! ## 形状（⭐ 本单的核心裁决）
//!
//! ```text
//! 控制线程（构造期，允许分配/读盘/解码）        音频线程（每量子，零分配）
//! ─────────────────────────────────────       ─────────────────────────────
//! project.tracks[].clips[]                     transport.position_frames()
//!   │  muted ⇒ 跳过                                   │  绝对帧，走带唯一时钟
//!   ├─ start/end（tick → 帧，四舍五入）               │
//!   ├─ gain = clip_gain_db × 轨增益门                 ▼
//!   └─ asset 哈希 ──► [AudioClipSpan]        mix_into(schedule, block_start, out)
//!                         │                     span.start ≤ 绝对帧 < span.end
//!                         │                       ⇒ 素材帧 = 绝对帧 − span.start
//!                         │                                   + span.source_offset
//!                         └► Option<Arc<AudioPcm>>  ⇒ out[frame] += pcm[素材帧] × gain
//! ```
//!
//! 三个决定：
//!
//! 1. **PCM 进快照**（`Arc<[f32]>`，交织 f32）：实时回调里**不读文件、不解码**
//!    ⇒ 零 I/O 与零分配都按构造成立。`AudioPcm` 自己是 32 B（`Arc<[f32]>` 16 ＋
//!    `frames` 8 ＋ `sample_rate` 4 ＋ `channels` 2 ＋ 2 填充），每个 span 只多一个
//!    **8 B 的细指针**（`Option<Arc<AudioPcm>>`，`None` 走 niche）；PCM 本体按
//!    `4 B / 帧`计，同一份素材被多个摆放共享（构造期一次 `Arc` 克隆）。
//! 2. **没有逐样本游标**：`span.start` 是**绝对帧**，播放位置由走带的绝对帧
//!    **导出** ⇒ [`crate::rt::EngineRuntime`] **一个字节都不增长**（判据见
//!    `tests/rt_new_boxed.rs` 的 180144 B 与 `tests/sfz_instrument.rs` 的 S9）。
//!    定位（`SeekTicks`）/暂停恢复/换快照因此**自动正确**：不存在会陈旧的游标。
//! 3. **声道口径与离线一致**：实时逐轨暂存是立体声对
//!    （[`crate::rt`] 的 `track_scratch` / `track_scratch_r`）⇒ 单声道素材同值写
//!    左右，立体声素材左/右分别累加，⛔ 不再先折成 `(L + R) / 2`。其余声道数
//!    在注入期**拒绝**并如实报错（⛔ 不悄悄丢声道）。
//!
//! ## 本模块**没有**做的（如实登记）
//!
//! - **不重采样**：素材采样率与快照不一致 ⇒ [`AudioClipError::SampleRateMismatch`]，
//!   注入被拒（与 `yeban-app` 离线路径"采样率不符就跳过并报告"同一条纪律；
//!   重采样是 `yeban-decode` 的活，引擎⛔ 不引它）。
//! - **不展开 `loop_config`**：一个摆放只播一遍（与 `synth.rs` 模块文档 §4 的
//!   "没有循环片段展开"同一条口径）。
//! - ⭐ ⭐ **追加修订段（任务单 `#246`，台账第 278 条：⛔ 不改上一条原文）**：上一条
//!   描述的是 `#246` 之前的事实，现仍逐字保留。自 `#246` 起循环语义已由
//!   [ADR-0010] D1–D3 落定并**下移到 `yeban-model`**（`ClipPlacement::loop_repeat` /
//!   `note_copies`）；MIDI 音符一侧已由 [`crate::snapshot`] 按它展开。⚠ **本模块的
//!   音频路径仍不展开** —— [ADR-0010] D4 的 `source_offset`（按遍指向素材内的循环
//!   区间）引擎侧不存在，音频循环是二期工作，不是本票的语义。
//! - ⭐ ⭐ **追加修订段（任务单 `#249` / `[ADR-0010 D4]`：⛔ 不改上两条原文）**：上一条
//!   描述的是 `#249` 之前的事实，现仍逐字保留。自 `#249` 起 `AudioClipSpan` 带
//!   [`AudioClipSpan::source_offset`]，[`project_audio_clips`] 用**与 MCP、app 同一份**
//!   [`yeban_model::ClipPlacement::loop_repeat`] 按遍展开，[`mix_into`] 读
//!   `素材帧 = 绝对帧 − span.start + span.source_offset` ⇒ 实时监听里音频片段**真的循环**。
//!   非循环 / `end >= duration` / `loop_config.enabled == false` 的工程仍只产生一个
//!   未裁剪/旧工程的 `source_offset == 0` 的 span ⇒ 与展开之前**逐位相同**。
//! - ✅ **声相在 `pan == 0` 时与离线路径同一条**（任务单 `#300` 修好；修前差 −3.01 dB）：
//!   离线 `yeban-app::audio_clip` 在 `pan == 0.0` 时用 `(gain, gain)`（单位增益），
//!   引擎的**逐轨混音**现在对**所有**音源（含 MIDI 与音频片段）也走
//!   [`centered_pan_gains`](crate::mixer::centered_pan_gains) ⇒ `pan == 0` 逐位 `(1, 1)`，
//!   `pan != 0` 仍走等功率曲线（与修前逐位相同）。修前的 −3.0103 dB 差由
//!   `crates/yeban-app/tests/neutral_pan_leg.rs` 量出并已在本单对齐（`#299` 登记）。
//! - **不读盘**：`from_project` 只能把摆放投影成"带资产哈希、**没有** PCM 的 span"
//!   （与 SFZ 的 `PendingSfz` 同款分工）⇒ 控制侧拿到解码后的 PCM 后调
//!   [`crate::snapshot::EngineSnapshot::with_audio_asset`] 注入。
//!
//! ## 实时约束（[MUST-GATE-001] / AGENTS.md 红线 7）
//!
//! [`mix_into`] 里只有整数比较、切片下标与乘加：**⛔ 无分配、⛔ 无释放、⛔ 无锁、
//! ⛔ 无 I/O、⛔ 无超越函数**。运行期由 `tests/rt_zero_alloc.rs` 的音频片段场景
//! （四元组读数）与 `tests/audio_clip_render.rs` 的判据钉住。

use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;
use yeban_model::clip_fade::{ClipFadeInterval, ClipFadeWindow, plan_fade_windows};
use yeban_model::time_math::TempoMap;
use yeban_model::{AssetHash, AudioClipTransform, ClipContent, EntityId, YebanProjectV1};

use crate::synth::{TickTimebase, track_gain, track_gain_scale};

/// 实时音频片段的**注入/形状**错误（全部发生在**控制线程**的构造期）。
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum AudioClipError {
    /// 素材采样率与快照采样率不一致（引擎不重采样，⛔ 也不改标签）。
    #[error(
        "audio PCM sample rate {pcm_rate} Hz does not match the snapshot rate {snapshot_rate} Hz"
    )]
    SampleRateMismatch {
        /// 素材自身的采样率 (Hz)。
        pcm_rate: u32,
        /// 快照（工程）的采样率 (Hz)。
        snapshot_rate: u32,
    },
    /// 声道数不是 1（单声道）或 2（立体声）。
    #[error("audio PCM channel count {0} is neither 1 (mono) nor 2 (stereo)")]
    UnsupportedChannels(u16),
    /// 交织样本数不是声道数的整数倍（半帧 ⇒ 长度公式不成立）。
    #[error("audio PCM has {samples} interleaved samples, not a multiple of {channels} channels")]
    RaggedInterleaved {
        /// 交织样本总数。
        samples: usize,
        /// 声道数。
        channels: u16,
    },
    /// 弹性拉伸/音高移动的离线渲染失败（控制线程注入时发生）。
    #[error("audio clip transform failed: {0}")]
    AudioTransform(String),
}

/// 一份**已解码、已归一化**的实时素材 PCM（交织 `f32`）。
///
/// 由**控制线程**在构造期建好，经
/// [`EngineSnapshot::with_audio_asset`](crate::snapshot::EngineSnapshot::with_audio_asset)
/// 注入快照；音频线程只**读**它（`Arc<[f32]>` 的 `Deref`，不改引用计数 ⇒ 零分配）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioPcm {
    /// 交织样本（`[-1, 1]` 归一化；声道布局见 [`Self::channels`]）。
    samples: Arc<[f32]>,
    /// 素材原始声道数（本模块只接受 1 / 2，见 [`AudioClipError::UnsupportedChannels`]）。
    channels: u16,
    /// 素材采样率 (Hz)——必须等于快照采样率（[`AudioClipError::SampleRateMismatch`]）。
    sample_rate: u32,
    /// 帧数（＝ `samples.len() / channels`，构造期算一次）。
    frames: u64,
}

impl AudioPcm {
    /// 包装一份交织 PCM。
    ///
    /// # Errors
    ///
    /// - [`AudioClipError::UnsupportedChannels`]：`channels` 不是 1 或 2；
    /// - [`AudioClipError::RaggedInterleaved`]：`samples.len()` 不是 `channels` 的整数倍。
    ///
    /// ⚠ **不**在构造期比对采样率（那需要快照的采样率）—— 那条比对在
    /// [`EngineSnapshot::with_audio_asset`](crate::snapshot::EngineSnapshot::with_audio_asset)
    /// 里做。
    pub fn new(
        samples: Arc<[f32]>,
        channels: u16,
        sample_rate: u32,
    ) -> Result<Self, AudioClipError> {
        if channels != 1 && channels != 2 {
            return Err(AudioClipError::UnsupportedChannels(channels));
        }
        let channels_usize = usize::from(channels);
        if !samples.len().is_multiple_of(channels_usize) {
            return Err(AudioClipError::RaggedInterleaved {
                samples: samples.len(),
                channels,
            });
        }
        let frames = u64::try_from(samples.len() / channels_usize).unwrap_or(u64::MAX);
        Ok(Self {
            samples,
            channels,
            sample_rate,
            frames,
        })
    }

    /// 交织样本（音频线程只读它）。
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// 素材声道数（1 或 2）。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 素材采样率 (Hz)。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 帧数（`samples.len() / channels`）。
    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.frames
    }
}

/// 一个音频摆放投影成的**绝对帧区间 + 增益 + 素材**。
///
/// `pcm` 为 `None` 表示"控制侧还没注入这份素材的 PCM" ⇒ 实时侧**跳过**该 span
/// （与 SFZ 的 `PendingSfz` 同一个分工：快照携带事实，重数据由控制侧补）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioClipSpan {
    /// 起始帧（含；绝对帧 = 走带 `position_frames` 的同一根时钟）。
    start: u64,
    /// 结束帧（不含；恒 `> start`）。
    end: u64,
    /// 单声道增益（`clip_gain_db → 线性` × 轨增益门；声相由逐轨混音的后续一级施加）。
    gain: f32,
    /// 内容寻址的素材哈希（注入时按它匹配）。
    asset: AssetHash,
    /// 已注入的 PCM（共享；`None` ＝ 尚未注入 ⇒ 静音）。
    pcm: Option<Arc<AudioPcm>>,
    /// T-FIX-374：本摆放的等功率淡入淡出窗口（绝对帧）。
    ///
    /// `None` ⇒ 渲染循环里一次乘法都不增加，旧工程逐字节不变。
    fade_window: Option<Arc<ClipFadeWindow>>,
    /// 本 span 从素材的**第几帧**开始读（`#249` / `[ADR-0010 D4]`）。
    ///
    /// 未被裁剪的摆放 / 旧工程恒为 `0` ⇒ 与加本字段之前**逐位相同**；循环展开后
    /// 每一遍都从「素材内起点 + 循环区间相对摆放起点的帧数」读（见
    /// [`project_audio_clips`]）。
    source_offset: u64,
    /// 本摆放所属音频片段的弹性参数（控制线程注入时按它选择已渲染 PCM）。
    ///
    /// `source_offset` 已经按 `stretch_ratio` 换算到**变换后 PCM** 的帧坐标；
    /// 实时循环不再做比例运算，只读整数下标。
    transform: AudioClipTransform,
}

impl AudioClipSpan {
    /// 起始帧（含）。
    #[must_use]
    pub const fn start(&self) -> u64 {
        self.start
    }

    /// 结束帧（不含）。
    #[must_use]
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// 单声道增益（声相之前）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 本 span 的等功率淡入淡出窗口（T-FIX-374；`None` = 无 fade）。
    #[must_use]
    pub fn fade_window(&self) -> Option<&ClipFadeWindow> {
        self.fade_window.as_deref()
    }

    /// 引用的素材哈希。
    #[must_use]
    pub const fn asset(&self) -> &AssetHash {
        &self.asset
    }

    /// 本 span 的弹性参数（恒等默认；旧工程为 `1.0 / 0.0`）。
    #[must_use]
    pub const fn transform(&self) -> AudioClipTransform {
        self.transform
    }

    /// 本 span 从素材的第几帧开始读（`#249`；未裁剪/旧工程为 `0`）。
    #[must_use]
    pub const fn source_offset(&self) -> u64 {
        self.source_offset
    }

    /// 已注入的 PCM（`None` ＝ 尚未注入）。
    #[must_use]
    pub fn pcm(&self) -> Option<&AudioPcm> {
        self.pcm.as_deref()
    }

    /// 本 span 是否有 PCM（判据用来数"真的可发声的摆放"）。
    #[must_use]
    pub const fn has_pcm(&self) -> bool {
        self.pcm.is_some()
    }
}

/// 单条轨道音频 span 的容量上限（条）。
///
/// 与 [`crate::synth::MAX_NOTES_PER_TRACK`] 同量级：一个 1 tick 循环配数小时
/// 片段会在投影期展开成百万级 span；超过上限的 span **不物化**，只计入
/// [`AudioClipSchedule::dropped_spans`]（T-FIX-247）。
pub const MAX_AUDIO_SPANS_PER_TRACK: usize = 8192;

/// 一条轨道的音频摆放表（`BTreeMap` 的值；⛔ 不含路由/电平语义）。
///
/// `spans` 已按 `(start, end, gain 位型)` 全序排好（[ARCH-DET-002]：浮点加法不满足
/// 结合律 ⇒ 同一素材的多个摆放必须有**确定的**累加顺序，与离线路径同一条口径）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioClipSchedule {
    /// span（一个摆放可以展开成多遍；非循环摆放是 1:1）。
    spans: Vec<AudioClipSpan>,
    /// 产生这些 span 的**摆放数**（`#249` 的读数口径，与 [`Self::len`] 分开）。
    ///
    /// 循环展开后一个摆放 ⇒ N 个 span；报告里的"摆放数"仍读这个字段，
    /// ⛔ 不能拿 `spans.len()` 冒充（`#241` 在 MCP 的 `audioClips` 上踩过同一坑）。
    placements: usize,
    /// 因 [`MAX_AUDIO_SPANS_PER_TRACK`] 容量上限而没有物化的 span 数
    /// （T-FIX-247；构造期计数）。
    dropped_spans: usize,
    /// 已注入 **2 声道** PCM 的 span 数（T-FIX-574）。控制线程在
    /// [`Self::attach_pcm`] 后重算；实时侧只读它决定是否开左右两条暂存。
    stereo_spans: usize,
}

impl AudioClipSchedule {
    /// 全部 span（全序）。
    #[must_use]
    pub fn spans(&self) -> &[AudioClipSpan] {
        &self.spans
    }

    /// 因单轨容量上限而没有物化的 span 数（T-FIX-247）。
    #[must_use]
    pub const fn dropped_spans(&self) -> usize {
        self.dropped_spans
    }

    /// **span 条数**（循环展开后可能多于摆放数）。
    ///
    /// ⚠ 与 [`Self::placements`] 是两个口径：前者数的是搬进混音的区间，
    /// 后者数的是工程里的摆放。
    #[must_use]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// 产生本表全部 span 的**摆放数**（`#249`；⛔ 不随循环展开增长）。
    #[must_use]
    pub const fn placements(&self) -> usize {
        self.placements
    }

    /// 是否一个摆放都没有。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// 已注入 PCM 的摆放条数。
    #[must_use]
    pub fn pcm_spans(&self) -> usize {
        self.spans.iter().filter(|span| span.has_pcm()).count()
    }

    /// 是否有任一条已注入 PCM 的 span 是 2 声道（T-FIX-574）。
    ///
    /// 实时侧只读这个计数：`false` ⇒ 仍走原单声道通路（逐位不变）；
    /// `true` ⇒ 本轨声源必须按左右两条暂存累加。
    #[must_use]
    pub const fn has_stereo_pcm(&self) -> bool {
        self.stereo_spans > 0
    }

    /// 把 `asset` 匹配的摆放接上 `pcm`（**控制线程**；`Arc` 克隆只在这里发生）。
    ///
    /// 返回**真的接上**的摆放条数（判据/报告读它，⛔ 不静默）。
    pub fn attach_pcm(&mut self, asset: &AssetHash, pcm: &Arc<AudioPcm>) -> usize {
        // 旧入口只用于恒等片段（判据/夹具）；非恒等走下面可失败的那一条。
        self.attach_pcm_transformed(asset, pcm).unwrap_or(0)
    }

    /// 与 [`Self::attach_pcm`] 相同，但按每条 span 的 [`AudioClipTransform`]
    /// 在控制线程渲染出变换后的 PCM；恒等参数直接共享原 PCM（逐位不变）。
    ///
    /// 同一 `(asset, stretch, pitch)` 只渲染一次（本轨内缓存）；渲染失败
    /// **整体返回错误**，不静默接半份。
    ///
    /// # Errors
    ///
    /// [`AudioClipError::AudioTransform`]：`yeban-dsp` 的弹性渲染拒绝该输入
    /// （形状/值域/输出长度）。
    pub fn attach_pcm_transformed(
        &mut self,
        asset: &AssetHash,
        pcm: &Arc<AudioPcm>,
    ) -> Result<usize, AudioClipError> {
        let mut cache: BTreeMap<(u32, u32), Arc<AudioPcm>> = BTreeMap::new();
        let mut attached = 0usize;
        for span in &mut self.spans {
            if span.asset != *asset {
                continue;
            }
            let transform = span.transform;
            let selected = if transform.is_identity() {
                Arc::clone(pcm)
            } else {
                let key = (
                    transform.stretch_ratio.to_bits(),
                    transform.pitch_shift_cents.to_bits(),
                );
                if let Some(cached) = cache.get(&key) {
                    Arc::clone(cached)
                } else {
                    let samples = yeban_dsp::audio_clip_transform::render_transformed_pcm(
                        pcm.samples(),
                        pcm.channels(),
                        pcm.sample_rate(),
                        transform.stretch_ratio,
                        transform.pitch_shift_cents,
                    )
                    .map_err(|error| AudioClipError::AudioTransform(error.to_string()))?;
                    let transformed = Arc::new(AudioPcm::new(
                        Arc::from(samples),
                        pcm.channels(),
                        pcm.sample_rate(),
                    )?);
                    cache.insert(key, Arc::clone(&transformed));
                    transformed
                }
            };
            span.pcm = Some(selected);
            attached = attached.saturating_add(1);
        }
        self.stereo_spans = self
            .spans
            .iter()
            .filter(|span| span.pcm.as_deref().is_some_and(|pcm| pcm.channels() == 2))
            .count();
        Ok(attached)
    }
}

/// 把工程的 `ClipContent::Audio` 摆放投影成"每轨一份绝对帧区间表"（**控制线程**）。
///
/// 口径逐条对齐 `yeban-app::audio_clip` 的离线实现：
///
/// | 维度 | 口径 |
/// | :--- | :--- |
/// | 帧区间 | `[tick_to_sample(start), tick_to_sample(start + max(duration, 1)))`，四舍五入，终点至少 `start + 1` |
/// | 循环展开 | 用**模型层唯一那份** [`yeban_model::ClipPlacement::loop_repeat`]（`[ADR-0010 D4]`）：一个摆放展开成 pickup（若有）＋ N 遍循环区间，每遍的 [`AudioClipSpan::source_offset`] 指向素材里的循环区间起点 |
/// | 硬切 | 摆放时值之外不加（素材更长就截断、更短就留静音尾巴）；每一遍裁到循环区间末端 |
/// | 增益 | `track_gain(clip.gain_db) × track_gain_scale(mute, solo, solo_safe, any_solo, volume_db)`（**单一来源**：与声部槽同一函数） |
/// | 静音摆放 | `placement.muted` ⇒ 不进表（与离线一致） |
/// | 排序 | `(start, end, source_offset, gain 位型)` 全序 ⇒ 累加顺序确定 [ARCH-DET-002] |
/// | 声道 | 单声道直读；立体声 `(L+R)/2`（见 [`mix_into`]） |
/// | 读数 | [`AudioClipSchedule::len`] = span 数；[`AudioClipSchedule::placements`] = **摆放数**（⛔ 两个口径不混） |
/// | 容量 | 单轨最多物化 [`MAX_AUDIO_SPANS_PER_TRACK`] 个 span；超出部分只计入 [`AudioClipSchedule::dropped_spans`]，不 push（T-FIX-247） |
///
/// ⚠ **只收录非空的轨**：一条音频摆放都没有的工程得到**空表** ⇒ 实时侧整段跳过
/// ⇒ 输出与接线前**逐位相同**。
/// 按弹性拉伸比缩放一个帧数，四舍五入、且至少 1 帧。
///
/// 恒等比例**直接返回原值**（不经过浮点）⇒ 旧工程与加本字段之前逐位相同。
fn scale_frames(frames: u64, stretch_ratio: f32) -> u64 {
    if stretch_ratio == 1.0 {
        return frames;
    }
    let scaled = (frames as f64 * f64::from(stretch_ratio)).round();
    if scaled <= 0.0 {
        1
    } else if scaled > u64::MAX as f64 {
        u64::MAX
    } else {
        scaled as u64
    }
}

#[must_use]
/// 把工程的音频摆放投影成每轨一份绝对帧区间表（恒等变换的旧口径）。
pub fn project_audio_clips(project: &YebanProjectV1) -> BTreeMap<EntityId, AudioClipSchedule> {
    project_audio_clips_with_tempo(project, &TempoMap::constant(project.bpm))
}

/// 同 [`project_audio_clips`]，但 tick → 帧换算读传入的 `tempo_map`
/// （`#339`，[ADR-0021]）。空表 ⇒ 与 [`project_audio_clips`] **逐位相同**。
#[must_use]
pub fn project_audio_clips_with_tempo(
    project: &YebanProjectV1,
    tempo: &TempoMap,
) -> BTreeMap<EntityId, AudioClipSchedule> {
    let sample_rate = project.audio_config.sample_rate.hz();
    let timebase = TickTimebase::new(tempo, sample_rate);
    let any_solo = project.tracks.values().any(|track| track.solo);
    let mut schedules: BTreeMap<EntityId, AudioClipSchedule> = BTreeMap::new();

    for (id, track) in &project.tracks {
        let track_gain_scale = track_gain_scale(
            track.mute,
            track.solo,
            track.solo_safe,
            any_solo,
            track.volume_db,
        );
        // T-FIX-374：先把本轨**全部音频摆放**的帧区间与显式 fade 收齐，
        // 由模型层唯一一份 `plan_fade_windows` 规划（含重叠自动等功率交叉淡化），
        // 再在逐个摆放构建 span 时按摆放身份贴回窗口。
        let mut fade_entries: Vec<(EntityId, ClipFadeInterval)> = Vec::new();
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            if !matches!(entry.content, ClipContent::Audio { .. }) {
                continue;
            }
            let transform = entry.content.audio_transform().unwrap_or_default();
            // 循环展开的每个 span 起点按 base tick 计算；只缩放长度会在遍与遍
            // 之间留下空档/重叠 ⇒ 模型层把「循环 ＋ 非恒等变换」拒收，这里再
            // 响亮跳过一次（直接渲染坏工程的调用方会看到 dropped 计数）。
            if !transform.is_identity() && placement.loop_repeat().is_some() {
                continue;
            }
            let Some(start) = timebase.sample_at(placement.start_tick) else {
                continue;
            };
            let base_end_tick = placement
                .start_tick
                .saturating_add(placement.duration_ticks.max(1));
            let Some(base_end) = timebase.sample_at(base_end_tick) else {
                continue;
            };
            let base_end = base_end.max(start.saturating_add(1));
            let end = start.saturating_add(scale_frames(
                base_end.saturating_sub(start),
                transform.stretch_ratio,
            ));
            // fade **长度**从**平移前**的区间差出来（长度是差值，平移不变），
            // 再按拉伸比缩放（弹性后的时长里 fade 也要同比变长），与离线
            // `crates/yeban-app/src/audio_clip.rs` 的同一段逐条同式。
            let fade_in_frames = placement
                .fade_in_ticks
                .and_then(|ticks| timebase.sample_at(placement.start_tick.saturating_add(ticks)))
                .map_or(0, |frame| {
                    scale_frames(frame.saturating_sub(start), transform.stretch_ratio)
                        .min(end - start)
                });
            let fade_out_frames = placement
                .fade_out_ticks
                .and_then(|ticks| timebase.sample_at(base_end_tick.saturating_sub(ticks)))
                .map_or(0, |frame| {
                    scale_frames(base_end.saturating_sub(frame), transform.stretch_ratio)
                        .min(end - start)
                });
            // ⭐ `#5198`：窗口存的是**绝对帧**（`clip_fade` 模块文档），而 span 的边界
            // 要按 `offset_samples` 平移（见下方 `shift`）⇒ 窗口的绝对帧必须与 span
            // **同源平移**，否则实时侧 fade 比音频早 `offset` 帧：淡入整段落在 span
            // 之前（首帧就是满值）、淡出提前收尾（尾部阶跃），且与离线渲染不一致
            // （离线那份 `fade_entries` 在入窗口**之前**已经把 `offset` 加进 start/end）。
            let offset = i64::from(placement.offset_samples.unwrap_or(0));
            let shift = |frame: u64| -> u64 {
                u64::try_from(
                    i64::try_from(frame)
                        .unwrap_or(i64::MAX)
                        .saturating_add(offset)
                        .max(0),
                )
                .unwrap_or(0)
            };
            let (start, end) = (shift(start), shift(end));
            fade_entries.push((
                placement.id,
                ClipFadeInterval {
                    start,
                    end,
                    fade_in_frames: fade_in_frames.min(end - start),
                    fade_out_frames: fade_out_frames.min(end - start),
                    explicit: placement.fade_in_ticks.is_some()
                        || placement.fade_out_ticks.is_some(),
                },
            ));
        }
        fade_entries.sort_by_key(|(_, interval)| interval.start);
        // 渲染只消费窗口；包含式重叠的"无 XF"诊断由 TUI / MCP 回执读同一份 FadePlan，
        // ⛔ 不在这里另算第二套，也不把"窗口没扩展"当成"没有重叠"。
        let fade_plan = plan_fade_windows(
            &fade_entries
                .iter()
                .map(|(_, interval)| *interval)
                .collect::<Vec<_>>(),
        );
        let fade_windows = fade_plan.windows();
        let fade_by_placement: BTreeMap<EntityId, Arc<ClipFadeWindow>> = fade_entries
            .iter()
            .zip(fade_windows.iter())
            .filter(|(_, window)| !window.is_empty())
            .map(|((id, _), window)| (*id, Arc::new(window.clone())))
            .collect();
        let mut spans: Vec<AudioClipSpan> = Vec::new();
        let mut placements = 0usize;
        let mut dropped_spans = 0usize;
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            // T-FIX-637：带 take 组的摆放按 comp 区间投影成多段；每段一条 span。
            // 模型层拒绝 "take 组 + 循环开启" 共存 ⇒ 这里不走循环展开。
            if project.take_groups.contains_key(&placement.id) {
                placements = placements.saturating_add(1);
                let Some(placement_start) = timebase.sample_at(placement.start_tick) else {
                    continue;
                };
                let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
                let offset = i64::from(placement.offset_samples.unwrap_or(0));
                let shift = |frame: u64| -> u64 {
                    u64::try_from(
                        i64::try_from(frame)
                            .unwrap_or(i64::MAX)
                            .saturating_add(offset)
                            .max(0),
                    )
                    .unwrap_or(0)
                };
                let base_source = placement.source_start_samples.unwrap_or(0);
                for segment in project.rendered_placement_segments(placement) {
                    let Some(entry) = project.clip_pool.get(&segment.clip_id) else {
                        continue;
                    };
                    let ClipContent::Audio { asset, gain_db, .. } = &entry.content else {
                        continue;
                    };
                    let (Some(seg_start), Some(seg_end)) = (
                        timebase.sample_at(segment.start_tick),
                        timebase.sample_at(segment.end_tick),
                    ) else {
                        continue;
                    };
                    let seg_end = seg_end.max(seg_start.saturating_add(1));
                    if spans.len() >= MAX_AUDIO_SPANS_PER_TRACK {
                        dropped_spans = dropped_spans.saturating_add(1);
                        continue;
                    }
                    let transform = entry.content.audio_transform().unwrap_or_default();
                    let mapped_start = placement_start.saturating_add(scale_frames(
                        seg_start.saturating_sub(placement_start),
                        transform.stretch_ratio,
                    ));
                    let mapped_end = mapped_start.saturating_add(scale_frames(
                        seg_end.saturating_sub(seg_start),
                        transform.stretch_ratio,
                    ));
                    let gain = track_gain(*gain_db) * track_gain_scale;
                    let source_offset = scale_frames(
                        base_source.saturating_add(seg_start.saturating_sub(placement_start)),
                        transform.stretch_ratio,
                    );
                    spans.push(AudioClipSpan {
                        start: shift(mapped_start),
                        end: shift(mapped_end),
                        gain,
                        asset: asset.clone(),
                        pcm: None,
                        source_offset,
                        transform,
                        fade_window: fade_window.clone(),
                    });
                }
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Audio { asset, gain_db, .. } = &entry.content else {
                continue;
            };
            let transform = entry.content.audio_transform().unwrap_or_default();
            if !transform.is_identity() && placement.loop_repeat().is_some() {
                placements = placements.saturating_add(1);
                dropped_spans = dropped_spans.saturating_add(1);
                continue;
            }
            let Some(start) = timebase.sample_at(placement.start_tick) else {
                continue;
            };
            let end_tick = placement
                .start_tick
                .saturating_add(placement.duration_ticks.max(1));
            let Some(end) = timebase.sample_at(end_tick) else {
                continue;
            };
            // 终点至少 `start + 1`：与离线 `clip_frame_span` 同一条守卫。
            let end = end.max(start.saturating_add(1));
            let end = start.saturating_add(scale_frames(
                end.saturating_sub(start),
                transform.stretch_ratio,
            ));
            // 非有限增益按 `0` 处理（[`track_gain`] 的口径）。⚠ 已校验的工程走不到这里：
            // `ClipContent::validate` 拒绝非有限增益 —— 这条只是"不 panic、不发疯"的兜底。
            let gain = track_gain(*gain_db) * track_gain_scale;
            // T-FIX-488：摆放可以在素材内部从某一帧起读（切分右半、复制裁剪）。
            // `None` 是旧工程/未裁剪的一等状态 ⇒ 恒 0，与加字段之前逐位相同。
            let source_start = scale_frames(
                placement.source_start_samples.unwrap_or(0),
                transform.stretch_ratio,
            );
            // 手动相位对齐：片段采样偏移在 tick→帧换算**之后**加，负值结果夹到 0
            // （与 `micro_timing_ticks` 负值夹 0 同一条口径）。`source_offset` 与
            // 循环周期是 tick 差值，移位下不变 ⇒ `push` 只移 span 边界，不动那两处。
            let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
            let offset = i64::from(placement.offset_samples.unwrap_or(0));
            let shift = |frame: u64| -> u64 {
                u64::try_from(
                    i64::try_from(frame)
                        .unwrap_or(i64::MAX)
                        .saturating_add(offset)
                        .max(0),
                )
                .unwrap_or(0)
            };
            let mut push =
                |spans: &mut Vec<AudioClipSpan>, start: u64, end: u64, source_offset: u64| {
                    // ⭐ T-FIX-247：先判容量，⛔ 不让一个 1 tick 循环把 Vec 撑到
                    // 百万级；超出部分只计数、不分配（也不 clone `asset`）。
                    if spans.len() >= MAX_AUDIO_SPANS_PER_TRACK {
                        dropped_spans = dropped_spans.saturating_add(1);
                        return;
                    }
                    spans.push(AudioClipSpan {
                        start: shift(start),
                        end: shift(end),
                        gain,
                        asset: asset.clone(),
                        pcm: None,
                        source_offset,
                        transform,
                        fade_window: fade_window.clone(),
                    });
                };
            match placement.loop_repeat() {
                // `None` ＝ 不循环（含 `end >= duration` / 关掉 / 非法区间）⇒
                // 单 span，从摆放的素材内起点读；旧工程 `source_start = 0` ⇒
                // 逐位等于加本字段之前。
                None => push(&mut spans, start, end, source_start),
                Some(repeat) => {
                    // `[ADR-0010 D4]`：与 MCP 的 `render.rs` 逐条同式 —— 第一遍之前
                    // 的内容（pickup）原样播一遍；循环区间 `[start, end)` 的每一遍
                    // 都从素材的 `region_start - base_start` 帧开始读。
                    let region_start_tick = placement.start_tick.saturating_add(repeat.start_tick);
                    let region_end_tick = placement.start_tick.saturating_add(repeat.end_tick);
                    let Some(region_start) = timebase.sample_at(region_start_tick) else {
                        push(&mut spans, start, end, source_start);
                        placements = placements.saturating_add(1);
                        continue;
                    };
                    let Some(region_end) = timebase.sample_at(region_end_tick) else {
                        push(&mut spans, start, end, source_start);
                        placements = placements.saturating_add(1);
                        continue;
                    };
                    let period = region_end.saturating_sub(region_start);
                    let base_end = timebase
                        .sample_at(
                            placement
                                .start_tick
                                .saturating_add(placement.duration_ticks),
                        )
                        .unwrap_or(end);
                    if period == 0 {
                        // tick 太短、帧换算后不足一帧 ⇒ 没有可重复的区间，
                        // 按单遍播放（不静默丢内容；与 MCP 同一条守卫）。
                        push(&mut spans, start, end, source_start);
                    } else {
                        if region_start > start {
                            // 区间之前的内容只播一遍（从摆放的素材内起点开始）。
                            push(&mut spans, start, region_start, source_start);
                        }
                        let source_offset =
                            source_start.saturating_add(region_start.saturating_sub(start));
                        let mut iteration = 0u64;
                        loop {
                            let span_start =
                                region_start.saturating_add(iteration.saturating_mul(period));
                            if span_start >= base_end || iteration >= repeat.iterations {
                                break;
                            }
                            let span_end = span_start.saturating_add(period).min(base_end);
                            push(&mut spans, span_start, span_end, source_offset);
                            iteration = iteration.saturating_add(1);
                        }
                    }
                }
            }
            placements = placements.saturating_add(1);
        }
        if spans.is_empty() {
            continue;
        }
        // [ARCH-DET-002] 固定全序（与离线 `sort_spans` 同一个 key 序列）。
        spans.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then(a.end.cmp(&b.end))
                .then(a.source_offset.cmp(&b.source_offset))
                .then(a.gain.to_bits().cmp(&b.gain.to_bits()))
        });
        schedules.insert(
            *id,
            AudioClipSchedule {
                spans,
                placements,
                dropped_spans,
                stereo_spans: 0,
            },
        );
    }

    schedules
}

/// 把一个量子内的音频摆放**分别累加**进左右逐轨暂存（**实时路径**）。
///
/// `block_start` 是本量子第一帧的**绝对帧**（走带 `position_frames`，推进之前读）。
/// `left` / `right` 是**已经清过/已含 MIDI 基座**的左右缓冲（本函数只做 `+=`）；
/// 两段长度必须相等，短的那段决定本次可写帧数（防御性，不 panic）。
///
/// # 实时约束
///
/// 只有整数比较、切片下标与乘加：**⛔ 无分配、⛔ 无释放、⛔ 无锁、⛔ 无 I/O、
/// ⛔ 无超越函数** [MUST-GATE-001]。没有注入 PCM 的 span 与块外的 span **整段跳过**。
///
/// # 声道口径（T-FIX-574）
///
/// * 单声道素材：同一个值写左右；
/// * 立体声素材：`L` 只进左、`R` 只进右（与离线 `Identity` 同口径，⛔ 不折单声道）。
pub fn mix_into(
    schedule: &AudioClipSchedule,
    block_start: u64,
    left: &mut [f32],
    right: &mut [f32],
) {
    if schedule.spans.is_empty() {
        return;
    }
    let frames_len = left.len().min(right.len());
    if frames_len == 0 {
        return;
    }
    let Ok(block_len) = u64::try_from(frames_len) else {
        return;
    };
    let block_end = block_start.saturating_add(block_len);
    for span in &schedule.spans {
        let Some(pcm) = span.pcm.as_deref() else {
            continue;
        };
        if span.end <= block_start || span.start >= block_end {
            continue;
        }
        let frames = pcm.frames();
        if frames == 0 {
            continue;
        }
        let from = span.start.max(block_start);
        let to = span.end.min(block_end);
        let channels = usize::from(pcm.channels);
        let samples = pcm.samples();
        for frame in from..to {
            // `#249` / `[ADR-0010 D4]`：循环展开后每一遍从素材的 `source_offset`
            // 开始读；未裁剪/旧工程的该字段为 `0` ⇒ 与展开之前逐位相同。
            let asset_frame = frame
                .saturating_sub(span.start)
                .saturating_add(span.source_offset);
            if asset_frame >= frames {
                // 素材比摆放区间短 ⇒ 之后的帧是静音尾巴（不是"继续读越界"）。
                break;
            }
            let Ok(asset_frame) = usize::try_from(asset_frame) else {
                break;
            };
            let index = asset_frame.saturating_mul(channels);
            let offset = frame - block_start;
            let Ok(offset) = usize::try_from(offset) else {
                break;
            };
            // T-FIX-374：None ⇒ 走旧的单乘法（逐位不变）；Some ⇒ 再乘一次
            // 等功率包络（绝对帧，循环展开的每一遍都落在窗口的正确位置）。
            // ⚠ 乘法顺序与旧实现 **完全一致**：先 `sample * gain`，再乘 fade；
            // 单声道左右拿同一个值 ⇒ 既有双声道同值路径逐位不变。
            let mut left_value = samples[index] * span.gain;
            let mut right_value = if channels == 1 {
                left_value
            } else {
                samples[index + 1] * span.gain
            };
            if let Some(window) = span.fade_window.as_deref() {
                let fade = window.gain_at(frame);
                left_value *= fade;
                right_value *= fade;
            }
            left[offset] += left_value;
            right[offset] += right_value;
        }
    }
}
