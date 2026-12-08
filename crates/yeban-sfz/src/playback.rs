//! 把一次 note-on 变成**可渲染的采样描述**：`yeban-engine` 接入采样播放的接口。
//!
//! 本模块补上 `crate::lib.rs` 文档里点名的缺口：「静态预分配声部池（SFZ 采样源待接入）」。
//! 它只做**纯数值换算**（音高比、步进比、线性增益、循环窗口），不做 I/O、不解码音频、
//! 不查采样字节。因此它**不依赖任何新依赖**，也不需要采样数据入库。
//!
//! 规范来源 (Normative):
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` ROAD-M2-005（SFZ 引擎）
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3.2 [ARCH-RT-001]（RT 零分配）
//!
//! 格式事实与出处（全部取自 <https://sfzformat.com/opcodes/>）：
//! - `pitch_keycenter`：采样原始音高对应的 MIDI 根音。默认 60。
//!   <https://sfzformat.com/opcodes/pitch_keycenter/>
//! - `transpose`：移调，单位半音，默认 0，范围 -127..=127。
//!   <https://sfzformat.com/opcodes/transpose/>
//! - `tune`：微调，单位音分（cent），默认 0，SFZ1 范围 -100..=100。
//!   <https://sfzformat.com/opcodes/tune/>
//! - `bend_up`：弯音轮上推的弯音范围，单位音分，默认 200，范围 -9600..=9600。
//!   <https://sfzformat.com/opcodes/bend_up/>
//! - `bend_down`：弯音轮下推的弯音范围，单位音分，默认 -200，范围 -9600..=9600。
//!   <https://sfzformat.com/opcodes/bend_down/>
//! - `volume`：音量，单位 dB，默认 0，规范范围 -144..=6。
//!   <https://sfzformat.com/opcodes/volume/>
//! - `offset`：采样起始偏移，单位采样点，默认 0。
//!   <https://sfzformat.com/opcodes/offset/>
//! - `end`：采样播放终点，单位采样点，**含**端点；默认 unspecified；`end=-1` 不发声。
//!   <https://sfzformat.com/opcodes/end/>
//! - `direction`：`forward`（默认）/ `reverse`（SFZ v2）。
//!   <https://sfzformat.com/opcodes/direction/>
//!
//! # 换算口径
//!
//! ```text
//! 音高比 pitch_ratio = 2 ^ ( ((note - pitch_keycenter + transpose) * 100 + tune) / 1200 )
//! 步进比 rate        = pitch_ratio * (sample_hz / engine_hz)
//! 线性增益 gain      = 2 ^ ( volume_db * log2(10) / 20 )
//! 采样区间 span      = [ offset , end + 1 )   （end 缺省 ⇒ 终点由解码器给出）
//! ```
//!
//! `rate` 的单位是「每输出一个采样所前进的**源采样**个数」。`region.pitch_keycenter`、
//! `region.transpose`、`region.tune` 只决定音高；采样文件自身的采样率只能由解码器给出，
//! 因此它作为 [`RenderRates`] 的输入（**不是**本 crate 猜测的值）。
//!
//! # 力度 → 增益的两段口径
//!
//! [`PlaybackSpec::gain`] 只含 `volume`（dB → 线性）；力度 → 振幅是**另一段**，
//! 由 [`PlaybackSpec::velocity_gain`] 携带（`amp_velcurve_N` 点表优先，否则
//! `amp_veltrack` 幂律；全部出处与工程裁决见 [`crate::velocity`]）。
//! 键位 → 振幅是**第三段**，由 [`PlaybackSpec::keytrack_gain`] 携带
//! （`amp_keytrack` × 键距，见 [`keytrack_gain_factor`]）。
//! 合并值是 [`PlaybackSpec::total_gain`]。这样分段是为了不静默改变既有消费方的电平：
//! 加这些字段之前 `gain` 就只含 `volume`。
//!
//! # 刻意不做的换算（避免发明语义）
//!
//! - **弯音轮状态**：`bend_up` / `bend_down` 只作为字段（[`PlaybackSpec::bend_up`] /
//!   [`PlaybackSpec::bend_down`]）与两个**纯函数**（[`Region::bend_cents`] /
//!   [`Region::bend_ratio`]）带出；本 crate **不持有**弯音轮值 —— 那是引擎的 MIDI 输入。
//! - **声相定律**：`pan` 原样以百分比输出；`pan_law` 是引擎侧的 need（N4）。
//! - **循环窗口缺省**：本 crate 不解码音频，所以 `loop_mode` 缺省是
//!   [`LoopMode::NoLoop`]（见 `crate::instrument::Region` 文档），一律不循环。
//! - **无有效循环窗口的降级**：`loop_mode` 要求循环、而 `loop_end <= loop_start` 时，
//!   [`Region::loop_window`] 返回 `None`。这是本模块的工程裁决：零长度循环没有定义，
//!   返回 `None` 表示「按不循环渲染」，绝不返回一个 `start == end` 的死循环窗口。
//! - **`direction=reverse` 只作为字段传递**：本 crate 不做逐样本读取，因此**不规定**
//!   反向播放时循环窗口的移动方向（那是渲染器的语义），只把规范给出的取值原样带出。
//!
//! # 实时安全
//!
//! [`Region::playback_spec`] / [`Instrument::playback_for`] 全程**零堆分配、零锁、
//! 零 I/O**：它们只读已构造好的 region 索引并返回 `Copy` 的 [`PlaybackSpec`]。
//! 音高/增益使用 `exp2`（与 `crate::voice_pool::StealFade::gain_at` 同类的浮点原语）；
//! 跨架构逐位一致性 (ARCH-DET-002) 未验证，与 `StealFade` 登记在同一条 pending 上。

use crate::instrument::{
    FilterType, Instrument, LoopMode, NotePolyphony, OffMode, PlayDirection, Polyphony, Region,
    RegionQuery, SampleEnd, Trigger,
};

/// 采样率回退值 (Hz)：输入采样率非有限或非正时使用，与
/// [`crate::voice_pool::StealFade::new`] 的回退口径一致。
pub const FALLBACK_SAMPLE_RATE: f32 = 48_000.0;

/// 一个八度内的音分数（`transpose` 半音与 `tune` 音分统一到这个单位）。
const CENTS_PER_OCTAVE: f64 = 1200.0;

/// 渲染采样所需的两个采样率 (Hz)。
///
/// `sample_hz` 是采样文件自身的采样率，只能由解码器给出；`engine_hz` 是工程 /
/// 引擎的运行采样率。`copy` 语义，可在实时路径构造。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderRates {
    /// 采样文件的原始采样率 (Hz)。
    pub sample_hz: f32,
    /// 工程 / 引擎采样率 (Hz)。
    pub engine_hz: f32,
}

impl RenderRates {
    /// 构造采样率对（不做校验；校验发生在 [`RenderRates::sanitized`]）。
    #[must_use]
    pub fn new(sample_hz: f32, engine_hz: f32) -> Self {
        Self {
            sample_hz,
            engine_hz,
        }
    }

    /// 把非有限 / 非正的采样率换成 [`FALLBACK_SAMPLE_RATE`]。
    ///
    /// 该回退保证 [`RenderRates`] 永远产生有限的步进比，绝不产生 `NaN` / 除零。
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            sample_hz: sanitize_rate(self.sample_hz),
            engine_hz: sanitize_rate(self.engine_hz),
        }
    }
}

impl Default for RenderRates {
    /// 采样率与引擎采样率都是 [`FALLBACK_SAMPLE_RATE`]（即不做采样率换算）。
    fn default() -> Self {
        Self {
            sample_hz: FALLBACK_SAMPLE_RATE,
            engine_hz: FALLBACK_SAMPLE_RATE,
        }
    }
}

fn sanitize_rate(hz: f32) -> f32 {
    if hz.is_finite() && hz > 0.0 {
        hz
    } else {
        FALLBACK_SAMPLE_RATE
    }
}

/// 一段有效的循环窗口，单位是**采样点**，半开区间 `[start, end)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopWindow {
    /// 循环起点（含）。
    pub start: u32,
    /// 循环终点（不含）。
    pub end: u32,
}

impl LoopWindow {
    /// 循环长度（采样点）。解析得到的窗口恒 `>= 1`（见 [`Region::loop_window`]）。
    ///
    /// 字段是 `pub`，手工构造出 `end < start` 的区间时用 `saturating_sub` 归零：
    /// **不**回绕、**不** panic —— 与 [`SampleSpan::len`] 同一条口径（后者此前已按
    /// 「字段是 `pub`」的理由选了饱和）。
    #[must_use]
    pub fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// 是否为空窗口。解析得到的窗口恒为 `false`（见 [`Region::loop_window`]）；
    /// 手工构造的反向窗口为 `true`（[`LoopWindow::len`] 的饱和结果）。
    /// 保留该方法是 `len()` 的配对 API。
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// 一次 note-on 读取的**源采样区间**，半开区间 `[start, end)`，单位是**源采样点**。
///
/// 来源：`offset`（起点，含）与 `end`（终点，**含**）——
/// <https://sfzformat.com/opcodes/offset/>、<https://sfzformat.com/opcodes/end/>。
///
/// # 为什么终点是 `u64`
///
/// [`LoopWindow`] 用 `u32`，本结构用 `u64`：`end` 的规范上界是 `4294967295`，
/// 而半开区间的终点需要 `end + 1 = 4294967296`，`u32` 装不下 ——
/// 饱和到 `u32::MAX` 会少播最后一个采样点，闭区间语义就无法无歧义地表达。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleSpan {
    /// 起始采样点（含）。等于 `offset`。
    pub start: u64,
    /// 终点采样点（**不含**）。`None` 表示「到采样末尾」，终点只能由解码器给出。
    pub end: Option<u64>,
}

impl SampleSpan {
    /// 区间长度（采样点）。终点未知（播到采样末尾）时返回 `None`。
    ///
    /// 用 `saturating_sub`：字段是 `pub`，手工构造出 `end < start` 也不 panic。
    #[must_use]
    pub fn len(self) -> Option<u64> {
        self.end.map(|end| end.saturating_sub(self.start))
    }

    /// 是否为空区间（构造上为 `false`；保留为 `len()` 的配对 API）。
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == Some(0)
    }
}

/// 一次 note-on 的可渲染采样描述。
///
/// `Copy`、不含指针、不含堆数据：渲染器可以把它存进自己的预分配声部槽，
/// 逐样本路径随时读取 [ARCH-RT-001]。
///
/// **采样身份不在本结构里**：`sample` 路径与已解码的采样缓冲的对应关系是
/// **加载期**的事（引擎按 region 建立索引）。实时路径只读本结构的数值。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackSpec {
    /// 触发音符（MIDI 号 0..=127）。
    pub note: u8,
    /// 触发力度 0..=127。**不**折进 [`PlaybackSpec::gain`]：力度的影响单独由
    /// [`PlaybackSpec::velocity_gain`] 携带（理由见模块文档与
    /// [`PlaybackSpec::total_gain`]）。
    pub velocity: u8,
    /// 该 region 的根音（`pitch_keycenter`）。
    pub pitch_keycenter: i32,
    /// 该 region 的移调（半音）。
    pub transpose: i32,
    /// 该 region 的微调（音分）。
    pub tune: i32,
    /// 该 region 的 `pitch_keytrack`（音分/键，原样；缺省
    /// [`crate::PITCH_KEYTRACK_DEFAULT`]）。
    ///
    /// 单独带出是为了让消费方能自己换算：它已折进
    /// [`PlaybackSpec::pitch_ratio`] / [`PlaybackSpec::rate`]，消费方
    /// ⛔ 不需要（也不应该）再乘一次。
    pub pitch_keytrack: i32,
    /// 该 region 的 `bend_up`（音分，原样；缺省 [`crate::BEND_UP_DEFAULT_CENTS`]）。
    ///
    /// 弯音范围**不是**每样本都用的量：调用方把它与弯音轮值一起送进
    /// [`Region::bend_cents`] / [`Region::bend_ratio`]。单独带出是为了让消费方能自己换算，
    /// 也为了 [`PlaybackSpec::bend_up`] 与 [`PlaybackSpec::bend_down`] 在 `Copy` 结构里可读。
    pub bend_up: i32,
    /// 该 region 的 `bend_down`（音分，原样；缺省 [`crate::BEND_DOWN_DEFAULT_CENTS`]）。
    ///
    /// 允许为正（规范正文明写正值可用于齐特琴 / 吉他），见 [`Region::bend_down`]。
    pub bend_down: i32,
    /// 音高比：
    /// `2 ^ ((pitch_keytrack * (note - pitch_keycenter) + transpose * 100 + tune) / 1200)`。
    pub pitch_ratio: f32,
    /// 步进比：每输出一个采样前进的源采样个数（已含采样率换算）。
    pub rate: f32,
    /// 该 region 的 `volume`（dB，原样；⛔ 不含 `global_volume`／`master_volume`／
    /// `group_volume` 三个层级静态量，它们已在 [`PlaybackSpec::gain`] 里烘成线性乘子）。
    pub volume_db: f32,
    /// `volume` 与层级增益换算出的**线性**增益：
    /// `10 ^ (volume_db / 20) × Region::scope_gain`。
    ///
    /// **不含**力度：只折 `volume` 与三个层级音量。力度 → 振幅在
    /// [`PlaybackSpec::velocity_gain`]，两者相乘见 [`PlaybackSpec::total_gain`]。
    pub gain: f32,
    /// 该 region 的 `amp_veltrack`（%，原样；缺省
    /// [`crate::velocity::AMP_VELTRACK_DEFAULT`]）。
    ///
    /// 只在源文件**没有**给出 `amp_velcurve_N` 时决定
    /// [`PlaybackSpec::velocity_gain`]；单独带出是为了让消费方能自己换算。
    pub amp_veltrack: f32,
    /// 力度 → **线性振幅**的因子（0.0 = 静音，1.0 = 满幅）。
    ///
    /// 就是 [`crate::instrument::Region::velocity_gain`]（`velocity` 处的读数）：
    /// 文件给了 `amp_velcurve_N` 就用那条点表，否则用 `amp_veltrack` 幂律
    /// （缺省 100 ⇒ `(v/127)^2`）。出处与工程裁决见 [`crate::velocity`]。
    ///
    /// **刻意不折进 [`PlaybackSpec::gain`]**：加这个字段前 `gain` 只含 `volume`，
    /// 既有消费方（以及本 crate 的既有判据）按那个口径读；把力度并进去会静默改变
    /// 它们的电平。要用合并值请调 [`PlaybackSpec::total_gain`]。
    pub velocity_gain: f32,
    /// 交叉淡化 → **线性振幅**的因子（0.0 = 静音，1.0 = 满幅）。
    ///
    /// 就是 [`Region::crossfade_gain`] 在**触发时刻**的读数：`xfin_*` / `xfout_*`
    /// 各段各自给出一个 [0, 1] 的因子并**相乘**（出处与工程裁决见
    /// [`crate::crossfade`]）。没有 `xfin_*` / `xfout_*` 的 region 恒为 1.0，
    /// 因此合并值 [`PlaybackSpec::total_gain`] 对它们逐位不变。
    ///
    /// 这里只是快照：CC 驱动的段随 CC 值变化，逐样本路径应改用
    /// [`Region::crossfade_gain`] 并传入当时的 CC 状态。未提供 CC 状态的构造路径
    /// （[`Region::playback_spec`]）只折键盘与力度两个轴。
    pub crossfade_gain: f32,
    /// 键位跟踪 → **线性振幅**的因子（1.0 = 该键无偏移）。
    ///
    /// 就是 [`Region::keytrack_gain`] 在触发音符上的读数：
    /// `10 ^ ((amp_keytrack * (note - amp_keycenter)) / 20)`。
    /// `amp_keytrack` 缺省 0 ⇒ 恒为 1.0，因此合并值
    /// [`PlaybackSpec::total_gain`] 对没有该 opcode 的 region 逐位不变。
    ///
    /// **刻意不折进 [`PlaybackSpec::gain`]**：与力度段同一条理由 ——
    /// `gain` 只含 `volume`，既有消费方按那个口径读。要用合并值请调
    /// [`PlaybackSpec::total_gain`]。
    pub keytrack_gain: f32,
    /// 该 region 的 `fil_type`（原样；缺省 [`crate::FIL_TYPE_DEFAULT`]）。
    ///
    /// 只在 [`PlaybackSpec::filter_cutoff`] 为 `Some` 时有消费意义。
    pub fil_type: FilterType,
    /// 该 region 的 `cutoff`（Hz，**原样**；`None` ＝ 源文件未给出）。
    ///
    /// 原始取值，**不**做跟踪折算：生效值见 [`PlaybackSpec::filter_cutoff`]。
    pub cutoff: Option<f32>,
    /// 该 region 的 `resonance`（dB，原样；缺省
    /// [`crate::RESONANCE_DEFAULT_DB`]）。
    pub resonance: f32,
    /// ⭐ 该 region 的 `fil_gain`（dB，原样；缺省
    /// [`crate::FIL_GAIN_DEFAULT_DB`] ＝ 0）。
    ///
    /// 只有 `lsh` / `hsh` / `peq` 三种 ARIA 类型消费它（架子/峰值增益）；
    /// 对其它类型原样带出、不生效。消费方配置声部滤波器时与
    /// [`PlaybackSpec::fil_type`] / [`PlaybackSpec::resonance`] 一起传入。
    pub fil_gain: f32,
    /// 滤波静态族的**有效截止频率**（Hz）：`cutoff` 经 `fil_keytrack` /
    /// `fil_veltrack` 在触发音符/力度上折算后的值，就是
    /// [`Region::filter_cutoff`] 的读数（见 [`filter_cutoff_hz`]）。
    ///
    /// `None` ＝ 滤波禁用 ⇒ 消费方必须走**逐位不变**的直通路径。
    /// `Some` 时消费方按 ([`PlaybackSpec::fil_type`],
    /// [`PlaybackSpec::resonance`], 本值) 配置逐声部滤波器；采样率相关
    /// 的钳制在系数计算处做（本值是钳制前的原始 Hz）。
    pub filter_cutoff: Option<f32>,
    /// ⭐ 该 region 的**滤波包络**定义（`fileg_*`；原样带出，SFZ 包络族片）。
    ///
    /// 与 [`PlaybackSpec::filter_cutoff`] 的分工：那是触发期的**静态**有效截止，
    /// 本字段是随时间变化的**调制形状**（[`crate::eg::EgDef`]，含 `vel2*`，
    /// 消费方按 [`PlaybackSpec::velocity`] 折算）。引擎的逐样本接线在
    /// `yeban-engine`（同一份定义）；本字段让只拿 `PlaybackSpec` 的消费方
    /// 也能跑同一条包络。空定义 ＝ 无包络。
    pub fileg: crate::eg::EgDef,
    /// ⭐ 该 region 的**音高包络**定义（`pitcheg_*`；原样带出，SFZ 包络族片）。
    ///
    /// 语义同 [`PlaybackSpec::fileg`]（形状见 [`crate::eg::EgDef`]），
    /// 调制对象是播放速率而不是截止。
    pub pitcheg: crate::eg::EgDef,
    /// 该 region 的 `pan`（百分比，原样；声相定律由调用方决定）。
    pub pan: f32,
    /// ⭐ 该 region 的 `position`（百分比，原样；声像族建模补全片）。
    ///
    /// 只对立体声样本生效、作用在 `width` 之后；单声道样本不施加
    /// （sfizz 口径）。施加方式由调用方决定（见 yeban-engine 的立体声级）。
    pub position: f32,
    /// ⭐ 该 region 的 `width`（百分比，原样；缺省 100 ＝ 立体声原样）。
    ///
    /// 只对立体声样本生效；单声道样本不施加（sfizz 口径）。
    pub width: f32,
    /// 该 region 的 `trigger`（原样）。
    pub trigger: Trigger,
    /// 该 region 的 `off_mode`（原样；缺省 [`OffMode::Fast`]）。
    ///
    /// 与 [`PlaybackSpec::ignores_note_off`] 的分工：后者为真时 note-off **根本不结束**
    /// 声部（`loop_mode=one_shot`）；本字段描述 note-off **真的到达之后**怎么结束。
    /// 只有 [`OffMode::Fast`] 允许立刻切断，见 [`PlaybackSpec::cuts_at_note_off`]。
    pub off_mode: OffMode,
    /// 该 region 的 `off_time`（秒，原样；`None` ＝ 源文件未给出）。
    ///
    /// 原始取值，**不**做缺省回填：消费方用 [`PlaybackSpec::effective_off_time`] 取
    /// 生效值（缺省 [`crate::OFF_TIME_DEFAULT_SECONDS`]）。该时长只对
    /// `off_mode=time` 的关断有意义（<https://sfzformat.com/opcodes/off_time/>）。
    pub off_time: Option<f32>,
    /// 该 region 的 `off_curve`（原样；`None` ＝ 未给出；生效值见
    /// [`PlaybackSpec::effective_off_curve`]）。
    pub off_curve: Option<i32>,
    /// 该 region 的 `off_shape`（原样；`None` ＝ 未给出；生效值见
    /// [`PlaybackSpec::effective_off_shape`]）。
    pub off_shape: Option<f32>,
    /// 生效的循环模式（原样，**但** `trigger=release` / `release_key` 强制
    /// [`LoopMode::OneShot`]，见 [`Region::effective_loop_mode`]）。
    pub loop_mode: LoopMode,
    /// 有效循环窗口；`None` 表示按不循环渲染。
    pub loop_window: Option<LoopWindow>,
    /// ⭐ 生效的 `count`（T-FIX-645：[`Region::effective_count`]）：整段共播的次数；
    /// `None` ＝ 未给出（或 `count=0` 的 ARIA 口径）⇒ 只播一次。
    /// 消费方（渲染器）按它重播整段；`Some(n)` 时 [`PlaybackSpec::loop_mode`]
    /// 恒为 [`LoopMode::OneShot`]（见 [`Region::effective_loop_mode`]），
    /// [`PlaybackSpec::loop_window`] 恒为 `None`。包络在重播时**不**重新触发
    /// （规范逐字，见 [`Region::count`]）。
    pub count: Option<u32>,
    /// 该 region 的 `offset`（采样点，原样）。
    pub offset: u32,
    /// 该 region 的 `end`（原样；`Inclusive` 时**含**端点）。
    pub end: SampleEnd,
    /// 该 region 的 `direction`（原样）。
    pub direction: PlayDirection,
    /// `offset` / `end` 归约出的源采样区间；`None` 表示不产生采样输出
    /// （`end=-1`，或显式区间落在 `offset` 之前）。
    pub span: Option<SampleSpan>,
    /// 独占组（`group`）。
    pub group: u32,
    /// 被谁关掉（`off_by`）。
    pub off_by: u32,
    /// 同一音高在 polyphony group（[`PlaybackSpec::group`]）内的同时发声数限制
    /// （`note_polyphony` + `note_selfmask`，缺省 [`NotePolyphony::UNLIMITED`]）。
    ///
    /// 判定函数是 [`crate::voice_pool::VoicePool::apply_note_polyphony`]；语义与
    /// 规范出处见 [`NotePolyphony`]。
    pub note_polyphony: NotePolyphony,
    /// 同一 polyphony group（[`PlaybackSpec::group`]）内、**跨所有音高**的同时发声数上限
    /// （`polyphony`，缺省 [`Polyphony::UNLIMITED`]；T-FIX-2003149）。
    ///
    /// ⛔ 与 [`PlaybackSpec::note_polyphony`] 分工不同（后者只数同一音高），可同时生效。
    /// 判定函数是 [`crate::voice_pool::VoicePool::apply_polyphony`]；语义与规范出处见
    /// [`Polyphony`]。
    pub polyphony: Polyphony,
    /// ⭐ region 的**效果发送量**（`effect1..4`，百分比 `0..=100`，原样）。
    ///
    /// 语义见 `ADR-0077` D2：**加性**发送（干声不扣，总线收 `干 × send%`）；
    /// `[0.0; 4]` ⇒ 没有 `effect1..4` 的 region，一切既有行为逐位不变。
    pub effect_sends: [f32; 4],
    /// 该 region 的 `<region>` 段头所在行号（1-based，诊断用）。
    pub source_line: usize,
}

impl PlaybackSpec {
    /// `volume`（含 `global_volume`／`master_volume`／`group_volume` 的层级乘子）、
    /// 力度、交叉淡化与键位跟踪四段的**合并**线性增益：
    /// `((gain * velocity_gain) * crossfade_gain) * keytrack_gain`。
    ///
    /// 四段刻意分开（见 [`PlaybackSpec::gain`] / [`PlaybackSpec::velocity_gain`] /
    /// [`PlaybackSpec::crossfade_gain`] / [`PlaybackSpec::keytrack_gain`] 的文档）；
    /// 本方法是唯一的合并点。逐样本路径上是三次乘法，不分配、不加锁。
    /// 没有 `xfin_*` / `xfout_*` 的 region 的 `crossfade_gain` 恰为 1.0、
    /// 没有 `amp_keytrack` 的 region 的 `keytrack_gain` 恰为 1.0，
    /// 乘以它们**逐位不变**。
    ///
    /// ⚠ **结合序是契约的一部分**：键位跟踪段在交叉淡化之后、`amplitude`
    /// 等最外层乘子（引擎侧，见 `yeban-engine` 的 `PreparedRegion::gain_at`）
    /// 之前。摊平路径按同一次序现算同一因子（共用
    /// [`keytrack_gain_factor`]），两条路逐位一致。
    #[must_use]
    pub fn total_gain(&self) -> f32 {
        self.gain * self.velocity_gain * self.crossfade_gain * self.keytrack_gain
    }

    /// 是否循环（`loop_mode` 要求循环**且**窗口有效）。
    #[must_use]
    pub fn loops(&self) -> bool {
        self.loop_window.is_some()
    }

    /// 是否忽略 note-off（`loop_mode=one_shot`，鼓组常用）。
    #[must_use]
    pub fn ignores_note_off(&self) -> bool {
        self.loop_mode == LoopMode::OneShot
    }

    /// note-off 到达时，声部是否**可以立刻**结束（`off_mode=fast`，规范缺省）。
    ///
    /// `false` 表示规范要求一段放大器包络 release（`off_mode=normal`）或一段由
    /// [`PlaybackSpec::off_time`] 给定的淡化时长（`off_mode=time`）：
    /// 实现属于引擎侧，本 crate 只报告契约。
    /// 与 [`PlaybackSpec::ignores_note_off`] 相互独立：后者为真时 note-off 不结束声部，
    /// 本谓词就无从谈起。
    #[must_use]
    pub fn cuts_at_note_off(&self) -> bool {
        self.off_mode.cuts_voice_immediately()
    }

    /// 生效的 `off_time`（秒）：源文件给出则原样返回，否则是规范缺省
    /// [`crate::OFF_TIME_DEFAULT_SECONDS`]（0.006 s）。
    ///
    /// 只在 `off_mode=time` 的关断路径上有意义（见
    /// <https://sfzformat.com/opcodes/off_time/>）。零分配，可在实时路径调用。
    #[must_use]
    pub fn effective_off_time(&self) -> f32 {
        self.off_time.unwrap_or(crate::OFF_TIME_DEFAULT_SECONDS)
    }

    /// 生效的淡出曲线族（缺省 `crate::OFF_CURVE_DEFAULT` ＝ `10`）。
    #[must_use]
    pub fn effective_off_curve(&self) -> i32 {
        self.off_curve.unwrap_or(crate::OFF_CURVE_DEFAULT)
    }

    /// 生效的曲线系数（缺省 `crate::OFF_SHAPE_DEFAULT` ＝ `-10.3616`）。
    #[must_use]
    pub fn effective_off_shape(&self) -> f32 {
        self.off_shape.unwrap_or(crate::OFF_SHAPE_DEFAULT)
    }

    /// 是否不产生采样输出（`end=-1`，或显式区间为空）。
    ///
    /// **该 region 仍然被触发**：调用方仍然可以用 [`PlaybackSpec::group`] /
    /// [`PlaybackSpec::off_by`] 让它关掉别的 region —— 这正是规范为 `end=-1` 给出的用途
    /// （<https://sfzformat.com/opcodes/end/>）。
    #[must_use]
    pub fn is_silent(&self) -> bool {
        self.span.is_none()
    }

    /// 是否反向播放（`direction=reverse`）。
    #[must_use]
    pub fn plays_reverse(&self) -> bool {
        self.direction == PlayDirection::Reverse
    }
}

/// [`Instrument::playback_for`] 的结果：选中的 region **加**它的可渲染描述。
///
/// `region` 用于加载期解析采样身份（[`Region::sample_path`]）；`spec` 用于实时路径。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionPlay<'i, 'a> {
    /// 选中的 region（借用自 [`Instrument`]）。
    pub region: &'i Region<'a>,
    /// 该 region 的可渲染采样描述。
    pub spec: PlaybackSpec,
}

/// `amp_keytrack` 在给定键上的**线性**增益因子：
/// `10 ^ ((amp_keytrack * (note - amp_keycenter)) / 20)`。
///
/// 规范语义（<https://sfzformat.com/opcodes/amp_keytrack/>、
/// <https://sfzformat.com/opcodes/amp_keycenter/>）：增益偏移（dB）＝
/// `amp_keytrack × (note − amp_keycenter)`，中心键上恰为 0 dB ⇒ 因子 1.0。
/// 换算形状与 [`Region::linear_gain`] 同一条（dB → 线性，`f64` 求值后收窄）。
///
/// ⭐ **为什么是自由函数**：引擎的摊平表（`PreparedRegion`）只带
/// (`amp_keytrack`, `amp_keycenter`) 两个标量、不持有 `Region`，它在
/// `gain_at` 里调本函数 ⇒ 离线（[`PlaybackSpec::total_gain`]）与摊平两条路
/// 用**同一份**公式，⛔ 不许在引擎侧再抄一份。
///
/// 解析路径保证 `amp_keytrack` 有限且在 -96..=12 内（见
/// [`Region::amp_keytrack`]），因此解析得到的 region 不会返回 `NaN`；
/// 手工传入非有限值时结果是 IEEE 语义的 `NaN` / `inf`（与
/// [`Region::linear_gain`] 同口径，⛔ 不发明钳制）。
/// `amp_keytrack == 0` 时指数恰为 ±0.0 ⇒ 因子恰 `1.0`（含中心两侧），
/// 乘它逐位不变。零分配，可在实时路径调用。
#[must_use]
pub fn keytrack_gain_factor(amp_keytrack: f32, amp_keycenter: i32, note: u8) -> f32 {
    let db = f64::from(amp_keytrack) * f64::from(i32::from(note) - amp_keycenter);
    (db * std::f64::consts::LOG2_10 / 20.0).exp2() as f32
}

/// 滤波静态族在给定音符/力度上的**有效截止频率**（Hz）：
/// `cutoff × 2 ^ ((fil_keytrack × (note − fil_keycenter) + fil_veltrack × velocity / 127) / 1200)`。
///
/// 规范语义（<https://sfzformat.com/opcodes/cutoff/>、
/// <https://sfzformat.com/opcodes/fil_keytrack/>、
/// <https://sfzformat.com/opcodes/fil_keycenter/>、
/// <https://sfzformat.com/opcodes/fil_veltrack/>）：`fil_keytrack` 是
/// 音分/键、`fil_keycenter` 是跟踪锚点、`fil_veltrack` 是力度 0→127 的
/// **总**偏移（音分），三者与 `cutoff`（Hz）合成每声部的静态截止频率。
/// 本线只做**准备期折算**：触发时按 (note, velocity) 算一次，渲染期不
/// 再调制（CC/包络/LFO 调制属后续线）。
///
/// 返回 `None` ＝ **滤波禁用**，两种来源：
/// * `cutoff` 本身是 `None`（opcode 缺失；规范缺省 "filter disabled"）；
/// * `cutoff` ≤ 0 —— `cutoff=0` 的播放器分歧见 [`Region::cutoff`] 文档，
///   本仓取 ARIA 口径（禁用）；负值在解析期已被拒，此处只为手工构造的
///   region 兜底，与 0 同径处理（⛔ 不发明"极低截止"的替代语义）。
///
/// ⭐ **为什么是自由函数**：与 [`keytrack_gain_factor`] 同一条理由 ——
/// 引擎的摊平表（`PreparedRegion`）只带原始标量、不持有 `Region`，
/// 它在声部配置时调本函数 ⇒ 离线（[`PlaybackSpec::filter_cutoff`]）与
/// 摊平两条路用**同一份**公式，⛔ 不许在引擎侧再抄一份。
///
/// `fil_keytrack == 0` 且 `fil_veltrack == 0` 时指数恰为 ±0.0 ⇒ 结果与
/// `cutoff` **逐位相同**。解析路径保证各输入在规范域内（见
/// [`Region::cutoff`] 等字段文档），结果恒为有限正数（最大偏移
/// ±(1200×127 + 9600) 音分 ⇒ 因子 ≤ 2^13.5，`cutoff` ≤ `f32::MAX` 时
/// 乘积可溢出为 `inf` —— 那是采样率钳制前的原始 Hz，消费方的系数
/// 计算会按采样率钳制，见 `yeban-dsp` 的 `VoiceFilter`）。全程 `f64`
/// 计算后收窄。零分配，可在实时路径调用。
#[must_use]
pub fn filter_cutoff_hz(
    cutoff: Option<f32>,
    fil_keytrack: i32,
    fil_keycenter: i32,
    fil_veltrack: i32,
    note: u8,
    velocity: u8,
) -> Option<f32> {
    let cutoff = cutoff?;
    if cutoff <= 0.0 {
        return None;
    }
    let keyed_cents = f64::from(fil_keytrack) * f64::from(i32::from(note) - fil_keycenter);
    let veled_cents = f64::from(fil_veltrack) * (f64::from(velocity) / 127.0);
    let cents = keyed_cents + veled_cents;
    Some((f64::from(cutoff) * (cents / CENTS_PER_OCTAVE).exp2()) as f32)
}

/// T-FIX-279：第二级滤波的**有效截止**（Hz），与 [`filter_cutoff_hz`] 同一条
/// 折算公式（键跟踪 / 力度跟踪），只是入参换成 `cutoff2` / `fil2_*` 族。
/// `None`（缺失或 `cutoff2 == 0`）⇒ 第二级 bypass。
#[must_use]
pub fn filter_cutoff2_hz(
    cutoff2: Option<f32>,
    fil2_keytrack: i32,
    fil2_keycenter: i32,
    fil2_veltrack: i32,
    note: u8,
    velocity: u8,
) -> Option<f32> {
    filter_cutoff_hz(
        cutoff2,
        fil2_keytrack,
        fil2_keycenter,
        fil2_veltrack,
        note,
        velocity,
    )
}

impl<'a> Region<'a> {
    /// 音高比：
    /// `2 ^ ((pitch_keytrack * (note - pitch_keycenter) + transpose * 100 + tune) / 1200)`。
    ///
    /// ⭐ `pitch_keytrack`（音分/键，缺省 100）只缩放**键距**那一段；
    /// `transpose`（半音）与 `tune`（音分）按各自单位原样相加，⛔ 不被它缩放。
    /// 缺省 100 时式子化为接线前的
    /// `((note - pitch_keycenter + transpose) * 100 + tune)`：两式在 `f64` 里
    /// 都是小整数的精确运算（乘积与和都远未触及 2^53）⇒ **逐位相同**。
    ///
    /// 全程 `f64` 计算后收窄到 `f32`。零分配，可在实时路径调用。
    #[must_use]
    pub fn pitch_ratio(&self, note: u8) -> f32 {
        let keyed_cents =
            f64::from(i32::from(note) - self.pitch_keycenter) * f64::from(self.pitch_keytrack);
        let cents = keyed_cents + f64::from(self.transpose) * 100.0 + f64::from(self.tune);
        (cents / CENTS_PER_OCTAVE).exp2() as f32
    }

    /// 步进比：`pitch_ratio(note) * (sample_hz / engine_hz)`。
    ///
    /// 括号是求值顺序的一部分：采样率之比**先**算，再乘音高比。另一种结合
    /// （`(pitch_ratio * sample_hz) / engine_hz`）在 binary32 下会给出不同的位型
    /// （实测：9 组采样率 × 每组 9 组引擎采样率 × 128 个音符里 2 061 组不同），
    /// 因此本函数**不**做逐位判据 —— [`Region::pitch_ratio`] 的 `exp2` 属于裁决
    /// ADR-0001 的超越函数类，那一类用 4096 ulp 预算而不是位型相等来判定。
    ///
    /// 非法采样率按 [`RenderRates::sanitized`] 回退，因此返回值恒为有限正数
    /// （`pitch_ratio` 的合法输入范围是 `2^-21.2 ..= 2^31.7`，见模块测试）。
    #[must_use]
    pub fn playback_rate(&self, note: u8, rates: RenderRates) -> f32 {
        let rates = rates.sanitized();
        self.pitch_ratio(note) * (rates.sample_hz / rates.engine_hz)
    }

    /// 弯音轮在 `wheel`（0..=127，中位 [`crate::PITCH_BEND_CENTER`]）处贡献的**音分数**。
    ///
    /// 规范语义（<https://sfzformat.com/opcodes/bend_up/>、
    /// <https://sfzformat.com/opcodes/bend_down/>）：轮子朝一个方向走 `bend_up` 音分，
    /// 朝另一个方向走 `bend_down` 音分。本 crate 按**线性**在两个端点之间插值：
    ///
    /// ```text
    /// wheel > 64    ⇒  bend_up   * (wheel - 64) / 63
    /// wheel == 64   ⇒  0
    /// wheel < 64    ⇒  bend_down * (64 - wheel) / 64
    /// ```
    ///
    /// `bend_up` / `bend_down` **可正可负**：规范正文明写 `bend_up` 为负时「轮子上推使音高
    /// 下降」，`bend_down` 为正时两个方向都往上弯。因此本函数不做符号钳制。
    ///
    /// 取值返回音分数（`i32`）。解析路径保证两个范围都在 ±9600 内（见
    /// [`crate::BEND_RANGE_MAX_CENTS`]），此时插值结果必然也在 ±9600 内，不会溢出；
    /// 手工构造的 region 若把范围设成 `i32::MAX` / `i32::MIN`，本函数仍**不 panic**：
    /// 中间乘积走 `i128` 并饱和到 `i32`。
    ///
    /// 零分配、无锁、无 I/O，可在实时路径调用。[`crate::PITCH_BEND_CENTER`] 是「未弯音」；
    /// `wheel` 以 `u8` 传入，越界（>127）在类型上不可能。14 位轮值（0..=16383）
    /// 的归约属于调用方。
    #[must_use]
    pub fn bend_cents(&self, wheel: u8) -> i32 {
        let scaled = |range: i32, steps: u8, total: i32| -> i32 {
            let product = i128::from(range) * i128::from(steps);
            let quotient = product / i128::from(total);
            i32::try_from(quotient).unwrap_or(if quotient > 0 { i32::MAX } else { i32::MIN })
        };
        match wheel.cmp(&crate::PITCH_BEND_CENTER) {
            core::cmp::Ordering::Equal => 0,
            // 上界 63 个刻度（65..=127）映射到完整的 `bend_up`。
            core::cmp::Ordering::Greater => {
                scaled(self.bend_up, wheel - crate::PITCH_BEND_CENTER, 63)
            }
            // 下界 64 个刻度（0..=63）映射到完整的 `bend_down`。
            core::cmp::Ordering::Less => {
                scaled(self.bend_down, crate::PITCH_BEND_CENTER - wheel, 64)
            }
        }
    }

    /// 含弯音的**音高比**：`pitch_ratio(note) * 2 ^ (bend_cents(wheel) / 1200)`。
    ///
    /// 这是把一次 note-on 的完整音高信息折算成单一乘数的唯一位置：
    /// [`Region::pitch_ratio`] 仍是「不含弯音」的口径（既有消费方按那个口径读），
    /// 本函数只是它乘上 [`Region::bend_cents`] 的指数。
    ///
    /// **裁决（工程）**：弯音是**乘法**作用于音高比，不是加到音分上再一起取指数 ——
    /// 规范给的是两个独立范围（`bend_up` / `bend_down` 音分），乘法与「先合成总音分」
    /// 在数学上等价，但乘法不必重新读 `pitch_keycenter` / `transpose` / `tune`。
    /// 逐位一致性沿用 [`Region::pitch_ratio`] 的同一条 pending（`exp2` 的跨架构口径）。
    ///
    /// `wheel == PITCH_BEND_CENTER` 时结果与 [`Region::pitch_ratio`] **逐位相同**：
    /// 指数是 `2^0 = 1`，一次乘 1.0 不改变任何有限值（含 `-0.0` 与次正规数）。
    /// 零分配，可在实时路径调用。
    #[must_use]
    pub fn bend_ratio(&self, note: u8, wheel: u8) -> f32 {
        let bend = f64::from(self.bend_cents(wheel)) / CENTS_PER_OCTAVE;
        self.pitch_ratio(note) * bend.exp2() as f32
    }

    /// `volume` (dB) 与层级增益 → 线性增益：
    /// `10 ^ (volume / 20) × scope_gain`。
    ///
    /// [`Region::scope_gain`] 是 `<global>`／`<master>`／`<group>` 三个静态音量
    /// （`global_volume`／`master_volume`／`group_volume`）的线性乘积；缺省 `1.0`
    /// ⇒ 本函数对未声明这三个 opcode 的 region 与接线前**逐位相同**。它⛔ 不是
    /// `volume` 的别名：`Region::volume` 原样保留，层级乘子只在这里合并。
    ///
    /// 解析路径保证 `volume` 有限（[`crate::parser::OpcodeValue::as_f32`] 拒绝
    /// `NaN` / `±Inf`），因此本函数对解析得到的 region 不会返回 `NaN`。
    /// 手工构造的 region 若把 `volume` 设为非有限值，结果是 IEEE 语义的 `NaN` / `inf`
    /// —— 本 crate **不**发明钳制策略。
    #[must_use]
    pub fn linear_gain(&self) -> f32 {
        let volume_gain = (f64::from(self.volume) * std::f64::consts::LOG2_10 / 20.0).exp2() as f32;
        volume_gain * self.scope_gain
    }

    /// `amp_keytrack` 在 `note` 处的**线性**增益因子（见
    /// [`keytrack_gain_factor`]）：就是本 region 的
    /// (`amp_keytrack`, `amp_keycenter`) 在该键上的读数。
    ///
    /// 零分配，可在实时路径调用。
    #[must_use]
    pub fn keytrack_gain(&self, note: u8) -> f32 {
        keytrack_gain_factor(self.amp_keytrack, self.amp_keycenter, note)
    }

    /// 滤波静态族在 `(note, velocity)` 上的**有效截止频率**（见
    /// [`filter_cutoff_hz`]）：就是本 region 的
    /// (`cutoff`, `fil_keytrack`, `fil_keycenter`, `fil_veltrack`) 在该
    /// 触发点上的读数。`None` ＝ 滤波禁用（无 `cutoff`，或 `cutoff=0`
    /// 的 ARIA 口径）。
    ///
    /// 零分配，可在实时路径调用。
    #[must_use]
    pub fn filter_cutoff(&self, note: u8, velocity: u8) -> Option<f32> {
        filter_cutoff_hz(
            self.cutoff,
            self.fil_keytrack,
            self.fil_keycenter,
            self.fil_veltrack,
            note,
            velocity,
        )
    }

    /// T-FIX-279：第二级滤波有效截止（`filter_cutoff2_hz` 与 [`Self::filter_cutoff`]
    /// 同一份公式）；`None` ⇒ 第二级 bypass。
    #[must_use]
    pub fn filter_cutoff2(&self, note: u8, velocity: u8) -> Option<f32> {
        filter_cutoff2_hz(
            self.cutoff2,
            self.fil2_keytrack,
            self.fil2_keycenter,
            self.fil2_veltrack,
            note,
            velocity,
        )
    }

    /// 有效循环窗口。
    ///
    /// 返回 `Some` 的条件：**生效的**循环模式（[`Region::effective_loop_mode`]，
    /// `trigger=release` / `release_key` 会被覆盖成 `one_shot`）是 `loop_continuous`
    /// 或 `loop_sustain`，**且** `loop_end > loop_start`。`no_loop` / `one_shot`
    /// 恒返回 `None`（即使文件写了 `loop_start` / `loop_end`）。
    /// ⭐ `count` 给出（且 `> 0`）时生效模式恒为 `one_shot` ⇒ 本方法恒 `None`：
    /// `count` 重复的是整段、不是窗口（T-FIX-645）。
    #[must_use]
    pub fn loop_window(&self) -> Option<LoopWindow> {
        if !matches!(
            self.effective_loop_mode(),
            LoopMode::LoopContinuous | LoopMode::LoopSustain
        ) {
            return None;
        }
        if self.loop_end > self.loop_start {
            Some(LoopWindow {
                start: self.loop_start,
                end: self.loop_end,
            })
        } else {
            None
        }
    }

    /// 该 region 实际读取的源采样区间（**确定性口径**：随机位移取 `0`）。
    ///
    /// 规则全部来自 `offset` / `end` 的规范语义
    /// （<https://sfzformat.com/opcodes/offset/>、<https://sfzformat.com/opcodes/end/>）：
    ///
    /// | `end` | 结果 |
    /// | :--- | :--- |
    /// | 未指定 | `Some(SampleSpan { start: offset, end: None })`（播到采样末尾） |
    /// | `-1` | `None`（不发声，但 region 仍然被触发） |
    /// | 显式 `n` | `Some(SampleSpan { start: offset, end: Some(n + 1) })`（`end` **含**端点） |
    ///
    /// **工程裁决**：显式 `end` 落在 `offset` 之前（`end + 1 <= offset`）时返回 `None`
    /// —— 没有任何采样点可读。这与 [`Region::loop_window`] 拒绝零长度窗口是同一条口径：
    /// 不返回反向区间，也不发明「反向自动交换两端」的语义。
    ///
    /// ⭐ 本方法是 [`Region::playback_span_with_rand`] 在 `rand = 0` 时的**同一条**实现
    /// （`offset_random` 的位移恰 `0`）⇒ 没有该 opcode 的文件**逐位不变**。
    ///
    /// 零分配，可在实时路径调用。
    #[must_use]
    pub fn playback_span(&self) -> Option<SampleSpan> {
        self.playback_span_with_rand(0.0)
    }

    /// ⭐ **带上本次触发随机数的源采样区间**（`offset_random`；本片）。
    ///
    /// 与 [`Region::playback_span`] **逐条同规则**，只多一步：起点先加上
    /// [`crate::instrument::offset_random_shift`]（唯一算术实现）再走同一套 `end` 归约。
    /// `offset_random = 0`（缺省）⇒ 位移恰 `0` ⇒ 与 [`Region::playback_span`] 逐位相同。
    ///
    /// **位移后的空区间**（起点被推过终点）⇒ `None`（⛔ 不夹回起点）：
    /// 这是与「显式 `end` 落在 `offset` 之前」**同一条**既有裁决。
    ///
    /// 零分配，可在实时路径调用。
    #[must_use]
    pub fn playback_span_with_rand(&self, rand: f32) -> Option<SampleSpan> {
        let start = u64::from(self.offset).saturating_add(crate::instrument::offset_random_shift(
            self.offset_random,
            rand,
        ));
        match self.end {
            SampleEnd::Silent => None,
            SampleEnd::Unspecified => Some(SampleSpan { start, end: None }),
            SampleEnd::Inclusive(end) => {
                // `u64` 加法：`end = u32::MAX` 时终点是 4294967296，不回绕。
                let end = u64::from(end) + 1;
                if end <= start {
                    None
                } else {
                    Some(SampleSpan {
                        start,
                        end: Some(end),
                    })
                }
            }
        }
    }

    /// ⭐ **`amp_random` 的增益乘子**（本片）：[`crate::instrument::amp_random_gain`] 的
    /// 方法形（**同一份**实现，⛔ 没有第二套公式）。
    ///
    /// `amp_random = 0`（缺省）⇒ 恰 `1.0` ⇒ 增益链**逐位不变**。
    /// 零分配、纯算术，可在实时路径调用。
    #[must_use]
    pub fn amp_random_gain(&self, rand: f32) -> f32 {
        crate::instrument::amp_random_gain(self.amp_random, rand)
    }

    /// ⭐ **释放采样的按住时长衰减**（`rt_decay`，dB/秒；本片）。
    ///
    /// 规则来自 <https://sfzformat.com/opcodes/rt_decay/>："The volume decrease (in
    /// decibels) **per seconds** after the corresponding attack region was triggered"
    /// ⇒ 乘子 `10 ^ (−(rt_decay × 按住秒数) / 20)`。
    ///
    /// * `rt_decay = 0`（缺省）⇒ 恰 `1.0`（⛔ 不因"有该字段"改动任何既有读数）；
    /// * 非有限 / 负的按住时长 ⇒ 按 `0` 处理（`NaN` 不能污染增益）。
    ///
    /// ⚠ **调用方负责只在 release 家族上应用**：格式页逐字 "Applies only to regions that
    /// triggered through `trigger=release`" ⇒ 本方法**不**看 `self.trigger`（它是纯算术，
    /// 便于三条路共用）；引擎在**触发期**按 `trigger.is_release_family()` 决定是否乘它。
    #[must_use]
    pub fn rt_decay_gain(&self, held_seconds: f32) -> f32 {
        crate::instrument::rt_decay_gain(self.rt_decay, held_seconds)
    }

    /// 生成该 region 的可渲染采样描述。零分配，可在实时路径调用。
    ///
    /// 这条重载只吃 `note` / `velocity` 两个标量，因此
    /// [`PlaybackSpec::crossfade_gain`] **只折键盘与力度两个轴**：CC 驱动的交叉淡化段
    /// 需要 [`RegionQuery::cc`]，本方法没有那段状态，于是它们按「未提供状态」处理
    /// （该段 1.0，见 [`Region::crossfade_gain`]）。要带上 CC 状态请用
    /// [`Region::playback_spec_with`]。
    #[must_use]
    pub fn playback_spec(&self, note: u8, velocity: u8, rates: RenderRates) -> PlaybackSpec {
        self.playback_spec_with(&RegionQuery::new(note, velocity), rates)
    }

    /// 生成该 region 的可渲染采样描述，交叉淡化按 `query` 的完整状态求值。
    ///
    /// 与 [`Region::playback_spec`] 的唯一差别是 [`PlaybackSpec::crossfade_gain`]：
    /// 这里能看到 `query.cc`，因此 CC 轴也参与。零分配，可在实时路径调用。
    #[must_use]
    pub fn playback_spec_with(&self, query: &RegionQuery<'_>, rates: RenderRates) -> PlaybackSpec {
        let note = query.note;
        let velocity = query.velocity;
        let rates = rates.sanitized();
        PlaybackSpec {
            note,
            velocity,
            pitch_keycenter: self.pitch_keycenter,
            transpose: self.transpose,
            tune: self.tune,
            pitch_keytrack: self.pitch_keytrack,
            bend_up: self.bend_up,
            bend_down: self.bend_down,
            pitch_ratio: self.pitch_ratio(note),
            rate: self.playback_rate(note, rates),
            volume_db: self.volume,
            gain: self.linear_gain(),
            amp_veltrack: self.amp_veltrack,
            velocity_gain: self.velocity_gain(velocity),
            crossfade_gain: self.crossfade_gain(query),
            keytrack_gain: self.keytrack_gain(note),
            fil_type: self.fil_type,
            cutoff: self.cutoff,
            resonance: self.resonance,
            fil_gain: self.fil_gain,
            filter_cutoff: self.filter_cutoff(note, velocity),
            effect_sends: self.effect_sends,
            fileg: self.fileg,
            pitcheg: self.pitcheg,
            pan: self.pan,
            position: self.position,
            width: self.width,
            trigger: self.trigger,
            off_mode: self.off_mode,
            off_time: self.off_time,
            off_curve: self.off_curve,
            off_shape: self.off_shape,
            loop_mode: self.effective_loop_mode(),
            loop_window: self.loop_window(),
            count: self.effective_count(),
            offset: self.offset,
            end: self.end,
            direction: self.direction,
            span: self.playback_span(),
            group: self.group,
            off_by: self.off_by,
            note_polyphony: self.note_polyphony,
            polyphony: self.polyphony,
            source_line: self.source_line,
        }
    }
}

impl<'a> Instrument<'a> {
    /// 一次调用完成「选 region → 生成可渲染描述」。
    ///
    /// 参数 `query` 的全部字段（音符 / 力度 / 通道 / 轮替序号 / keyswitch / CC）
    /// 都参与选择，语义与 [`Instrument::region_for_with`] 完全一致。
    /// 没有匹配 region 时返回 `None`。全程零分配，可在实时路径调用。
    ///
    /// 交叉淡化按**完整**的 `query` 求值（CC 轴也在内），见
    /// [`Region::playback_spec_with`]。
    #[must_use]
    pub fn playback_for(
        &self,
        query: RegionQuery<'_>,
        rates: RenderRates,
    ) -> Option<RegionPlay<'_, 'a>> {
        let region = self.region_for_query(&query)?;
        Some(RegionPlay {
            region,
            spec: region.playback_spec_with(&query, rates),
        })
    }
}
