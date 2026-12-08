//! 通道条：把既有器件串成一条固定顺序的**逐样本**链。[ARCH-RT-001] [ARCH-DET-001] [ARCH-DSP-001]
//!
//! 本模块**不实现**任何滤波器、EQ 或压缩器算法。它的全部内容是**组合**：
//! 复用 [`crate::shaping::ShapingEq`]、[`crate::filter::LadderFilter`] 与
//! [`crate::compressor::Compressor`]，一处实现、一处参数 [ARCH-DSP-001]。
//!
//! ## 1. 规范怎么说"通道条"（原文引用）
//!
//! 规范**有**对通道条的产地与内容的要求，共两处：
//!
//! | 出处 | 原文 |
//! | :--- | :--- |
//! | `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:109` | `- 通道条算法 ➔ crates/yeban-dsp/src/channel_strip.rs（EQ、滤波、动态旁通链）` |
//! | `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:411` | `\| **内部 DSP 拓扑调度** \| - \| **1.00 ms** \| 声部合成、通道条 EQ/压缩与 PDC 延迟线插入计算 \|` |
//!
//! `crates/yeban-dsp/Cargo.toml:3` 的包描述也把"通道条"列为本 crate 的交付之一。
//!
//! **规范没有规定的**（下面是工程选择，逐条给出理由）：
//!
//! 1. **三级的先后顺序**。规范只写了"EQ、滤波、动态旁通链"这个**无序**的集合。
//! 2. **各级的参数域**（截止频率范围、增益范围、旁通语义）。
//! 3. **计量口径**（峰值 / RMS 的窗口与联动规则）。
//!
//! 规范里出现的"通道条"另有一批**界面**含义（`crates/yeban-app/ui/console/mixer_console.slint`
//! 的 `track-{i}-channel-strip`、`docs/ledger/app-mixer-notes.md:153`）。那些是**混音台控件**，
//! 与本模块不是同一个东西。本模块只做 dsp 层的器件；接线是引擎侧的独立裁决。
//!
//! ## 2. 信号顺序（**这是契约**，判据 `stage_order_is_the_contract` 钉住它）
//!
//! ```text
//! ① 输入增益   s ← s · 10^(input_gain_db/20)                ← 逐样本，无状态
//! ② EQ         ShapingEq（低架 / 中频峰 / 高架）             ← 块 API，见 §3
//! ③ 滤波       LadderFilter（四极梯形低通）                  ← 逐样本
//! ④ 动态       Compressor（RMS 检波 + 软膝 + 增益弹道）      ← 逐样本
//! ⑤ 输出增益   s ← s · 10^(output_gain_db/20)                ← 逐样本，无状态
//! ```
//!
//! 为什么是**这个**顺序：
//!
//! | 决定 | 理由 |
//! | :--- | :--- |
//! | 输入增益在**最前** | 它是"配平"（trim）。放在最前 ⇒ 后面三级的阈值与截止频率都定义在**配平之后**的电平上。这是调音台通道条的既有做法：先定工作电平，再处理。 |
//! | EQ 在滤波**之前** | EQ 是音色塑形，滤波是限带。滤波放在 EQ 之后 ⇒ **限带说了最后一句**：高架提升之后紧跟低通，被提升的高频仍会被低通切掉。反过来的话，低通之后的高架提升会重新把高频抬起来，限带就失效了。 |
//! | 滤波在动态**之前** | 压缩器的**检波器**必须看见限带之后的信号。若压缩在前，被滤波去掉的隆隆声与超声噪声仍然会驱动增益衰减 ⇒ 听不见的东西压缩了听得见的东西。这是通道条把高通放在动态之前的**唯一**理由。 |
//! | 输出增益在**最后** | 它是通道条的末级输出增益，不是界面推子（`volume_db`）。界面推子在声部级、本通道条之前，会改变压缩器看到的电平；本级的输出增益放在最后 ⇒ **不改变**压缩量。若把它放到动态之前，它就是第二个输入增益，压缩器会跟着它走（"推上去反而压得更狠"）。 |
//!
//! ## 3. EQ 的块 API 适配（本模块唯一一处非逐样本的代码）
//!
//! [`crate::shaping::ShapingEq::process`] 的签名是块式的（`in_l/in_r/out_l/out_r`
//! 四个切片），它是既有器件，本票**不重写**它。本模块把它切成
//! [`EQ_CHUNK_FRAMES`] 帧的小块调用，中间落在**栈数组**上：
//!
//! - 栈数组是定长 `[f32; EQ_CHUNK_FRAMES]` ⇒ **零堆分配**（§6）。
//! - 系数在每次 `ShapingEq::process` 里按 `(params, sample_rate)` 重算。重算是
//!   **幂等**的：同一组参数算出同一组系数。因此"调用方怎么切块"与"内部怎么切块"
//!   都不改变输出（§5 的判据实测这一点）。
//!
//! ⚠ **平坦 EQ 不是逐位恒等变换**（本票实测）。`ShapingEq` 的三个双二阶在 0 dB 时
//! 系数在数学上恒等（`b0 = 1`、`b1 = a1`、`b2 = a2`），但直接型递推在 `f32` 下会留下
//! 末位舍入：判据 `the_eq_really_changes_the_level` 实测 48 000 帧里有 **47 900** 帧
//! 与"EQ 全旁通"逐位不同，**最大绝对差 4.566e-5**。`crates/yeban-dsp/src/shaping.rs:798`
//! 的 `eq_flat_is_unity` 断言的是**幅频响应** `|gain| < 0.05 dB`，不是逐位恒等。
//! ⇒ 本模块**只**声称平坦 EQ 在 `4.6e-5` 以内，**不**声称逐位透明。
//! （真正逐位透明的做法是把 `eq_enabled` 设为 `false`，判据
//! `an_all_bypassed_strip_at_unity_gain_is_bit_identical` 钉住这一点。）
//!
//! ## 4. 旁通（`*_enabled`）
//!
//! 规范写的是"动态**旁通链**"。本模块把它读成：链上每一级都可以被旁通。因此
//! [`ChannelStripParams`] 有 `eq_enabled` / `filter_enabled` / `compressor_enabled`
//! 三个开关。语义（**声明的**，不是副作用）：
//!
//! - 旁通 = **整级不执行**（不调用它的 `process*`）。该级的状态因此**不推进**。
//! - 运行中翻转开关会产生**不连续**（该级的记忆被跳过一拍）。本模块**不做**旁通
//!   交叉淡化，也不做参数平滑；爆音消除是调用方的职责 [ARCH-DSP-001]。
//! - 增益级（输入 / 输出）没有开关：`0 dB` 已经是数学恒等（`db_to_gain(0) = 1.0`，
//!   一次乘 1.0 不改动任何位）。
//!
//! ## 5. 与块切分的关系（[ARCH-DET-001]）
//!
//! 链上三级的状态全部是**逐样本前向递归**：EQ 的 3 个双二阶、滤波的 4 个积分器、
//! 压缩器的 2 个标量。没有任何一级有前视缓冲、延迟线或跨块状态。加上 §3 的
//! "系数重算幂等"，本器件满足：
//!
//! > 同一输入信号，无论 `process_stereo` / `process_mono` 被怎样切分，输出**逐位相同**。
//!
//! 延迟为 0（[`ChannelStrip::latency_samples`]），不参与 PDC。
//! 判据 `chunking_does_not_change_output` 实测这条。
//!
//! ## 6. 数值边界（⛔ 不许 NaN / Inf）与实时安全
//!
//! | 项 | 处理 |
//! | :--- | :--- |
//! | 输入样本 `NaN` | [提前] 归零（[`crate::meter::sanitize_sample`]） |
//! | 输入样本 `±∞` / 越界 | [提前] 钳到 `±`[`crate::meter::MAX_LINEAR_MAGNITUDE`]（`16.0`） |
//! | 参数 `NaN` / `±∞` | [构造期] [`ChannelStripParams::sanitised`] 钳到合法域，见该函数文档 |
//! | 采样率 `NaN` / `0` / 负数 | [构造期] 钳到 [`crate::MIN_SAMPLE_RATE`]（复用 [`crate::math`] 的同名口径） |
//! | 输出 | [出口] 非有限值替换为 `0.0`（[`finite_or_zero`]，最后一道兜底） |
//!
//! 逐样本路径里**没有** `Vec` / `Box` / `String` / `format!` / `println!` / 锁 / 文件 I/O。
//! [`ChannelStrip`] 本身**不含任何 `Vec`**：全部状态是定长数组与标量。运行期读数见
//! `tests/channel_strip_rt_zero_alloc.rs`。
//!
//! ### 6.1 出口兜底 [`finite_or_zero`] 的可达性（**实测的未证事实**）
//!
//! 出口兜底是"最后一道保险"，本票**没有**证据表明它在当前参数域下会触发：
//! 把这两行删掉（注入 I4）之后，`cargo test -p yeban-dsp` 的全部 **223** 条判据
//! 仍然全绿（`204 + 4 + 3 + 3 + 4 + 5`，退出码 0）。原因在 §5 / §6 的构造：输入先经
//! [`sanitize_sample`] 钳到 `±16`，参数经 `ChannelStripParams::sanitised` 钳到合法域，
//! 三个器件各自有界 ⇒ 链上不会产生非有限值。
//!
//! **因此**：本兜底是**防御性**的，不是"被证明会走到"的路径。保留它的理由是
//! "任何未来的参数域扩张下出口仍然有限"；⛔ **不要**把它当成一条已验证的判据读。
//!
//! ## 7. 判据的牙（注入实测，逐条记录）
//!
//! | 注入 | 改了什么 | 结果 |
//! | :--- | :--- | :--- |
//! | I1 | 把 §2 的③滤波与④动态**互换** | **红 2 条**：`the_chain_matches_an_independently_built_reference_chain`（4095 / 4096 帧不同，最大差 6.392e-2）与 `stage_order_is_the_contract`（0 / 4096 不同 ⇒ 模块与"互换后的参照"变成同一条链） |
//! | I2 | `process_stereo` 直接 `return`（通道条完全不工作） | **红 6 条**：`hostile_inputs_never_escape_as_non_finite`（`NaN`/`inf` 原样穿出）、`the_eq_really_changes_the_level`、`the_chain_matches_an_independently_built_reference_chain`、`mono_path_matches_a_duplicated_stereo_pair`、`degenerate_slice_lengths_do_not_panic`、`set_params_and_sample_rate_are_live_and_allocation_free_paths`；另加运行期零分配那两条判据的**覆盖度自检**报红 |
//! | I3 | 在 `process_stereo` 的 chunk 循环里加一次 `Vec::<u8>::with_capacity(1)` | **红 2 条**：`rt_path_allocates_nothing_over_10_000_quanta` 报 `allocations=20000 deallocations=20000`；`the_eq_block_path_allocates_nothing_with_and_without_the_eq` 报 `allocations=40000 deallocations=40000` |
//! | I4 | **删掉**出口兜底（§6.1） | ⚠ **不红**：全部 223 条判据仍绿 ⇒ 见 §6.1 的可达性声明 |

use crate::compressor::{Compressor, CompressorParams};
use crate::filter::LadderFilter;
use crate::math::{db_to_gain, sanitise_sample_rate};
use crate::meter::{dbfs, sanitize_sample};
use crate::shaping::{Biquad, EqParams, ShapingEq};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 增益级（输入 / 输出）的**下界**（dB）。`-60 dB` ≈ 增益 `0.001`。
pub const MIN_GAIN_DB: f32 = -60.0;

/// 增益级（输入 / 输出）的**上界**（dB）。`+24 dB` ≈ 增益 `15.849`。
pub const MAX_GAIN_DB: f32 = 24.0;

/// 低通截止频率的下界（Hz）。
pub const MIN_CUTOFF_HZ: f32 = 20.0;

/// 低通截止频率的上界（Hz）。这个值在 44.1 kHz 下仍低于 Nyquist，
/// 更低的采样率下由 [`LadderFilter::configure`] 自己再钳一次。
pub const MAX_CUTOFF_HZ: f32 = 20_000.0;

/// 内部 EQ 分块的帧数。
///
/// 它**不影响输出**（§3 / §5），只影响系数重算的频率。`64` 与"每量子一次系数重算"
/// 同量级，且让栈占用保持在 4 × 64 × 4 B = 1 KiB。
pub const EQ_CHUNK_FRAMES: usize = 64;

/// mono-maker 转折频率的上界（Hz）。
///
/// `1000 Hz` 是"还能叫 mono-maker"的上限：再往上就把整个低频段以上的 side 也丢了，
/// 那是 [`ChannelStripParams::width`] 的活儿（`width = 0` 就是全频段单声道），
/// 而不是一条"只折低频"的判据。判据 `the_mono_maker_only_touches_the_side_band`
/// 用 `120 Hz` 这个实际取值钉住方向。
pub const MAX_MONO_BELOW_HZ: f32 = 1000.0;

/// mono-maker 的旁通阈值（Hz）：`mono_below_hz <= 0` 时整级不执行。
pub const MONO_BELOW_BYPASS_HZ: f32 = 0.0;

// ---------------------------------------------------------------------------
// 参数
// ---------------------------------------------------------------------------

/// 低通滤波级的参数（[`LadderFilter`] 的三个旋钮）。
///
/// 它们是 [`LadderFilter::configure`] 的实参，本模块**不**改变它的含义。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterParams {
    /// 截止频率（Hz），钳到 `[`[`MIN_CUTOFF_HZ`]`, `[`MAX_CUTOFF_HZ`]`]`。
    pub cutoff_hz: f32,
    /// 谐振量（`0..=1` 的旋钮值）。
    pub resonance: f32,
    /// 驱动量（`0..=1` 的旋钮值）。
    pub drive: f32,
}

impl FilterParams {
    /// 默认参数：截止 `20 kHz`（链上最透明的一侧）、无谐振、无驱动。
    pub const DEFAULT: Self = Self {
        cutoff_hz: MAX_CUTOFF_HZ,
        resonance: 0.0,
        drive: 0.0,
    };

    /// 返回把每个字段钳到合法域后的副本。**全定义**：任何输入（含 `NaN`/`∞`）都有返回值。
    ///
    /// | 字段 | 合法域 | 低于下界 | 高于上界 | `NaN` / `±∞` |
    /// | :--- | :--- | :--- | :--- | :--- |
    /// | `cutoff_hz` | `[`[`MIN_CUTOFF_HZ`]`, `[`MAX_CUTOFF_HZ`]`]` | 下界 | 上界 | **上界** |
    /// | `resonance` | `[0, 1]` | `0` | `1` | **`0`** |
    /// | `drive` | `[0, 1]` | `0` | `1` | **`0`** |
    ///
    /// ⚠ `cutoff_hz` 的非有限输入归到**上界**（不像 [`CompressorParams::sanitised`] 归下界）。
    /// 理由是本级是**低通**：截止频率越高，去掉的东西越少 ⇒ 高频端是**保守**的一侧。
    /// 归到下界（20 Hz）会把几乎整个频带切掉，那是一次巨大的、听得见的改动。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            cutoff_hz: clamp_or(self.cutoff_hz, MIN_CUTOFF_HZ, MAX_CUTOFF_HZ, MAX_CUTOFF_HZ),
            resonance: clamp_or(self.resonance, 0.0, 1.0, 0.0),
            drive: clamp_or(self.drive, 0.0, 1.0, 0.0),
        }
    }
}

impl Default for FilterParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 低切（高通）参数。`#341`。
///
/// **旁通语义**：`freq_hz <= [`Self::BYPASS_HZ`]`（即 `<= 0 Hz`）时整级不执行。
/// 用频率而不是布尔开关，是因为"低切 0 Hz"在设备参数表里只是一个数字 —— 不需要
/// 第二个字段表达"关"，也就不会出现 `enabled = true` 而 `freq = 0` 这种自相矛盾的组合。
///
/// ⚠ 旁通阈值曾是 `20 Hz`（"20 Hz 已是听阈下沿，切在这里等于没切"）。那是对
/// 可听频率的判断，对**直流**是错的：直流是 0 Hz，20 Hz 高通本应把它滤掉；
/// 而 `hpf_hz = 20` 被当成旁通，Master 的 20 Hz 高通从未滤波，直流偏置
/// −0.0247 原样留在混音里（凛冬 v6 实测）。Logic Pro 的通道 EQ 高通可设到
/// 20 Hz 且是真实滤波 —— 本修法与之对齐：20 Hz 是滤波，不是旁通。
///
/// Q 固定 [`Self::Q`]（Butterworth，最平坦的通带）：低切的作用是**去掉**，
/// 不是"在转折点做一个峰"。要共振用 EQ 的低架或中频峰。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HpfParams {
    /// 转折频率（Hz）。滤波时钳到 `20..=1000`；`<= 0` 表示旁通。
    pub freq_hz: f32,
}

impl HpfParams {
    /// 低于等于此频率视为旁通。`0 Hz` 是"关"的哨兵值（与 mono-maker 的
    /// `MONO_BELOW_BYPASS_HZ = 0.0` 同口径）；20 Hz 是真实滤波，可作直流阻断。
    pub const BYPASS_HZ: f32 = 0.0;
    /// 滤波频率下界（Hz）。高于 0 但低于此值的频率钳到此处。
    pub const MIN_HZ: f32 = 20.0;
    /// 频率上界（Hz）。
    pub const MAX_HZ: f32 = 1000.0;
    /// 固定 Q（Butterworth，`1/√2`）。
    pub const Q: f32 = core::f32::consts::FRAC_1_SQRT_2;
    /// 默认：旁通。
    pub const DEFAULT: Self = Self {
        freq_hz: Self::BYPASS_HZ,
    };

    /// 钳到合法域；`<= 0` 与非有限值归到**旁通**（最不改变信号的一侧）。
    ///
    /// 注意 `<= 0` 必须先于钳制返回：`clamp_or(0, MIN_HZ, MAX_HZ, _)` 会把
    /// 旁通值 0 钳成 20 Hz，那是滤波不是旁通。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            freq_hz: if !self.freq_hz.is_finite() || self.freq_hz <= Self::BYPASS_HZ {
                Self::BYPASS_HZ
            } else {
                self.freq_hz.clamp(Self::MIN_HZ, Self::MAX_HZ)
            },
        }
    }

    /// 是否旁通。
    #[must_use]
    pub fn is_bypassed(self) -> bool {
        self.freq_hz <= Self::BYPASS_HZ
    }
}

impl Default for HpfParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 动态 EQ 参数。`#342`。
///
/// 一个**只看自己那一段**的中频压缩：带通检波 → 超过阈值按 [`Self::RATIO`] 压 →
/// 峰值衰减不超过 [`Self::max_cut_db`]。固定参数（Q / 比率 / 时间常数）写在这里而不是
/// 暴露成字段，理由是它们没有"调错会毁掉音色"的区间，而暴露它们会让设备参数表
/// 多出 4 个几乎不会被自动化的拼写。
///
/// ## 检波源：键路由在 ⇒ 吃键（`#345`）
///
/// 同一台器件有两条入口：[`ChannelStrip::process_stereo`] 走**自检波**（检波器读
/// 节目自己的带通），[`ChannelStrip::process_stereo_with_key`] 走**键检波**
/// （检波器读键信号的同一段带通，处理仍施加在节目上）。
/// 因此"Bass 在 Kick 的 85 Hz 上让路"不需要第二台器件、也不需要新的布尔开关 ——
/// **有没有键**就是那个开关：引擎只在图里存在 `RoutingKind::Sidechain` 边时
/// 才会把键送进来（`RoutingPlan::key_route`）。
///
/// **旁通语义**：`max_cut_db <= 0` 时整级不执行。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynEqParams {
    /// 被处理频带的中心频率（Hz）。钳到 `80..=12000`。
    pub freq_hz: f32,
    /// 触发阈值（dBFS，带通电平）。钳到 `-60..=0`。
    pub threshold_db: f32,
    /// 最大衰减量（dB，正数）。钳到 `0..=18`；`0` = 旁通。
    pub max_cut_db: f32,
    /// ⭐ 带通/峰值的 Q（`#346`，本仓新增）。钳到 `0.3..=8.0`。
    ///
    /// **为什么它必须是字段**：`Q` 固定 `0.9` 时，`4.8 kHz` 的 −4 dB 凹槽
    /// 实测覆盖 `2.4–9.6 kHz`（约两个八度）—— 那正好把 3–6 kHz 的"刺"和
    /// 8–10 kHz 的"齿音"一起压掉，同时把 2.5 kHz 的清晰度带走。评审要的是
    /// "扫描 3–6 kHz、找一个点、窄带宽（High Q）"：`Q 2.8` 在 `4.8 kHz` 只覆盖
    /// `3.9–6.0 kHz`。没有这个字段，那条处方**无法照做**。
    pub q: f32,
    /// ⭐ 压缩比（`#346`）。钳到 `1.0..=20.0`；`1.0` = 不压（等价旁通）。
    ///
    /// 固定 `4.0` 把"−3 dB 的轻微收刺"和"−12 dB 的硬性压扁"锁在同一个斜率上：
    /// 想要更大衰减量只能抬 `max_cut_db`，于是超过阈值的第一 dB 就跳 3 dB 的台阶。
    pub ratio: f32,
}

impl DynEqParams {
    /// 中心频率下界（Hz）。
    pub const MIN_FREQ: f32 = 80.0;
    /// 中心频率上界（Hz）。
    ///
    /// `#345` 从 `4000` 提到 `12000`：`4000` 让"6–10 kHz 的 De-Esser"这一档
    /// **根本够不到**（`deq_freq=7000` 会被钳回 4000，听感与预期完全不符）。
    /// 上界取 `12000` 而不是更高，理由有两条：
    ///
    /// 1. **Nyquist**：本仓库最低支持 [`crate::MIN_SAMPLE_RATE`]（44.1 kHz 系）⇒
    ///    Nyquist 22.05 kHz；`12000 / 22050 = 0.54` 仍让双二阶的极点远离单位圆，
    ///    `48 kHz` 下更宽松（`0.25`）。再往上（例如 16 kHz）在 44.1 kHz 会贴近
    ///    双二阶的数值病态区，而本仓库不做频率预畸变的二次校正。
    /// 2. **判据覆盖**：`Q` 固定 [`Self::Q`]（`0.9`）⇒ `12 kHz` 处的 −3 dB 带宽
    ///    约 `12 kHz / 0.9 ≈ 13 kHz`，已覆盖到 Nyquist 之上；再高的中心频率
    ///    只是把整条带的检波器变成"高频总和"，没有新的分辨力。
    pub const MAX_FREQ: f32 = 12000.0;
    /// Q 的缺省值（与 EQ 中频段的默认带宽同量级）。
    pub const Q: f32 = 0.9;
    /// Q 的合法域（下界 ⇒ 约两个八度；上界 ⇒ 约 1/6 八度，够"扫点"）。
    pub const MIN_Q: f32 = 0.3;
    /// Q 的合法域上界。
    pub const MAX_Q: f32 = 8.0;
    /// 压缩比的缺省值。
    pub const RATIO: f32 = 4.0;
    /// 压缩比的合法域（`1.0` = 不压）。
    pub const MIN_RATIO: f32 = 1.0;
    /// 压缩比的合法域上界。
    pub const MAX_RATIO: f32 = 20.0;
    /// 起振时间常数（秒）。`8 ms` 跟得上音符包络，慢到不会在单个周期上抽气。
    pub const ATTACK_S: f32 = 0.008;
    /// 释放时间常数（秒）。`160 ms` 让句子之间能回位。
    pub const RELEASE_S: f32 = 0.160;
    /// 衰减量上界（dB）。
    pub const MAX_CUT_DB: f32 = 18.0;
    /// 阈值下界（dBFS）。
    pub const MIN_THRESHOLD_DB: f32 = -60.0;
    /// 阈值上界（dBFS）。
    pub const MAX_THRESHOLD_DB: f32 = 0.0;
    /// 默认：**旁通**（`max_cut_db = 0`），因此未配置的通道条与接线前逐位相同。
    pub const DEFAULT: Self = Self {
        freq_hz: 300.0,
        threshold_db: -24.0,
        max_cut_db: 0.0,
        q: Self::Q,
        ratio: Self::RATIO,
    };

    /// 钳到合法域；非有限值归到**旁通**。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            freq_hz: clamp_or(self.freq_hz, Self::MIN_FREQ, Self::MAX_FREQ, 300.0),
            threshold_db: clamp_or(
                self.threshold_db,
                Self::MIN_THRESHOLD_DB,
                Self::MAX_THRESHOLD_DB,
                -24.0,
            ),
            max_cut_db: clamp_or(self.max_cut_db, 0.0, Self::MAX_CUT_DB, 0.0),
            q: clamp_or(self.q, Self::MIN_Q, Self::MAX_Q, Self::Q),
            ratio: clamp_or(self.ratio, Self::MIN_RATIO, Self::MAX_RATIO, Self::RATIO),
        }
    }

    /// 是否旁通。
    #[must_use]
    pub fn is_bypassed(self) -> bool {
        self.max_cut_db <= 0.0
    }
}

impl Default for DynEqParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 通道条的全部参数。
///
/// 全部字段是 `f32` 或 `bool`；单位在字段名里写明（`_db` = dB、`_hz` = Hz）。
/// 非法值**不会 panic**：它们经 [`ChannelStripParams::sanitised`] 钳到合法域，
/// 该函数在 [`ChannelStrip::new`] 与 [`ChannelStrip::set_params`] 里各调用一次。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelStripParams {
    /// 输入增益（trim，dB）。链上**第一级**。钳到 `[`[`MIN_GAIN_DB`]`, `[`MAX_GAIN_DB`]`]`。
    pub input_gain_db: f32,
    /// 低切级参数（`#341`）。链上**第二级**，在 EQ 之前。
    pub hpf: HpfParams,
    /// 是否执行 EQ 级（见模块注释 §4 的旁通语义）。
    pub eq_enabled: bool,
    /// EQ 参数，直接交给 [`ShapingEq::process`]。
    pub eq: EqParams,
    /// 是否执行滤波级。
    pub filter_enabled: bool,
    /// 低通参数。
    pub filter: FilterParams,
    /// 是否执行动态级。
    pub compressor_enabled: bool,
    /// 压缩器参数，**复用** [`CompressorParams`]（本模块不定义第二份）。
    pub compressor: CompressorParams,
    /// 动态 EQ 参数（`#342`）。链上**第四级**，在 EQ 之后、低通之前。
    pub dyn_eq: DynEqParams,
    /// 立体声宽度（M/S 缩放，`#343`）。`1.0` = 原样，`0.0` = 单声道，`2.0` = 加倍。
    /// 钳到 `0..=2`。
    pub width: f32,
    /// ⭐ **M/S 中频增益**（`#346`，本仓新增）：只加在 **mid** 上的一个峰值均衡（dB）。
    ///
    /// `0.0` = 旁通（本级不执行，且 M/S 往返一次都不做 ⇒ 逐位透明）。
    ///
    /// **为什么需要它**：本仓的中频均衡（`eq.mid_*`）是**全带宽**的 —— 抬 3 kHz 会
    /// 同时抬 side 里的镲片与混响尾巴，声场因此变"糊"。而"让人声/主旋律更突出"
    /// 在 M/S 域里是**只抬 mid**：中心更清楚，两侧不动。这就是评审 §2 的
    /// "Mid Channel 提升 2–4 kHz"。
    pub ms_mid_gain_db: f32,
    /// M/S 中频峰值的中心频率（Hz）。钳到 `100..=12000`。
    pub ms_mid_freq_hz: f32,
    /// **mono-maker**（`#344`）：把这个频率以下的 side 分量整段丢掉的转折频率（Hz）。
    /// `0` = 旁通；钳到 `0..=`[`MAX_MONO_BELOW_HZ`]。
    ///
    /// 语义（**这是契约**）：`side ← HighPass₂(side, mono_below_hz)`。
    /// 二阶 Butterworth：转折点 −3 dB、一个八度以下 −12 dB、两个八度 −24 dB。
    /// 本级**不改变 mid**、不改变高频 side（`mono_below_hz` 的 4 倍以上一位不动）。
    /// `width` 在它**之前**生效 ⇒ 宽度缩放整条 side（含低频），mono-maker 再切低频。
    pub mono_below_hz: f32,
    /// 输出增益（通道条末级，非界面推子；界面无读数，仅自动化/MCP 可写，dB）。
    pub output_gain_db: f32,
}

impl ChannelStripParams {
    /// M/S 中频的下界（Hz）：低于此值等于"只在低频中央加厚"，那是 `eq.low_*` 的活。
    pub const MS_MID_MIN_HZ: f32 = 100.0;
    /// M/S 中频的上界（Hz）。
    pub const MS_MID_MAX_HZ: f32 = 12000.0;
    /// M/S 中频的固定 Q（与 `eq.mid_q` 的缺省同量级：一个八度左右）。
    pub const MS_MID_Q: f32 = 0.9;

    /// 默认参数：输入 / 输出增益 `0 dB`（数学恒等），三级**全部启用**，
    /// EQ 平坦（[`EqParams::default`]），低通截止 `20 kHz`（最透明），
    /// 压缩用 [`CompressorParams::DEFAULT`]。
    pub const DEFAULT: Self = Self {
        input_gain_db: 0.0,
        hpf: HpfParams::DEFAULT,
        eq_enabled: true,
        eq: EqParams {
            low_gain: 0.0,
            low_freq: 200.0,
            mid_gain: 0.0,
            mid_freq: 1000.0,
            mid_q: 0.9,
            mid2_gain: 0.0,
            mid2_freq: 3000.0,
            mid2_q: 0.9,
            high_gain: 0.0,
            high_freq: 4000.0,
        },
        filter_enabled: true,
        filter: FilterParams::DEFAULT,
        compressor_enabled: true,
        compressor: CompressorParams::DEFAULT,
        dyn_eq: DynEqParams::DEFAULT,
        ms_mid_gain_db: 0.0,
        ms_mid_freq_hz: 2000.0,
        width: 1.0,
        mono_below_hz: MONO_BELOW_BYPASS_HZ,
        output_gain_db: 0.0,
    };

    /// 返回把每个字段钳到合法域后的副本。**全定义**：任何输入（含 `NaN`/`∞`）都有返回值。
    ///
    /// 增益级用 [`sanitise_gain_db`]：非有限值归到 **`0 dB`**（恒等），不归到下界。
    /// 理由与 [`CompressorParams::sanitised`] 的"归下界"不同 —— 对**增益**而言 `0 dB`
    /// 才是保守的一侧：`-60 dB` 是静音，那是一次巨大的、听得见的改动；而 `0 dB`
    /// 逐位透明（`x · 1.0`）。两者的共同原则是"非有限输入取**最不改变信号**的一侧"，
    /// 只是在 dB 增益轴上那一侧是 `0`，在阈值轴上那一侧是下界。
    ///
    /// EQ 的每个字段用的是 [`ShapingEq::process`] 内部的同一组上下界与同一个
    /// fallback（见 `crates/yeban-dsp/src/shaping.rs` 的 `clamp_or`），因此本函数
    /// 的输出与 `ShapingEq` 自己的钳制**一致**，不会互相覆盖。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            input_gain_db: sanitise_gain_db(self.input_gain_db),
            hpf: self.hpf.sanitised(),
            eq_enabled: self.eq_enabled,
            eq: sanitise_eq(self.eq),
            filter_enabled: self.filter_enabled,
            filter: self.filter.sanitised(),
            compressor_enabled: self.compressor_enabled,
            compressor: self.compressor.sanitised(),
            dyn_eq: self.dyn_eq.sanitised(),
            ms_mid_gain_db: sanitise_gain_db(self.ms_mid_gain_db),
            ms_mid_freq_hz: clamp_or(
                self.ms_mid_freq_hz,
                Self::MS_MID_MIN_HZ,
                Self::MS_MID_MAX_HZ,
                2000.0,
            ),
            width: clamp_or(self.width, 0.0, 2.0, 1.0),
            mono_below_hz: clamp_or(
                self.mono_below_hz,
                MONO_BELOW_BYPASS_HZ,
                MAX_MONO_BELOW_HZ,
                MONO_BELOW_BYPASS_HZ,
            ),
            output_gain_db: sanitise_gain_db(self.output_gain_db),
        }
    }
}

impl Default for ChannelStripParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

// ---------------------------------------------------------------------------
// 器件
// ---------------------------------------------------------------------------

/// 一条通道条：输入增益 → EQ → 滤波 → 动态 → 输出增益（顺序见模块注释 §2）。
///
/// 全部状态是**定长数组与标量**，`Copy` 之外没有堆所有权，**不含 `Vec`/`Box`**
/// ⇒ 构造之后不再有任何堆交互 [ARCH-RT-001]。
#[derive(Clone, Copy, Debug)]
pub struct ChannelStrip {
    params: ChannelStripParams,
    sample_rate: f32,
    /// 输入增益的线性值（`db_to_gain(input_gain_db)`，构造期算一次）。
    input_gain: f32,
    /// 输出增益的线性值。
    output_gain: f32,
    /// ② 低切级状态（左右各一份，理由同 `filter_l`：biquad 的状态是逐声道递推）。
    hpf_l: Biquad,
    /// ② 低切级状态，右声道。
    hpf_r: Biquad,
    /// ③ 级状态。
    eq: ShapingEq,
    /// ④ 动态 EQ 的**侧链检波**带通（单声道，只用 `v[0]`）。
    deq_det: Biquad,
    /// ④ 动态 EQ 的立体声峰值滤波器（[`Biquad`] 内部已按左/右独立保存状态）。
    deq_l: Biquad,
    /// ④ 动态 EQ 的包络（线性，带通电平的跟随值）。
    deq_env: f32,
    /// ④ 动态 EQ 预计算起音/释音单样本衰减系数（避免每块调用两次 `libm::expf`）。
    deq_attack: f32,
    deq_release: f32,
    /// ④ 上一次写入 `deq_l` 的衰减量（dB），未变化时跳过 `configure_deq_peak` 三角/幂计算。
    deq_last_cut: f32,
    /// ④⁗ **M/S 中频**的峰值滤波器（`#346`）：只作用在 side/mid 分解后的 mid 上。
    ms_mid: Biquad,
    /// ④⁗ mono-maker 的 **side 高通**（`#344`）：二阶，状态是左右声道**共用的那一条**
    /// side 序列（`0.5·(L−R)`）的递推 —— 一个双二阶就够，⛔ 不是左右各一份。
    ///
    /// 旁通时它是 [`Biquad::identity`] 且**不被调用**（`mono_below_hz <= 0` 时整级跳过）
    /// ⇒ 不会污染 `width == 1.0` 的逐位透明。
    side_hp: Biquad,
    /// ③ 级状态，**左**声道。
    ///
    /// ⚠ [`LadderFilter`] 是**单声道**器件（一个 4 级状态、一个输入一个输出）。
    /// 立体声通道条需要**两个独立实例**。第一版把两声道串进**同一个**实例，
    /// 结果是两声道共享一条 4 级状态机 —— 那会让左右声道互相污染，并且让
    /// `the_chain_matches_an_independently_built_reference_chain` 实测到
    /// 4094 / 4096 帧不同（最大差 7.45e-2）。缺陷由那条判据抓出，本版拆成两份。
    filter_l: LadderFilter,
    /// ③ 级状态，**右**声道。
    filter_r: LadderFilter,
    /// ④ 级状态。
    compressor: Compressor,
    /// 输入峰值（线性，自上次 `reset` 起的**联动**峰值，见 [`Self::input_peak`]）。
    input_peak: f32,
    /// 输入均方（`f64` 累加器，避免长窗口的 `f32` 精度损失）。
    input_mean_square: f64,
    /// 输出峰值（线性）。
    output_peak: f32,
    /// 输出均方（`f64` 累加器）。
    output_mean_square: f64,
    /// 自上次 `reset` 起处理过的**帧**数（RMS 的分母）。
    frames: u64,
    /// 全级滤波/包络/计量均为精确零态：全零块可直接跳过 10 级 DSP 仅推进帧计数。
    idle_silent: bool,
}

/// 把一只 biquad 配成低切（或旁通时置为单位变换）。
fn configure_hpf(bq: &mut Biquad, sample_rate: f32, params: HpfParams) {
    if params.is_bypassed() {
        *bq = Biquad::identity();
    } else {
        bq.highpass(sample_rate, params.freq_hz, HpfParams::Q);
    }
}

/// 把检波带通配到动态 EQ 的中心频率。
fn configure_deq_detector(bq: &mut Biquad, sample_rate: f32, params: DynEqParams) {
    bq.bandpass(sample_rate, params.freq_hz, params.q);
}

/// 把一只峰值滤波器配到动态 EQ 的中心频率，增益 `gain_db`（负数是切除）。
fn configure_deq_peak(bq: &mut Biquad, sample_rate: f32, params: DynEqParams, gain_db: f32) {
    bq.peaking(sample_rate, params.freq_hz, params.q, gain_db);
}

/// 把 M/S 中频的峰值滤波器配到中心频率与增益（增益 0 ⇒ 置为单位变换）。
fn configure_ms_mid(bq: &mut Biquad, sample_rate: f32, params: ChannelStripParams) {
    if params.ms_mid_gain_db == 0.0 {
        *bq = Biquad::identity();
    } else {
        bq.peaking(
            sample_rate,
            params.ms_mid_freq_hz,
            ChannelStripParams::MS_MID_Q,
            params.ms_mid_gain_db,
        );
    }
}

/// 把 mono-maker 的 side 高通配到转折频率（旁通时置为单位变换）。
///
/// `Q` 取 [`HpfParams::Q`]（`1/√2`，Butterworth）：转折点 −3 dB、一个八度以下
/// −12 dB、两个八度 −24 dB。
///
/// ⚠ **为什么是"直接高通 side"而不是"side − 低通(side)"**：后者在纸上是分子互补、
/// 逐点重构恒等，但 `120 Hz / 48 kHz` 这一档的双二阶极点几乎贴在单位圆上
/// （`a₂ ≈ 0.989`），`f32` 的直接 I 型在这里要靠两次大数相减才能得到 DC 增益 ——
/// 实测 `60 Hz` 处只掉 `2.8 dB`（应 ≈ 30）。直接高通只需一次递推，没有那次相消。
fn configure_mono_maker(bq: &mut Biquad, sample_rate: f32, mono_below_hz: f32) {
    if mono_below_hz <= MONO_BELOW_BYPASS_HZ {
        *bq = Biquad::identity();
    } else {
        bq.highpass(sample_rate, mono_below_hz, HpfParams::Q);
    }
}

impl ChannelStrip {
    /// ④′ 动态 EQ（`#342`）：带通检波 → 包络 → 超阈值按 [`DynEqParams::RATIO`]
    /// 切除，上限 [`DynEqParams::max_cut_db`]。
    ///
    /// 切除量**每块**（[`EQ_CHUNK_FRAMES`] = 64 帧 ≈ 1.3 ms）重算一次，块内恒定。
    /// 这是"块级动态"而不是"逐样本动态"：逐样本要每帧重算两次 `sin_cos`
    /// （左右各一次），而 1.3 ms 的台阶在 200–400 Hz 这个频段上听不出来 ——
    /// 那一段的周期本来就是 2.5–5 ms。
    ///
    /// 检波器读的是 `0.5 · (L + R)` 的带通：动态 EQ 压的是**节目内容**，
    /// 而节目内容在中间；⛔ 不是读某一侧（那会让声像偏的一侧少压）。
    #[inline]
    fn update_deq_peak(&mut self, params: DynEqParams, cut: f32) {
        if cut.to_bits() != self.deq_last_cut.to_bits() {
            configure_deq_peak(&mut self.deq_l, self.sample_rate, params, -cut);
            self.deq_last_cut = cut;
        }
    }

    fn apply_dyn_eq(&mut self, left: &mut [f32], right: &mut [f32], frames: usize) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && left[..frames].iter().all(|&x| x.to_bits() == 0)
            && right[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band = [0.0f32; EQ_CHUNK_FRAMES];
        for i in 0..frames {
            band[i] = 0.5 * (left[i] + right[i]);
        }
        self.deq_det.process_mono_in_place(&mut band, frames);
        let cut = self.deq_cut(&band, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_in_place(left, right, frames);
    }

    /// ④⁗ **M/S 中频**（`#346`）：一帧的 M/S 分解 → **只**给 mid 过一只峰值滤波器 →
    /// 合成回去。
    ///
    /// ```text
    /// mid  = 0.5·(l + r)   mid ← Peak(mid)      // 中心
    /// side = 0.5·(l − r)   side 原样            // 两侧不动
    /// (l, r) = (mid + side, mid − side)
    /// ```
    ///
    /// **旁通**：`ms_mid_gain_db == 0` ⇒ 直接返回入参（⛔ 连 M/S 往返都不做）。
    /// M/S 往返在 `f32` 下不是逐位恒等（`(m+s)+(m−s) ≠ 2m`），不旁通就会破坏
    /// "默认参数逐位透明"这条既有承诺。
    #[inline]
    fn mid_make(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.params.ms_mid_gain_db == 0.0 {
            return (l, r);
        }
        let mid = 0.5 * (l + r);
        let side = 0.5 * (l - r);
        let mut m = [mid];
        self.ms_mid.process_mono_in_place(&mut m, 1);
        (m[0] + side, m[0] - side)
    }

    /// ④⁗ mono-maker（`#344`）：一帧的 M/S 分解 → side 去掉低频 → 合成回去。
    ///
    /// ```text
    /// mid  = 0.5·(l + r)              // 不动
    /// side = 0.5·(l − r)
    /// side ← HighPass₂(side)          // 二阶 Butterworth，转折 = mono_below_hz
    /// (l, r) = (mid + side, mid − side)
    /// ```
    ///
    /// **斜率与落点**：转折点 −3 dB、一个八度以下 −12 dB、两个八度 −24 dB。因此
    /// `mono_below_hz = 120` 时，`60 Hz` 的 side 只剩四分之一（≈ −12 dB）、
    /// `30 Hz` 只剩十六分之一（≈ −24 dB），`240 Hz` 以上一位不动。
    ///
    /// ⛔ 这不是"120 Hz 以下**完全**单声道"（那条需要砖墙式分频或线性相位交叉，
    /// 二阶最小相位做不到）；它是业界常见的那一档：低频 side 被按斜率压下去，
    /// 耳朵听到的是"低频钉在中间"。
    ///
    /// **旁通**：`mono_below_hz <= 0` 时直接返回入参（**一个样本都不碰**），
    /// 且不推进 `side_hp` 的状态 ⇒ `width == 1.0` 的现行输出逐位不变。
    #[inline]
    fn mono_make(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.params.mono_below_hz <= MONO_BELOW_BYPASS_HZ {
            return (l, r);
        }
        let mid = 0.5 * (l + r);
        let mut side = [0.5 * (l - r)];
        self.side_hp.process_mono_in_place(&mut side, 1);
        (mid + side[0], mid - side[0])
    }

    /// ④′ 动态 EQ（**键检波**，`#345`）：与 [`Self::apply_dyn_eq`] 逐条相同，
    /// 唯检波器的输入取自 `key_*`（与节目同帧对齐的键信号），处理仍施加在节目上。
    ///
    /// 这就是"底鼓在敲、管弦乐让路"的那一步：键过同一只带通（`deq_det`），
    /// 得到的带通电平决定**节目**上的峰值切除量。于是
    ///
    /// * 衰减量与键的**那个频带**有关（Kick 的 85 Hz 重击 → Bass 的 85 Hz 让 3.5 dB）；
    /// * 键的其他频段不参与（一记 6 kHz 的镲片不会让 Bass 让路）；
    /// * 键**不进混音**（它只喂检波器，不参与求和）。
    ///
    /// 与 [`Self::apply_dyn_eq`] **共用** `deq_env` 与 `deq_det` 的状态 —— 一台通道条
    /// 同一时刻只有一种检波源（引擎按"有没有键路由"整块选择入口，⛔ 不逐块混用）。
    fn apply_dyn_eq_keyed(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_left: &[f32],
        key_right: &[f32],
        frames: usize,
    ) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && key_left[..frames].iter().all(|&x| x.to_bits() == 0)
            && key_right[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band = [0.0f32; EQ_CHUNK_FRAMES];
        for i in 0..frames {
            band[i] = 0.5 * (key_left[i] + key_right[i]);
        }
        self.deq_det.process_mono_in_place(&mut band, frames);
        let cut = self.deq_cut(&band, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_in_place(left, right, frames);
    }

    /// 把一段**已经过带通**的检波信号换算成衰减量（dB，正数）。
    ///
    /// 两条入口（节目检波 / 键检波）共用这一支：**唯一的差别是 `band` 的来源**，
    /// 包络与换算不该有第二份实现。包络口径与压缩器同一条纪律：`peak` 取块内
    /// **包络的最大值**而不是块内样本峰值（后者会让衰减量随块相位抖动）。
    fn deq_cut(&mut self, band: &[f32], frames: usize, params: DynEqParams) -> f32 {
        let attack = self.deq_attack;
        let release = self.deq_release;
        let mut env = self.deq_env;
        let mut peak = 0.0f32;
        for &x in band.iter().take(frames) {
            let level = x.abs();
            let coeff = if level > env { attack } else { release };
            env = coeff * env + (1.0 - coeff) * level;
            if env < f32::MIN_POSITIVE {
                env = 0.0;
            }
            if env > peak {
                peak = env;
            }
        }
        self.deq_env = if env.is_finite() { env } else { 0.0 };

        if peak <= 1.0e-9 {
            return 0.0;
        }
        let level_db = 20.0 * libm::log10f(peak);
        let over = (level_db - params.threshold_db).max(0.0);
        (over * (1.0 - 1.0 / params.ratio.max(1.0))).min(params.max_cut_db)
    }

    /// 单声道版的 [`Self::apply_dyn_eq`]：检波与处理都只看这一路。
    fn apply_dyn_eq_mono(&mut self, samples: &mut [f32], frames: usize) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && samples[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band = [0.0f32; EQ_CHUNK_FRAMES];
        band[..frames].copy_from_slice(&samples[..frames]);
        self.deq_det.process_mono_in_place(&mut band, frames);
        let cut = self.deq_cut(&band, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_mono_in_place(samples, frames);
    }

    /// 单声道动态 EQ（键检波，`#345`）：检波读 `key`，处理施加在 `samples` 上。
    fn apply_dyn_eq_keyed_mono(&mut self, samples: &mut [f32], key: &[f32], frames: usize) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && key[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band = [0.0f32; EQ_CHUNK_FRAMES];
        band[..frames].copy_from_slice(&key[..frames]);
        self.deq_det.process_mono_in_place(&mut band, frames);
        let cut = self.deq_cut(&band, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_mono_in_place(samples, frames);
    }

    /// 构造。非法参数与非法采样率在这里被钳到合法域（[`ChannelStripParams::sanitised`]）。
    #[must_use]
    pub fn new(params: ChannelStripParams, sample_rate: f32) -> Self {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let params = params.sanitised();
        let mut filter_l = LadderFilter::new();
        let mut filter_r = LadderFilter::new();
        let (cutoff, resonance, drive) = (
            params.filter.cutoff_hz,
            params.filter.resonance,
            params.filter.drive,
        );
        filter_l.configure(sample_rate, cutoff, resonance, drive);
        filter_r.configure(sample_rate, cutoff, resonance, drive);
        let mut hpf_l = Biquad::identity();
        let mut hpf_r = Biquad::identity();
        configure_hpf(&mut hpf_l, sample_rate, params.hpf);
        configure_hpf(&mut hpf_r, sample_rate, params.hpf);
        let mut deq_det = Biquad::identity();
        configure_deq_detector(&mut deq_det, sample_rate, params.dyn_eq);
        let mut deq_l = Biquad::identity();
        configure_deq_peak(&mut deq_l, sample_rate, params.dyn_eq, 0.0);
        let mut side_hp = Biquad::identity();
        configure_mono_maker(&mut side_hp, sample_rate, params.mono_below_hz);
        let mut ms_mid = Biquad::identity();
        configure_ms_mid(&mut ms_mid, sample_rate, params);
        Self {
            input_gain: db_to_gain(params.input_gain_db),
            idle_silent: true,
            output_gain: db_to_gain(params.output_gain_db),
            hpf_l,
            hpf_r,
            eq: ShapingEq::new(),
            deq_det,
            deq_l,
            deq_env: 0.0,
            deq_attack: libm::expf(-1.0 / (DynEqParams::ATTACK_S * sample_rate)),
            deq_release: libm::expf(-1.0 / (DynEqParams::RELEASE_S * sample_rate)),
            deq_last_cut: 0.0,
            ms_mid,
            side_hp,
            filter_l,
            filter_r,
            compressor: Compressor::new(params.compressor, sample_rate),
            input_peak: 0.0,
            input_mean_square: 0.0,
            output_peak: 0.0,
            output_mean_square: 0.0,
            frames: 0,
            params,
            sample_rate,
        }
    }

    /// 换参数。**不清状态**（与 [`Compressor::set_params`] 同纪律）。
    ///
    /// 采样率不变 ⇒ 两个滤波器的系数按新参数各重算一次。
    pub fn set_params(&mut self, params: ChannelStripParams) {
        let params = params.sanitised();
        self.input_gain = db_to_gain(params.input_gain_db);
        self.output_gain = db_to_gain(params.output_gain_db);
        let (cutoff, resonance, drive) = (
            params.filter.cutoff_hz,
            params.filter.resonance,
            params.filter.drive,
        );
        self.filter_l
            .configure(self.sample_rate, cutoff, resonance, drive);
        self.filter_r
            .configure(self.sample_rate, cutoff, resonance, drive);
        self.compressor.set_params(params.compressor);
        // 低切与动态 EQ：频率/阈值变了才重算系数（⛔ 不清 biquad 状态，
        // 与「set_params 不清状态」同纪律）。切除量每块在 `apply_dyn_eq` 里重算。
        if params.hpf != self.params.hpf {
            configure_hpf(&mut self.hpf_l, self.sample_rate, params.hpf);
            configure_hpf(&mut self.hpf_r, self.sample_rate, params.hpf);
        }
        if params.dyn_eq.freq_hz != self.params.dyn_eq.freq_hz {
            configure_deq_detector(&mut self.deq_det, self.sample_rate, params.dyn_eq);
            self.deq_last_cut = f32::NAN;
        }
        if params.dyn_eq.is_bypassed() {
            self.deq_env = 0.0;
        }
        // mono-maker（`#344`）：只有转折频率变了才重算 side 低通的系数（⛔ 不清状态，
        // 与上面几级同纪律）。
        if params.mono_below_hz != self.params.mono_below_hz {
            configure_mono_maker(&mut self.side_hp, self.sample_rate, params.mono_below_hz);
        }
        // M/S 中频（`#346`）：增益或中心频率变了才重算系数（⛔ 不清状态）。
        if params.ms_mid_gain_db != self.params.ms_mid_gain_db
            || params.ms_mid_freq_hz != self.params.ms_mid_freq_hz
        {
            configure_ms_mid(&mut self.ms_mid, self.sample_rate, params);
        }
        self.params = params;
        if !self.all_states_zero() {
            self.idle_silent = false;
        }
    }

    /// 只换**输出增益的线性值**：一次标量赋值，⛔ 不重算任何系数。
    ///
    /// 存在的理由是 `output_gain_db` 的**实时自动化落点**：走 [`Self::set_params`]
    /// 会连带重算 EQ／两个滤波器／压缩器的系数（`exp` 类超越函数 [ADR-0001 D32]
    /// ⇒ 只在快照边界每个修订调一次），而输出增益这一级本身**逐样本无状态**
    /// （模块注释 §2 的第 ⑤ 级：`s ← s · output_gain`）⇒ 它可以有自己那条窄入口，
    /// 让自动化在**每个量子的出队边界**落地，其余四级一位不动。
    ///
    /// ⚠ 这里**不**改写 [`Self::params`] 的 `output_gain_db`：那个字段继续描述
    /// **静态投影值**。下一次 [`Self::set_params`]（快照换了修订）会把静态值写回来
    /// ⇒ 与"声相／发送量在同量子武装时被 `snap_to` 取消"的既有口径同解
    /// （控制侧每个定时器跳都重发，落点随即回来；取消这件事本身在引擎侧计数）。
    ///
    /// ⛔ 这里**不**做值规则（有限 / 非负）：那条裁决住在调用方
    /// （`yeban-engine` 的 `STRIP_OUTPUT_GAIN_SLOT` 分支，`Unmapped`／拒绝各只有一处
    /// 归属）。参数请传**已经换算好**的线性增益：`db_to_gain(sanitise(db))`，
    /// 换算与钳制都在控制侧（超越函数不进音频线程）。
    pub fn set_output_gain(&mut self, gain: f32) {
        self.output_gain = gain;
    }

    /// 此刻**实际生效**的输出增益线性值（自动化落点之后的那一份）。
    ///
    /// 与 [`Self::params`] 的 `output_gain_db` 可以不同 —— 前者是落点后的线性值，
    /// 后者是静态投影的 dB。判据读这个数，⛔ 不必从音频输出反推。
    #[must_use]
    pub const fn output_gain(&self) -> f32 {
        self.output_gain
    }

    /// 换采样率。**不清状态**（与 [`Compressor::set_sample_rate`] 同纪律），但所有
    /// 以采样率为自变量的系数都必须按新采样率重配。
    ///
    /// `rt.rs` 的调用序是 `set_params` → `set_sample_rate`；`set_params` 的参数差值守卫
    /// 会在旧采样率下先算出一次系数，因此这里不能依赖“参数没变就不重配”。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        self.sample_rate = sample_rate;
        let (cutoff, resonance, drive) = (
            self.params.filter.cutoff_hz,
            self.params.filter.resonance,
            self.params.filter.drive,
        );
        self.filter_l
            .configure(sample_rate, cutoff, resonance, drive);
        self.filter_r
            .configure(sample_rate, cutoff, resonance, drive);
        self.compressor.set_sample_rate(sample_rate);
        // 低切、动态 EQ 检波/峰值、mono-maker、M/S 中频的系数都是采样率的函数
        // ⇒ 换采样率必须逐级重配（`#341` / `#342` / `#344` / `#346`）。
        configure_hpf(&mut self.hpf_l, sample_rate, self.params.hpf);
        configure_hpf(&mut self.hpf_r, sample_rate, self.params.hpf);
        configure_deq_detector(&mut self.deq_det, sample_rate, self.params.dyn_eq);
        configure_deq_peak(&mut self.deq_l, sample_rate, self.params.dyn_eq, 0.0);
        self.deq_attack = libm::expf(-1.0 / (DynEqParams::ATTACK_S * sample_rate));
        self.deq_release = libm::expf(-1.0 / (DynEqParams::RELEASE_S * sample_rate));
        self.deq_last_cut = 0.0;
        configure_mono_maker(&mut self.side_hp, sample_rate, self.params.mono_below_hz);
        configure_ms_mid(&mut self.ms_mid, sample_rate, self.params);
    }

    /// 清空**全部**状态与**全部**计量读数（EQ、滤波、压缩器、低切、动态 EQ、
    /// mono-maker、M/S 中频的状态 + 峰值/RMS/帧数）。
    pub fn reset(&mut self) {
        self.eq.reset();
        self.filter_l.reset();
        self.filter_r.reset();
        self.compressor.reset();
        // 系数保留：`reset` 清状态不清配置，与其它级同口径。
        self.hpf_l.clear_state();
        self.hpf_r.clear_state();
        self.deq_det.clear_state();
        self.deq_l.clear_state();
        self.deq_env = 0.0;
        self.side_hp.clear_state();
        self.ms_mid.clear_state();
        self.input_peak = 0.0;
        self.input_mean_square = 0.0;
        self.output_peak = 0.0;
        self.output_mean_square = 0.0;
        self.frames = 0;
        self.idle_silent = true;
    }

    /// 所有启用的有状态级是否均已衰减归零（满足时后续全零块可重入 `idle_silent` 快速路径）。
    #[inline]
    fn all_states_zero(&self) -> bool {
        (self.params.hpf.is_bypassed() || self.hpf_l.is_state_zero())
            && (!self.params.eq_enabled || self.eq.is_state_zero())
            && (self.params.dyn_eq.is_bypassed()
                || (self.deq_env == 0.0
                    && self.deq_det.is_state_zero()
                    && self.deq_l.is_state_zero()))
            && (!self.params.filter_enabled
                || (self.filter_l.is_state_zero() && self.filter_r.is_state_zero()))
            && (!self.params.compressor_enabled || self.compressor.is_idle_silent())
            && (self.params.ms_mid_gain_db == 0.0 || self.ms_mid.is_state_zero())
            && (self.params.mono_below_hz == 0.0 || self.side_hp.is_state_zero())
    }

    /// 当前参数（已钳制后的副本）。
    #[must_use]
    pub const fn params(&self) -> ChannelStripParams {
        self.params
    }

    /// 当前采样率（已钳制）。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 本器件的延迟：**恒为 `0`**。
    ///
    /// 链上没有前视、没有延迟线、没有过采样往返 ⇒ 不参与 PDC 补偿 [ARCH-PDC-001]。
    /// 这条与 [`Compressor::latency_samples`] 同口径，也是 §5 的构造性依据。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        0
    }

    /// 原地处理一个立体声块，返回处理的**帧**数。
    ///
    /// - 两个切片长度不等时只处理 `min(len)` 帧（**不 panic**）。
    /// - 空切片 ⇒ 空操作，返回 `0`。
    /// - 逐样本**零堆分配**（EQ 的中间缓冲是栈数组）。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        if self.idle_silent {
            let all_zero = left[..frames]
                .iter()
                .zip(right[..frames].iter())
                .all(|(&l, &r)| finite_or_zero(l) == 0.0 && finite_or_zero(r) == 0.0);
            if all_zero {
                left[..frames].fill(0.0);
                right[..frames].fill(0.0);
                self.frames = self.frames.saturating_add(frames as u64);
                return frames;
            }
            self.idle_silent = false;
        }
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            // ① 输入侧：清洗 + 计量 + 输入增益（逐样本）。
            for (l, r) in left[start..end]
                .iter_mut()
                .zip(right[start..end].iter_mut())
            {
                let (l_in, r_in) = self.observe_input(*l, *r);
                *l = l_in * self.input_gain;
                *r = r_in * self.input_gain;
            }
            // ②′ 低切（`#341`）：系数在 `set_params` 里配好，此处逐样本零超越函数。
            if !self.params.hpf.is_bypassed() {
                self.hpf_l
                    .process_in_place(&mut left[start..end], &mut right[start..end], n);
            }
            // ② EQ 级（块 API，落在栈数组上）。
            if self.params.eq_enabled {
                self.eq.process_in_place(
                    &mut left[start..end],
                    &mut right[start..end],
                    self.params.eq,
                    self.sample_rate,
                );
            }
            // ④′ 动态 EQ（`#342`）：只看自己那一段的压缩。
            self.apply_dyn_eq(&mut left[start..end], &mut right[start..end], n);
            // ③④⑤ 逐样本。
            for (l, r) in left[start..end]
                .iter_mut()
                .zip(right[start..end].iter_mut())
            {
                let (out_l, out_r) = self.render_frame(*l, *r);
                *l = out_l;
                *r = out_r;
            }
            start = end;
        }
        if frames > 0
            && left[frames - 1] == 0.0
            && right[frames - 1] == 0.0
            && self.all_states_zero()
        {
            self.idle_silent = true;
        }
        frames
    }

    /// 原地处理一个立体声块（键模式），返回处理的样本数。
    ///
    /// 与 [`Self::process_stereo`] 同形，唯动态级的检波器输入取自 `key_left` /
    /// `key_right`（与节目块同帧对齐）；EQ、滤波、输出增益、计量一律读节目。
    /// 四个切片长度不等时只处理 `min(len)` 个帧（**不 panic**）；空切片 ⇒ 空操作。
    /// `compressor_enabled` 为假时键被忽略，输出与 [`Self::process_stereo`] 一位不动。
    /// 逐样本**零堆分配**（EQ 的中间缓冲是栈数组）。
    pub fn process_stereo_with_key(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_left: &[f32],
        key_right: &[f32],
    ) -> usize {
        self.idle_silent = false;
        let frames = left
            .len()
            .min(right.len())
            .min(key_left.len())
            .min(key_right.len());
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            for (l, r) in left[start..end]
                .iter_mut()
                .zip(right[start..end].iter_mut())
            {
                let (l_in, r_in) = self.observe_input(*l, *r);
                *l = l_in * self.input_gain;
                *r = r_in * self.input_gain;
            }
            // ②′ 低切（`#341`）：系数在 `set_params` 里配好，此处逐样本零超越函数。
            if !self.params.hpf.is_bypassed() {
                self.hpf_l
                    .process_in_place(&mut left[start..end], &mut right[start..end], n);
            }
            if self.params.eq_enabled {
                self.eq.process_in_place(
                    &mut left[start..end],
                    &mut right[start..end],
                    self.params.eq,
                    self.sample_rate,
                );
            }
            // ④′ 动态 EQ（`#342`）：**键模式**下检波器读键（`#345`），处理仍读节目。
            self.apply_dyn_eq_keyed(
                &mut left[start..end],
                &mut right[start..end],
                &key_left[start..end],
                &key_right[start..end],
                n,
            );
            for (index, (l, r)) in left[start..end]
                .iter_mut()
                .zip(right[start..end].iter_mut())
                .enumerate()
            {
                let (out_l, out_r) = self.render_frame_with_key(
                    *l,
                    *r,
                    key_left[start + index],
                    key_right[start + index],
                );
                *l = out_l;
                *r = out_r;
            }
            start = end;
        }
        frames
    }

    /// 原地处理一个单声道块，返回处理的样本数。
    ///
    /// 立体声联动（[`Compressor::process_gain`] 的 `max(l², r²)`）在这里退化为
    /// `l = r = 样本`，因此"把立体声的两个声道填成同一个信号"与"直接走单声道路径"
    /// 产出**逐位相同**的样本（判据 `mono_path_matches_a_duplicated_stereo_pair`）。
    pub fn process_mono(&mut self, samples: &mut [f32]) -> usize {
        let frames = samples.len();
        if self.idle_silent {
            let all_zero = samples.iter().all(|&s| finite_or_zero(s) == 0.0);
            if all_zero {
                samples.fill(0.0);
                self.frames = self.frames.saturating_add(frames as u64);
                return frames;
            }
            self.idle_silent = false;
        }
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            for s in samples[start..end].iter_mut() {
                let (mono, _) = self.observe_input(*s, *s);
                *s = mono * self.input_gain;
            }
            if !self.params.hpf.is_bypassed() {
                self.hpf_l
                    .process_mono_in_place(&mut samples[start..end], n);
            }
            if self.params.eq_enabled {
                let mut eq_r = [0.0f32; EQ_CHUNK_FRAMES];
                eq_r[..n].copy_from_slice(&samples[start..end]);
                self.eq.process_in_place(
                    &mut samples[start..end],
                    &mut eq_r[..n],
                    self.params.eq,
                    self.sample_rate,
                );
            }
            self.apply_dyn_eq_mono(&mut samples[start..end], n);
            for s in samples[start..end].iter_mut() {
                let (out, _) = self.render_frame(*s, *s);
                *s = out;
            }
            start = end;
        }
        if frames > 0 && samples[frames - 1] == 0.0 && self.all_states_zero() {
            self.idle_silent = true;
        }
        frames
    }

    /// 原地处理一个**单声道**块（键模式），返回处理的样本数。
    ///
    /// 与 [`Self::process_mono`] 同形，唯动态级的检波器输入取自 `key`
    /// （与节目块同帧对齐）。`compressor_enabled` 为假时键被忽略，输出与
    /// [`Self::process_mono`] 一位不动。
    pub fn process_mono_with_key(&mut self, samples: &mut [f32], key: &[f32]) -> usize {
        self.idle_silent = false;
        let frames = samples.len().min(key.len());
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            for s in samples[start..end].iter_mut() {
                let (mono, _) = self.observe_input(*s, *s);
                *s = mono * self.input_gain;
            }
            if !self.params.hpf.is_bypassed() {
                self.hpf_l
                    .process_mono_in_place(&mut samples[start..end], n);
            }
            if self.params.eq_enabled {
                let mut eq_r = [0.0f32; EQ_CHUNK_FRAMES];
                eq_r[..n].copy_from_slice(&samples[start..end]);
                self.eq.process_in_place(
                    &mut samples[start..end],
                    &mut eq_r[..n],
                    self.params.eq,
                    self.sample_rate,
                );
            }
            // ④′ 动态 EQ：**键模式**下检波器读键（`#345`）。
            self.apply_dyn_eq_keyed_mono(&mut samples[start..end], &key[start..end], n);
            for (index, s) in samples[start..end].iter_mut().enumerate() {
                let (out, _) =
                    self.render_frame_with_key(*s, *s, key[start + index], key[start + index]);
                *s = out;
            }
            start = end;
        }
        frames
    }

    // -- 逐帧内核 ----------------------------------------------------------

    /// ① 输入侧：清洗两个样本、记输入计量，返回清洗后的 `(l, r)`。
    ///
    /// 计量**不含**输入增益：`input_peak` / `input_rms` 量的是**进入通道条的电平**，
    /// 与推子 / 配平位置无关。要量配平之后的电平，用 `output_*`（或直接读 `compressor`
    /// 的 `level_db`）。
    #[inline]
    fn observe_input(&mut self, left: f32, right: f32) -> (f32, f32) {
        let l = sanitize_sample(left);
        let r = sanitize_sample(right);
        let peak = l.abs().max(r.abs());
        if peak > self.input_peak {
            self.input_peak = peak;
        }
        // 联动均方：与 compressor 检波器**同一个** `max(l², r²)` 口径
        // （见 `crates/yeban-dsp/src/compressor.rs` 的模块注释 §2）。
        self.input_mean_square += f64::from((l * l).max(r * r));
        self.frames = self.frames.saturating_add(1);
        (l, r)
    }

    /// ③④⑤ 一帧：滤波 → 动态 → 输出增益，并记输出计量。
    #[inline]
    fn render_frame(&mut self, left: f32, right: f32) -> (f32, f32) {
        // ③ 滤波（逐样本；**两个声道各一份独立状态**，见 `filter_l` 的文档）。
        let (l, r) = if self.params.filter_enabled {
            (self.filter_l.process(left), self.filter_r.process(right))
        } else {
            (left, right)
        };

        // ④ 动态：**一个**增益，两个声道共用（立体声联动，声像不被拉开）。
        let (l, r) = if self.params.compressor_enabled {
            let gain = self.compressor.process_gain(l, r);
            (l * gain, r * gain)
        } else {
            (l, r)
        };

        // ④‴ 立体声宽度（M/S 缩放，`#343`）。
        // `width == 1.0` 时**一个乘法都不做** —— M/S 往返在 `f32` 下不是逐位恒等，
        // 而"默认参数逐位透明"是这条链的既有承诺。
        let (l, r) = if self.params.width == 1.0 {
            (l, r)
        } else {
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r) * self.params.width;
            (mid + side, mid - side)
        };

        // ④⁗ M/S 中频（`#346`）：只抬/压中心，两侧原样。
        let (l, r) = self.mid_make(l, r);

        // ④⁗ mono-maker（`#344`）：把 `mono_below_hz` 以下的 side 丢掉。
        let (l, r) = self.mono_make(l, r);

        // ⑤ 输出增益。
        let l = l * self.output_gain;
        let r = r * self.output_gain;

        // 出口兜底：非有限值归零。见模块注释 §6。
        let l = finite_or_zero(l);
        let r = finite_or_zero(r);

        let peak = l.abs().max(r.abs());
        if peak > self.output_peak {
            self.output_peak = peak;
        }
        self.output_mean_square += f64::from((l * l).max(r * r));

        (l, r)
    }

    /// ③④⑤ 一帧（键模式）：滤波 → 动态（检波器读键）→ 输出增益，并记输出计量。
    ///
    /// 除动态级的检波器输入外与 [`Self::render_frame`] 逐字同：滤波、输出增益、
    /// 输出计量一律读**节目**样本；只有压缩增益由键信号的检波决定。
    /// `compressor_enabled` 为假时键被忽略，输出与 [`Self::render_frame`] 一位不动
    /// （非键模式调用方仍走原方法，本方法是新增的键入口）。
    #[inline]
    fn render_frame_with_key(
        &mut self,
        left: f32,
        right: f32,
        key_left: f32,
        key_right: f32,
    ) -> (f32, f32) {
        // ③ 滤波（逐样本；**两个声道各一份独立状态**，见 `filter_l` 的文档）。
        let (l, r) = if self.params.filter_enabled {
            (self.filter_l.process(left), self.filter_r.process(right))
        } else {
            (left, right)
        };

        // ④ 动态：**一个**增益，两个声道共用（立体声联动，声像不被拉开）。
        //    增益由键信号的检波决定，乘到节目信号上；键不进混音。
        let (l, r) = if self.params.compressor_enabled {
            let gain = self.compressor.process_gain_with_key(key_left, key_right);
            (l * gain, r * gain)
        } else {
            (l, r)
        };

        // ④‴ 立体声宽度（M/S 缩放，`#343`）。
        let (l, r) = if self.params.width == 1.0 {
            (l, r)
        } else {
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r) * self.params.width;
            (mid + side, mid - side)
        };

        // ④⁗ M/S 中频（`#346`）：与 `render_frame` 同一位置（宽度之后、mono-maker 之前）。
        let (l, r) = self.mid_make(l, r);

        // ④⁗ mono-maker（`#344`）：把 `mono_below_hz` 以下的 side 丢掉。
        //    旁通时 `mono_make` 原样返回 ⇒ `width == 1.0` 的逐位透明不受影响。
        let (l, r) = self.mono_make(l, r);

        // ⑤ 输出增益。
        let l = l * self.output_gain;
        let r = r * self.output_gain;

        // 出口兜底：非有限值归零。见模块注释 §6。
        let l = finite_or_zero(l);
        let r = finite_or_zero(r);

        let peak = l.abs().max(r.abs());
        if peak > self.output_peak {
            self.output_peak = peak;
        }
        self.output_mean_square += f64::from((l * l).max(r * r));

        (l, r)
    }

    // -- 计量读取器 --------------------------------------------------------
    //
    // 口径（**与 compressor 检波器同一条**）：逐帧取两声道中较大者。对**不相关**
    // 立体声，联动 RMS 比"两声道各自的 RMS"高至多 3 dB（能量是两个声道之和时
    // 才准确）。这条选择让本模块只有一个立体声口径；逐声道计量是
    // `yeban_dsp::meter::LevelDetector` 与引擎 `MeterBank` 的职责，本票不接线。

    /// 输入峰值（**线性**满刻度，`1.0` = 0 dBFS），自上次 `reset` 起。
    #[must_use]
    pub const fn input_peak(&self) -> f32 {
        self.input_peak
    }

    /// 输入峰值（dBFS）。静音 ⇒ `f32::NEG_INFINITY`（[`crate::meter::dbfs`] 口径）。
    #[must_use]
    pub fn input_peak_dbfs(&self) -> f32 {
        dbfs(self.input_peak)
    }

    /// 输入 RMS（**线性**，自上次 `reset` 起的联动均方根）。
    #[must_use]
    pub fn input_rms(&self) -> f32 {
        if self.frames == 0 {
            0.0
        } else {
            (self.input_mean_square / self.frames as f64).sqrt() as f32
        }
    }

    /// 输入 RMS（dBFS）。
    #[must_use]
    pub fn input_rms_dbfs(&self) -> f32 {
        dbfs(self.input_rms())
    }

    /// 输出峰值（**线性**），自上次 `reset` 起。这是链**全部五级之后**的读数。
    #[must_use]
    pub const fn output_peak(&self) -> f32 {
        self.output_peak
    }

    /// 输出峰值（dBFS）。
    #[must_use]
    pub fn output_peak_dbfs(&self) -> f32 {
        dbfs(self.output_peak)
    }

    /// 输出 RMS（**线性**，自上次 `reset` 起的联动均方根）。
    #[must_use]
    pub fn output_rms(&self) -> f32 {
        if self.frames == 0 {
            0.0
        } else {
            (self.output_mean_square / self.frames as f64).sqrt() as f32
        }
    }

    /// 输出 RMS（dBFS）。
    #[must_use]
    pub fn output_rms_dbfs(&self) -> f32 {
        dbfs(self.output_rms())
    }

    /// 被压缩过的**帧**数（转自 [`Compressor::reduction_count`]）。
    ///
    /// ⚠ 它计的是压缩器的**帧**数（`process_gain` 的调用次数），不是声道数。
    /// 动态级被旁通时该计数**不推进**（旁通 = 整级不执行，§4）。
    #[must_use]
    pub const fn gain_reduction_count(&self) -> u64 {
        self.compressor.reduction_count()
    }

    /// 全程最大增益衰减（dB，`≥ 0`，转自 [`Compressor::max_reduction_db`]）。
    #[must_use]
    pub const fn max_gain_reduction_db(&self) -> f32 {
        self.compressor.max_reduction_db()
    }

    /// **当前**增益衰减（dB，`≥ 0`，转自 [`Compressor::gain_db`]）。
    #[must_use]
    pub fn current_gain_reduction_db(&self) -> f32 {
        -self.compressor.gain_db()
    }

    /// 动态级当前的输入电平估计（dBFS，转自 [`Compressor::level_db`]）。
    ///
    /// ⚠ 这是**压缩器检波器**看到的电平，即滤波级之后的电平（§2 顺序的直接后果）。
    #[must_use]
    pub fn detector_level_db(&self) -> f32 {
        self.compressor.level_db()
    }

    /// 已处理的**帧**数（自上次 `reset`）。
    #[must_use]
    pub const fn processed_frames(&self) -> u64 {
        self.frames
    }
}

impl Default for ChannelStrip {
    fn default() -> Self {
        Self::new(ChannelStripParams::DEFAULT, 48_000.0)
    }
}

// ---------------------------------------------------------------------------
// 私有辅助
// ---------------------------------------------------------------------------

/// 钳到 `[low, high]`，且**非有限输入一律取 `fallback`**。
///
/// 与 [`crate::compressor`] 的 `clamp_low` 的差别只有 `fallback` 这一点：本模块的
/// 两个轴（dB 增益、截止频率）各自需要**不同的**保守侧，见 [`sanitise_gain_db`] 与
/// [`FilterParams::sanitised`]。
#[inline]
#[must_use]
fn clamp_or(value: f32, low: f32, high: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        fallback
    }
}

/// 增益（dB）的钳制：非有限值归 **`0 dB`**（恒等，`db_to_gain(0) = 1.0`）。
#[inline]
#[must_use]
fn sanitise_gain_db(value: f32) -> f32 {
    clamp_or(value, MIN_GAIN_DB, MAX_GAIN_DB, 0.0)
}

/// EQ 参数的钳制。上下界与 fallback 与 `crates/yeban-dsp/src/shaping.rs` 的
/// `clamp_or` 调用点**逐个相同**（`shaping.rs:398-410`），因此本函数幂等、
/// 且与 `ShapingEq::process` 自己的钳制不冲突。
#[inline]
#[must_use]
fn sanitise_eq(params: EqParams) -> EqParams {
    EqParams {
        low_gain: clamp_or(params.low_gain, -18.0, 18.0, 0.0),
        low_freq: clamp_or(params.low_freq, 20.0, 1000.0, 200.0),
        mid_gain: clamp_or(params.mid_gain, -18.0, 18.0, 0.0),
        mid_freq: clamp_or(params.mid_freq, 200.0, 8000.0, 1000.0),
        mid_q: clamp_or(params.mid_q, 0.3, 6.0, 0.9),
        mid2_gain: clamp_or(params.mid2_gain, -18.0, 18.0, 0.0),
        mid2_freq: clamp_or(params.mid2_freq, 200.0, 8000.0, 3000.0),
        mid2_q: clamp_or(params.mid2_q, 0.3, 6.0, 0.9),
        high_gain: clamp_or(params.high_gain, -18.0, 18.0, 0.0),
        high_freq: clamp_or(params.high_freq, 1000.0, 16000.0, 4000.0),
    }
}

/// `NaN` 与 `±∞` 归零，其它值原样返回（出口兜底，见模块注释 §6）。
#[inline]
#[must_use]
fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// [ARCH-DET-001] 用的确定性指纹：**FNV-1a 64**。
///
/// ⚠ 这是**代理指标**，不是密码学哈希：它只用来判"两段输出是否逐位相同"。
/// 与 `crates/yeban-dsp/src/compressor.rs` 的判据同一种做法（同一个常数与同一个
/// 逐字节递推），**不是** SHA-256。
#[cfg(test)]
#[must_use]
fn fnv1a64(samples: &[f32]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    for sample in samples {
        for byte in sample.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    hash
}
