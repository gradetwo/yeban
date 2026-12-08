//! **确定性走带状态机**（960 PPQ 整数 tick）+ RT → 控制侧的原子读数镜面。
//! [ARCH-RT-001, ARCH-DET-001, ROAD-M2-001, MODEL-ISO-001]
//!
//! ## 为什么它住在 `yeban-engine` 而且是"纯状态机"
//!
//! - 播放头位置按 [MODEL-ISO-001] 属于**会话运行态**（第二层），**不得**进入
//!   `YebanProjectV1`，也不得进入不可变的 [`EngineSnapshot`](crate::snapshot::EngineSnapshot)
//!   —— 快照是模型投影，携带挥发性走带状态会让"同一工程 ⇒ 同一快照"这条不变量失效。
//! - 本模块**零 GUI 依赖、零 cpal 依赖**：它只用 `core::sync::atomic` 与
//!   [`TransportCommand`]（`ring.rs` 的 `Copy` 事件载荷），因此在
//!   `--no-default-features` 下就能编译并跑全部判据（本机可跑的那一侧）。
//!
//! ## tick 转换公式（本模块的全部数学）
//!
//! ```text
//! 960 PPQ ⇒ 1 四分音符 = 960 tick
//! 每帧推进的 tick 数 r = bpm / 60 × PPQ / sample_rate = bpm × 16 / sample_rate
//! ```
//!
//! 实时侧**不用** `f64`：速度在**控制面**一次性量化成整数有理数
//!
//! ```text
//! tick_num = bpm_micro × PPQ          （bpm_micro = round(bpm × 1_000_000)）
//! tick_den = 60 × 1_000_000 × sample_rate
//! ⇒ r = tick_num / tick_den           （与上面的 f64 式在 1e-6 BPM 内相等）
//! ```
//!
//! 位置推进是**整数精确的带余除法**（余数就是 r 的小数部分，逐帧精确携带）：
//!
//! ```text
//! total      = remainder + frames × tick_num          （u128，整数）
//! Δtick      = total / tick_den                       （整数除法，向下取整）
//! remainder  = total % tick_den                       （< tick_den，精确的相位余数）
//! position  += Δtick
//! ```
//!
//! ### 为什么整数精确
//!
//! 1. **没有浮点加法律**：`position` 是整数，`remainder` 是整数，`tick_num`/`tick_den`
//!    是整数。整个推进路径上只有整数乘/加/除/取余 —— 它们由语言语义**完全确定**
//!    （ADR-0001 D32 的"IEEE 精确类"里最严格的一档：整数运算没有架构差异可言）。
//! 2. **不累加误差**：每一帧的分数部分都被**精确地**放进 `remainder`，而不是每帧
//!    丢掉一次小数。因此 N 帧之后的位置**恰好**是 `floor(Σ frames_i × tick_num / tick_den)`
//!    = `floor(N × tick_num / tick_den)` —— 与"一次性算 N 帧"逐位相同。
//!    浮点累加（`position += frames as f64 * r`）做不到这一点：每一步都舍入，
//!    N 步的误差是 O(√N) 级的随机游走（注入实验见台账）。
//! 3. **不随采样率漂移**：`sample_rate` 只出现在 `tick_den` 里，而且**没有任何常量按
//!    48 kHz 硬编码**（判据 `positions_do_not_assume_48khz` 用 44.1 kHz 逐点核对）。
//!    更换采样率只是换一个分母 ⇒ 位置仍然等于该采样率下的 `floor(N×r)`。
//!
//! ### 速度变化为什么不跳变
//!
//! [`Transport::arm`] 在快照边界重算 `tick_num`/`tick_den`，并把旧的相位余数**精确换算**到
//! 新分母（`remainder × den_new / den_old`，向下取整，误差 < 1/den_new 个 tick）。
//! `position_ticks` **一个整数都不动** ⇒ BPM 变化那一瞬间位置连续（判据
//! `tempo_change_never_jumps_the_position`）。
//!
//! ## 实时安全（红线 7）
//!
//! [`Transport`] 的每一个方法都只做整数运算与分支：**不分配、不释放、不加锁、不做 I/O**。
//! 控制侧要发命令时走**既有**的无锁 SPSC 批量通道（[`crate::ring`] 的
//! `EngineEvent::Transport`），实时侧在量子边界出队时调用 [`Transport::apply`]。
//! 反向的读数（RT → UI）走 [`TransportMirror`]：**原子量 + 版本号 seqlock**，
//! 写者（RT）只写不读、从不等待；读者（UI/控制面）在版本号变化时重读。
//!
//! 判据 `transport_rt_zero_alloc`（`harness = false` 的计数型分配器）实测窗口内
//! `allocations == 0 && deallocations == 0`。

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use yeban_model::LaunchQuantization;
use yeban_model::PPQ;
use yeban_model::project::{DEFAULT_BPM, MAX_BPM, MIN_BPM, TimeSignature};

use crate::ring::TransportCommand;

/// 速度量化分母（"微 BPM"）：进实时侧之前 `bpm` 被量化成 `1/1_000_000` BPM。
///
/// 量化误差 < 1e-6 BPM（相对误差 < 5e-8），远小于任何可听差异；换来的是实时侧
/// **完全没有浮点**。`DEFAULT_BPM`/`MIN_BPM`/`MAX_BPM` 都远大于 1e-6 ⇒ 量化不会把
/// 合法速度压成 0。
pub const BPM_SCALE: u64 = 1_000_000;

/// 走带状态。
///
/// `Recording` 已**预留**但本切片不产生它：录音路径（`ARCH-REC-*`）还没有实现
/// （见 `docs/ledger/feature-alignment.md` 的分组 E），因此枚举里有这一档、
/// 状态机里没有入口 —— 不假装支持录音，也不为将来重新设计状态表示。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TransportState {
    /// 停住：时钟不推进、输出静音、位置保留（见 [`TransportCommand::Stop`]）。
    #[default]
    Stopped,
    /// 播放中：每量子按转换公式推进 tick。
    Playing,
    /// 录音中（**预留**；本切片没有任何入口能到达这一档）。
    Recording,
}

impl TransportState {
    /// 稳定的机器可读名字（日志 / 判据 / MCP 报告用；不随枚举顺序变化）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Playing => "playing",
            Self::Recording => "recording",
        }
    }

    /// 该状态是否在推进时钟。
    #[must_use]
    pub const fn is_running(self) -> bool {
        matches!(self, Self::Playing | Self::Recording)
    }

    /// 原子量编码（`u8`）。
    ///
    /// `pub(crate)`：跨线程镜像（[`crate::stats_mirror`]）要存同一个状态 ⇒
    /// **复用这一张表**，不复制第二份编码（复制出来的第二份会漂移）。
    /// `match` 是穷举的 ⇒ 新增枚举变体会在这里**编译失败**。
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Stopped => 0,
            Self::Playing => 1,
            Self::Recording => 2,
        }
    }

    /// 原子量解码：未知字节按 `Stopped`（保守：宁可显示停住，也不假装在播）。
    pub(crate) const fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Playing,
            2 => Self::Recording,
            _ => Self::Stopped,
        }
    }
}

/// 一个**实时可消费**的速度点：tick 与量化后的微 BPM。
///
/// 快照在控制线程把 `TempoMap` 的 `f64` BPM 量化成整数（[`BPM_SCALE`]），
/// 实时侧只做整数比较与有理数换段 ⇒ 零浮点、零分配、零锁 [MUST-GATE-001]。
/// `frame` 是该 tick 的绝对帧（控制线程按模型层 `TempoMap::frames_at_tick`
/// 算好），供 seek / 节拍器 / 预滚使用；走带推进本身仍只用 tick 与有理数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TempoPoint {
    /// 该速度起生效的 tick（含该 tick）。
    pub tick: u64,
    /// 量化后的微 BPM（`round(bpm × 1_000_000)`）。
    pub bpm_micro: u64,
    /// 该 tick 的绝对帧（控制线程预算，四舍五入与模型层同口径）。
    pub frame: u64,
}

impl TempoPoint {
    /// 控制线程构造：把 `f64` BPM 量化成整数，并附上该 tick 的绝对帧。
    #[must_use]
    pub fn from_bpm(tick: u64, bpm: f64, frame: u64) -> Self {
        Self {
            tick,
            bpm_micro: quantise_bpm(bpm),
            frame,
        }
    }

    /// 该点的有理数速度。
    fn tempo(self, sample_rate: u32) -> Tempo {
        Tempo::from_micro(self.bpm_micro, sample_rate)
    }
}

/// 速度的**有理数**表示：`tick_num / tick_den` = 每帧推进的 tick 数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tempo {
    tick_num: u64,
    tick_den: u64,
}

impl Tempo {
    /// 由**已经量化**的微 BPM 构造（实时路径只走这一条：零浮点）。
    fn from_micro(bpm_micro: u64, sample_rate: u32) -> Self {
        let sample_rate = if sample_rate == 0 {
            48_000
        } else {
            sample_rate
        };
        Self {
            tick_num: bpm_micro.saturating_mul(PPQ),
            tick_den: 60u64
                .saturating_mul(BPM_SCALE)
                .saturating_mul(u64::from(sample_rate)),
        }
    }

    /// 由 `bpm` + 采样率算出有理数（控制面语义：**这里**允许一次 `f64` 量化）。
    fn from_bpm(bpm: f64, sample_rate: u32) -> Self {
        Self::from_micro(quantise_bpm(bpm), sample_rate)
    }

    /// 回到 `f64` 的 BPM（只用于报告/判据；实时路径上不调用）。
    ///
    /// `r = tick_num/tick_den`（每帧 tick 数）⇒ `bpm = r × 60 × sample_rate / PPQ`。
    /// 注意 `sample_rate` 是**独立**的一项：`tick_den` 里含采样率，所以
    /// `tick_num/tick_den` 不能单独还原 BPM（这是第一版写错的地方，判据
    /// `invalid_tempo_inputs_fall_back_deterministically` 当场抓到）。
    fn bpm(self, sample_rate: u32) -> f64 {
        if self.tick_den == 0 {
            return DEFAULT_BPM;
        }
        #[allow(clippy::cast_precision_loss)]
        let bpm = self.tick_num as f64 * 60.0 * f64::from(sample_rate)
            / (self.tick_den as f64 * PPQ as f64);
        bpm
    }

    /// `frames` 帧包含多少个 tick（向下取整；纯函数，判据直接钉住它）。
    fn ticks_for(self, frames: u64) -> u64 {
        if self.tick_den == 0 {
            return 0;
        }
        let total = u128::from(frames) * u128::from(self.tick_num);
        u64::try_from(total / u128::from(self.tick_den)).unwrap_or(u64::MAX)
    }

    /// tick → 帧（**四舍五入**，与投影层 `synth::tick_to_sample` 的 `.round()` 同口径）。
    fn frames_for(self, tick: u64) -> u64 {
        if self.tick_num == 0 {
            return 0;
        }
        let num = u128::from(tick) * u128::from(self.tick_den);
        let half = u128::from(self.tick_num) / 2;
        u64::try_from((num + half) / u128::from(self.tick_num)).unwrap_or(u64::MAX)
    }
}

/// [ARCH-RT-005]：**下一拍**边界在 960 PPQ 栅格上的 tick（**严格大于** `position_ticks`）。
///
/// `next_beat_tick(k · PPQ) == (k + 1) · PPQ` —— 恰在拍点上也取**再下一拍**；
/// 理由见 [`Transport::audition_switch_frame`] 的边界语义说明。
#[must_use]
pub const fn next_beat_tick(position_ticks: u64) -> u64 {
    (position_ticks / PPQ + 1) * PPQ
}

/// [ARCH-RT-005 族]：**下一个小节**边界在 960 PPQ 栅格上的 tick（**严格大于** `position_ticks`）。
///
/// ⭐ **照 [`next_beat_tick`] 复刻**（同一份"严格大于"语义、同一份 PPQ 栅格）：恰在小节线上
/// 时取**再下一个小节** —— 与 [`Transport::audition_switch_frame`] 的边界语义同源
/// （请求到达音频回调时可能已越过边界；取"当前小节"会让生效点落在过去）。
///
/// ⚠ **小节长度从 `TimeSignature` 算、⛔ 不新造换算**：分母 `d` 表示"以 1/d 音符为一拍"，
/// 故一拍 = `4·PPQ/d` tick、一小节 = `numerator` 拍。分母已由模型校验限制在
/// `{1,2,4,8,16,32}` ⇒ 整除精确。
/// ⚠ 全程**整数**：零浮点、零超越函数、零分配/锁/I-O ⇒ 实时侧可逐块直接调用 [MUST-GATE-001]。
#[must_use]
pub fn next_bar_tick(position_ticks: u64, time_signature: TimeSignature) -> u64 {
    // ⭐ T-FIX-1442：小节边界公式的唯一实现已搬到模型层 `bar_grid`；
    // 这里只做薄委托（⚠ 保持本函数签名与 RT 零分配约束不变）。
    yeban_model::bar_grid::next_bar_tick_single(position_ticks, time_signature)
}

/// [T-FIX-1442]：**拍号图逐段解析**的下一小节边界（严格大于 `position_ticks`）。
///
/// 与 [`next_bar_tick`] 同一个"严格大于"口径，但小节长度按**每条边界起点的生效拍号**
/// 逐段算出：落在小节内的拍号切换点本身就是新小节线。`map` 为空时与 [`next_bar_tick`] 逐位一致。
///
/// ⚠ 本函数不进 RT 热路径（场景启动量化用单一拍号的 [`next_bar_tick`]）；走带 UI 的
/// 小节号 / 标尺由投影层 [`yeban_model::bar_grid::bar_boundaries`] 提供，两者同源于
/// 模型层唯一实现。零分配、整数运算。
#[must_use]
pub fn next_bar_tick_with_map(
    position_ticks: u64,
    time_signature: TimeSignature,
    map: &std::collections::BTreeMap<u64, TimeSignature>,
) -> u64 {
    yeban_model::bar_grid::next_bar_tick_in_map(position_ticks, time_signature, map)
}

/// [ARCH-RT-005 族]：**下一个拍内分数边界**（`1/2`、`1/4`、`1/8`、`1/16` 拍）。
///
/// ⭐ 与 [`next_bar_tick`] 同一个"**严格大于**当前位置"口径：恰在边界上也取再下一个。
/// 拍长按当前拍号分母算（`4·PPQ/denominator`）；分母不能整除该分数时退回
/// 四分音符拍（`PPQ/fraction`），保证 32 分拍号下的 `1/16` 仍是整数 tick 栅格，
/// ⛔ 不产生半 tick 的"假边界"。
///
/// ⚠ 全程整数：零浮点、零分配/锁/I-O ⇒ 实时侧可逐块直接调用 [MUST-GATE-001]。
#[must_use]
pub fn next_beat_fraction_tick(
    position_ticks: u64,
    time_signature: TimeSignature,
    fraction: u64,
) -> u64 {
    let denominator = u64::from(time_signature.denominator.max(1));
    let beat_ticks = (4 * PPQ / denominator).max(1);
    let step = subdivision_step(beat_ticks, fraction);
    next_uniform_tick(position_ticks, step)
}

fn subdivision_step(beat_ticks: u64, fraction: u64) -> u64 {
    if fraction != 0 && beat_ticks.is_multiple_of(fraction) {
        beat_ticks / fraction
    } else {
        (PPQ / fraction.max(1)).max(1)
    }
}

fn next_uniform_tick(position_ticks: u64, step: u64) -> u64 {
    (position_ticks / step)
        .saturating_add(1)
        .saturating_mul(step)
}

/// [ARCH-RT-005] 单拍号量化入口。
#[must_use]
pub fn next_launch_quantization_tick(
    position_ticks: u64,
    quantization: LaunchQuantization,
    time_signature: TimeSignature,
) -> u64 {
    next_launch_quantization_tick_with_grid(position_ticks, quantization, time_signature, None)
}

/// [ARCH-RT-005] 计算场景和片段的下一量化边界；音频回调只借用预建网格。
#[must_use]
pub fn next_launch_quantization_tick_with_grid(
    position_ticks: u64,
    quantization: LaunchQuantization,
    time_signature: TimeSignature,
    grid: Option<&yeban_model::BarGrid>,
) -> u64 {
    use LaunchQuantization as Q;
    let subdivision = |fraction| match grid {
        Some(grid) => {
            let beat = grid.position_at(position_ticks).ticks_per_beat;
            grid.next_subdivision_after(position_ticks, subdivision_step(beat, fraction))
        }
        None => next_beat_fraction_tick(position_ticks, time_signature, fraction),
    };
    match quantization {
        Q::Off => position_ticks,
        Q::Bar | Q::TwoBars | Q::FourBars | Q::EightBars => {
            let bars = match quantization {
                Q::TwoBars => 2,
                Q::FourBars => 4,
                Q::EightBars => 8,
                _ => 1,
            };
            if let Some(grid) = grid {
                grid.next_bar_tick(position_ticks, bars).unwrap_or(u64::MAX)
            } else {
                (0..bars).fold(position_ticks, |tick, _| {
                    next_bar_tick(tick, time_signature)
                })
            }
        }
        Q::HalfBeat => subdivision(2),
        Q::QuarterBeat => subdivision(4),
        Q::EighthBeat => subdivision(8),
        Q::SixteenthBeat => subdivision(16),
    }
}

/// `bpm` → 微 BPM 整数（非有限值退回 [`DEFAULT_BPM`]，越界钳到模型范围）。
fn quantise_bpm(bpm: f64) -> u64 {
    let bpm = if bpm.is_finite() {
        bpm.clamp(MIN_BPM, MAX_BPM)
    } else {
        DEFAULT_BPM
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let micro = (bpm * BPM_SCALE as f64).round() as u64;
    micro.max(1)
}

/// 一条走带命令在实时侧产生的**后果**（`Copy`：出队路径上不产生任何 Drop）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportEffect {
    /// 命令没有改变任何状态（重复 `Play`/重复 `Stop`）。
    None,
    /// 状态变成了 `StateChanged`。
    StateChanged(TransportState),
    /// 位置被定位：实时侧必须把合成器播放头对齐到 `frames`，
    /// 否则"定位到 tick t"只改数字、不出该处的声音。
    Seeked {
        /// 目标 tick（960 PPQ）。
        tick: u64,
        /// 该 tick 对应的绝对帧（四舍五入，与投影层同口径）。
        frames: u64,
    },
}

/// 走带状态机（**实时侧持有的可变状态**；由 [`crate::rt::EngineRuntime`] 拥有）。
///
/// 默认是 [`Transport::free_running`]（Playing）：本切片接入之前，`process_quantum`
/// 的语义就是"快照一发布就从 tick 0 起滚"，因此**未收到任何走带命令时行为逐位不变**
/// （既有判据全绿，见台账 §5）。要"加载即停住"的控制面发一条 `Stop` 即可
/// （`yeban-app::engine_host` 就是这么做的），不存在第二套状态源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transport {
    state: TransportState,
    position_ticks: u64,
    position_frames: u64,
    /// 相位余数（`< tick_den`）：tick 的小数部分，逐帧精确携带 ⇒ 不漂移。
    remainder: u64,
    tempo: Tempo,
    sample_rate: u32,
    commands_applied: u64,
    quanta_played: u64,
    ticks_advanced: u64,
    last_quantum_ticks: u64,
}

impl Transport {
    /// **自由跑**的走带：构造即 `Playing`，位置 `tick 0`。
    ///
    /// 这是 `EngineRuntime` 的默认值，用来保持"接入走带之前"的行为不变。
    #[must_use]
    pub fn free_running(sample_rate: u32, bpm: f64) -> Self {
        Self::new(TransportState::Playing, sample_rate, bpm)
    }

    /// **停住**的走带：构造即 `Stopped`，位置 `tick 0`。
    #[must_use]
    pub fn stopped(sample_rate: u32, bpm: f64) -> Self {
        Self::new(TransportState::Stopped, sample_rate, bpm)
    }

    fn new(state: TransportState, sample_rate: u32, bpm: f64) -> Self {
        let sample_rate = if sample_rate == 0 {
            48_000
        } else {
            sample_rate
        };
        Self {
            state,
            position_ticks: 0,
            position_frames: 0,
            remainder: 0,
            tempo: Tempo::from_bpm(bpm, sample_rate),
            sample_rate,
            commands_applied: 0,
            quanta_played: 0,
            ticks_advanced: 0,
            last_quantum_ticks: 0,
        }
    }

    /// 快照边界武装：按新快照的采样率与速度重算有理数（恒定 BPM 入口）。
    ///
    /// **位置与状态都不动**（`position_ticks` 逐位保留）⇒ 换快照 / 改 BPM 不跳变；
    /// 相位余数按新旧分母精确换算（误差 < 1 个 tick 的 `1/tick_den`）。
    pub fn arm(&mut self, sample_rate: u32, bpm: f64) {
        self.arm_with_tempo(sample_rate, bpm, None);
    }

    /// ⭐ **带速度图**的快照边界武装（实时路径：只读切片，零分配、零释放）。
    ///
    /// `points` 为 `None` ⇒ 与旧 [`Self::arm`] 逐位相同；为 `Some` 时第一个点
    /// 必须是 tick 0 的基准速度（快照在控制线程保证），走带按段换速度。
    /// 速度点**不存进 Transport**：每次推进 / 定位由调用方把同一份快照切片
    /// 传进来（见 [`Self::advance_frames_with_tempo`]），因此不存在悬垂指针，
    /// `Transport` 也保持 `Copy`。位置与状态仍不动；当前段的相位余数按新旧
    /// 分母精确换算。
    pub fn arm_with_tempo(&mut self, sample_rate: u32, bpm: f64, points: Option<&[TempoPoint]>) {
        let sample_rate = if sample_rate == 0 {
            48_000
        } else {
            sample_rate
        };
        let base_micro = points
            .and_then(|points| points.first())
            .map_or_else(|| quantise_bpm(bpm), |point| point.bpm_micro);
        let next = Tempo::from_micro(base_micro, sample_rate);
        if points.is_none() && next == self.tempo && sample_rate == self.sample_rate {
            return;
        }
        // 余数换分母：remainder_new = floor(remainder_old × den_new / den_old)。
        // 用 u128 中间量避免溢出（den 量级 ~1e13，remainder < den）。
        if self.tempo.tick_den != 0 && self.remainder != 0 {
            let scaled = u128::from(self.remainder) * u128::from(next.tick_den)
                / u128::from(self.tempo.tick_den);
            self.remainder = u64::try_from(scaled)
                .unwrap_or(0)
                .min(next.tick_den.saturating_sub(1));
        }
        self.tempo = next;
        self.sample_rate = sample_rate;
        // 换快照时位置不动，但当前段可能不是 tick 0 的基准段。
        let points = points.unwrap_or(&[]);
        self.tempo = self.tempo_at_tick(self.position_ticks, points);
    }

    /// ⭐ **只改速度、采样率沿用当前值**（实时路径：零分配、零锁、零 I-O）。
    ///
    /// ⭐ 用途：量化场景启动到点时应用该场景的 **tempo 覆盖**。场景覆盖是
    /// **单一速度**，因此这里显式丢弃速度图（`None`），与覆盖语义一致。
    /// ⚠ 位置与状态都不动（内部走 [`Self::arm`]）⇒ 改速度⛔ 不跳变。
    pub fn retune(&mut self, bpm: f64) {
        let sample_rate = self.sample_rate;
        self.arm(sample_rate, bpm);
    }

    /// 在量子边界应用一条走带命令（**实时路径**：只有分支与整数运算）。
    pub fn apply(&mut self, command: TransportCommand) -> TransportEffect {
        self.apply_with_tempo(command, &[])
    }

    /// 带速度图地应用一条走带命令：`SeekTicks` 的帧位置按同一份快照换算。
    pub fn apply_with_tempo(
        &mut self,
        command: TransportCommand,
        points: &[TempoPoint],
    ) -> TransportEffect {
        self.commands_applied = self.commands_applied.saturating_add(1);
        match command {
            TransportCommand::Play => {
                if self.state == TransportState::Playing {
                    TransportEffect::None
                } else {
                    self.state = TransportState::Playing;
                    TransportEffect::StateChanged(self.state)
                }
            }
            // `Stop` 与 `Pause` 在本状态机里是**同一件事**：停住并**保留位置**。
            // "回到起始点"不是停止的语义，而是 `Stop` 之后的一条 `SeekTicks(0)`
            // （UI 的停止按钮就是这么发的，见 `yeban-app::engine_host::stop_and_rewind`）。
            TransportCommand::Stop | TransportCommand::Pause => {
                if self.state == TransportState::Stopped {
                    TransportEffect::None
                } else {
                    self.state = TransportState::Stopped;
                    TransportEffect::StateChanged(self.state)
                }
            }
            TransportCommand::SeekTicks(tick) => {
                self.seek_with_tempo(tick, points);
                TransportEffect::Seeked {
                    tick,
                    frames: self.position_frames,
                }
            }
            // `HandoffToTimeline` 不改走带状态/位置（武装与生效在
            // `EngineRuntime::render_block` 的事件臂里做，见 `crate::rt`）；
            // 这里只记一条已应用命令。
            TransportCommand::HandoffToTimeline { .. } => TransportEffect::None,
        }
    }

    /// 定位到 `tick`（位置**恰好**是 `tick`，相位余数清零）。
    ///
    /// 状态不变：播放中定位 ⇒ 从新位置继续播；停住时定位 ⇒ 下次 `Play` 从新位置起。
    pub fn seek(&mut self, tick: u64) {
        self.seek_with_tempo(tick, &[]);
    }

    /// 带速度图地定位：帧位置按 `points` 的历史积分换算。
    pub fn seek_with_tempo(&mut self, tick: u64, points: &[TempoPoint]) {
        self.position_ticks = tick;
        self.tempo = self.tempo_at_tick(tick, points);
        self.position_frames = self.frames_for_tick_with_tempo(tick, points);
        self.remainder = 0;
        self.last_quantum_ticks = 0;
    }

    /// 推进 `frames` 帧，返回本量子推进的 tick 数。
    ///
    /// **非 Running 状态恒返回 0 且位置不动** —— 这是判据 ⑩（负向判据）的被测对象。
    pub fn advance_frames(&mut self, frames: u64) -> u64 {
        self.advance_frames_with_tempo(frames, &[])
    }

    /// 带速度图地推进：`points` 为空等价于恒定 BPM（旧路径逐位不变）。
    ///
    /// 切片由调用方在同一次调用内持有（实时侧就是本量子的 `current` 快照），
    /// [`Transport`] 不保存任何指向它的指针 ⇒ 没有悬垂指针、没有堆操作。
    pub fn advance_frames_with_tempo(&mut self, frames: u64, points: &[TempoPoint]) -> u64 {
        if !self.state.is_running() || frames == 0 || self.tempo.tick_den == 0 {
            self.last_quantum_ticks = 0;
            return 0;
        }
        let ticks = if points.is_empty() {
            self.advance_frames_one_tempo(frames)
        } else {
            self.advance_frames_variable(frames, points)
        };
        self.quanta_played = self.quanta_played.saturating_add(1);
        self.ticks_advanced = self.ticks_advanced.saturating_add(ticks);
        self.last_quantum_ticks = ticks;
        ticks
    }

    /// 恒定 BPM 的推进（`#339` 之前的逐字路径）。
    fn advance_frames_one_tempo(&mut self, frames: u64) -> u64 {
        let total =
            u128::from(self.remainder) + u128::from(frames) * u128::from(self.tempo.tick_num);
        let denominator = u128::from(self.tempo.tick_den);
        let ticks = u64::try_from(total / denominator).unwrap_or(u64::MAX);
        self.remainder = u64::try_from(total % denominator).unwrap_or(0);
        self.position_ticks = self.position_ticks.saturating_add(ticks);
        self.position_frames = self.position_frames.saturating_add(frames);
        ticks
    }

    /// 变速推进：在每个速度点把量子**精确切开**，段内仍用同一份有理数。
    ///
    /// 段边界的帧数是 [`Self::frames_until_tick_with_tempo`] 的返回值（"第一次
    /// 碰到该 tick 的最小帧数"）⇒ 换段时刻与走带显示的下拍/边界是同一个瞬间。
    fn advance_frames_variable(&mut self, frames: u64, points: &[TempoPoint]) -> u64 {
        let mut remaining = frames;
        let mut total_ticks = 0u64;
        while remaining > 0 {
            let next_point = self.next_tempo_point_after(self.position_ticks, points);
            let frames_to_point = next_point.map_or(u64::MAX, |point| {
                self.frames_until_tick_variable(point.tick, points)
            });
            let step = remaining.min(frames_to_point);
            let ticks = self.advance_frames_one_tempo(step);
            total_ticks = total_ticks.saturating_add(ticks);
            remaining -= step;
            if step == frames_to_point {
                self.tempo = self.tempo_at_tick(self.position_ticks, points);
            }
        }
        total_ticks
    }

    /// `tick` 所在段的速度（`tick` 恰在速度点上也取该点的新速度）。
    fn tempo_at_tick(&self, tick: u64, points: &[TempoPoint]) -> Tempo {
        if points.is_empty() {
            return self.tempo;
        }
        let index = points.partition_point(|point| point.tick <= tick);
        if index == 0 {
            return self.tempo;
        }
        points[index - 1].tempo(self.sample_rate)
    }

    /// 严格大于 `tick` 的下一速度点。
    fn next_tempo_point_after(&self, tick: u64, points: &[TempoPoint]) -> Option<TempoPoint> {
        if points.is_empty() {
            return None;
        }
        let index = points.partition_point(|point| point.tick <= tick);
        points.get(index).copied()
    }

    /// 当前状态。
    #[must_use]
    pub const fn state(&self) -> TransportState {
        self.state
    }

    /// 是否在推进时钟。
    #[must_use]
    pub const fn is_playing(&self) -> bool {
        self.state.is_running()
    }

    /// 当前绝对位置（960 PPQ 整数 tick）。
    #[must_use]
    pub const fn position_ticks(&self) -> u64 {
        self.position_ticks
    }

    /// 当前绝对位置（帧；与位置 tick **同步**推进，同一量子内两者描述同一个瞬间）。
    #[must_use]
    pub const fn position_frames(&self) -> u64 {
        self.position_frames
    }

    /// 当前相位余数（tick 的小数部分，`< tick_den`）。诊断/判据用。
    #[must_use]
    pub const fn remainder(&self) -> u64 {
        self.remainder
    }

    /// 本量子推进的 tick 数（最近一次 [`Self::advance_frames`] 的返回值的副本）。
    #[must_use]
    pub const fn last_quantum_ticks(&self) -> u64 {
        self.last_quantum_ticks
    }

    /// 武装进去的速度（`f64` BPM，量化到 1e-6 后的值）。诊断/判据用。
    #[must_use]
    pub fn bpm(&self) -> f64 {
        self.tempo.bpm(self.sample_rate)
    }

    /// 武装进去的采样率。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 累计应用的走带命令条数（含幂等命令）。
    #[must_use]
    pub const fn commands_applied(&self) -> u64 {
        self.commands_applied
    }

    /// 累计推进过的量子数（只在 Running 时自增）。
    #[must_use]
    pub const fn quanta_played(&self) -> u64 {
        self.quanta_played
    }

    /// 累计推进过的 tick 数（= 位置的首 tick 起点之外的全部增量）。
    #[must_use]
    pub const fn ticks_advanced(&self) -> u64 {
        self.ticks_advanced
    }

    /// `frames` 帧对应多少 tick（**判据用的纯函数**，与 `advance_frames` 同一份有理数）。
    ///
    /// 变速工程按 tick 0 起积分；本函数只用于诊断/判据。
    #[must_use]
    pub fn ticks_for_frames(&self, frames: u64) -> u64 {
        self.ticks_for_frames_with_tempo(frames, &[])
    }

    /// 带速度图地计算 `frames` 帧对应多少 tick（诊断/判据用纯函数）。
    #[must_use]
    pub fn ticks_for_frames_with_tempo(&self, frames: u64, points: &[TempoPoint]) -> u64 {
        if points.is_empty() {
            return self.tempo.ticks_for(frames);
        }
        let mut sim = *self;
        sim.position_ticks = 0;
        sim.position_frames = 0;
        sim.remainder = 0;
        sim.state = TransportState::Playing;
        sim.tempo = sim.tempo_at_tick(0, points);
        sim.advance_frames_with_tempo(frames, points);
        sim.position_ticks
    }

    /// `tick` 对应哪一帧（四舍五入；seek 与投影层对齐用的同一份有理数）。
    ///
    /// `tick` 已越过最后一个速度点时，后面按最后一段的速度继续积分。
    #[must_use]
    pub fn frames_for_tick(&self, tick: u64) -> u64 {
        self.frames_for_tick_with_tempo(tick, &[])
    }

    /// 带速度图地计算 `tick` 对应的帧（四舍五入）。
    #[must_use]
    pub fn frames_for_tick_with_tempo(&self, tick: u64, points: &[TempoPoint]) -> u64 {
        if points.is_empty() {
            return self.tempo.frames_for(tick);
        }
        let index = points.partition_point(|point| point.tick <= tick);
        if index == 0 {
            return self.tempo.frames_for(tick);
        }
        let point = points[index - 1];
        point.frame.saturating_add(
            point
                .tempo(self.sample_rate)
                .frames_for(tick.saturating_sub(point.tick)),
        )
    }

    /// [ARCH-RT-005]：盲听切换的**生效帧**（"在**下一拍**精确下拍瞬切"）。
    ///
    /// 复用本文件的**同一份**拍口径与有理数换算：拍 = [`yeban_model::PPQ`] tick，
    /// 帧由 [`Self::frames_for_tick`] 给出（⛔ 不新造第二套拍/速度换算）。
    ///
    /// **边界语义（⛔ 不含糊）**：请求**恰在拍点上**时，生效点是**该拍点之后的那一拍**
    /// —— 即 [`next_beat_tick`] 严格大于当前位置：
    ///   ① 规范原文是"下一拍"，不是"当前拍"；
    ///   ② 控制线程的请求到达音频回调时**可能已在拍点之后**；若取"当前拍"，淡化会退化成
    ///      零长度或跨拍，而取"下一拍"能保证整段 30 ms（48 kHz 下 1440 采样）落在新拍内。
    #[must_use]
    pub fn audition_switch_frame(&self) -> u64 {
        self.frames_for_tick(next_beat_tick(self.position_ticks()))
    }

    /// [ARCH-RT-005]：从**现在**到生效帧还差多少帧（**向上取整**、整数精确、≥ 1）。
    ///
    /// 复用 [`Self::frames_until_tick`]（与 `advance_frames` 同一份有理数）⇒ 实时侧只需
    /// 整数比较；⛔ 无浮点、无超越函数、无分配/锁/I-O [MUST-GATE-001]。
    #[must_use]
    pub fn frames_until_audition_switch(&self) -> u64 {
        self.frames_until_tick(next_beat_tick(self.position_ticks()))
    }

    /// 从当前位置到 `tick` **还差多少帧**（向上取整；整数精确）。
    ///
    /// 语义：这是 [`Self::advance_frames`] 的逆运算 —— 返回值是使
    /// `position_ticks >= tick` 成立的**最小**帧数 `f`。也就是说，调用方在
    /// 当前位置推进 `f` 帧，播放头就**恰好**第一次碰到 `tick`。
    ///
    /// 用途：节拍器要把咔哒声放在**采样点精确**的拍边界上（[`crate::metronome`]），
    /// 而"拍"是 tick 栅格上的整数点。实时侧因此只做整数乘/除/取余：
    /// **没有**浮点、没有超越函数、没有分配/锁/I-O [MUST-GATE-001]。
    ///
    /// 推导（与 [`Self::advance_frames`] 同一份有理数）：
    ///
    /// ```text
    /// advance_frames(f) ⇒ position_ticks += floor((remainder + f × tick_num) / tick_den)
    /// 要求 floor((remainder + f × tick_num) / tick_den) >= tick − position_ticks
    /// ⇔ remainder + f × tick_num >= Δtick × tick_den
    /// ⇔ f >= (Δtick × tick_den − remainder) / tick_num
    /// ⇒ f = ceil(…)
    /// ```
    ///
    /// - `tick <= position_ticks` ⇒ `0`（已经到达或越过；不回绕、不返回负数）；
    /// - 速度有理数退化（`tick_num == 0` 或 `tick_den == 0`）⇒ `u64::MAX`
    ///   （"永远到不了"的显式表示，而不是猜一个帧数）。
    #[must_use]
    pub fn frames_until_tick(&self, tick: u64) -> u64 {
        self.frames_until_tick_with_tempo(tick, &[])
    }

    /// 带速度图地计算从当前位置到 `tick` 还差多少帧（向上取整、整数精确）。
    #[must_use]
    pub fn frames_until_tick_with_tempo(&self, tick: u64, points: &[TempoPoint]) -> u64 {
        if !points.is_empty() {
            return self.frames_until_tick_variable(tick, points);
        }
        let position = self.position_ticks;
        if tick <= position {
            return 0;
        }
        if self.tempo.tick_num == 0 || self.tempo.tick_den == 0 {
            return u64::MAX;
        }
        // `tick > position` ⇒ `delta >= 1` ⇒ `target >= tick_den > remainder`
        // ⇒ 下面的减法恒不下溢（`remainder` 恒 `< tick_den`，见 `advance_frames`）。
        let delta = u128::from(tick - position);
        let target = delta * u128::from(self.tempo.tick_den);
        let numerator = target - u128::from(self.remainder);
        u64::try_from(numerator.div_ceil(u128::from(self.tempo.tick_num))).unwrap_or(u64::MAX)
    }

    /// 变速工程的 [`Self::frames_until_tick_with_tempo`]：逐段累加，段边界处
    /// 余数清零（[`Self::advance_frames_variable`] 正好在边界上换段）。
    fn frames_until_tick_variable(&self, tick: u64, points: &[TempoPoint]) -> u64 {
        let mut position = self.position_ticks;
        if tick <= position {
            return 0;
        }
        let mut tempo = self.tempo;
        let mut remainder = self.remainder;
        let mut total = 0u64;
        loop {
            if tempo.tick_num == 0 || tempo.tick_den == 0 {
                return u64::MAX;
            }
            let boundary = self
                .next_tempo_point_after(position, points)
                .map_or(tick, |point| point.tick.min(tick));
            let delta = u128::from(boundary - position);
            let target = delta * u128::from(tempo.tick_den);
            if target < u128::from(remainder) {
                return u64::MAX;
            }
            let numerator = target - u128::from(remainder);
            let frames =
                u64::try_from(numerator.div_ceil(u128::from(tempo.tick_num))).unwrap_or(u64::MAX);
            total = total.saturating_add(frames);
            if boundary >= tick {
                return total;
            }
            position = boundary;
            remainder = 0;
            tempo = self.tempo_at_tick(position, points);
        }
    }

    /// 把当前读数发布到原子镜面（**实时路径**：只有原子写）。
    pub fn publish(&self, mirror: &TransportMirror) {
        mirror.store(self);
    }
}

/// 控制侧读到的走带读数（`Copy`，一致的一帧）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportReading {
    /// 状态。
    pub state: TransportState,
    /// 绝对位置（960 PPQ tick）。
    pub position_ticks: u64,
    /// 绝对位置（帧）。
    pub position_frames: u64,
    /// 实时侧累计应用的走带命令条数。
    pub commands_applied: u64,
    /// 实时侧累计推进的量子数。
    pub quanta_played: u64,
    /// 实时侧累计推进的 tick 数。
    pub ticks_advanced: u64,
}

impl TransportReading {
    /// 一个"还没有任何引擎"的中性读数（`EngineHost` 在 `reload` 之前用它）。
    #[must_use]
    pub const fn cold() -> Self {
        Self {
            state: TransportState::Stopped,
            position_ticks: 0,
            position_frames: 0,
            commands_applied: 0,
            quanta_played: 0,
            ticks_advanced: 0,
        }
    }
}

/// RT → 控制侧的走带读数镜面：原子量 + 版本号（seqlock）。
///
/// - 写者只有一个（实时线程），**只写不读**，因此永远不会被读者阻塞；
/// - 读者（UI/控制面）拿到的是**同一瞬间**的状态与位置（版本号配对），
///   不会出现"状态说 Playing、位置还是上一量子"的撕裂读数；
/// - 没有锁、没有分配：`TransportMirror::new()` 是唯一会分配的地方
///   （由控制线程在打开设备之前调用）。
#[derive(Debug)]
pub struct TransportMirror {
    version: AtomicU64,
    state: AtomicU8,
    position_ticks: AtomicU64,
    position_frames: AtomicU64,
    commands_applied: AtomicU64,
    quanta_played: AtomicU64,
    ticks_advanced: AtomicU64,
    /// ⭐ 逐格片段激发是否真的在响（与走带读数分开：它不参与 seqlock 的
    /// 一致性配对，只作 UI 指示；`false` 是默认，⛔ 不靠状态行猜）。
    clip_launch_active: AtomicBool,
}

impl Default for TransportMirror {
    fn default() -> Self {
        Self::new()
    }
}

impl TransportMirror {
    /// 建一个全零的镜面（`Stopped` / tick 0）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: AtomicU64::new(0),
            state: AtomicU8::new(TransportState::Stopped.code()),
            position_ticks: AtomicU64::new(0),
            position_frames: AtomicU64::new(0),
            commands_applied: AtomicU64::new(0),
            quanta_played: AtomicU64::new(0),
            ticks_advanced: AtomicU64::new(0),
            clip_launch_active: AtomicBool::new(false),
        }
    }

    /// **实时侧**发布一个读数：奇数版本 → 写字段 → 偶数版本（`Release`）。
    fn store(&self, transport: &Transport) {
        self.version.fetch_add(1, Ordering::Release);
        self.state.store(transport.state.code(), Ordering::Relaxed);
        self.position_ticks
            .store(transport.position_ticks, Ordering::Relaxed);
        self.position_frames
            .store(transport.position_frames, Ordering::Relaxed);
        self.commands_applied
            .store(transport.commands_applied, Ordering::Relaxed);
        self.quanta_played
            .store(transport.quanta_played, Ordering::Relaxed);
        self.ticks_advanced
            .store(transport.ticks_advanced, Ordering::Relaxed);
        self.version.fetch_add(1, Ordering::Release);
    }

    /// **实时侧**发布逐格激发指示（一次原子写；⛔ 不进 seqlock）。
    pub fn store_clip_launch_active(&self, active: bool) {
        self.clip_launch_active.store(active, Ordering::Release);
    }

    /// 控制侧读逐格激发指示（默认 `false`）。
    #[must_use]
    pub fn clip_launch_active(&self) -> bool {
        self.clip_launch_active.load(Ordering::Acquire)
    }

    /// 控制侧读取一个**一致**的读数。
    ///
    /// 版本号奇数 = 写者正在写 ⇒ 重读。写者从不等待读者，因此这里不可能死锁；
    /// 单线程（判据/控制面显式驱动）时第一次就能配对成功。
    #[must_use]
    pub fn read(&self) -> TransportReading {
        loop {
            let before = self.version.load(Ordering::Acquire);
            if before & 1 == 1 {
                core::hint::spin_loop();
                continue;
            }
            let reading = TransportReading {
                state: TransportState::from_code(self.state.load(Ordering::Relaxed)),
                position_ticks: self.position_ticks.load(Ordering::Relaxed),
                position_frames: self.position_frames.load(Ordering::Relaxed),
                commands_applied: self.commands_applied.load(Ordering::Relaxed),
                quanta_played: self.quanta_played.load(Ordering::Relaxed),
                ticks_advanced: self.ticks_advanced.load(Ordering::Relaxed),
            };
            if self.version.load(Ordering::Acquire) == before {
                return reading;
            }
        }
    }
}
