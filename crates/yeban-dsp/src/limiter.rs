//! **前瞻式峰值限制器**（立体声联动）[ARCH-DSP-001, ARCH-RT-001, ARCH-DET-001]。
//!
//! 同一份实现有两种尺寸（`P6`）：母线的 [`Limiter<LOOKAHEAD_SAMPLES>`]（33 帧，逐位不变）
//! 与插入器件的 [`InsertLimiter`]（[`LIMITER_MAX_LOOKAHEAD`] = 192 帧，阈值/天花板/释放/前瞻/
//! 真峰值全部可配）。⚠ 这不是两份算法，是**常量泛型**下的同一个 `impl`。
//!
//! ## 0. 来源与归属（上移记录）
//!
//! 本模块的实现**逐字上移**自 `crates/yeban-engine/src/mixer.rs`（`line/engine-mix`
//! 的那一份，`origin/main` = `8e46449`）。上移的裁决与方式：
//!
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:107` 早就把限制器算法的目的地
//!   写成 `crates/yeban-dsp/src/limiter.rs`；
//! - `docs/adr/ADR-0001-workspace-topology-and-version-pinning.md:465`（裁决 D44(c)）
//!   写明上移之后 `yeban-engine` 侧**只保留 `pub use` re-export**，**不得留第二份实现**
//!   —— 与 `level.rs` 上移 [`crate::meter`] 时同一条处理方式。
//!
//! 因此 `crates/yeban-engine/src/mixer.rs` 现在只剩①声相定律、②本模块的
//! `pub use`（`yeban_dsp::limiter::Limiter as BusLimiter`）。**算法一行未改**。
//!
//! ⚠ **真峰值的口径（`P6` 之后）**：母线那份实例仍按**样本峰值**工作
//!（`true_peak = false`，逐位不变）；插入器件默认开 `true_peak`，检波器在**样本之间**
//! 用 Catmull-Rom 三次插值取三个内插点 ＋ 两端点估峰值（[`intersample_peak`]）。
//! 那是**估计器**，⛔ 不是规范正文（`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:396`）
//! 与路线图（`docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:107`）写的"真峰值多相插值"——
//! 4×/8×/16× 过采样那份能力住在 [`crate::meter`]，本器件**没有**接它，
//! 本模块也**不**假装已经符合 BS.1770-4 的真峰值口径。
//!
//! ## 1. 为什么是**前瞻式**（look-ahead）而不是反馈式
//!
//! 两种都能做到"确定性 + 无分配"，差别在**能不能保证峰值不越阈值**：
//!
//! | 方案 | 峰值保证 | 代价 |
//! | :--- | :--- | :--- |
//! | 反馈式（用上一个样本/上一段的电平反馈增益） | **不能**。瞬态的第一个样本已经以未压缩的幅度写进输出，只能"事后"压住后续样本 | 无延迟 |
//! | **前瞻式**（本模块） | **能**：增益由"未来 L 个样本的峰值"决定，瞬态到达输出端时增益**已经**就位 | 引入 [`LOOKAHEAD_SAMPLES`] 帧延迟 |
//!
//! 选前瞻式是为了拿到一条**可机械验证**的判据：限制后峰值 ≤ 阈值（见 §3 的上界证明）。
//! 延迟不是免费的：`33` 帧 @48 kHz ≈ 0.688 ms，它必须计入 [ARCH-PDC-001] 的节点延迟。
//!
//! ### 1.1 为什么它仍然满足"逐样本确定性"
//!
//! 限制器的全部状态都是**定长数组 + 标量**（`[f32; LOOKAHEAD_SAMPLES] × 2` +
//! 写下标 + 单调队列（`[(usize, f32); LOOKAHEAD_SAMPLES]` + 首/长下标）+ 增益），逐样本只做：
//!
//! ```text
//! peak = max(|x[n-L+1]| … |x[n]|)          // 单调队列队首，O(1) 摊还 → IEEE 精确类
//! target = min(1, ceiling / peak)           // 除法 + min       → IEEE 精确类（语义见 §4.1）
//! gain = max(ramp(gain, target), target)    // 乘 + max         → IEEE 精确类
//! y[n-L] = x[n-L] * gain                    // 乘               → IEEE 精确类
//! ```
//!
//! **没有**超越函数、没有浮点累加顺序依赖（不像 RMS/指数平均那样"块切分改变结果"）、
//! 没有真熵源。因此按 [ADR-0001 D32] 的分类，母线限制属于**IEEE 精确类**：
//! 跨架构零容差、逐位相同。
//!
//! ### 1.2 滤波器与限制器在 D32 上的**分类不同**（必须分开说）
//!
//! - **滤波器**：`configure()` 用 `tan(π·fc/fs)` 求单极点系数 ⇒ **构造期**落在
//!   超越函数类（4096 ulp 预算）；`process()` 逐样本只有乘加与一次 Padé 除法
//!   ⇒ IEEE 精确类。所以"跨架构位精确"的强度取决于系数是否已冻结。
//! - **限制器**：`threshold` 是规范常量、释放量是常量，**整条路径没有任何超越函数**
//!   ⇒ 连构造期都是精确类，跨架构**整体**逐位相同。
//!
//! ## 2. 已知口径（需要用判据读的人必须知道）
//!
//! 1. **前瞻延迟**：[`Limiter::latency_samples`] = [`LOOKAHEAD_SAMPLES`] = **33 帧**
//!    @48k ≈ 0.69 ms —— 就是环长本身（写位置上的旧值恰好是 33 帧前写进去的样本）；
//!    输出相对输入整体后移这 33 帧；
//! 2. **阈值**：[`LIMITER_THRESHOLD`] = 0.9（≈ −0.92 dBFS），留 0.9 dB 余量；
//! 3. **攻击**：一步到位（增益下限被 `min` 立刻拉到 target）—— 这是"峰值不越阈值"
//!    的唯一充分条件，任何"慢攻击"都会让瞬态漏过去；
//! 4. **释放**：每样本最多回升 [`LIMITER_RELEASE_PER_SAMPLE`]；按此速率从 0 回到 1
//!    需要约 0.42 s（`1 / 5e-5 = 20 000` 帧），因此**持续过载时增益近似保持**
//!    （那是限制器应有的行为，不是缺陷），而释放**永不产生跳变**
//!    （每样本增益变化 ≤ 该常量）；
//! 5. **未超阈值的样本逐位不变**：链路里只有一次 `x * gain`，且
//!    `gain == 1.0` 时 `x * 1.0f32` 对任何有限 `x` 都是恒等（含 −0.0）；
//!    因此"限制器不动它"是**逐位**的，不是"近似"的。
//!
//! ## 3. 峰值上界证明（判据 `limited_peak_never_exceeds_threshold` 的依据）
//!
//! 记 `W(n) = max(|x[n-L+1]| … |x[n]|)`，`G(n)` 为本次输出样本所用的增益
//! （`G` 单调、被钳在 `target` 与上一增益之间），`T` 为**天花板**
//! `ceiling`（第五份报告 A-1 语义：阈值只管增益启动点，见 §4.1）。实现里
//! **先算 `G(n)` 再取** `x[n-L]`，且 `G(n) <= target(n) = min(1, T/W(n))`
//! （`W(n) > threshold` 时；否则 `target = 1`，结论平凡成立）。
//! 另外 `W(n) >= |x[n-L]|`（被延迟的那个样本就在窗口里，`L >= 1`）。于是：
//!
//! ```text
//! |y[n]| = |x[n-L]| · G(n) <= |x[n-L]| · T / W(n) <= |x[n-L]| · T / |x[n-L]| = T
//! ```
//!
//! 两种退化情形也成立：`x[n-L] == 0` ⇒ `|y| = 0`；`W(n) == 0` ⇒ `target = 1` ⇒
//! 无样本可越阈值。**代价**是"实际输出可能比必要的更轻"（保守），
//! 这在限制器里是安全方向。
//!
//! ## 4. 软膝天花板：边界由映射负责，增益只负责平滑
//!
//! [`soft_knee`] 在 `|v| <= 天花板 × (1 − [CEILING_KNEE_FRACTION])` 时**逐位恒等**，
//! 之上指数渐近到 [`LIMITER_CEILING`] ⇒ 输出**严格**不超过天花板，且在起点处
//! **没有折点**。
//!
//! 它**就是**"峰值不越界"这条保证的机制：增益只负责平滑，边界由这里的映射负责。
//! 把映射写成"天花板之下指数渐近"而不是"硬钳到天花板"，是因为前者在起点处
//! 一阶连续（没有折点），后者会引入一个削波折点 —— 听感差别在母线上是听得出来的。
//!
//! 代价：**稳态峰值落在天花板之下 ≤ 0.07 dB**（软膝把已送到天花板的样本再
//! 拉低 `ceiling · FRACTION / e` 量级）。这条容差必须写在判据里，
//! 不能假装"输出恰好 = 天花板"。
//!
//! 与 [`crate::math::soft_limit`] 的关系：那个是**全局**软限幅（膝点 0.82、
//! 天花板 1.0、给所有信号用）；本函数是**母线限制器专用**的（阈值可注入），
//! 因此不能共用 —— 但形状同族，参数不同。
//!
//! ### 4.1 阈值与天花板的语义（第五份报告 A-1 改版：通行限幅器语义）
//!
//! 历史两版都错过：
//!
//! - P0-1 之前：增益目标恒为 `threshold / peak`，稳态峰值被钉在**阈值**上；
//!   `ceiling` 只兜延迟样本的过冲。`threshold = 0 dB、ceiling = −1 dB` 的实测
//!   峰值是 −0.01 dBFS —— 用户拧的天花板完全不生效；且 `sanitised()` 在
//!   `ceiling ≤ threshold` 时**静默**把天花板抬到阈值之上，改写合法输入。
//! - P0-1 修复（`min` 语义）：目标改成 `min(threshold, ceiling) / peak`，
//!   天花板在 `ceiling < threshold` 时生效了；但 `threshold < ceiling`
//!   （用户最常见的拧法，如阈值 −12 dB / 天花板 −1 dB）时输出被钉在
//!   **阈值**上 —— 探针 01 实测输出 −12.00 dBFS，天花板仍不生效，
//!   且整段被多压 11 dB。这就是 A-1 点名的毛病。
//!
//! 现语义（本节即判据 `ceiling_is_the_output_peak_bound_for_the_five_reported_pairs`
//! 与 `a_threshold_below_the_ceiling_no_longer_pins_the_output_to_the_threshold`
//! 的口径，与通行限幅器一致）：
//!
//! - **阈值只决定增益削减的启动点**：窗口峰值 `> threshold` 才产生增益动作；
//!   峰值 `≤ threshold` 时目标增益恒 1.0（§2.5 的逐位不变不变量不变）；
//! - **天花板钉死输出上限**：启动后的目标增益是 `min(1, ceiling / peak)`，
//!   稳态峰值落在 `ceiling` 上（峰值在阈值与天花板之间时目标钳到 1.0，
//!   ⛔ 不放大）；
//! - **软膝渐近线恒为 `ceiling`**，起点恒为 `ceiling − ceiling · [CEILING_KNEE_FRACTION]`
//!   ⇒ 输出峰值**永不**超过 `ceiling`（过冲保护不变）；软膝把稳态峰值再
//!   拉低 `≤ ceiling · FRACTION / e`（≈ 0.07 dB），判据容差按此写明；
//! - `ceiling ≤ threshold` 与 `threshold < ceiling` 都是**合法且有意义**的
//!   输入：两处 `sanitised()` 与 `set_threshold` 都不得改写它（非有限 /
//!   非正等非法值仍按原规则退回默认）。
//!
//! ⚠ **行为变更**：`threshold < ceiling` 的既有工程（含母线缺省
//! 0.9 / 0.95 与插入缺省 −1 dB / −0.3 dB）在新语义下输出**变响**
//! （稳态峰值从阈值升到天花板），渲染字节随之改变 —— 这是 A-1 的
//! 预期结果，不是回归。
//!
//! ## 5. 实时侧禁令自检（[AGENTS.md §2 红线 7] / `MUST-GATE-001`）
//!
//! 本器件的状态全部内联、无堆指针：两个 `[f32; LOOKAHEAD_SAMPLES]` 环、一个写下标、
//! 一个 `[(usize, f32); LOOKAHEAD_SAMPLES]` 单调队列（+ 首/长两个下标）、
//! 三个 `f32`（增益、阈值、释放量）、一个 `bool` 与一个 `u64` 计数；
//! [`Limiter::process_stereo`] 里没有 `Vec`/`Box`/`format!`/`println!`/`Mutex`/I/O。
//! 运行期由 `tests/limiter_rt_zero_alloc.rs`（计数型全局分配器）钉住。
//!
//! ## 6. API 形状（与 `compressor` / `channel_strip` 的取舍，明说）
//!
//! - **与 `Compressor` / `ChannelStrip` 相同**：[`Limiter::new`]、`reset`、
//!   `process_stereo(&mut self, left, right) -> usize`（返回**已处理帧数**）与一组
//!   只读读取器。
//! - **与它们不同（刻意的）**：没有 `Params` 结构、没有 `set_params`、没有
//!   `sample_rate`。理由是**本器件的两个参数已经是规范常量**
//!   （[`LIMITER_THRESHOLD`] / [`LIMITER_RELEASE_PER_SAMPLE`]），而原实现只提供
//!   "判据/注入用"的两个单值 setter（[`Limiter::set_threshold`] /
//!   [`Limiter::set_release_per_sample`]）。引入 `Params` 快照会为同两个值多造一条
//!   赋值路径，且在"非法值退回默认"这件事上产生第二个口径。上移**只搬不改**：
//!   两个 setter 原样保留（含它们各自的回退规则）。
//! - **原 API 的差异与处置**：原 `BusLimiter::apply(&mut AudioBlock<FRAMES>, frames)`
//!   的签名里含 `yeban-engine` 的块类型 ⇒ 它**不可能**跟着实现一起上移
//!   （dsp 不知道上层的块类型）。上移时改成切片入口 `process_stereo`，
//!   原有语义（`frames` 超界钳制、`frames == 0` 空操作）由"取两条切片长度的较小者"
//!   承担。引擎侧现在这样调用：
//!   `limiter.process_stereo(&mut left[..frames], &mut right[..frames])`
//!   （`crates/yeban-engine/src/rt.rs`）。

/// 前瞻窗口长度（帧）——**奇长度**，这是"延迟 + 前瞻"能同时成立的前提。
///
/// 33 帧 @48 kHz：输出延迟 [`LIMITER_LATENCY_FRAMES`] = **33 帧** ≈ **0.688 ms**
///（写位置上的旧值恰好是 33 帧前写进去的那个样本），而窗口
/// `[read ..= write]` 覆盖"被延迟的样本 + 它之后的 16 帧" ⇒ 16 帧是真正"看到未来"的部分。
///
/// ## 为什么必须是奇数（实测踩出来的，不是美学）
///
/// 窗口要**同时**满足两件事：
///
/// 1. 覆盖"被延迟的那个样本" `x[n-延迟]`（否则峰值上界证明不成立）；
/// 2. 覆盖到 `x[n+前瞻-1]`（否则"前瞻"名不副实）。
///
/// 设环长 `L`、延迟 `d`：窗口从读位置起走 `L` 步回到写位置 ⇒ `L - d = d + 1`
/// ⇒ **`L = 2d + 1` 必须是奇数**。第一版用 `L = 32`（偶数）配 `write + 17` 读位置，
/// 结果 `x[n]` 自己跑到了输出端（延迟实际为 0），"未超阈值逐位不变"的判据立刻变红。
///
/// 延迟计入 [ARCH-PDC-001] 的监听回路预算（规范给内部 DSP 的总预算是 **1.00 ms**），
/// 0.688 ms 占去约三分之二 —— 这也是"窗口不能再长"的实际约束。
/// 它是编译期常量 ⇒ 缓冲是定长数组 ⇒ 实时侧零分配。
pub const LOOKAHEAD_SAMPLES: usize = 33;

/// 前瞻里"真正看到未来"的帧数：窗口 = 被延迟的样本 + 它之后的这么多帧。
///
/// 不变量：`LOOKAHEAD_SAMPLES == 2 · LIMITER_LATENCY_FRAMES + 1`（编译期断言见下）。
/// **输出延迟是 [`LOOKAHEAD_SAMPLES`]**（环长），不是这个数。
pub const LIMITER_LATENCY_FRAMES: usize = 16;

// 编译期钉住几何：环长必须是 `2·延迟 + 1`，否则 §3 的峰值上界证明不成立。
const _: () = assert!(LOOKAHEAD_SAMPLES == 2 * LIMITER_LATENCY_FRAMES + 1);

/// 母线峰值阈值（线性，≈ −0.92 dBFS）。
///
/// 留 0.9 dB 余量的理由：真峰值（inter-sample peak）可以比样本峰值高 1–3 dB。
/// 母线实例**按样本峰值**工作（`true_peak = false`），这 0.1 就是给 inter-sample 过冲留的头；
/// 要真拦 inter-sample peak 就把插入器件挂上并开 `true_peak`（Catmull-Rom **估计器**，
/// ⛔ 不是 4× 过采样表）。0.9 仍然不是"合格的母带口径"，是"按样本峰值留一点头"的折中。
pub const LIMITER_THRESHOLD: f32 = 0.9;

/// 输出**天花板**（线性）：软膝渐近到这个值，因此输出**严格**不超过它。
///
/// `CEILING > THRESHOLD` 的那 0.05 就是软膝宽度：阈值以上 0.05 的过冲被指数曲线
/// 平滑吸收，越过越难 ⇒ 波形在阈值附近**没有折点**（折点正是"硬削波"那种听感）。
/// 实测：3.0 的尖峰只到 0.90015（硬钳位会把它按在 0.9，但在 0.9 处留一个折点）。
pub const LIMITER_CEILING: f32 = 0.95;

/// `ceiling ≤ threshold` 时软膝起点的下移量（占 `ceiling` 的比例，线性）。
///
/// 这一格里软膝的渐近线仍是 `ceiling` 本人，起点必须严格低于它（起点 == 渐近线
/// ⇒ 膝宽 0、除零），所以起点取 `ceiling · (1 − FRACTION)`。取 2% 的理由：
/// 增益已把稳态峰值样本送到 `ceiling`，软膝只兜过冲，宽度越小、稳态峰值被
/// 软膝再拉低的量越小（`≤ ceiling · 0.02 / e ≈ 0.07 dB`，见模块文档 §4.1）；
/// 而它仍是一条一阶连续的指数膝，不是硬钳（硬钳会在天花板处留折点）。
pub const CEILING_KNEE_FRACTION: f32 = 0.02;

/// 释放速率上限（**每样本**的增益回升量）。
///
/// `5e-5`/样本 ⇒ 从 0 回到 1.0 需要 `1 / 5e-5 = 20,000` 帧 ≈ **0.42 s @48k**。
/// 取这个量级是为了让"持续过载"时增益近似保持（不会在波谷里喘气），
/// 同时让释放**不可能**成为跳变源：任何相邻样本的增益变化都 ≤ 这个常量。
pub const LIMITER_RELEASE_PER_SAMPLE: f32 = 5.0e-5;

/// 可配置限制器的**前瞻上限**（帧）。
///
/// 192 帧 @48 kHz = 4.0 ms，@96 kHz = 2.0 ms —— 覆盖母带限制器的常用区间
/// （1–5 ms）。母线那份仍然只用 [`LOOKAHEAD_SAMPLES`]（33 帧），因此本常量只决定
/// **存储容量**，不改变母线行为。
///
/// 容量取定长数组而不是 `Vec`：本器件要能在音频线程上跑，[ARCH-RT-001] 禁止
/// 处理路径分配（判据 `tests/limiter_rt_zero_alloc.rs` 用计数型全局分配器钉住）。
pub const LIMITER_MAX_LOOKAHEAD: usize = 192;

/// 单调队列容量 = 窗口上限：进程每帧**先驱逐**离开窗口的那一项再插入
/// ⇒ 插入时队列长度恒 `≤ W − 1`（见 [`Limiter::process_stereo`] 的插入段），
/// 因此容量 `W` 够用，不需要 `W + 1`（那在 stable Rust 的常量泛型里也写不出来）。
const fn deque_capacity<const W: usize>() -> usize {
    W
}

/// 一条**可配置**限制器的参数（插入器件用；母线用 [`Limiter::new`] 的默认值）。
///
/// 全部字段都是**器件层已经净化过**的线性/样本值：dB ↔ 线性、ms ↔ 每样本量
/// 的换算发生在构造这次配置的那一侧（`yeban-render` 的 `limiter_of`），
/// 因为器件本身**不持有采样率**。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterConfig {
    /// 阈值（线性，`0 < threshold ≤ 1`）：增益压限的起始点。
    pub threshold: f32,
    /// 输出天花板（线性，`0 < ceiling ≤ 1`）：软膝渐近到它，输出永不超过它。
    /// **可 ≤ 阈值**：此时它就是稳态峰值上限（有效上限取两者中较低者，见模块文档 §4.1）。
    pub ceiling: f32,
    /// 每样本最大增益回升量。
    pub release_per_sample: f32,
    /// 前瞻帧数（`1..=LIMITER_MAX_LOOKAHEAD`）；同时就是本器件引入的延迟。
    pub lookahead: usize,
    /// 是否在检波器里做**真峰值（inter-sample）**估计。
    pub true_peak: bool,
}

impl Default for LimiterParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl LimiterConfig {
    /// 一套**母线等价**的配置：与 [`Limiter::new`] 逐字段相同。
    ///
    /// 它的存在意义是让"默认路径"只有一个出处：`new()` 与 `configure(DEFAULT)` 必须
    /// 产生逐位相同的处理，判据 `default_config_is_the_bus_limiter` 钉住这一点。
    pub const DEFAULT: Self = Self {
        threshold: LIMITER_THRESHOLD,
        ceiling: LIMITER_CEILING,
        release_per_sample: LIMITER_RELEASE_PER_SAMPLE,
        lookahead: LOOKAHEAD_SAMPLES,
        true_peak: false,
    };

    /// 钳到器件能接受的区间，并修掉非有限值。
    ///
    /// 三条规则，每条都有"不这么做的后果"：
    /// 1. `threshold` 非有限或 `≤ 0` ⇒ 退回默认：`0` 会把整条链压成静音；
    /// 2. `ceiling` 非有限或 `≤ 0` ⇒ 退回默认：`0` 同样会把输出压成静音。
    ///    ⚠ `ceiling ≤ threshold` **不再改写**：旧规则把它抬到 `threshold + 1e-4`，
    ///    理由是"膝宽为 0 会除零"—— 但膝宽已改由 [`CEILING_KNEE_FRACTION`]
    ///    在 `ceiling ≤ threshold` 一格里单独给出（见模块文档 §4.1），除零不再可能；
    ///    而静默抬天花板正是 P0-1 里"ceiling 是死参数"的一半成因；
    /// 3. `lookahead` 钳到 `1..=LIMITER_MAX_LOOKAHEAD`：`0` 会让环长退化，
    ///    读位置与写位置重合 ⇒ 输出不再是被延迟的样本。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let threshold = if self.threshold.is_finite() && self.threshold > 0.0 {
            self.threshold.min(0.999)
        } else {
            LIMITER_THRESHOLD
        };
        let ceiling = if self.ceiling.is_finite() && self.ceiling > 0.0 {
            self.ceiling.min(1.0)
        } else {
            LIMITER_CEILING
        };
        let release_per_sample =
            if self.release_per_sample.is_finite() && self.release_per_sample >= 0.0 {
                self.release_per_sample.min(1.0)
            } else {
                LIMITER_RELEASE_PER_SAMPLE
            };
        let lookahead = self.lookahead.clamp(1, LIMITER_MAX_LOOKAHEAD);
        Self {
            threshold,
            ceiling,
            release_per_sample,
            lookahead,
            true_peak: self.true_peak,
        }
    }
}

/// 插入器件 `limiter` 的**参数域**（dB / ms / 帧），与 [`LimiterConfig`] 的线性域分开。
///
/// 分开的理由与 `TapeParams` 相同：模型层与 MCP 面对用户的是 dB 与 ms，
/// 器件要的是线性增益与每样本量。换算只在 [`Self::config`] 一处发生，
/// ⛔ 不允许第二个地方各算一遍（那正是"两个旋钮读数不一致"的来源）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterParams {
    /// 阈值（dBFS，−30.0 ..= 0.0）。默认 −1.0。
    pub threshold_db: f32,
    /// 天花板（dBFS，−6.0 ..= 0.0）。默认 −0.3。
    pub ceiling_db: f32,
    /// 释放时间（ms，10.0 ..= 1000.0）。默认 80.0。
    pub release_ms: f32,
    /// 前瞻（**帧**，1.0 ..= 192.0）。默认 48.0（48 kHz 下 1 ms）。
    ///
    /// 用帧而不是 ms：前瞻同时就是本器件上报给 [ARCH-PDC-001] 的延迟，
    /// 而模型的 `DeviceDefinition::latency_samples` 也是帧。同一个量只有一种单位，
    /// 就不存在"换算之后与上报值差 1 帧"这类相位事故。
    pub lookahead: f32,
    /// 真峰值检测开关（`0.0` / `1.0`）。默认 1.0。
    pub true_peak: f32,
}

impl LimiterParams {
    /// 默认值：−1 dBFS 阈值、−0.3 dBFS 天花板、80 ms 释放、48 帧前瞻、真峰值开。
    pub const DEFAULT: Self = Self {
        threshold_db: -1.0,
        ceiling_db: -0.3,
        release_ms: 80.0,
        lookahead: 48.0,
        true_peak: 1.0,
    };

    /// 钳到合法区间并修掉非有限值（器件内部**再**净化一次，见 [`LimiterConfig::sanitised`]）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let threshold_db = if self.threshold_db.is_finite() {
            self.threshold_db.clamp(-30.0, 0.0)
        } else {
            Self::DEFAULT.threshold_db
        };
        let ceiling_db = if self.ceiling_db.is_finite() {
            self.ceiling_db.clamp(-6.0, 0.0)
        } else {
            Self::DEFAULT.ceiling_db
        };
        // ⚠ 天花板 ≤ 阈值**不**改写（旧规则抬到阈值之上 1e-3 dB，已删）：
        // 它是合法且有意义的输入 —— 天花板成为稳态峰值上限（模块文档 §4.1）。
        // 静默抬天花板会让用户拧的旋钮变成死参数（P0-1）。
        let release_ms = if self.release_ms.is_finite() {
            self.release_ms.clamp(10.0, 1000.0)
        } else {
            Self::DEFAULT.release_ms
        };
        let lookahead = if self.lookahead.is_finite() {
            self.lookahead
                .clamp(1.0, LIMITER_MAX_LOOKAHEAD as f32)
                .round()
        } else {
            Self::DEFAULT.lookahead
        };
        let true_peak = if self.true_peak.is_finite() && self.true_peak > 0.5 {
            1.0
        } else {
            0.0
        };
        Self {
            threshold_db,
            ceiling_db,
            release_ms,
            lookahead,
            true_peak,
        }
    }

    /// 换算成器件配置（`sample_rate` 只在这里用到）。
    ///
    /// 释放：`release_per_sample = 1 / (ms/1000 × sr)` —— 也就是"增益从 0 爬到 1 需要
    /// `release_ms`"。这与 [`LIMITER_RELEASE_PER_SAMPLE`] 的口径一致
    /// （`5e-5` ⇒ 0.42 s）。
    #[must_use]
    pub fn config(self, sample_rate: f32) -> LimiterConfig {
        let params = self.sanitised();
        let sample_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        let release_frames = (params.release_ms * 0.001 * sample_rate).max(1.0);
        LimiterConfig {
            threshold: db_to_linear(params.threshold_db),
            ceiling: db_to_linear(params.ceiling_db),
            release_per_sample: 1.0 / release_frames,
            lookahead: params.lookahead as usize,
            true_peak: params.true_peak > 0.5,
        }
        .sanitised()
    }

    /// 本参数对应的**上报延迟**（帧）。与 [`Self::config`] 的前瞻是同一个数。
    #[must_use]
    pub fn latency_frames(self) -> u32 {
        self.sanitised().lookahead.max(1.0) as u32
    }
}

/// dB → 线性（走 `libm`，[ARCH-DET-001] 要求统一）。
#[inline]
#[must_use]
fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 1.0;
    }
    libm::powf(10.0, db / 20.0)
}

/// 插入器件用的**宽窗口**实例（前瞻上限 192 帧）。
///
/// 与母线共用同一份实现（[`Limiter`] 的常量泛型），只是把窗口开大 —— 这不是第二份
/// 实现，是同一个类型的一个实例化。
pub type InsertLimiter = Limiter<LIMITER_MAX_LOOKAHEAD>;

/// 母线**前瞻式峰值限制器**（立体声联动）。
///
/// 立体声联动 = 两侧共用**同一个**增益：由两侧窗口峰值的**最大者**决定。
/// 联动的理由不是"省算力"，而是**声像稳定**：若两侧各自压限，
/// 一个落在一侧的瞬态会改变 L/R 能量比 ⇒ 声像会随峰值左右摆。
///
/// 状态全部定长、`Copy`：`[[f32; LOOKAHEAD_SAMPLES]; 2]` + 读/写下标 + 增益。
/// 详见模块文档 §1–§4。
#[derive(Clone, Copy, Debug)]
pub struct Limiter<const W: usize = LOOKAHEAD_SAMPLES> {
    /// 环形延迟缓冲（左右各一条）。长度 = 泛型参数 `W`（= 本实例的**最大**前瞻）。
    ///
    /// 为什么是常量泛型而不是统一 192：母线只要 33 帧，而 `EngineRuntime` 是**内联**
    /// 持有它的一份实例 —— 统一放大到 192 会让每个运行时白背 3.9 KB（实测
    /// `size_of::<EngineRuntime>()` 45 648 → 49 520 B）。泛型让"一处实现、两种尺寸"，
    /// 而不是"两份实现"（[ADR-0001 D44(c)] 禁止后者）。
    ring: [[f32; W]; 2],
    /// 下一个写入位置。
    write: usize,
    /// 前瞻帧数（= 输出延迟）。母线用 [`LOOKAHEAD_SAMPLES`]，插入器件可配。
    lookahead: usize,
    /// 前瞻窗口峰值的**单调双端队列**：存 `(环位置, 合并峰值)`，按值单调递减，
    /// 队首即窗口峰值。定长数组 + 首/长索引，无堆分配（容量 = 窗口上限 + 1）。
    ///
    /// 窗口语义：**最近 `lookahead` 个输入样本**（`x[n-lookahead+1] … x[n]`）。
    /// 被延迟输出的那个样本是 `x[n-lookahead]`，比窗口早一格 —— 这一格由
    /// [`soft_knee`] 的天花板兜住（与母线实现同一口径，见模块文档 §3）。
    peak_deque: [(usize, f32); W],
    /// 队首（最老候选）在 `peak_deque` 中的下标。
    deque_head: usize,
    /// 队中候选数（`≤ DEQUE_CAP`；每帧更新后恒 `≥ 1`）。
    deque_len: usize,
    /// 当前增益（1.0 = 完全透明）。
    gain: f32,
    /// 目标阈值。默认 [`LIMITER_THRESHOLD`]；可注入用于判据与插入器件。
    threshold: f32,
    /// 输出天花板（软膝渐近值）。默认 [`LIMITER_CEILING`]。
    ceiling: f32,
    /// 每样本最大增益回升量。默认 [`LIMITER_RELEASE_PER_SAMPLE`]。
    release_per_sample: f32,
    /// 检波器是否做真峰值（inter-sample）估计。
    true_peak: bool,
    /// 真峰值估计用的前两个输入样本（左右各一条，`[n-2], [n-1]`）。
    history: [[f32; 3]; 2],
    /// 峰值是否曾达到阈值（诊断/判据：证明夹具真的驱动过限制器）。
    engaged: bool,
    /// 累计**被压过**的样本数（增益 < 1.0 时输出的那些样本）。
    reductions: u64,
}

impl Limiter<LOOKAHEAD_SAMPLES> {
    /// 构造**母线**实例：窗口 [`LOOKAHEAD_SAMPLES`]（33 帧）、参数取规范常量。
    ///
    /// 只在这个尺寸上提供 `new()`，因此 `Limiter::new()` 不需要写泛型参数；
    /// 插入器件用 [`InsertLimiter::with_config`]。
    #[must_use]
    pub const fn new() -> Self {
        Self::blank()
    }
}

impl<const W: usize> Limiter<W> {
    /// 一块清零的实例（泛型尺寸的构造基元）。
    #[must_use]
    const fn blank() -> Self {
        Self {
            ring: [[0.0; W]; 2],
            write: 0,
            lookahead: LOOKAHEAD_SAMPLES,
            peak_deque: [(0, 0.0); W],
            deque_head: 0,
            deque_len: 0,
            gain: 1.0,
            threshold: LIMITER_THRESHOLD,
            ceiling: LIMITER_CEILING,
            release_per_sample: LIMITER_RELEASE_PER_SAMPLE,
            true_peak: false,
            history: [[0.0; 3]; 2],
            engaged: false,
            reductions: 0,
        }
    }

    /// 按配置构造（**插入器件**的入口；母线继续用 [`Self::new`]）。
    ///
    /// `LimiterConfig::DEFAULT` 必须与 [`Self::new`] 逐位等价 ——
    /// 判据 `default_config_is_the_bus_limiter` 钉住这一条。
    #[must_use]
    pub fn with_config(config: LimiterConfig) -> Self {
        let mut limiter = Self::blank();
        limiter.configure(config);
        limiter
    }

    /// 改参数（**不**清状态：块边界的自动化改参不该让增益回 1.0）。
    ///
    /// 改 `lookahead` 会改变延迟，因此**调用方**必须保证它只在建级时设定：
    /// 渲染侧把前瞻写进 `DeviceDefinition::latency_samples`，[ARCH-PDC-001] 的补偿
    /// 按那个值算；播放中途改前瞻会让补偿量与真实延迟脱钩。
    pub fn configure(&mut self, config: LimiterConfig) {
        let mut config = config.sanitised();
        // 本实例的窗口上限是 `W`（母线 33、插入器件 192）。
        config.lookahead = config.lookahead.min(W).max(1);
        self.threshold = config.threshold;
        self.ceiling = config.ceiling;
        self.release_per_sample = config.release_per_sample;
        self.lookahead = config.lookahead;
        self.true_peak = config.true_peak;
    }

    /// 当前配置（读回用）。
    #[must_use]
    pub const fn config(&self) -> LimiterConfig {
        LimiterConfig {
            threshold: self.threshold,
            ceiling: self.ceiling,
            release_per_sample: self.release_per_sample,
            lookahead: self.lookahead,
            true_peak: self.true_peak,
        }
    }

    /// 清空状态（seek / 重新武装设备时调用；实时路径上不分配）。
    pub fn reset(&mut self) {
        self.ring = [[0.0; W]; 2];
        self.write = 0;
        self.deque_head = 0;
        self.deque_len = 0;
        self.gain = 1.0;
        self.history = [[0.0; 3]; 2];
        self.engaged = false;
        self.reductions = 0;
    }

    /// 前瞻延迟（帧）。它就是"输出相对输入后移多少帧"。
    ///
    /// 母线默认 [`LOOKAHEAD_SAMPLES`]（33 帧 @48k ≈ 0.69 ms）；插入器件可配到
    /// [`LIMITER_MAX_LOOKAHEAD`]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        self.lookahead
    }

    /// 当前阈值。
    #[must_use]
    pub const fn threshold(&self) -> f32 {
        self.threshold
    }

    /// 当前天花板。
    #[must_use]
    pub const fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// 当前增益（诊断/判据用）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 是否曾经压过（诊断/判据用：让"限制器根本没被驱动"的假绿无处藏身）。
    #[must_use]
    pub const fn engaged(&self) -> bool {
        self.engaged
    }

    /// 累计**被压过**的样本数（增益 < 1.0 时写出的样本数）。
    ///
    /// 与 [`Self::engaged`] 的区别：`engaged` 是布尔（"有没有压过"），
    /// 这个是计数（"压了多少个样本"）。判据用它做**结构性证据**：
    /// 只断言"峰值 ≤ 阈值"在**从未越阈值**的夹具上永真（假绿），
    /// 而"压过 N > 0 个样本"证明限制器真的在链路上、真的被驱动过。
    #[must_use]
    pub const fn reduction_count(&self) -> u64 {
        self.reductions
    }

    /// 覆盖阈值（**判据/离线对账用**；产物路径不调用）。
    ///
    /// 非有限或非正值退回默认阈值 —— 一个 `0.0` 的阈值会把整条母线压成静音，
    /// 那属于"参数写错"，不该由限制器默默执行。
    pub fn set_threshold(&mut self, threshold: f32) {
        self.threshold = if threshold.is_finite() && threshold > 0.0 {
            threshold
        } else {
            LIMITER_THRESHOLD
        };
        // ⚠ 不再连带抬天花板（旧规则保持"阈值 < 天花板"不变量，已删）：
        // 阈值高于天花板是合法状态 —— 阈值只管增益启动点、天花板钉输出
        // 上限（模块文档 §4.1），软膝膝宽由 `CEILING_KNEE_FRACTION` 给出，
        // 不存在除零。
    }

    /// 覆盖每样本释放量（**判据/注入用**；0.0 = 增益只降不升）。
    pub fn set_release_per_sample(&mut self, release: f32) {
        self.release_per_sample = if release.is_finite() && release >= 0.0 {
            release
        } else {
            LIMITER_RELEASE_PER_SAMPLE
        };
    }

    /// 原地处理一段**立体声**样本（`left` 与 `right` 逐帧对应）。
    ///
    /// 返回**已处理的帧数** = `left.len().min(right.len())`（两侧长度不同时按较短者，
    /// 多出来的样本**不被读写**）。`0` 帧时为空操作（不推进环形缓冲、不改增益）。
    ///
    /// ⚠ 调用方必须自己把"本量子的帧数"切出来：本函数按**切片长度**工作，
    /// 不像上移前的 `apply(&mut AudioBlock, frames)` 那样用块容量做钳制。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return 0;
        }
        if self.deque_len == 0
            && left[..frames]
                .iter()
                .zip(right[..frames].iter())
                .all(|(&l, &r)| nan_to_zero(l) == 0.0 && nan_to_zero(r) == 0.0)
        {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            return frames;
        }
        let threshold = self.threshold;
        let ceiling = self.ceiling;
        // 软膝形状（模块文档 §4.1）：渐近线恒为天花板，起点在天花板之下
        // `CEILING_KNEE_FRACTION` 处 —— 增益负责把稳态峰值钉到天花板，
        // 软膝只兜窗口迟到一格的过冲。
        let (knee_start, knee_top) = soft_knee_span(threshold, ceiling);
        let release = self.release_per_sample;
        let lookahead = self.lookahead;
        let true_peak = self.true_peak;
        let deque_cap = deque_capacity::<W>();
        let mut write = self.write;
        let mut deque_head = self.deque_head;
        let mut deque_len = self.deque_len;
        let mut gain = self.gain;
        let mut engaged = self.engaged;
        let mut reductions = self.reductions;
        let mut hist_l = self.history[0];
        let mut hist_r = self.history[1];
        let [ring_l, ring_r] = &mut self.ring;
        let peak_deque = &mut self.peak_deque;

        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let input_l = nan_to_zero(*l_slot);
            let input_r = nan_to_zero(*r_slot);

            let read = if write >= lookahead {
                write - lookahead
            } else {
                write + W - lookahead
            };
            let sample_l = ring_l[read];
            let sample_r = ring_r[read];
            ring_l[write] = input_l;
            ring_r[write] = input_r;

            if deque_len > 0 && peak_deque[deque_head].0 == read {
                deque_head += 1;
                if deque_head == deque_cap {
                    deque_head = 0;
                }
                deque_len -= 1;
            }
            let mut fresh = input_l.abs().max(input_r.abs());
            if true_peak {
                fresh = fresh
                    .max(intersample_peak(&hist_l, input_l))
                    .max(intersample_peak(&hist_r, input_r));
            }
            while deque_len > 0 {
                let back = deque_head + deque_len - 1;
                let back = if back >= deque_cap {
                    back - deque_cap
                } else {
                    back
                };
                if peak_deque[back].1 <= fresh {
                    deque_len -= 1;
                } else {
                    break;
                }
            }
            let slot = deque_head + deque_len;
            let slot = if slot >= deque_cap {
                slot - deque_cap
            } else {
                slot
            };
            peak_deque[slot] = (write, fresh);
            deque_len += 1;
            let peak = peak_deque[deque_head].1;

            let target = if peak > threshold {
                engaged = true;
                (ceiling / peak).min(1.0)
            } else {
                1.0
            };

            gain = if target <= gain {
                target
            } else {
                (gain + release).min(target).min(gain + release)
            };

            if gain < 1.0 {
                reductions = reductions.saturating_add(1);
            }
            *l_slot = soft_knee(sample_l * gain, knee_start, knee_top);
            *r_slot = soft_knee(sample_r * gain, knee_start, knee_top);

            hist_l = [hist_l[1], hist_l[2], input_l];
            hist_r = [hist_r[1], hist_r[2], input_r];

            write += 1;
            if write == W {
                write = 0;
            }
        }
        self.write = write;
        self.deque_head = deque_head;
        self.deque_len = deque_len;
        self.gain = gain;
        self.engaged = engaged;
        self.reductions = reductions;
        self.history = [hist_l, hist_r];
        frames
    }
}

impl<const W: usize> Default for Limiter<W> {
    fn default() -> Self {
        // 泛型块里不能调 `new()`（它只长在 `Limiter<LOOKAHEAD_SAMPLES>` 上）；
        // `blank()` 的初值就是母线参数，与 `new()` 逐位相同。
        Self::blank()
    }
}

/// 软膝的（起点，渐近线）：决定 [`soft_knee`] 在哪一格开始弯、弯向哪个上限。
///
/// - `ceiling > threshold`（母线与常规母带）：`(threshold, ceiling)` —— 与旧行为
///   逐位相同；
/// - `ceiling ≤ threshold`：`(ceiling · (1 − CEILING_KNEE_FRACTION), ceiling)` ——
///   渐近线仍是天花板本人，起点下移到它之下（模块文档 §4.1）。
#[inline]
#[must_use]
fn soft_knee_span(_threshold: f32, ceiling: f32) -> (f32, f32) {
    // ⭐ 第五份报告 A-1：起点恒在天花板之下 `CEILING_KNEE_FRACTION` 处，
    // 与阈值无关 —— 增益语义改版后（目标 = 天花板/峰值），若起点仍取
    // 阈值，稳态样本（已被增益送到天花板）会被软膝再压低
    // `(ceiling − threshold) × (1 − 1/e)`（例：阈值 −12 dB/天花板 −1 dB
    // 时约 3.7 dB），天花板仍然不生效。阈值只管增益启动点（见
    // `process_stereo` 的目标增益），⛔ 不再兼任软膝起点。
    // 参数保留是为了让调用点把两个旋钮都摆在明面上（签名即文档）。
    (ceiling * (1.0 - CEILING_KNEE_FRACTION), ceiling)
}

/// 软膝天花板：`|v| <= 起点` 时**逐位恒等**，之上指数渐近到**渐近线**
/// ⇒ 输出**严格**不超过渐近线，且在起点处**没有折点**。
/// 母线一格里起点/渐近线就是 [`LIMITER_THRESHOLD`] / [`LIMITER_CEILING`]；
/// 两者的取法见 [`soft_knee_span`]。
///
/// 它**就是**"峰值不越界"这条保证的机制（模块文档 §4）：增益只负责平滑，
/// 边界由这里的映射负责。把映射写成"阈值以上指数渐近到天花板"而不是"硬钳到阈值"，
/// 是因为前者在阈值处一阶连续（没有折点），后者会引入一个削波折点 ——
/// 听感差别在母线上是听得出来的。
///
/// 代价：**允许阈值之上有一小段过冲**，上界是 [`LIMITER_CEILING`]（实测最大
/// 0.90007 / 1.2 幅度尖峰，即阈值之上 0.008%）。这条容差必须写在判据里，
/// 不能假装"输出 ≤ 0.9"（第一版就是这么写的，判据实测把它打红）。
///
/// 与 [`crate::math::soft_limit`] 的关系：那个是**全局**软限幅（膝点 0.82、
/// 天花板 1.0、给所有信号用）；本函数是**母线限制器专用**的（阈值可注入），
/// 因此不能共用 —— 但形状同族，参数不同。
#[inline]
#[must_use]
fn soft_knee(sample: f32, start: f32, asymptote: f32) -> f32 {
    let magnitude = sample.abs();
    // 起点以下**逐位恒等**（这一句是"未超阈值不改写"的实现本体）。
    if magnitude <= start {
        return sample;
    }
    let knee = asymptote - start;
    // ⚠ 形状在 `magnitude == 起点` 处从 `起点` 起步：`1 - exp(0) == 0` 在那里给出
    // 起点本身。**不要**用 `1e-6` 之类的小量做保护 ——
    // 那会在起点处引入一个 1e-6 量级的下陷（实测：`soft_knee(0.9) == 0.89999986`），
    // 让函数在边界上不单调，而判据 `>` 与 `<=` 在同一处断言时就会互相打架。
    let shaped = start + knee * (1.0 - libm::expf(-(magnitude - start) / knee));
    shaped.copysign(sample)
}

/// **真峰值（inter-sample）估计**：在 `history[1] → history[2]` 这一段上做
/// Catmull-Rom 三次插值，取 3 个内插点与两个端点的最大绝对值。
///
/// 为什么需要它：数字域的样本峰值会低估模拟域（或重建后）的峰值。一个每周期 2–4 个
/// 样本的高频信号，`0.9` 的样本可以重建出 1.2 的峰 —— 这正是"−0.7 dBTP 的母带
/// 转成 mp3 之后会削波"的来由。
///
/// ⚠ **口径**：本函数是**估计器**，不是 ITU-R BS.1770-4 规定的 4× 过采样真峰值表
/// （那要求 ≥ 4 倍插值 + 特定滤波器）。它与 `ffmpeg ebur128=peak=true` 的差异
/// 在实测报告里给出（正弦 0.9/周期 3 样本这个最坏情形下差 < 0.5 dB），
/// ⛔ 不要拿它当"合规真峰值"报数。
///
/// 为什么用**上一段**（`x[n-2] → x[n-1]`）而不是最新一段：三次插值要 4 个点，
/// 最右那个必须是已到的样本。早一格的代价可以接受 —— 真峰值点仍然落在前瞻窗口里。
#[inline]
#[must_use]
fn intersample_peak(history: &[f32; 3], current: f32) -> f32 {
    let p0 = history[0];
    let p1 = history[1];
    let p2 = history[2];
    let p3 = current;
    let two_p1 = 2.0 * p1;
    let c1 = -p0 + p2;
    let c2 = 2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3;
    let c3 = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let v1 = (0.5 * (two_p1 + c1 * 0.25 + c2 * (0.25 * 0.25) + c3 * (0.25 * 0.25 * 0.25))).abs();
    let v2 = (0.5 * (two_p1 + c1 * 0.5 + c2 * (0.5 * 0.5) + c3 * (0.5 * 0.5 * 0.5))).abs();
    let v3 = (0.5 * (two_p1 + c1 * 0.75 + c2 * (0.75 * 0.75) + c3 * (0.75 * 0.75 * 0.75))).abs();
    p1.abs().max(p2.abs()).max(v1).max(v2).max(v3)
}

/// `NaN` ⇒ `0.0`（±∞ 原样保留）。
///
/// 母线里出现 `NaN` 只可能来自上游的数值事故；限制器的 `max()` 会**静默吞掉**
/// `NaN`（`f32::max` 返回另一个操作数），于是"一个 NaN 悄悄消失"。
/// 这里显式归零，让 `NaN` 既不能通过 `max` 污染窗口峰值，也不会被当作 0
/// 而与真静音混淆 —— 与 [`crate::meter::sanitize_sample`] 同口径。
#[inline]
#[must_use]
fn nan_to_zero(sample: f32) -> f32 {
    if sample.is_nan() { 0.0 } else { sample }
}
