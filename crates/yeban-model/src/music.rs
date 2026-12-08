//! 表现力 MIDI 音符与音乐性基础类型 [MODEL-AST-005]。
//!
//! 本模块是 960 PPQ 权威时钟上的**唯一**音符事实源：
//!
//! - [`MidiNote`] — 带概率触发、连击 (ratchet)、微时序 (micro timing)、滑音 (slide)、
//!   弯音曲线与音节/音素歌词的表现力音符。
//! - [`SlideConfig`] / [`CurveType`] — 滑音与曲线形状。
//! - [`MidiNote::triggers`] — **确定性**概率触发判定（同输入恒同输出，跨进程/跨重启一致）。
//!
//! ## 为什么触发判定必须是手写确定性哈希
//!
//! 规范要求 `probability` 结合 `rng_seed + note.id` 计算（`MODEL-AST-005`）。
//! 这里刻意**不引入**任何真随机数发生器：一旦触发判定依赖平台 RNG 或线程局部的
//! PRNG 状态，同一工程在两台机器上就会渲染出不同的音频，直接违反
//! `ARCH-DET-001`（L1/L2 声学确定性契约）与 `AGENTS.md` §2 红线 4 的精神
//! （跨进程、跨重启的确定性）。
//!
//! 实现采用 Steele 等人的 **splitmix64** 位混合函数（公有领域算法，无依赖、无 `unsafe`、
//! 无堆分配），把 `(rng_seed, note.id)` 混合为一个 64-bit 值，再取高 53 位映射到 `[0,1)`
//! 与 `probability` 比较。

use serde::{Deserialize, Serialize};

use crate::error::ModelError;
use crate::ids::EntityId;

/// MIDI 音高的合法上界（含），标准 128 半音。
pub const MIDI_PITCH_MAX: u8 = 127;

/// MIDI 力度的合法上界（含）。
pub const MIDI_VELOCITY_MAX: u8 = 127;

/// MIDI 通道的合法上界（含，0..=15）。
pub const MIDI_CHANNEL_MAX: u8 = 15;

/// `ratchet` 连击数的合法下界（含）。
pub const RATCHET_MIN: u8 = 1;

/// `ratchet` 连击数的合法上界（含）。
pub const RATCHET_MAX: u8 = 16;

/// 微时值偏移的合法绝对值上界（含）：±240 tick = ±1/16 音符 @960 PPQ。
pub const MICRO_TIMING_MAX_ABS: i16 = 240;

/// 手动相位对齐窗口的合法绝对值上界（含，单位：采样）：±4800 采样。
///
/// 48 kHz 下 ±100 ms，44.1 kHz 下约 ±108.8 ms。轨延时
/// （[`crate::TrackV3::delay_samples`]）与片段偏移
/// （[`crate::ClipPlacement::offset_samples`]）共用这一个窗口：
/// 两者都是同一层手动对齐的输入，窗口分开写会漂移。
/// 毫秒是表现层单位，换算只用工程采样率（`audio_config.sample_rate`），
/// 毫秒→采样的换算口径见 `yeban-dsp` 的 `SampleDelay::millis_to_samples`。
pub const PHASE_ALIGN_MAX_ABS_SAMPLES: i32 = 4800;

/// 轨级调律偏移的合法绝对值上界（含，单位：音分）：±100 音分。
///
/// 与 SFZ `tune` opcode 自己的域（`-100..=100`，见 `yeban-sfz` 的
/// `tune` 表行）**对齐**：同一量、同一窗口 ⇒ 库自带 `tune` 与轨级偏移
/// 可以直接相加比较，不用换算。覆盖两个实测锚点：`-100`（ixox 长笛库
/// 全键区约 −100 音分的系统性偏差，第四份报告 B1）与约 `-31.8`
///（`432 Hz` 相对 `440 Hz`：`1200·log₂(432/440) ≈ −31.77`）。
/// 拓宽（例如 ±1200）须另立裁决：本窗口是"一轨一库的恒定失谐"，
/// 不是弯音（弯音另有 ±1200 的 `pitch_bend_curve` 通路）。
pub const TRACK_TUNE_MAX_ABS_CENTS: f64 = 100.0;

/// 音频片段**弹性拉伸比**的合法下界（含，单位：输出秒 / 输入秒）。
///
/// `1.0` = 原速；`2.0` = 拉长一倍（变慢），`0.5` = 压缩一半（变快）。
/// 与 [`crate::ClipContent::Audio`] 的 `stretch_ratio` 以及
/// `yeban-dsp::slicer::STRETCH_RATE_MIN` 同值：两处描述的是同一种量。
pub const AUDIO_CLIP_STRETCH_MIN: f32 = 0.25;

/// 音频片段**弹性拉伸比**的合法上界（含）。
///
/// 与 `yeban-dsp::slicer::STRETCH_RATE_MAX` 同值：4× 是当前唯一内置
/// 弹性算法（`signalsmith-stretch`）的可用窗口上界。
pub const AUDIO_CLIP_STRETCH_MAX: f32 = 4.0;

/// 音频片段**音高移动**的合法绝对值上界（含，单位：音分）：±1200 音分。
///
/// ±一个八度。与弯音曲线的 ±1200 同量，但本字段是**片段级恒定移调**，
/// 不随时间变化；超出这个窗口就不是"移调"，而是素材选错了。
pub const AUDIO_CLIP_PITCH_MAX_ABS_CENTS: f32 = 1200.0;

/// `probability` 的合法下界（含）。
///
/// 与 [`PROBABILITY_MAX`] 一起是概率值域的**唯一**机械载体：模型的两处校验
/// （[`MidiNote::validate`] 与 `Op::SetNoteExpression` 的前置条件）以及 MCP 的
/// 工具面预判、广播 schema 都从这两个常量派生 —— ⛔ 不再各写一份字面区间。
pub const PROBABILITY_MIN: f32 = 0.0;

/// `probability` 的合法上界（含）：与 [`PROBABILITY_MIN`] 同源，见那里的说明。
pub const PROBABILITY_MAX: f32 = 1.0;

/// 弯音曲线单个点的 `cents` 合法绝对值上界（含）：±1200 = ±1 个八度。
///
/// 值域与形状规则的**唯一**权威是 `docs/adr/ADR-0012-pitch-bend-curve-contract.md`
/// （D2/D3；D4 自 2026-10-25 裁决为"首点可任意 `tick ≥ 0`、首点之前 `cents = 0`"，
/// 模型侧不再有首点规则）；本常量是 D2 里那个数的机械载体，判据
/// `pitch_bend_curve_constant_and_messages_are_pinned` 把常量与两条报文一起钉住。
///
/// ⚠ 这是**模型**的界（音乐上可表达的弯音），⛔ 不是 MIDI 线格式的默认界（±2 半音）：
/// 模型存的是作者意图，导出映射是另一件事（SMF 导出今天**不导出**弯音，
/// 见 `crates/yeban-midi/src/export.rs` 的边界表）。
pub const PITCH_BEND_CENTS_MAX_ABS: i16 = 1200;

/// 弯音音分下界（`-1200`，对应 `-PITCH_BEND_CENTS_MAX_ABS`）[MODEL-AST-005, ADR-0012 D2]。
pub const MIN_PITCH_BEND_CENTS: i16 = -PITCH_BEND_CENTS_MAX_ABS;

/// 弯音音分上界（`1200`，对应 `PITCH_BEND_CENTS_MAX_ABS`）[MODEL-AST-005, ADR-0012 D2]。
pub const MAX_PITCH_BEND_CENTS: i16 = PITCH_BEND_CENTS_MAX_ABS;

/// 默认力度。
pub const DEFAULT_VELOCITY: u8 = 100;

/// 默认音符时值（一个四分音符 = 960 tick）[MODEL-AST-001]。
pub const DEFAULT_DURATION_TICKS: u64 = crate::ids::PPQ;

/// 曲线形状 [MODEL-AST-005]。
///
/// 同时被滑音 (slide) 与自动化点 (automation point) 复用。
#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub enum CurveType {
    /// 线性插值。
    #[default]
    Linear,
    /// 指数插值。
    Exponential,
    /// 对数插值。
    Logarithmic,
    /// S 型（缓入缓出）插值。
    SCurve,
}

impl CurveType {
    /// 把归一化位置 `t ∈ [0,1]` 映射为归一化插值权重 `u ∈ [0,1]`。
    ///
    /// 这是夜半**唯一**的曲线口径：自动化泳道求值（`AutomationLane::value_at`）与
    /// 滑音/弯音求值都调这一个函数，下游（渲染 / 引擎 / 界面）**不得**各写一份
    /// （两份实现必然漂移，见 ADR-0001 D28）。
    ///
    /// ## 公式（规范只给了四个名字，没有给公式 —— 口径由本线裁决并钉在判据里）
    ///
    /// | 变体 | `u(t)` |
    /// | :--- | :--- |
    /// | `Linear` | `t` |
    /// | `Exponential` | `t²` |
    /// | `Logarithmic` | `t·(2−t)` |
    /// | `SCurve` | `t²·(3−2t)` |
    ///
    /// 三个非平凡形状只用 `+` `-` `*`：**没有超越函数**，因此逐位可复现
    /// （`ARCH-DET-001`；按 ADR-0001 D32 的分类属于"IEEE 精确类"，跨架构**零容差**）。
    /// 四者都满足 `u(0)=0`、`u(1)=1`、单调不减，因此曲线**精确穿过两个端点**，
    /// 不会在采样点上产生跳变。
    ///
    /// `t` 越界一律钳到 `[0,1]`。求值入口不会产生 `NaN`（插值分母 `span > 0`），
    /// 而若调用方硬塞 `NaN`，它会原样传出 `NaN` —— 这比"悄悄当成 0"更诚实：
    /// 模型层绝不把非有限值修成一个看起来合法的数值。
    #[must_use]
    pub fn ease(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::Exponential => t * t,
            Self::Logarithmic => t * (2.0 - t),
            Self::SCurve => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// 滑音配置 [MODEL-AST-005]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlideConfig {
    /// 滑音的时值 (tick)，必须非零。
    pub duration_ticks: u64,
    /// 滑音结束时的目标音高 (0..=127)。
    pub target_pitch: u8,
    /// 滑音曲线形状。
    pub curve: CurveType,
}

impl SlideConfig {
    /// 校验滑音配置的取值范围 [MODEL-AST-005]。
    ///
    /// # Errors
    ///
    /// - `target_pitch` 越界 → [`ModelError::PitchOutOfRange`]；
    /// - `duration_ticks` 为零 → [`ModelError::ZeroDuration`]。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.target_pitch > MIDI_PITCH_MAX {
            return Err(ModelError::PitchOutOfRange {
                value: u16::from(self.target_pitch),
            });
        }
        if self.duration_ticks == 0 {
            return Err(ModelError::ZeroDuration);
        }
        Ok(())
    }
}

impl Default for SlideConfig {
    /// 默认滑音：一个八分音符的线性滑向当前音高（由调用方随后覆盖 `target_pitch`）。
    fn default() -> Self {
        Self {
            duration_ticks: crate::ids::PPQ / 2,
            target_pitch: 0,
            curve: CurveType::Linear,
        }
    }
}

/// 表现力 MIDI 音符 [MODEL-AST-005]。
///
/// 所有字段都是持久化文档的一部分；集合概不使用哈希容器，
/// 本结构本身不持有任何集合（`pitch_bend_curve` 是**有序** `Vec`，按 tick 升序）。
///
/// ## 表现力字段的 `#[serde(default)]` 是**语义**，不是兼容 [ADR-0001 D43]
///
/// - `probability` / `ratchet` / `micro_timing_ticks` / `slide` / `syllable` 是
///   `Option<T>`：`None` 是模型自己定义的一等状态（"必然触发"/"等价于 1"/"无偏移"/
///   "无滑音"/"无歌词"），D43 第 2 条明确豁免；
/// - `pitch_bend_curve` / `phonemes` 与 `skip_serializing_if = "Vec::is_empty"` **对偶**：
///   空集在序列化时本来就不落盘（稀疏编码，每个音符省几十字节），因此"缺键"与本写入器
///   自己的输出逐字节一致 —— 若这里要求必需，本写入器写出的文档就会被本读取器拒绝。
///   这对字段的宽容读是**格式自身的对偶性**，与"为了旧文件还能读"无关。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MidiNote {
    /// 音符身份 [MODEL-AST-001]。
    pub id: EntityId,
    /// 起始 tick (960 PPQ 整数时钟，绝不用浮点)。
    pub start_tick: u64,
    /// 时值 (tick)，必须非零。
    pub duration_ticks: u64,
    /// 音高 0..=127。
    pub pitch: u8,
    /// 力度 0..=127。
    pub velocity: u8,
    /// MIDI 通道 0..=15；`None` 表示遵循所属轨道默认通道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// 触发概率：`None` = 必然触发；`Some(0.0)` = 永不触发；必须在 0.0..=1.0 且有限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<f32>,
    /// 连击次数 1..=16；`None` 等价于 1。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratchet: Option<u8>,
    /// 微时值偏移 -240..=240 tick；`None` 等价于 0。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micro_timing_ticks: Option<i16>,
    /// 滑音配置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide: Option<SlideConfig>,
    /// 弯音曲线 `(tick, cents)` 序列，按 tick 升序；空表示无弯音。
    ///
    /// 坐标与形状的**唯一**权威是 `docs/adr/ADR-0012-pitch-bend-curve-contract.md`：
    ///
    /// - `tick` 是**音符局部**坐标（`0` = 本音符起点 `start_tick`），不是工程坐标；
    /// - `cents` 相对 [`Self::pitch`]，`-PITCH_BEND_CENTS_MAX_ABS..=+PITCH_BEND_CENTS_MAX_ABS`
    ///   （±1200 = ±1 个八度，含端点）；
    /// - 首点可以是**任意** `tick ≥ 0`；`tick` 小于首点的部分 `cents` 一律取 `0`
    ///   （D4 的 2026-10-25 裁决，⛔ 不再要求首点 `tick == 0`）；
    /// - tick **严格**升序（同一 tick 两个值 = 一个时刻两个音高，拒绝）；
    /// - 相邻点之间**线性**插值，末点之后**保持**末值（D5：这是消费侧规则，`validate` 不查）；
    /// - 点落在鸣响区间之外**允许**且永不采样（D6：`Op::SetNoteTiming` 缩短时值
    ///   不该让一条合规曲线事后变成非法）。
    ///
    /// 其中「tick 严格升序」「`cents` ±1200」两条由 [`MidiNote::validate`] 机械拒绝；
    /// 插值、首点之前取 0、末点之后保持都是**消费侧**规则（D4／D5）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_bend_curve: Vec<(u64, i16)>,
    /// 歌词音节。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable: Option<String>,
    /// 音素序列（歌声合成的对齐输入）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phonemes: Vec<String>,
}

impl MidiNote {
    /// 构造一个确定性的、**合法**的音符（便于测试与默认夹具）。
    #[must_use]
    pub fn new(id: EntityId, start_tick: u64, pitch: u8, duration_ticks: u64) -> Self {
        Self {
            id,
            start_tick,
            duration_ticks,
            pitch,
            velocity: DEFAULT_VELOCITY,
            channel: None,
            probability: None,
            ratchet: None,
            micro_timing_ticks: None,
            slide: None,
            pitch_bend_curve: Vec::new(),
            syllable: None,
            phonemes: Vec::new(),
        }
    }

    /// 校验全部取值范围 [MODEL-AST-005]。
    ///
    /// 校验项与规范一一对应：
    /// `pitch`/`velocity` ∈ 0..=127；`channel` ∈ 0..=15（若指定）；`probability` ∈ 0.0..=1.0 且有限；
    /// `ratchet` ∈ 1..=16；`micro_timing_ticks` ∈ -240..=240；`duration_ticks` ≠ 0；
    /// 滑音配置合法。
    ///
    /// # Errors
    ///
    /// 任意一项越界即返回对应的 [`ModelError`] 变体。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.pitch > MIDI_PITCH_MAX {
            return Err(ModelError::PitchOutOfRange {
                value: u16::from(self.pitch),
            });
        }
        if self.velocity > MIDI_VELOCITY_MAX {
            return Err(ModelError::VelocityOutOfRange {
                value: u16::from(self.velocity),
            });
        }
        if let Some(channel) = self.channel
            && channel > MIDI_CHANNEL_MAX
        {
            return Err(ModelError::NoteChannelOutOfRange { channel });
        }
        if let Some(probability) = self.probability {
            // `RangeInclusive::contains` 对 NaN 恒为 false，因此 NaN 会被这里拦下。
            if !probability.is_finite()
                || !(PROBABILITY_MIN..=PROBABILITY_MAX).contains(&probability)
            {
                return Err(ModelError::probability_out_of_range(probability));
            }
        }
        if let Some(ratchet) = self.ratchet
            && !(RATCHET_MIN..=RATCHET_MAX).contains(&ratchet)
        {
            return Err(ModelError::RatchetOutOfRange { value: ratchet });
        }
        if let Some(micro_timing) = self.micro_timing_ticks
            && !(-MICRO_TIMING_MAX_ABS..=MICRO_TIMING_MAX_ABS).contains(&micro_timing)
        {
            return Err(ModelError::MicroTimingOutOfRange {
                value: i32::from(micro_timing),
            });
        }
        if self.duration_ticks == 0 {
            return Err(ModelError::ZeroDuration);
        }
        if let Some(slide) = self.slide {
            slide.validate()?;
        }
        self.validate_pitch_bend_curve()?;
        Ok(())
    }

    /// 弯音曲线的**形状**校验（`ADR-0012` D2/D3 的机械那一半；D4 自 2026-10-25 裁决改成
    /// "首点可任意 `tick ≥ 0`、首点之前 `cents = 0`"，因此**不再**有首点检查）。
    ///
    /// 检查顺序**就是**优先级（判据 `pitch_bend_curve_error_order_is_pinned` 钉住它）：
    ///
    /// 1. tick **严格**升序（同一 tick 两次 ⇒ 一个时刻两个音高，拒绝）；
    /// 2. 每个点 `cents ∈ -PITCH_BEND_CENTS_MAX_ABS..=PITCH_BEND_CENTS_MAX_ABS`。
    ///
    /// ⚠ **首点之前取 0**（D4）是**消费侧**语义：模型不计算音频 ⇒ 曲线 `[(240, 200)]`
    /// 必须合法，`tick < 240` 的部分由播放侧读作 `0`（`yeban-engine` 的
    /// `NoteSchedule::cents_at`，判据 `pitch_bend_leading_zero_before_the_first_point`）。
    ///
    /// ⚠ **刻意不查**末点 tick 是否 ≤ `duration_ticks`：鸣响区间之外的点**永远不会被采样**，
    /// 而 `Op::SetNoteTiming` 缩短时值会让一条本来合规的曲线"越界" ⇒ 合法编辑被事后判非法。
    /// 这条**非规则**写在 `ADR-0012` D6，⛔ 不要"顺手补上"。
    ///
    /// # Errors
    ///
    /// 违反上述任一条即返回对应的 [`ModelError`] 变体。
    fn validate_pitch_bend_curve(&self) -> Result<(), ModelError> {
        validate_pitch_bend_curve(&self.pitch_bend_curve)
    }

    /// **确定性**概率触发判定 [MODEL-AST-005, ARCH-DET-001]。
    ///
    /// - `probability == None` 或 `Some(1.0)` → 必然触发 (返回 `true`)；
    /// - `Some(0.0)` → 永不触发 (返回 `false`)；
    /// - `Some(p)` → 对 `(rng_seed, self.id)` 做 splitmix64 稳定哈希，取 `[0,1)` 与 `p` 比较。
    ///
    /// 同一 `(rng_seed, id, probability)` 三元组**恒**给出同一结果：与调用次数、调用顺序、
    /// 线程、进程、平台、编译优化级别全部无关。哈希只使用 `id`，因此修改
    /// `start_tick`/`velocity` 等字段不会改变触发结果（音符在时间轴上移动后仍保持
    /// 相同的触发判定，这正是制作人期望的"概率属于身份而不是位置"）。
    #[must_use]
    pub fn triggers(&self, rng_seed: u64) -> bool {
        match self.probability {
            None => true,
            Some(probability) if probability >= 1.0 => true,
            Some(probability) if probability <= 0.0 => false,
            Some(probability) => {
                let unit = trigger_unit_interval(rng_seed, self.id);
                // NaN 在此处恒为 false（永不触发），且 `validate()` 已把 NaN 判为非法。
                unit < f64::from(probability)
            }
        }
    }
}

/// 校验一条弯音曲线的**形状** —— `ADR-0012` D2／D3 的机械那一半。
///
/// 这是**唯一**一份实现：[`MidiNote::validate`] 与 [`crate::ops::Op::SetNotePitchShape`]
/// 的前置条件都调它（⛔ 不许各写一份：两份必然漂移，ADR-0001 D28）。
///
/// 检查顺序**就是**优先级（`pitch_bend_curve_error_order_is_pinned` 钉住它）：
///
/// 1. tick **严格**升序（同一 tick 两次 ⇒ 一个时刻两个音高，拒绝）；
/// 2. 每个点 `cents ∈ -PITCH_BEND_CENTS_MAX_ABS..=PITCH_BEND_CENTS_MAX_ABS`。
///
/// ⚠ **首点之前取 0**（D4）与**末点之后保持末值**（D5）是**消费侧**语义，不在这里判；
/// 末点 tick 是否 ≤ `duration_ticks` **刻意不查**（D6：`Op::SetNoteTiming` 缩短时值时
/// 不该让一条合规曲线事后变成非法，⛔ 不要"顺手补上"）。
///
/// # Errors
///
/// 违反上述任一条即返回对应的 [`ModelError`] 变体。
pub(crate) fn validate_pitch_bend_curve(curve: &[(u64, i16)]) -> Result<(), ModelError> {
    if curve.is_empty() {
        return Ok(());
    }
    for pair in curve.windows(2) {
        let (previous, _) = pair[0];
        let (tick, _) = pair[1];
        if tick <= previous {
            return Err(ModelError::PitchBendTicksNotAscending { previous, tick });
        }
    }
    for &(tick, cents) in curve {
        if !(-PITCH_BEND_CENTS_MAX_ABS..=PITCH_BEND_CENTS_MAX_ABS).contains(&cents) {
            return Err(ModelError::pitch_bend_out_of_range(i32::from(cents), tick));
        }
    }
    Ok(())
}

impl Default for MidiNote {
    /// 默认音符**本身合法**：中音 C、力度 100、时值一个四分音符、必然触发。
    fn default() -> Self {
        Self::new(EntityId::default(), 0, 60, DEFAULT_DURATION_TICKS)
    }
}

/// 把 `(rng_seed, id)` 稳定映射到 `[0.0, 1.0)`。
///
/// 取 splitmix64 输出的高 53 位（`f64` 的有效精度位）再除以 `2^53`，
/// 因此映射无浮点精度损失、无偏置（53 位均匀分布）。
#[must_use]
fn trigger_unit_interval(rng_seed: u64, id: EntityId) -> f64 {
    const TWO_POW_53: f64 = 9_007_199_254_740_992.0;
    let mixed = trigger_hash(rng_seed, id);
    let mantissa = mixed >> 11;
    // `u64 -> f64` 在 53 位以内是精确的，这里显式转换避免任何隐式精度假设。
    #[allow(clippy::cast_precision_loss)]
    let value = mantissa as f64;
    value / TWO_POW_53
}

/// 对 `(rng_seed, id)` 做 splitmix64 稳定哈希 [MODEL-AST-005, ARCH-DET-001]。
///
/// ULID 是 128-bit，拆成高低两个 `u64` 后与种子一起混合；整个函数只有整数运算，
/// 无分配、无 `unsafe`、无平台相关行为，因此输出在所有受支持平台上逐位相同。
#[must_use]
fn trigger_hash(rng_seed: u64, id: EntityId) -> u64 {
    let raw: u128 = id.as_ulid().0;
    #[allow(clippy::cast_possible_truncation)]
    let low = raw as u64;
    #[allow(clippy::cast_possible_truncation)]
    let high = (raw >> 64) as u64;
    splitmix64(rng_seed ^ splitmix64(low ^ splitmix64(high)))
}

/// splitmix64 位混合函数（Steele et al., 公有领域）。
///
/// `pub(crate)` 而非私有：`ops` 的属性测试需要一个**同一个**确定性 PRNG 来生成
/// 可复现的随机操作序列，重复实现一份就会有两套行为。
#[must_use]
pub(crate) const fn splitmix64(seed: u64) -> u64 {
    let z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
