//! 卷积混响**外壳**：把卷积核装配成一台可用的混响（预延迟 ＋ 湿干混合 ＋ IR 增益）。
//! [ARCH-RT-001] [ARCH-PDC-001]
//!
//! # 0. 本模块是什么、**不是**什么
//!
//! [`crate::convolution`] 交付的是**单声道卷积核**（均匀分块 UPOLA），
//! [`crate::convolution_stereo`] 交付的是**真立体声四通路装配**。两者都只做
//! "输入卷 IR"这一件事。本模块是它们上面的**器件外壳**，只补三件事：
//!
//! | 本模块补的 | 单位 | 值域 |
//! | :--- | :--- | :--- |
//! | 湿路径**预延迟** | 秒 | `0.0 … 0.1` |
//! | **湿 / 干**两路独立电平 | 线性 | `0.0 … 1.0` |
//! | **IR 增益** | dB | `-60 … +24` |
//!
//! ⛔ 本模块**不是**：
//!
//! 1. **不是** IR 载入器。文件 I/O、采样率换算、首波对齐、长度归一化、淡出都不在
//!    本 crate 的物理边界内（`yeban-dsp` 无 I/O）。本器件只接受已经就绪的 `&[f32]`；
//! 2. **不是**新的卷积算法。分块、频域延迟线、重叠相加全部沿用
//!    [`crate::convolution`]，本模块不碰它们；
//! 3. **不是**非均匀分区。分块大小仍是固定的 [`crate::convolution::CONV_BLOCK_FRAMES`]，
//!    长 IR 的尾部成本没有优化（代价读数见 [`crate::convolution`] 的实测表）；
//! 4. **不是** `reverb`（Freeverb）的替代。那个是**合成**尾巴（梳状 ＋ 全通），
//!    本模块是**测量**尾巴（把一条真实脉冲响应原样卷进来）。两者并存，由调用方选。
//!
//! # 1. 依据（先量后做：规范**没有**这一条）
//!
//! **实测的规范状态**：规范正文里**没有**任何关于卷积或混响的原文。量法
//! `grep -rniE 'reverb|卷积|混响|impulse' docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md
//! docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` ⇒ **0 命中**；
//! 规范里 `yeban-dsp` 那一行的器件清单只有"真峰值限制器, SSL 压缩, 通道条, 808/909"。
//! ⇒ 本模块的依据是以下**三条已提交的登记**，不是规范要求：
//!
//! | 出处 | 原文（照抄） |
//! | :--- | :--- |
//! | `docs/ledger/legacy-reuse-audit.md` 的复用来源表 | `dsp/convolution.rs` … **移植后可用**（分区大小是按 wasm arena 调的）⇒ 落到 `yeban-dsp` |
//! | [`crate::convolution`] 的 §7 第 4 条 | **IR 的增益/湿干混合/预延迟**：本器件只做卷积，不碰干信号。混合与预延迟由调用方（或 `reverb` 那类外壳）承担 |
//! | `docs/ledger/session-handoff-notes.md` 的未做项第 3 条 | **卷积混响只是起步**（`convolution.rs` ＋ 一条零分配判据）；"对标 ReaVerb"远未完成 |
//!
//! 本条即"由调用方（或 `reverb` 那类外壳）承担"里那个**外壳**。
//!
//! ⚠ **不做外部主张**：本模块**不声称**与 ReaVerb 的旋钮一一对应，也不声称
//! "对标完成"。ReaVerb 的控件清单与通道顺序在本机取不回（本机网络已断），因此
//! 这里只实现上面那张表里点名的三件事。
//!
//! # 2. 信号链（逐样本一次，顺序固定）
//!
//! ```text
//!        ┌──────────────── 干路 ────────────────┐
//! x ──┬──┤ x · dry                             ├── + ── out
//!     │  └──────────────────────────────────────┘
//!     └─→ 预延迟(N 帧) ─→ 四通路卷积 ─→ · ir_gain ─→ · wet
//! ```
//!
//! `out = x · dry + conv(predelay(x)) · ir_gain · wet`。两条路**各自独立**：
//! `dry = 1, wet = 0` 是逐位直通；`dry = 0, wet = 0` 是**精确静音**（不是直通）。
//!
//! ⚠ "逐位直通"有一个例外，**实测**（本机 aarch64，本票读数）：全干时湿项是 `±0.0`，
//! 而 IEEE-754 规定 `-0.0 + 0.0 = +0.0` ⇒ 输入里的 `-0.0` 会变成 `+0.0`
//! （实得比特 `0x8000_0000` → `0x0000_0000`；湿项为 `-0.0` 时则保持 `-0.0`，
//! 因此这条还依赖该样本处的湿信号符号）。其余每一个比特都与输入相同。
//! 这是加法单位的固有行为，不是混合公式的缺陷：改成"全干就短路"能让它逐位成立，
//! 但那样湿路的历史就不再推进，与本节"没有短路"的设计正面冲突。
//! ⚠ 本例外**没有**单独的判据：`wet = 0` 时混合式对除干项以外的任何改动都不敏感，
//! 写一条只钉住这个 IEEE 行为的表征测试没有判别力。它在此登记，不假装被覆盖。
//!
//! ⚠ **没有**"`wet == 0` 就跳过卷积"的短路：短路会让 `dry = 0, wet = 0` 输出原信号
//! 而不是静音，那不是本模块的语义。热路径的成本因此与 `wet` 无关；调用方若要
//! 真正旁通，用 [`ConvolutionReverb::is_active`] 在**器件之外**跳过。
//!
//! ## 2.1 预延迟是**湿路**上的效果，不是 PDC 延迟
//!
//! 预延迟把**送进卷积的那份**输入推迟 N 帧；干路不动。因此本器件的
//! [`ConvolutionReverb::latency_samples`] 仍是卷积核的 `0`，预延迟**不是**
//! `ARCH-PDC-001` 的补偿量、不进 `RenderPlan` 的延迟路径。口径与
//! [`crate::reverb`] 的 `predelay` 相同（那里也只延迟湿路）。
//!
//! `pre_delay_s = 0` 时**不**走延迟线（`pre_len = 0`），湿输入就是当前样本，
//! 逐位不受影响。
//!
//! ## 2.2 预延迟**长度变更**时清零（本轮的缺口修复）
//!
//! "秒 → 帧"的读数（`pre_len`）**变了**的时候，[`ConvolutionReverb::set_params`] /
//! [`ConvolutionReverb::set_sample_rate`] 会把两条预延迟线清零并把写头归零。
//!
//! 为什么必须清：线按 [`MAX_PRE_DELAY_FRAMES`] 预分配、永不缩小，因此**长度变长**
//! （例如 `1 ms → 100 ms`）时，新读头会指向一段在**旧**、更短的延迟下写进缓冲、
//! 但从未被读出的旧音频。那段旧激励成为"幽灵回声"出现在湿路里 —— 它既不是新延迟
//! 该给的内容，也依赖上一次的处理历史，因此不是确定性的可复现输出。判据
//! `convolution_reverb::tests::changing_the_pre_delay_length_never_replays_stale_audio`
//! 用一个相反的要求钉住它：清空延迟线所需的全部可见激励恰好被随后的静音冲掉
//! ⇒ 湿输出只能留下卷积核的 FFT 舍入底（本机实测峰值约 `1.2e-6`）。
//!
//! ⚠ 代价与边界（不隐藏）：本器件**没有**做交叉淡化，也**没有**做分数延迟插值。
//! 长度只按整帧变化；持续拖动 `pre_delay_s` 时，每当读数跨过一帧就清一次线
//! （`2 × MAX_PRE_DELAY_FRAMES` 次原地写，**零分配**，由
//! `tests/convolution_reverb_rt_zero_alloc.rs` 判据 1 的"每 250 个量子换一次
//! `pre_delay_s`"覆盖）。要平滑拖动，调用方应在器件之外做参数平滑。
//!
//! # 3. 分配纪律 [ARCH-RT-001]
//!
//! 两个分配入口，都必须在音频回调**之外**调用：
//!
//! | 入口 | 分配什么 |
//! | :--- | :--- |
//! | [`ConvolutionReverb::set_sample_rate`] | 两条 `MAX_PRE_DELAY_FRAMES` 帧的预延迟线（各一次） |
//! | [`ConvolutionReverb::set_impulse_response`] | 转发给四条 [`crate::convolution::Convolution`]（IR 频谱与频域延迟线） |
//!
//! [`ConvolutionReverb::process`] / [`ConvolutionReverb::reset`] /
//! [`ConvolutionReverb::set_params`] **逐样本零分配**：
//!
//! - 预延迟线按**上限**预分配，`set_params` 只改一个 `usize` 长度 ⇒ 拖预延迟旋钮
//!   在音频线程上**不分配**（这一条由运行期判据钉住）；
//! - 卷积的湿输入 scratch 是结构体里的**内联数组** `[f32; 2 · 128]`，不经堆；
//! - 没有 `push` / `Box` / `format!` / `collect`，没有锁，没有 I/O，没有日志。
//!
//! # 4. 输入的块长（**与前两层核不同的地方，明说**）
//!
//! [`crate::convolution::Convolution`] 与 [`crate::convolution_stereo::TrueStereoConvolution`]
//! 一次只吃**至多 [`crate::convolution::CONV_BLOCK_FRAMES`] 帧**，超出的尾部原样不碰。
//! 本器件在它们之上把**任意长的交错立体声块**切成 128 帧的子块依次处理，因此
//! "块长 300 帧"不会静默丢掉后 172 帧。切分口径由两条判据钉住：一次 256 帧的调用
//! 与两次 128 帧的调用逐位相同；一次 300 帧的调用与 128 → 128 → 44 的调用逐位相同。
//!
//! ⚠ **诚实边界**：卷积核的子块网格锚在**每次调用**的起点，不是绝对样本时间
//! （短子块按零补齐推进历史，这是 [`crate::convolution`] 的既有语义）。因此调用方
//! 应当用**固定**块长（引擎的量子恒为 128 帧）；块长抖动会让网格相对绝对时间漂移。
//! 本器件不改变这条既有语义，只把它推广到长块。
//!
//! # 5. 数值边界（⛔ 不许 NaN / Inf）
//!
//! [`ConvolutionReverb::set_params`] 对四个参数逐个做"非有限值回落 + 钳制"
//! （与 [`crate::reverb`] 同款纪律）。IR 增益经 [`crate::math::db_to_gain`] 折算，
//! 该函数的实参被钳到 `≥ -60 dB`，因此增益恒为正常数、不会是 `0` 或非有限值。
//! 非有限**输入样本**在 `process` 入口逐样本过 [`crate::math::finite_or_zero`]
//! （T-FIX-1006）：`NaN`/`±inf` → `0.0`，预延迟环与四通路卷积都只拿到有限值，
//! 后续有限块输出保持有限；有限输入逐位恒等。
//!
//! **IR 走的是相反的一条**：它在配置期被**校验**。非有限样本（`NaN`/`±inf`）或
//! 频谱溢出的 IR 会被拒绝，整台回到未配置的直通（`is_configured()` 为假）——
//! 那是唯一能挡住"湿路从此永久非有限"的地方，因为 `reset()` 清不掉已经写坏的
//! IR 频谱。判据：`non_finite_impulse_responses_are_rejected_by_the_shell` 与
//! `a_rejected_impulse_response_cannot_poison_the_wet_path`。

use crate::convolution::{CONV_BLOCK_FRAMES, CONV_LATENCY, CONV_MAX_IR_FRAMES};
use crate::convolution_stereo::TrueStereoConvolution;
use crate::math::{db_to_gain, sanitise_sample_rate};

/// 预延迟的上限（秒）。`0.1 s` = `100 ms`。
///
/// 与 [`crate::reverb`] 的预延迟上限同值。上界取 100 ms 的理由是音乐上的：
/// 再长的"预延迟"就是一段可听见的间隔，应当用两条 IR 表达，而不是一个旋钮。
pub const MAX_PRE_DELAY_SECONDS: f32 = 0.1;

/// 预延迟线的帧数上限。`9_600` = `100 ms @ 96 kHz`，与 [`crate::reverb`] 的
/// 预延迟缓冲上限同值。
///
/// 这是**按上限预分配**的长度：任何采样率下的合法预延迟都不会超过它，因此调参
/// 永远不触发分配。
pub const MAX_PRE_DELAY_FRAMES: usize = 9_600;

/// IR 增益的下限（dB）。`-60 dB` 在听感上已是静音，但仍是正常数（不是 0）。
pub const MIN_IR_GAIN_DB: f32 = -60.0;

/// IR 增益的上限（dB）。`+24 dB` 足够把一条录得很轻的 IR 抬起来。
pub const MAX_IR_GAIN_DB: f32 = 24.0;

/// "湿路可闻"的门限（线性）。小于它时 [`ConvolutionReverb::is_active`] 为假。
///
/// 取值与 [`crate::reverb`] 的 `mix > 1e-4` 同口径（`-80 dB`）。
const WET_EPSILON: f32 = 1e-4;

/// 从未调用 [`ConvolutionReverb::set_sample_rate`] 时用的采样率（Hz）。
///
/// 它只影响预延迟的"秒 → 帧"换算；卷积核本身对采样率无感（IR 就是按帧给的）。
const DEFAULT_SAMPLE_RATE: f32 = 48_000.0;

/// 卷积混响的三个电平/时间参数。
///
/// 四个字段都是**线性/秒**的器件参数，不是硬件旋钮标度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvolutionReverbParams {
    /// 湿路径的预延迟（**秒**），钳到 `0.0 … MAX_PRE_DELAY_SECONDS`。
    pub pre_delay_s: f32,
    /// 干路径电平（**线性**），钳到 `0.0 … 1.0`。
    pub dry: f32,
    /// 湿路径电平（**线性**），钳到 `0.0 … 1.0`。
    pub wet: f32,
    /// 脉冲响应的增益（**dB**），钳到 `MIN_IR_GAIN_DB … MAX_IR_GAIN_DB`。
    pub ir_gain_db: f32,
}

impl Default for ConvolutionReverbParams {
    /// 缺省：无预延迟、干路单位增益、湿路 `0.25`、IR 增益 `0 dB`。
    ///
    /// 湿路默认 `0.25` 与 [`crate::reverb`] 的 `mix = 0.25` 同口径：把一条
    /// 未归一的 IR 直接以 `wet = 1.0` 混进来通常过响。
    fn default() -> Self {
        Self {
            pre_delay_s: 0.0,
            dry: 1.0,
            wet: 0.25,
            ir_gain_db: 0.0,
        }
    }
}

/// 非有限值回落 + 钳制。返回的参数保证四个字段都是有限值且在值域内。
fn sanitise(params: ConvolutionReverbParams) -> ConvolutionReverbParams {
    let fallback = ConvolutionReverbParams::default();
    let finite = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
    ConvolutionReverbParams {
        pre_delay_s: finite(params.pre_delay_s, fallback.pre_delay_s)
            .clamp(0.0, MAX_PRE_DELAY_SECONDS),
        dry: finite(params.dry, fallback.dry).clamp(0.0, 1.0),
        wet: finite(params.wet, fallback.wet).clamp(0.0, 1.0),
        ir_gain_db: finite(params.ir_gain_db, fallback.ir_gain_db)
            .clamp(MIN_IR_GAIN_DB, MAX_IR_GAIN_DB),
    }
}

/// "秒"换算成预延迟线的帧数（单位：帧），并按上限钳制。
///
/// 非有限输入 ⇒ `0`。负数 ⇒ `0`（钳在 `clamp` 里，`as usize` 之前）。
fn frames_for_pre_delay(seconds: f32, sample_rate: f32) -> usize {
    if !seconds.is_finite() {
        return 0;
    }
    let frames = (seconds.clamp(0.0, MAX_PRE_DELAY_SECONDS) * sample_rate) as usize;
    frames.min(MAX_PRE_DELAY_FRAMES)
}

/// 真立体声卷积混响：四条通路卷积 ＋ 预延迟 ＋ 湿干混合 ＋ IR 增益。
///
/// 通路布局完全沿用 [`crate::convolution_stereo::TrueStereoConvolution`]
/// （`h_LL` / `h_LR` / `h_RL` / `h_RR`），本类型只在其**外面**加混合与延迟。
pub struct ConvolutionReverb {
    /// 四条卷积核（真立体声装配）。
    kernels: TrueStereoConvolution,
    /// 两条声道的预延迟线：`pre[0]` = `L`、`pre[1]` = `R`。
    ///
    /// 长度恒为 [`MAX_PRE_DELAY_FRAMES`]（在 [`Self::set_sample_rate`] 或
    /// [`Self::set_impulse_response`] 里**一次性**分配）。实际延迟是 `pre_len` 帧。
    /// 长度变更时的清零见 [`Self::retune_pre_delay`]。
    pre: [Vec<f32>; 2],
    /// 实际预延迟（帧）。`0` = 不延迟（此时不读延迟线）。
    pre_len: usize,
    /// 预延迟线的写/读头。
    pre_index: usize,
    /// 采样率（Hz），只用于"秒 → 帧"换算。
    sample_rate: f32,
    /// 当前参数（已净化）。
    params: ConvolutionReverbParams,
    /// `params.ir_gain_db` 折算出的线性增益。
    ir_gain: f32,
    /// 卷积的湿输入 scratch（交错立体声，`2 · CONV_BLOCK_FRAMES` 个 `f32`）。
    ///
    /// 内联数组 ⇒ 不经堆，构造期就随结构体成型。
    wet_scratch: [f32; 2 * CONV_BLOCK_FRAMES],
}

impl ConvolutionReverb {
    /// 构造一个**未配置**的实例（直通）。不分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            kernels: TrueStereoConvolution::new(),
            pre: [Vec::new(), Vec::new()],
            pre_len: 0,
            pre_index: 0,
            sample_rate: DEFAULT_SAMPLE_RATE,
            params: ConvolutionReverbParams {
                pre_delay_s: 0.0,
                dry: 1.0,
                wet: 0.25,
                ir_gain_db: 0.0,
            },
            ir_gain: 1.0,
            wet_scratch: [0.0; 2 * CONV_BLOCK_FRAMES],
        }
    }

    /// 设定采样率（Hz）。**这是分配入口之一**（建两条预延迟线），必须在音频回调
    /// 之外调用。退化输入（`NaN` / `±inf` / `< 1000`）按 `math::sanitise_sample_rate`
    /// 钳到 [`crate::MIN_SAMPLE_RATE`]。
    ///
    /// 采样率只影响预延迟的"秒 → 帧"换算；它**不**重采样 IR（IR 是按帧给的）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sanitise_sample_rate(sample_rate);
        self.retune_pre_delay();
    }

    /// 设定四条脉冲响应：`h_ll` / `h_lr` / `h_rl` / `h_rr`。
    ///
    /// 语义完全沿用 [`crate::convolution_stereo::TrueStereoConvolution::set_impulse_response`]：
    /// 四条必须**等长且非空**，且每一条都必须通过卷积核的取值校验（非有限样本 /
    /// 频谱溢出 ⇒ 拒绝）；任一条件不满足就整台拒绝，返回 `0` 并置回未配置的
    /// **直通**状态。本器件**不做** IR 的净化与修补：拒绝是唯一的出路。
    ///
    /// 返回**真正接受**的帧数。**这是分配入口之一**，必须在音频回调之外调用。
    pub fn set_impulse_response(
        &mut self,
        h_ll: &[f32],
        h_lr: &[f32],
        h_rl: &[f32],
        h_rr: &[f32],
    ) -> usize {
        self.retune_pre_delay();
        self.kernels.set_impulse_response(h_ll, h_lr, h_rl, h_rr)
    }

    /// 设定普通立体声的两条脉冲响应：`h_l`（`L → L`）与 `h_r`（`R → R`）。
    ///
    /// 两条**交叉**通路被显式设成**同长度的零 IR**（`H = 0` ⇒ 湿输出恒 `0`），
    /// 而不是留空 —— 留空在这套核里是**直通**，会把对侧信号原样漏过来。
    ///
    /// 两条不等长，或任一条未通过取值校验（非有限样本 / 频谱溢出，见
    /// [`Self::set_impulse_response`]）时，返回 `0` 并把整台置回未配置直通。
    ///
    /// ⚠ 代价：四条核仍然各自运行（两条对角有效、两条乘的是一片零谱），因此
    /// 普通立体声的代价与真立体声**同阶**。这是"不复制第二份 2×2 路由"的代价。
    ///
    /// 临时零切片在**本方法内**分配一次（属允许的构造期分配），长度**钳到接受上限**
    /// [`CONV_MAX_IR_FRAMES`]（理由见下）。返回值同
    /// [`Self::set_impulse_response`]。
    ///
    /// ⚠ **为什么临时切片也要钳制**：[`Self::set_impulse_response`] 只接受前
    /// [`CONV_MAX_IR_FRAMES`] 帧，而那个上限的文档承诺是"`载入一个误选的超长文件`
    /// 有一个**有界的、可预测的**后果"。按**未钳制**的输入长度开零切片会让那半句
    /// 不成立：超出的部分一个字节都不参与卷积，却照样占内存。本机实测（计数分配器，
    /// 单位：一次调用的峰值存活字节数）：输入 1× 上限 = 32 894 336 B，
    /// 4× 上限 = 38 654 336 B（多 5 760 000 B = 3 × 480 000 帧 × 4 B），
    /// 16× 上限 = 61 694 336 B。钳制之后三个读数**逐字节相同**，而接受的帧数与
    /// 产出的音频一个比特都不变。
    pub fn set_stereo_impulse_response(&mut self, h_l: &[f32], h_r: &[f32]) -> usize {
        if h_l.len() != h_r.len() {
            return self.set_impulse_response(&[], &[], &[], &[]);
        }
        let frames = h_l.len().min(CONV_MAX_IR_FRAMES);
        let silence = vec![0.0f32; frames];
        self.set_impulse_response(&h_l[..frames], &silence, &silence, &h_r[..frames])
    }

    /// 设定一条单声道脉冲响应，喂给**两个输出声道**（`h_LL = h_RR = ir`，两条交叉
    /// 通路设为同长度的零 IR）。
    ///
    /// 注意这不是"复制成两条独立 IR"：对侧不泄漏，因此单声道 IR 得到的是**居中**
    /// 的湿信号，而不是一段假立体声。
    ///
    /// `ir` 未通过取值校验（非有限样本 / 频谱溢出）时返回 `0` 并置回未配置直通。
    ///
    /// 临时零切片同样**钳到接受上限** [`CONV_MAX_IR_FRAMES`]，理由与
    /// [`Self::set_stereo_impulse_response`] 的文档相同（那里有实测读数）。
    pub fn set_mono_impulse_response(&mut self, ir: &[f32]) -> usize {
        let frames = ir.len().min(CONV_MAX_IR_FRAMES);
        let silence = vec![0.0f32; frames];
        self.set_impulse_response(&ir[..frames], &silence, &silence, &ir[..frames])
    }

    /// 设定参数（**零分配**，可以逐块调用）。
    ///
    /// 退化输入（`NaN` / `±inf`）会被替换成缺省值再钳制（见 `sanitise`）。
    ///
    /// ⚠ `pre_delay_s` 折算出的帧数**变了**时，两条预延迟线会被清零、写头归零
    /// （见 [`Self::retune_pre_delay`] 与模块文档 §2.2）。这条路径逐样本零分配。
    pub fn set_params(&mut self, params: ConvolutionReverbParams) {
        self.params = sanitise(params);
        self.ir_gain = db_to_gain(self.params.ir_gain_db);
        self.retune_pre_delay();
    }

    /// 当前参数（已净化）。
    #[must_use]
    pub const fn params(&self) -> ConvolutionReverbParams {
        self.params
    }

    /// `ir_gain_db` 折算出的线性增益。
    #[must_use]
    pub const fn ir_gain(&self) -> f32 {
        self.ir_gain
    }

    /// 是否已配置：四条 IR 曾按等长非空被接受，且预延迟线已建好。
    #[must_use]
    pub fn is_configured(&self) -> bool {
        self.kernels.is_configured() && !self.pre[0].is_empty()
    }

    /// 接受的 IR 帧数（四条相同；`0` = 未配置）。
    #[must_use]
    pub const fn ir_frames(&self) -> usize {
        self.kernels.ir_frames()
    }

    /// 当前实际预延迟（帧）。单位：帧。
    #[must_use]
    pub const fn pre_delay_frames(&self) -> usize {
        self.pre_len
    }

    /// 本器件引入的**处理延迟**（帧），恒为 [`CONV_LATENCY`] = `0` [ARCH-PDC-001]。
    ///
    /// ⚠ 预延迟**不是**这个数的一部分：它只推迟湿路，干路即时，见模块文档 §2.1。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        CONV_LATENCY
    }

    /// 湿信号是否可闻（已配置且 `wet > WET_EPSILON`）。
    ///
    /// 这是给调用方的**旁通建议**，不是内部短路：本器件即使 `wet == 0` 也照样
    /// 计算干湿混合（否则 `dry = 0, wet = 0` 就不是静音了）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.is_configured() && self.params.wet > WET_EPSILON
    }

    /// 清空四条卷积核的历史（频域延迟线 ＋ 重叠相加尾）与两条预延迟线。
    ///
    /// 下一个块与"刚配置完"逐位相同。零分配。
    pub fn reset(&mut self) {
        self.kernels.reset();
        for line in &mut self.pre {
            line.fill(0.0);
        }
        self.pre_index = 0;
    }

    /// 原地处理一个**交错立体声**块（`[L, R, L, R, …]`），返回处理的**帧**数。
    ///
    /// 语义：
    ///
    /// 1. 未配置时**直通**（逐位不变）；
    /// 2. 处理的帧数是 `block.len() / 2`；奇数长度的块**最后一帧**（只有 `L`、
    ///    没有 `R`）原样不碰；
    /// 3. 长于 [`CONV_BLOCK_FRAMES`] 帧的块按 128 帧的子块依次处理（见模块文档 §4）；
    /// 4. 全程零分配、零锁、零 I/O [ARCH-RT-001]。
    pub fn process(&mut self, block: &mut [f32]) -> usize {
        let frames = block.len() / 2;
        if frames == 0 {
            return 0;
        }
        if !self.is_configured() {
            return frames;
        }
        let mut done = 0;
        while done < frames {
            let chunk_frames = (frames - done).min(CONV_BLOCK_FRAMES);
            let chunk = &mut block[2 * done..2 * (done + chunk_frames)];
            self.process_chunk(chunk, chunk_frames);
            done += chunk_frames;
        }
        frames
    }

    /// 处理一个**至多** [`CONV_BLOCK_FRAMES`] 帧的子块（`chunk.len() == 2 · frames`）。
    fn process_chunk(&mut self, chunk: &mut [f32], frames: usize) {
        if self.pre_len == 0
            && self.kernels.is_idle_silent()
            && chunk.iter().all(|&s| s.to_bits() == 0)
        {
            self.pre[0][0] = 0.0;
            self.pre[1][0] = 0.0;
            self.pre_index = 0;
            return;
        }
        // T-FIX-1006：入口逐样本消毒。下面的预延迟环、四通路卷积与干路混音都读
        // `chunk`，一处消毒覆盖全部三条去路；有限输入逐位恒等。
        for sample in chunk.iter_mut() {
            *sample = crate::math::finite_or_zero(*sample);
        }
        let wet = self.params.wet;
        let dry = self.params.dry;
        let gain = self.ir_gain;
        // `pre_len == 0` 时不读延迟线；模数取 1 只是为了让写头停在第 0 格。
        let modulus = if self.pre_len == 0 { 1 } else { self.pre_len };

        // 段 1：预延迟。先读后写 ⇒ 读到的值是 `pre_len` 个样本之前写进去的。
        for i in 0..frames {
            let left = chunk[2 * i];
            let right = chunk[2 * i + 1];
            let (wet_left, wet_right) = if self.pre_len == 0 {
                (left, right)
            } else {
                (self.pre[0][self.pre_index], self.pre[1][self.pre_index])
            };
            self.pre[0][self.pre_index] = left;
            self.pre[1][self.pre_index] = right;
            self.pre_index += 1;
            if self.pre_index >= modulus {
                self.pre_index = 0;
            }
            self.wet_scratch[2 * i] = wet_left;
            self.wet_scratch[2 * i + 1] = wet_right;
        }

        // 段 2：四通路卷积（原地写回 scratch）。
        self.kernels.process(&mut self.wet_scratch[..2 * frames]);

        // 段 3：干湿混合。两条路各自独立 ⇒ `dry = 1, wet = 0` 是逐位直通。
        for i in 0..frames {
            let left = chunk[2 * i];
            let right = chunk[2 * i + 1];
            chunk[2 * i] = left * dry + self.wet_scratch[2 * i] * gain * wet;
            chunk[2 * i + 1] = right * dry + self.wet_scratch[2 * i + 1] * gain * wet;
        }
    }

    /// 按当前参数保证两条预延迟线已就绪，并处理**长度变更**。
    ///
    /// 两个动作，顺序固定：
    ///
    /// 1. 线的长度**恒为** [`MAX_PRE_DELAY_FRAMES`]（按上限一次性分配，此后永不重新
    ///    分配 —— 调参因此逐样本零分配 [ARCH-RT-001]）；
    /// 2. 重算 `pre_len`；**长度真的变了**就把两条线清零、写头归零。
    ///
    /// 第 2 步的清零不是装饰。不清的话，长度**变长**时读头会指向上一次（更短）
    /// 延迟留下的旧音频：新预延迟的前若干帧会读出一段"幽灵回声"（旧激励在
    /// `pre_len` 帧之前并不存在，却出现在湿路里），而且它依赖上一次的处理历史，
    /// 因此不是确定性的可复现输出。清零让"长度变更"有一个干净的、定义明确的后果
    /// （与 [`Self::reset`] 同一条纪律）。
    ///
    /// ⚠ 代价（诚实边界）：本函数**不**在长度变更时对旧/新延迟做交叉淡化，也不做
    /// 分数延迟插值 —— 那需要第二条读头与混合状态（另一张票）。因此持续拖动
    /// [`ConvolutionReverbParams::pre_delay_s`] 时，每当"秒 → 帧"的读数跨过一帧就会
    /// 清一次线（`2 × MAX_PRE_DELAY_FRAMES` 次原地写，零分配）。接线的调用方若要
    /// 平滑拖动，应当在**器件之外**做参数平滑，或接受这段湿路的硬切换。
    fn retune_pre_delay(&mut self) {
        if self.pre[0].len() != MAX_PRE_DELAY_FRAMES {
            self.pre = [
                vec![0.0; MAX_PRE_DELAY_FRAMES],
                vec![0.0; MAX_PRE_DELAY_FRAMES],
            ];
            self.pre_index = 0;
        }
        let wanted = frames_for_pre_delay(self.params.pre_delay_s, self.sample_rate);
        if wanted != self.pre_len {
            for line in &mut self.pre {
                line.fill(0.0);
            }
            self.pre_index = 0;
            self.pre_len = wanted;
        }
    }
}

impl Default for ConvolutionReverb {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for ConvolutionReverb {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // 手写而不是 derive：两条预延迟线各有上限帧数个元素，derive 会把它们全打印出来。
        f.debug_struct("ConvolutionReverb")
            .field("configured", &self.is_configured())
            .field("ir_frames", &self.ir_frames())
            .field("pre_delay_frames", &self.pre_len)
            .field("sample_rate", &self.sample_rate)
            .field("params", &self.params)
            .field("ir_gain", &self.ir_gain)
            .finish()
    }
}
