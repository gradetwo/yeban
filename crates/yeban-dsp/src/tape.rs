//! 磁带饱和（链级饱和器；设计文档 `docs/adr/ADR-0062`，状态 `Proposed`）。
//!
//! ## 为什么是链级
//!
//! `drive` / `filter_drive` 是 `InternalInstrument` 的滤波参数，由引擎音源投影消费，
//! 采样器轨不走该投影 ⇒ `drive` 对采样器轨无效（Nightfall 采样版 README 的缺口）。
//! 本级跑在插入链里（通道条之后、Freeverb 之前），所有源（波表、采样、音频片段）
//! 都经过它 ⇒ 饱和覆盖采样器轨。
//!
//! ## 信号模型
//!
//! ```text
//! y_sat = [ pade_tanh(g · (x + asym)) / g − pade_tanh(g · asym) / g ] / pade_tanh'(g · asym) ，其中 g = 1 + 9 · drive
//! y     = (1 - mix) · x + mix · y_sat ，再乘 tape_trim_db 的线性增益
//! ```
//!
//! - 曲线复用 [`crate::math::pade_tanh`]（与滤波驱动同款，不另发明；同一事实只写一处）。
//! - 小信号增益 ≈ 1：`drive` 只改谐波，不改电平（判据钉住）。
//! - 湿路径先过一阶低通（`tape_hf_hz`，模拟磁带高频损失），干路径不滚降；
//!   `tape_hf_hz ≥ 20000` 时滤波器旁通（恒等）。
//! - 2x 过采样往返**固定**（[`crate::oversample::Oversampler2x`]，v1 不设开关）：
//!   饱和谐波在 2x 域产生、下采样低通滤掉 Nyquist 之外的部分 ⇒ 混叠低于
//!   无过采样的直算（判据钉住方向，不编门限数字）。
//! - 磁带磁滞模型 v1 不做（列 v2）。
//!
//! ## ⭐ 偶次谐波（`tape_asym`）—— 为什么要平移曲线
//!
//! `pade_tanh` 是**奇函数**（`f(−x) = −f(x)`）⇒ 它的展开只有奇次项
//! （3f / 5f / …），**没有任何偶次分量**。而"磁带暖"的听感来源正是偶次
//! （2f 为主）：奇次加多了只会更"硬"、更像过载。这是 `ADR-0062` v1 的一个
//! 如实登记的局限（"饱和从离线链搬进工程"时丢掉了那 5% 偶次）。
//!
//! 补法是**把曲线沿 x 轴平移**（教科书做法，⛔ 不新增任何状态）：
//!
//! ```text
//! y_sat = pade_tanh(g · (x + asym)) / g − pade_tanh(g · asym) / g
//!         └──────────── 平移后的曲线 ────────────┘   └──── 常量直流补偿 ────┘
//!         整个结果再 ÷ pade_tanh'(g · asym)   ← 工作点斜率归一化（`#347`）
//! ```
//!
//! * 平移后正负半周**不再对称** ⇒ 二次谐波出现（`asym` 越大越强）；
//! * **减掉常量**是必须的：不减的话 `x = 0` 输出 `pade_tanh(g·asym)/g ≠ 0`
//!   ⇒ 整条链带上 DC 偏移（下游限幅器会为它让出余量，听感是"低频被抬"）。
//!   减掉之后**零输入 ⇒ 零输出**（判据 `asym_keeps_silence_silent`）。
//! * ⭐ **还要按工作点斜率归一化**（`#347`）：减常量只把 `x = 0` 的输出拉回 `0`，
//!   **没有**把小信号**增益**拉回 `1`。平移把工作点从 `0`（斜率恰 `1`）搬到
//!   `g·asym`，那里 `pade_tanh' < 1` ⇒ 整条湿路被静默压低。实测：
//!   `drive = 0.20`、`asym = 0.32`（`g·asym = 0.896`，斜率 `0.517`）是 **−5.7 dB**；
//!   把整首 183 s 的作品走一遍母带 LUFS，就是 **−25.33 → −19.86 LUFS**（差 5.47 dB）。
//!   ⇒ 除以 `pade_tanh'(g·asym)`（[`crate::math::pade_tanh_slope`]），小信号增益
//!   恒 `1`，`tape_drive` / `tape_asym` 才是真"只改谐波"、`tape_trim_db` 才只是
//!   作者的手动配平。
//!   - `asym == 0` ⇒ 斜率恰 `1.0` ⇒ `÷ 1.0` 在 binary32 下逐位恒等（后向兼容）。
//!   - 斜率下界 [`MIN_ASYMMETRY_SLOPE`]（`1/8`）⇒ 归一化最多 `+18 dB`；
//!     `drive → 1`、`asym → 0.5` 时曲线被压平，那已不是"配平"而是"改动态"。
//! * ⚠ `asym` **只在级建成时起作用**（`drive > 0` 且 `mix > 0`，见下一节）——
//!   曲线是 `tanh(g·x)`，`g` 只由 `drive` 决定 ⇒ `drive = 0` 时级本来就不建，
//!   `asym` 写了也不生效。这是既有建成条件的直接后果，⛔ 不为它开口子。
//!
//! ## ⭐ wow / flutter（音高调制段，鼓机缺口 P7）
//!
//! 真磁带机的走带速度不是常数：转盘偏心 ⇒ **wow**（慢，0.05–2 Hz），
//! 电机与压带轮的高频抖动 ⇒ **flutter**（快，2–15 Hz）。两者都是**延迟调制**：
//! 信号经过一台速度在晃的机器，等价于经过一条长度在晃的延迟线
//! ⇒ 瞬时音高跟着晃。本段就是这条延迟线：
//!
//! ```text
//! τ(t) = τc + Dw·(0.75·sin(2π·fw·t + φw) + 0.25·drift(t)) + Df·sin(2π·ff·t + φf)
//! τc   = Dw + Df + 0.5 ms（中心延迟，保证 τ(t) ≥ 0.5 ms > 0）
//! ```
//!
//! * **深度单位是 ms（延迟峰值偏离）**，不是音分：音高偏离由 `深度 × 速率`
//!   决定（`ε ≈ 2π·f·D`），把深度钉在延迟域里，判据才能直接量延迟
//!   （互相关峰位）而不必从音高反推。
//! * **两声道共用同一条调制**（同一个走带机构）：写钟、帧计数、调制值
//!   两声道完全一致 ⇒ 立体声像不晃，只有音高晃。
//! * **种子可复现（硬规则）**：相位 `φw` / `φf` 与漂移 `drift(t)` 全部是
//!   `(seed, 帧号)` 的纯函数（splitmix32 哈希），**没有运行期 PRNG 状态**
//!   ⇒ 同 seed 同输出逐位成立；`reset()` 只需把帧计数归零；块边界改 seed
//!   等价于按新种子重播种（与 `noise_seed` 同口径）。
//! * **深度全 0 ⇒ 调制段不存在**：`process` 根本不碰延迟线，输出与本段
//!   接入之前**逐位一致**（判据 `modulation_depth_zero_is_bit_identical`），
//!   也不引入任何延迟。任一深度 > 0 ⇒ 延迟线接入，级延迟增加
//!   [`TapeSaturation::modulation_latency_samples`]（名义值 = 中心延迟）。
//! * 调制段位于**饱和之后**（整条级是一个"磁带机"，干湿混合后的信号
//!   一起过走带机构）；深度与 `mix` 无关——`mix < 1` 时干声同样被调制，
//!   这是走带物理，不是合唱效果器。
//!
//! ## 级建成条件（与运行态同口径）
//!
//! `tape_drive > 0` **且** `tape_mix > 0`（两者任一为缺省 ⇒ 不建器件，
//! 不另设 `tape_enabled` 开关 —— 沿压缩 `#303` 口径“写了非缺省参数 ⇒ 级执行”）。
//! [`TapeSaturation::is_active`] 就是这条判定（读的是 `sanitised()` 后的值）。
//!
//! ## 延迟与 PDC
//!
//! 本级执行时引入 [`crate::oversample::OS_LATENCY`]（31 样本 @ 任何采样率，
//! 单位是基础采样率样本；[`TapeSaturation::latency_samples`] 即此数；
//! 未武装时级不执行、延迟为 0）。wow/flutter 武装时**再加**
//! [`TapeSaturation::modulation_latency_samples`]（中心延迟，随采样率变）。
//!
//! 这笔延迟**不写进模型层 `latency_samples` 声明**（ADR-0078 裁决，取代
//! 此前「设备作者计入声明」的口径）：声明被实时计划共用，而实时池**也执行**
//! 磁带、只是**实时计划不补**这笔延迟（实时侧只登记差异，不补偿）；写进声明
//! 会让实时计划去补它在实时路径上并不补的延迟，且离线推导会与声明重复相加。
//! 内置磁带在轨道插入链里的延迟由 `yeban-render` 的 `track_latencies` 在离线
//! 累加处按参数推导，读数就取本级的两个 `*_samples` 方法；声明字段仍是插件／
//! 用户器件延迟的唯一事实源 [ARCH-PDC-001]。本 crate 只给读数，
//! 不替任何一侧推导。
//!
//! ## 实时安全
//!
//! - 全部状态是定长数组（过采样历史、滤波器状态），构造期确定；
//!   [`TapeSaturation::process`] 的暂存（上采样缓冲、下采样暂存）**由调用方提供**
//!   （[`Oversampler2x::process_round_trip`] 同款）⇒ 逐块零分配、零锁、零 I/O。
//! - 入口守卫：非有限样本就地回落成 `0.0`（过采样滤波器有记忆，`NaN` 会污染记忆，
//!   与 `delay.rs` 同一条理由）；有限样本逐位不变。
//! - `configure` 是**唯一**的状态初始化入口（采样率＋清零），必须在音频回调之外
//!   调用一次；未 `configure` 时 [`TapeSaturation::process`] 是直通（不改变缓冲）。

use crate::math::{db_to_gain, finite_or_zero, pade_tanh, pade_tanh_slope, sanitise_sample_rate};

/// 工作点斜率的下界（`#347`）：归一化增益最多 `+18 dB`。
///
/// `g · asym` 在合法域内最大到 `10 · 0.5 = 5`，闭式斜率 `0.036` ⇒ 不钳的话
/// 归一化会要 `27.5×`（+28.8 dB）——那已经不是"配平电平"而是"把曲线压平"。
const MIN_ASYMMETRY_SLOPE: f32 = 1.0 / 8.0;
use crate::oversample::{OS_LATENCY, OS_TAPS, Oversampler2x};

/// `tape_trim_db` 的合法域（dB）。
pub const TAPE_TRIM_MIN_DB: f32 = -24.0;
/// `tape_trim_db` 的合法域（dB）。
pub const TAPE_TRIM_MAX_DB: f32 = 24.0;
/// `tape_hf_hz` 的合法域（Hz）。
pub const TAPE_HF_MIN_HZ: f32 = 2000.0;
/// `tape_hf_hz` 的合法域（Hz）；≥ 该值时湿路低通旁通（恒等）。
pub const TAPE_HF_MAX_HZ: f32 = 20_000.0;
/// `tape_asym` 的合法域（无量纲）。`0` ＝ 对称（纯奇次谐波）。
///
/// 上界取 `0.5`：`pade_tanh` 的自变量是 `g · (x + asym)` 而 `g = 1 + 9 · drive`
/// ⇒ `drive = 1` 时工作点已经推到 `5.0`（`pade_tanh(5) ≈ 1.03`），再大就不是
/// "磁带"而是硬削波了。
pub const TAPE_ASYM_MAX: f32 = 0.5;

/// `tape_wow_rate_hz` 的合法域（Hz）：走带偏心的转速量级。
pub const TAPE_WOW_RATE_MIN_HZ: f32 = 0.05;
/// `tape_wow_rate_hz` 的合法域（Hz）。
pub const TAPE_WOW_RATE_MAX_HZ: f32 = 2.0;
/// `tape_wow_depth_ms` 的合法域（ms）：延迟峰值偏离。
///
/// 上界 8 ms 的出处：wow 音高偏离 `ε ≈ 2π·f·D`，在速率上界 2 Hz 处
/// 8 ms 已是 ±10% 的音高晃动——那是坏机器，不是乐器。再大不给写。
pub const TAPE_WOW_DEPTH_MAX_MS: f32 = 8.0;
/// `tape_flutter_rate_hz` 的合法域（Hz）：电机抖动的量级。
pub const TAPE_FLUTTER_RATE_MIN_HZ: f32 = 2.0;
/// `tape_flutter_rate_hz` 的合法域（Hz）。
pub const TAPE_FLUTTER_RATE_MAX_HZ: f32 = 15.0;
/// `tape_flutter_depth_ms` 的合法域（ms）：延迟峰值偏离。
///
/// flutter 的音高偏离同样是 `2π·f·D`：15 Hz 处 2 ms 已是 ±19%，
/// 远超任何真实机器的 flutter（规格书量级 0.1% 以下 ⇒ 微秒级深度就够），
/// 2 ms 是给"效果化"留的顶，不是写实值。
pub const TAPE_FLUTTER_DEPTH_MAX_MS: f32 = 2.0;
/// `tape_seed` 的合法域（整数，与 `noise_seed` 同口径）。
pub const TAPE_SEED_MAX: f32 = 16_777_215.0;

/// wow/flutter 延迟线长度（样本 / 声道，环形缓冲）。
///
/// 需求侧：中心延迟最大 `(8 + 2 + 0.5) ms`；`8192` 样本在 384 kHz 下有
/// 21 ms、768 kHz 下有 10.7 ms ⇒ 任何现实采样率下都装得下最大中心延迟。
/// 读延迟在 `apply_modulation` 里另有钳制兜底（见彼处注释）。
const MOD_BUFFER_LEN: usize = 8_192;

/// 调制中心延迟的安全边距（ms）：保证调制摆幅最大时延迟仍 ≥ 此值，
/// 线性插值的两个读点永远落在已写入的历史里。
const MOD_MARGIN_MS: f32 = 0.5;

/// splitmix32 终结器：把 `(seed, index)` 压成均匀分布的 `u32`。
///
/// 调制的全部"随机性"（相位、漂移端点）都由它从 `(seed, 帧号/段号)`
/// 现场导出 ⇒ 没有运行期 PRNG 状态需要保存或复位，同 seed 同输出
/// 是构造性质，不是纪律（与 `noise` 的 `Rng` 同一哈希家族，不另发明）。
fn seed_hash(seed: u32, index: u32) -> u32 {
    let mut z = seed
        .wrapping_add(index.wrapping_mul(0x9E37_79B9))
        .wrapping_add(0x9E37_79B9);
    z = (z ^ (z >> 16)).wrapping_mul(0x21F0_AAAD);
    z = (z ^ (z >> 15)).wrapping_mul(0x735A_2D97);
    z ^ (z >> 15)
}

/// `(seed, index)` → `[0, 1)` 的均匀值（取哈希高 24 位 ⇒ binary32 可精确表示）。
fn seed_unit(seed: u32, index: u32) -> f32 {
    (seed_hash(seed, index) >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// `(seed, segment)` → `[−1, 1]` 的漂移端点值（盐与相位错开，互不相关）。
fn seed_signed(seed: u32, segment: u32) -> f32 {
    seed_unit(seed ^ 0xD1B5_4A32, segment) * 2.0 - 1.0
}

/// 磁带饱和参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TapeParams {
    /// 饱和驱动（0..1）。`0` = 不饱和（级不建，见模块文档）。
    pub drive: f32,
    /// 干湿比（0..1）。`0` = 全干（级不建，见模块文档）。
    pub mix: f32,
    /// 输出补偿增益（dB，−24..+24）。
    pub trim_db: f32,
    /// 湿路低通截止频率（Hz，2000..20000；≥ 20000 旁通）。
    pub hf_hz: f32,
    /// ⭐ **曲线不对称量**（`tape_asym`，0..=0.5）。`0` ＝ 对称（纯奇次谐波）。
    ///
    /// 磁带"暖"的那一半是**偶次**谐波，而 `pade_tanh` 是**奇函数** ⇒ 只出奇次
    /// （3f / 5f / …），听感偏硬。本参数把曲线沿 x 轴平移（见模块文档的
    /// "⭐ 偶次谐波"一节）：平移后正负半周不再对称 ⇒ 二次谐波出现。
    ///
    /// ⚠ `0` ⇒ **逐位等于接线前的公式**（补偿项恰 `0.0`、加法是恒等）。
    pub asym: f32,
    /// wow 速率（Hz，0.05..=2）。深度为 0 时不生效。
    pub wow_rate_hz: f32,
    /// ⭐ **wow 深度**（ms，0..=8）：延迟线长度的慢速峰值偏离。
    ///
    /// `0`（缺省）⇒ wow 分量不存在；wow 与 flutter 深度**都**为 0 时
    /// 整段调制不存在、输出逐位等于接入前（见模块文档「wow / flutter」节）。
    pub wow_depth_ms: f32,
    /// flutter 速率（Hz，2..=15）。深度为 0 时不生效。
    pub flutter_rate_hz: f32,
    /// ⭐ **flutter 深度**（ms，0..=2）：延迟线长度的快速峰值偏离。
    pub flutter_depth_ms: f32,
    /// 调制种子（整数，0..=2²⁴−1）：wow/flutter 相位与随机漂移的唯一来源。
    ///
    /// 相位与漂移都是 `(seed, 帧号)` 的纯函数（无运行期 PRNG 状态）
    /// ⇒ 同 seed 同输出逐位成立；与 `noise_seed` 同口径。
    pub seed: f32,
}

impl TapeParams {
    /// 缺省：全干、无驱动、无补偿、湿路低通旁通 ⇒ 级不建（恒等）。
    /// 调制深度全 0 ⇒ 调制段不存在；速率取典型走带值，作者只写深度即出声。
    pub const DEFAULT: Self = Self {
        drive: 0.0,
        mix: 0.0,
        trim_db: 0.0,
        hf_hz: TAPE_HF_MAX_HZ,
        asym: 0.0,
        wow_rate_hz: 0.5,
        wow_depth_ms: 0.0,
        flutter_rate_hz: 6.0,
        flutter_depth_ms: 0.0,
        seed: 0.0,
    };

    /// 缺省参数。
    #[must_use]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// 钳制表（与 [`TapeSaturation::set_params`] 同一次；判据钉死）。
    ///
    /// | 字段 | 合法域 | 低于下界 | 高于上界 | 非有限 |
    /// | :--- | :--- | :--- | :--- | :--- |
    /// | `drive` / `mix` | `[0, 1]` | `0` | `1` | **`0`**（下界） |
    /// | `trim_db` | `[−24, +24]` | 下界 | 上界 | **下界** |
    /// | `hf_hz` | `[2000, 20000]` | 下界 | 上界 | **下界** |
    /// | `asym` | `[0, 0.5]` | `0` | 上界 | **`0`**（下界 ⇒ 对称，恒等） |
    /// | `wow_rate_hz` | `[0.05, 2]` | 下界 | 上界 | **下界** |
    /// | `wow_depth_ms` | `[0, 8]` | `0` | 上界 | **`0`**（下界 ⇒ 无调制，恒等） |
    /// | `flutter_rate_hz` | `[2, 15]` | 下界 | 上界 | **下界** |
    /// | `flutter_depth_ms` | `[0, 2]` | `0` | 上界 | **`0`**（下界 ⇒ 无调制，恒等） |
    /// | `seed` | `[0, 2²⁴−1]` 整数 | `0` | 上界 | **`0`**；有限值先钳后取整 |
    ///
    /// 非有限一律归下界（沿 [`crate::compressor::CompressorParams::sanitised`] 的
    /// 口径：`f32::clamp` 对 `NaN` 是恒等，单靠 `clamp` 会漏一个 `NaN` 进实时路径）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let finite_or = |value: f32, low: f32, high: f32| {
            if value.is_finite() {
                value.clamp(low, high)
            } else {
                low
            }
        };
        Self {
            drive: finite_or(self.drive, 0.0, 1.0),
            mix: finite_or(self.mix, 0.0, 1.0),
            trim_db: finite_or(self.trim_db, TAPE_TRIM_MIN_DB, TAPE_TRIM_MAX_DB),
            hf_hz: finite_or(self.hf_hz, TAPE_HF_MIN_HZ, TAPE_HF_MAX_HZ),
            asym: finite_or(self.asym, 0.0, TAPE_ASYM_MAX),
            wow_rate_hz: finite_or(self.wow_rate_hz, TAPE_WOW_RATE_MIN_HZ, TAPE_WOW_RATE_MAX_HZ),
            wow_depth_ms: finite_or(self.wow_depth_ms, 0.0, TAPE_WOW_DEPTH_MAX_MS),
            flutter_rate_hz: finite_or(
                self.flutter_rate_hz,
                TAPE_FLUTTER_RATE_MIN_HZ,
                TAPE_FLUTTER_RATE_MAX_HZ,
            ),
            flutter_depth_ms: finite_or(self.flutter_depth_ms, 0.0, TAPE_FLUTTER_DEPTH_MAX_MS),
            seed: finite_or(self.seed, 0.0, TAPE_SEED_MAX).floor(),
        }
    }
}

impl Default for TapeParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 磁带饱和器（立体声，两声道各一台过采样器＋一阶湿路低通）。
///
/// 构造期不分配（状态全是定长数组）；`process` 的暂存由调用方提供。
pub struct TapeSaturation {
    /// 已 `sanitised` 的参数（`set_params` 的唯一入口保证）。
    params: TapeParams,
    oversampler_l: Oversampler2x,
    oversampler_r: Oversampler2x,
    /// 湿路一阶低通状态，每声道一个。
    lp_state: [f32; 2],
    /// 湿路低通系数（`1 − exp(−2π·fc/fs)`）；旁通时不用它。
    lp_coeff: f32,
    /// 湿路低通是否旁通（`hf_hz ≥ 20000`）。
    wet_bypass: bool,
    sample_rate: f32,
    ready: bool,
    /// 过采样与低通历史全零且尚未收到非零音频：无调制时全零块可跳过 2× 过采样与饱和。
    idle_silent: bool,
    /// wow/flutter 调制延迟线（每声道一条环形缓冲）。
    ///
    /// 只在任一调制深度 > 0 时才读写；深度全 0 时 `process` 根本不碰它
    /// ⇒ 输出逐位等于调制段接入之前。两声道共用 [`Self::delay_pos`] 写钟
    /// 与同一条调制曲线（同一台走带机构，见模块文档）。
    delay_line: [[f32; MOD_BUFFER_LEN]; 2],
    /// 延迟线写位置（两声道共用）。
    delay_pos: usize,
    /// 自 `configure` / `reset` 起的帧计数：调制相位与漂移的唯一时间基。
    ///
    /// 相位是 `(seed, frame)` 的纯函数 ⇒ 帧计数归零即回到与全新实例
    /// 完全相同的调制轨迹（判据 `reset_reproduces_…` 的调制版钉住）。
    frame: u64,
}

impl TapeSaturation {
    /// 构造一个**未配置**的实例（直通）。采样率在 [`Self::configure`] 里定。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            params: TapeParams::DEFAULT,
            oversampler_l: Oversampler2x::new(),
            oversampler_r: Oversampler2x::new(),
            lp_state: [0.0; 2],
            lp_coeff: 0.0,
            wet_bypass: true,
            sample_rate: 0.0,
            ready: false,
            idle_silent: true,
            delay_line: [[0.0; MOD_BUFFER_LEN]; 2],
            delay_pos: 0,
            frame: 0,
        }
    }

    /// 按 `sample_rate` 定采样率并清零全部时间状态（过采样历史、滤波器状态）。
    ///
    /// **这是本类型唯一的状态初始化入口**，必须在音频回调之外调用一次。
    pub fn configure(&mut self, sample_rate: f32) {
        self.sample_rate = sanitise_sample_rate(sample_rate);
        self.reset();
        self.refresh_filter();
        self.ready = true;
        self.idle_silent = true;
    }

    /// 是否已经过 [`Self::configure`]。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.ready
    }

    /// 写参数（`sanitised()` 后存入，并重算湿路低通系数；**不清时间状态**，
    /// 与 `Reverb::set_params` / `ChannelStrip::set_params` 同一条纪律 ⇒
    /// 块边界自动化改参数不会切断饱和尾巴）。
    pub fn set_params(&mut self, params: TapeParams) {
        self.params = params.sanitised();
        self.refresh_filter();
    }

    /// 当前参数（已 `sanitised`）。
    #[must_use]
    pub const fn params(&self) -> TapeParams {
        self.params
    }

    /// 本级是否执行：`drive > 0` 且 `mix > 0`（读的是已 `sanitised` 的值）。
    ///
    /// 任一为缺省 ⇒ 运行态不建本级（恒等），与插入链的建成条件同一条判定。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.drive > 0.0 && self.params.mix > 0.0
    }

    /// 本级执行时引入的处理延迟（帧），恒为 [`OS_LATENCY`] [ARCH-PDC-001]。
    ///
    /// 未武装时级不执行、延迟为 0。此数是离线推导的输入（ADR-0078）：
    /// `yeban-render` 的 `tape_latency_frames` 在武装时把它计入离线延迟表，
    /// ⛔ 不写进模型声明（见模块文档“延迟与 PDC”）。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        OS_LATENCY
    }

    /// wow/flutter 调制是否武装：任一深度 > 0（读的是已 `sanitised` 的值）。
    ///
    /// 两深度全 0 ⇒ 调制段不存在：`process` 不碰延迟线、不引入延迟，
    /// 输出逐位等于调制段接入之前。
    #[must_use]
    pub fn modulation_active(&self) -> bool {
        self.params.wow_depth_ms > 0.0 || self.params.flutter_depth_ms > 0.0
    }

    /// 调制中心延迟（ms）：两深度之和 + 安全边距；未武装时为 0。
    ///
    /// 调制摆幅的最大值恰是两深度之和（wow 分量 `0.75·sin + 0.25·drift`
    /// 的值域是 `[−1, 1]`）⇒ 实际延迟恒落在
    /// `[MOD_MARGIN_MS, 2·(Dw + Df) + MOD_MARGIN_MS]` ms 内、永不为负。
    fn modulation_center_ms(&self) -> f32 {
        if self.modulation_active() {
            self.params.wow_depth_ms + self.params.flutter_depth_ms + MOD_MARGIN_MS
        } else {
            0.0
        }
    }

    /// 调制段引入的延迟（帧，名义值 = 中心延迟按当前采样率换算、四舍五入）。
    ///
    /// 未武装或未 `configure` 时为 0。与 [`Self::latency_samples`] 同一口径
    /// （ADR-0078）：此数由离线推导消费，⛔ 不写进模型声明（见模块文档
    /// 「延迟与 PDC」）——实际延迟在中心值 ±（两深度之和）内摆动，
    /// PDC 只能补名义值，这与一切 LFO 调制延迟的宿命相同。
    #[must_use]
    pub fn modulation_latency_samples(&self) -> usize {
        if self.sample_rate > 0.0 {
            (self.modulation_center_ms() * self.sample_rate / 1000.0).round() as usize
        } else {
            0
        }
    }

    /// 把一对已下采样的声道块送进调制延迟线（两声道同调制，见模块文档）。
    ///
    /// 逐帧先写后读：当前帧先入线、再按当帧延迟读回 ⇒ 延迟恒 ≥ 0 且
    /// 读点永远落在已写入的历史里（最小延迟 = [`MOD_MARGIN_MS`]）。
    fn apply_modulation(&mut self, left: &mut [f32], right: &mut [f32]) {
        const MASK: usize = MOD_BUFFER_LEN - 1;
        let ms_to_samples = self.sample_rate / 1000.0;
        let center = self.modulation_center_ms() * ms_to_samples;
        // 兜底钳制：中心延迟在合法采样率（≤ 768 kHz）下恒 < MOD_BUFFER_LEN − 2，
        // 此钳只对病态采样率生效，防的是环形缓冲回绕读错位，不是参数口径。
        let max_delay = (MOD_BUFFER_LEN - 2) as f32;
        let mut pos = self.delay_pos;
        let mut frame = self.frame;

        let params = &self.params;
        let seed = params.seed as u32;
        let sr_f64 = f64::from(self.sample_rate);
        let tau_f64 = core::f64::consts::TAU;
        let t0 = frame as f64 / sr_f64;

        let has_wow = params.wow_depth_ms > 0.0;
        let wow_depth = params.wow_depth_ms;
        let (mut wow_sin, mut wow_cos, wow_sin_inc, wow_cos_inc, period_frames) = if has_wow {
            let phase0 = tau_f64 * f64::from(params.wow_rate_hz) * t0
                + tau_f64 * f64::from(seed_unit(seed, 1));
            let inc = tau_f64 * f64::from(params.wow_rate_hz) / sr_f64;
            let (s0, c0) = libm::sincos(phase0);
            let (si, ci) = libm::sincos(inc);
            let pf = (self.sample_rate / params.wow_rate_hz).max(1.0);
            (s0, c0, si, ci, pf)
        } else {
            (0.0, 1.0, 0.0, 1.0, 1.0)
        };
        let mut cached_seg = u32::MAX;
        let mut seg_a = 0.0f32;
        let mut seg_b = 0.0f32;

        let has_flutter = params.flutter_depth_ms > 0.0;
        let flutter_depth = params.flutter_depth_ms;
        let (mut flut_sin, mut flut_cos, flut_sin_inc, flut_cos_inc) = if has_flutter {
            let phase0 = tau_f64 * f64::from(params.flutter_rate_hz) * t0
                + tau_f64 * f64::from(seed_unit(seed, 2));
            let inc = tau_f64 * f64::from(params.flutter_rate_hz) / sr_f64;
            let (s0, c0) = libm::sincos(phase0);
            let (si, ci) = libm::sincos(inc);
            (s0, c0, si, ci)
        } else {
            (0.0, 1.0, 0.0, 1.0)
        };

        let [line_l, line_r] = &mut self.delay_line;
        for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
            line_l[pos] = *l_slot;
            line_r[pos] = *r_slot;

            let wow = if has_wow {
                let p = frame as f32 / period_frames;
                let seg_f = p.floor();
                let seg_u = seg_f as u32;
                if seg_u != cached_seg {
                    cached_seg = seg_u;
                    seg_a = seed_signed(seed, seg_u);
                    seg_b = seed_signed(seed, seg_u.wrapping_add(1));
                }
                let frac = p - seg_f;
                let smooth = frac * frac * (3.0 - 2.0 * frac);
                let drift = seg_a + (seg_b - seg_a) * smooth;
                let w = wow_depth * (0.75 * wow_sin as f32 + 0.25 * drift);
                let ns = wow_sin * wow_cos_inc + wow_cos * wow_sin_inc;
                let nc = wow_cos * wow_cos_inc - wow_sin * wow_sin_inc;
                wow_sin = ns;
                wow_cos = nc;
                w
            } else {
                0.0
            };
            let flutter = if has_flutter {
                let fl = flutter_depth * flut_sin as f32;
                let ns = flut_sin * flut_cos_inc + flut_cos * flut_sin_inc;
                let nc = flut_cos * flut_cos_inc - flut_sin * flut_sin_inc;
                flut_sin = ns;
                flut_cos = nc;
                fl
            } else {
                0.0
            };

            let offset = (wow + flutter) * ms_to_samples;
            let delay = (center + offset).clamp(0.0, max_delay);
            let back = delay as usize;
            let frac = delay - back as f32;
            let here = (pos + MOD_BUFFER_LEN - back) & MASK;
            let older = (here + MASK) & MASK;
            let a0 = line_l[here];
            let b0 = line_l[older];
            *l_slot = a0 + (b0 - a0) * frac;
            let a1 = line_r[here];
            let b1 = line_r[older];
            *r_slot = a1 + (b1 - a1) * frac;
            pos = (pos + 1) & MASK;
            frame += 1;
        }
        self.delay_pos = pos;
        self.frame = frame;
    }

    /// 清空全部时间状态（过采样历史、滤波器状态、调制延迟线与帧计数），
    /// 不碰参数与采样率。
    ///
    /// 复位后的实例与一台刚 [`Self::configure`] 过、同参数的实例在逐帧输出上
    /// **逐位相同**（判据 `reset_reproduces_a_freshly_built_device_bit_for_bit`）。
    pub fn reset(&mut self) {
        self.oversampler_l.reset();
        self.oversampler_r.reset();
        self.lp_state = [0.0; 2];
        self.idle_silent = true;
        self.delay_line = [[0.0; MOD_BUFFER_LEN]; 2];
        self.delay_pos = 0;
        self.frame = 0;
    }

    /// 按当前参数重算湿路低通系数与旁通位（`configure` / `set_params` 共用）。
    fn refresh_filter(&mut self) {
        self.wet_bypass = self.params.hf_hz >= TAPE_HF_MAX_HZ;
        if self.sample_rate > 0.0 {
            self.lp_coeff = 1.0
                - libm::expf(-2.0 * core::f32::consts::PI * self.params.hf_hz / self.sample_rate);
        }
    }

    /// 对一个声道的上采样缓冲原地做饱和（湿路低通＋`pade_tanh`＋干湿＋补偿）。
    ///
    /// 入口守卫：非有限样本先回落成 `0.0`（再进滤波器记忆与过采样历史）。
    fn saturate_channel(&mut self, channel: usize, samples: &mut [f32]) {
        let g = 1.0 + 9.0 * self.params.drive;
        let asym = self.params.asym;
        // ⭐ **不对称的直流补偿**（见模块文档「⭐ 偶次谐波」）：曲线沿 x 轴平移后
        // `x = 0` 处不再过零 ⇒ 减掉 `pade_tanh(g·asym) / g` 这个**常量**把它拉回零。
        // ⚠ `asym == 0` ⇒ `pade_tanh(0.0)` 恰 `0.0` ⇒ 补偿项恰 `+0.0`，
        // 而 `a - 0.0` 在 binary32 下**逐位等于** `a`（含 `a == -0.0`）⇒ 逐位不变。
        let bias = pade_tanh(g * asym) / g;
        // ⭐ **工作点斜率归一化**（`#347`，见模块文档「⭐ 偶次谐波」末段）：
        // 平移把工作点从 `0`（`pade_tanh'(0) = 1`）搬到 `g·asym`，斜率随之降到
        // `pade_tanh'(g·asym)` ⇒ 小信号增益跟着掉（`drive 0.2 / asym 0.32` 实测
        // **−5.7 dB**）。这里把它除回去，`drive` / `asym` 才真的"只改谐波"，
        // `tape_trim_db` 才真的只做"作者的手动配平"。
        // 上界 `8.0`（+18 dB）：`drive → 1`、`asym → 0.5` 时 `g·asym = 5`，
        // 闭式斜率 `0.036` ⇒ 归一化会要 `27.5×`，那是"把曲线压平"而不是电平配平。
        let slope = pade_tanh_slope(g * asym).clamp(MIN_ASYMMETRY_SLOPE, 1.0);
        let normalise = 1.0 / slope;
        let trim = db_to_gain(self.params.trim_db);
        let mix = self.params.mix;
        let coeff = self.lp_coeff;
        let bypass = self.wet_bypass;
        let dry = 1.0 - mix;
        if bypass {
            for slot in samples.iter_mut() {
                let x = finite_or_zero(*slot);
                let y_sat = (pade_tanh(g * (x + asym)) / g - bias) * normalise;
                *slot = (dry * x + mix * y_sat) * trim;
            }
        } else {
            let mut state = self.lp_state[channel];
            for slot in samples.iter_mut() {
                let x = finite_or_zero(*slot);
                let next = state + (x - state) * coeff;
                state = if next.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    next
                };
                let y_sat = (pade_tanh(g * (state + asym)) / g - bias) * normalise;
                *slot = (dry * x + mix * y_sat) * trim;
            }
            self.lp_state[channel] = state;
        }
    }

    /// 原地处理一个立体声块（`left.len() == right.len()`，取两者较短者）。
    ///
    /// 暂存由调用方提供（[`Oversampler2x`] 的口径）：`upsampled` 至少 `2 * n` 长，
    /// `scratch` 至少 `OS_TAPS − 1 + 2 * n` 长（`n` = 块帧数）；长度不足时**什么都不做**
    /// （实时路径上宁可静默跳过也不可能展开栈，与 `Oversampler2x` 同一条纪律）。
    /// 未 [`Self::configure`] 时是直通（不改变缓冲）。
    ///
    /// 入口归零：先把 `left[..n]` / `right[..n]` 里的非有限样本就地置 0，**再**进
    /// 过采样——滤波器历史（`up_tail` / `down_tail`）永远见不到 NaN/Inf，否则脏块
    /// 之后的首个干净块前约 `OS_LATENCY` 帧会被错误地压成 0（上采样先于饱和，
    /// 饱和处的守卫拦不住已经进历史的 NaN）。饱和处的 `finite_or_zero` 仍保留，
    /// 作第二层（防上采样溢出产生的非有限值）。
    ///
    /// 调用方缓冲区即工作缓冲，归零后不再恢复——离线链与实时池传进来的都是
    /// 自有缓冲，不是工程持久数据。
    pub fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        upsampled: &mut [f32],
        scratch: &mut [f32],
    ) {
        if !self.ready {
            return;
        }
        let n = left.len().min(right.len());
        if n == 0 || upsampled.len() < n * 2 || scratch.len() < OS_TAPS - 1 + n * 2 {
            return;
        }
        for sample in &mut left[..n] {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        for sample in &mut right[..n] {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        if self.idle_silent
            || (self.lp_state[0] == 0.0
                && self.lp_state[1] == 0.0
                && self.oversampler_l.is_silent()
                && self.oversampler_r.is_silent())
        {
            let all_zero =
                left[..n].iter().all(|&s| s == 0.0) && right[..n].iter().all(|&s| s == 0.0);
            if all_zero {
                self.idle_silent = true;
                if !self.modulation_active() {
                    return;
                }
                self.apply_modulation(&mut left[..n], &mut right[..n]);
                return;
            }
            self.idle_silent = false;
        }
        self.oversampler_l
            .upsample(&left[..n], &mut upsampled[..n * 2], scratch);
        self.saturate_channel(0, &mut upsampled[..n * 2]);
        self.oversampler_l
            .downsample(&upsampled[..n * 2], &mut left[..n], scratch);
        self.oversampler_r
            .upsample(&right[..n], &mut upsampled[..n * 2], scratch);
        self.saturate_channel(1, &mut upsampled[..n * 2]);
        self.oversampler_r
            .downsample(&upsampled[..n * 2], &mut right[..n], scratch);
        // ⭐ wow/flutter 调制段（饱和之后，整台"磁带机"一起晃）：
        // 深度全 0 时不进入 ⇒ 延迟线不被触碰、输出逐位等于接入之前。
        if self.modulation_active() {
            self.apply_modulation(&mut left[..n], &mut right[..n]);
        }
    }
}

impl Default for TapeSaturation {
    fn default() -> Self {
        Self::new()
    }
}
