//! 电平计量原语：峰值/真峰值保持、RMS 一阶平滑、dBFS 换算、输入钳位与"取最新"判据。
//! [ARCH-UI-002, ROAD-M2-008]
//!
//! ## 为什么电平口径属于 `yeban-dsp`
//!
//! [ARCH-UI-002] 要求实时线程压入的是**真峰值与 RMS 电平**。真值 = 一套可复算的
//! DSP 口径，而不是"把样本绝对值取个 max"。它是**纯数学**：没有队列、没有线程、
//! 没有设备、没有模型类型。因此它的归属是 `yeban-dsp`（本 crate），
//! 由引擎（`yeban-engine`）以 re-export 消费 —— 混音台、母带、导出都能直接复用
//! 同一份口径，而不是各自再写一遍。
//!
//! **迁移留痕（main `b014e8f` → 本线）**：本模块的整体原样来自
//! `crates/yeban-engine/src/level.rs`（同一仓库、同一作者、同一 GPL-3.0-only 许可，
//! 不是第三方代码）。搬迁纪律是**只搬家、不改行为**：数值语义逐位不变，
//! 证据是 [`tests::frozen_pre_hoist_table`] 里冻结的 285 个 `f32` 位模式
//! （搬迁前实测，搬迁后必须仍然通过）。engine 侧只剩 `pub use`，没有第二份实现。
//!
//! ## 口径（这就是判据要钉住的东西）
//!
//! | 量 | 定义 | 单位 |
//! | :--- | :--- | :--- |
//! | 峰值 `peak` | 本量子内 `max abs(x)`，样本先经 [`sanitize_sample`] | 线性幅度（1.0 = 0 dBFS） |
//! | 峰值保持 `peak_hold` | `max(peak, peak_hold × release)`，`release` = 每量子乘子 | 线性幅度 |
//! | RMS `rms` | `sqrt(mean(x²))`，本量子独立计算（不跨量子） | 线性幅度 |
//! | 平滑 RMS `rms_smoothed` | 对**均方**做一阶低通后开方：`ms ← c·ms + (1-c)·mean(x²)` | 线性幅度 |
//! | dBFS | `20·log10(幅度)`；`幅度 ≤ 0` ⇒ 负无穷 | dBFS |
//! | 真峰值 `true_peak` | **8×** 多相过采样后的 `max abs`（可选 16×，见 [`TruePeakDetector`]） | 线性幅度 |
//!
//! **时间常数（默认值，见常量）**：峰值释放 **20 dB/s**（每秒恰好降 20 dB）；
//! 平滑 RMS 一阶低通时间常数 **τ = 300 ms**。两者都按**每量子**折算，
//! 折算基准为 `quanta_per_second = sample_rate / block_frames`
//! （规范默认 48 000 / 128 = 375 Hz）。快照切换时重算一次，见 `yeban-engine` 的 `rt`。
//!
//! **为什么是 20 dB/s / 300 ms**：20 dB/s 是业界峰值表的常见回落速率
//! （1 秒回落一个数量级，既不会"钉死"也不会闪得看不清）；300 ms 接近 VU 的
//! 积分观感，用于 RMS 平滑。它们是**选择**而不是规范硬性数字，因此以常量 +
//! 文档的形式公开，允许后续线按 UI 观感调整（调整必须同步改本表的判据）。
//!
//! ## 输入钳位（数值卫生，不是去爆音）
//!
//! 实时路径可能拿到 `NaN` / `±∞`（数值爆炸、未初始化内存读入、上游 bug）。
//! 若原样进入电平，UI 曲线会被 `NaN` 永久污染（`NaN` 参与比较恒为假，
//! 峰值保持会卡死在 `NaN`）。因此：
//!
//! - `NaN` → `0.0`（当作静音）；
//! - `±∞` 与超过 [`MAX_LINEAR_MAGNITUDE`] 的有限值 → 钳到 `±MAX_LINEAR_MAGNITUDE`
//!   （4× 满量程 = +24.08 dBFS）；
//! - 结果保证是**有限**数，[`LevelReading::is_sane`] 可判。
//!
//! 这是**输入侧的数值卫生**，不是 [ARCH-DSP-001] 的语音偷取淡出/参数平滑
//! ——后者属于声部合成切片（见本 crate 的 [`crate::smoothing`] / [`crate::loop_window`]）。
//!
//! ## 与 [`crate::math`] 的 dB 换算的关系
//!
//! [`dbfs`] 是"幅度 → dBFS"的**计量**方向（`≤ 0` ⇒ 负无穷，便于 UI 画柱）；
//! [`crate::math::gain_to_db`] / [`crate::math::db_to_gain`] 是**增益**方向的互转
//! （−120 dB 以下 ⇒ 0，避免次正规数）。两者边界语义不同，因此并存而不是互相包装。

/// 静音下限（dBFS）。UI 需要有限值做柱高映射时用它替代负无穷。
pub const SILENCE_FLOOR_DBFS: f32 = -120.0;

/// 线性幅度上限（4× 满量程 = +24.08 dBFS）。`NaN`/`±∞` 与越界有限值都被钳到这里。
pub const MAX_LINEAR_MAGNITUDE: f32 = 16.0;

/// 默认峰值释放速率（dB/s）：每秒回落 20 dB。
pub const DEFAULT_PEAK_DECAY_DB_PER_SEC: f32 = 20.0;

/// 默认平滑 RMS 一阶低通时间常数（秒）。
pub const DEFAULT_RMS_TIME_CONSTANT_SEC: f32 = 0.3;

/// 默认折算基准（量子/秒）：48 000 Hz ÷ 128 帧 = 375 Hz [ARCH-DET-001]。
pub const DEFAULT_QUANTA_PER_SECOND: f32 = 375.0;

/// 把单个样本钳到有限、有界的线性幅度（**不做任何分配**）。
///
/// `NaN` ⇒ `0.0`；`±∞` 与越界值 ⇒ `±` [`MAX_LINEAR_MAGNITUDE`]。
#[must_use]
pub fn sanitize_sample(sample: f32) -> f32 {
    if sample.is_nan() {
        0.0
    } else if sample.is_infinite() {
        if sample > 0.0 {
            MAX_LINEAR_MAGNITUDE
        } else {
            -MAX_LINEAR_MAGNITUDE
        }
    } else {
        sample.clamp(-MAX_LINEAR_MAGNITUDE, MAX_LINEAR_MAGNITUDE)
    }
}

/// 线性幅度 → dBFS。`幅度 ≤ 0`（含 `NaN`）返回负无穷（**不是** `NaN`）。
#[must_use]
pub fn dbfs(amplitude: f32) -> f32 {
    if amplitude > 0.0 {
        20.0 * libm::log10f(amplitude)
    } else {
        f32::NEG_INFINITY
    }
}

/// 线性幅度 → dBFS，并按下限钳位（UI 柱高用）。
#[must_use]
pub fn dbfs_clamped(amplitude: f32, floor_dbfs: f32) -> f32 {
    let value = dbfs(amplitude);
    if value < floor_dbfs {
        floor_dbfs
    } else {
        value
    }
}

/// "取最新"判据：候选帧的量子序号是否**不早于**已持有的值。
///
/// `>=` 而不是 `>`：同一量子的重复投递是幂等的，直接覆盖不会引入回退，
/// 而 `>` 会让"同一量子内先到的帧"永远无法被修正。
#[must_use]
pub const fn supersedes(candidate_quantum: u64, held_quantum: u64) -> bool {
    candidate_quantum >= held_quantum
}

/// 一个量子内的电平原语读数（线性幅度，全部有限）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LevelReading {
    /// 本量子瞬时峰值（立体声时是两声道最大绝对值，即"联动"读数）。
    pub peak: f32,
    /// 左声道瞬时峰值（**真实分声道**；单声道输入时与 `peak` 相同，
    /// 因为那一路信号本来就同时喂给两个声道——不是复制冒充）。
    pub peak_l: f32,
    /// 右声道瞬时峰值（同上）。
    pub peak_r: f32,
    /// 峰值保持（带指数释放）。
    pub peak_hold: f32,
    /// 本量子 RMS。
    pub rms: f32,
    /// 平滑 RMS（均方做一阶低通后开方）。
    pub rms_smoothed: f32,
}

impl LevelReading {
    /// 全静音读数（四项都是 `0.0`，**不是** `NaN`）。
    #[must_use]
    pub const fn silence() -> Self {
        Self {
            peak: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            peak_hold: 0.0,
            rms: 0.0,
            rms_smoothed: 0.0,
        }
    }

    /// 四项是否都是有限数（`NaN`/`±∞` 一律为假）。
    #[must_use]
    pub fn is_sane(&self) -> bool {
        self.peak.is_finite()
            && self.peak_l.is_finite()
            && self.peak_r.is_finite()
            && self.peak_hold.is_finite()
            && self.rms.is_finite()
            && self.rms_smoothed.is_finite()
    }

    /// 峰值 dBFS（`peak ≤ 0` ⇒ 负无穷）。
    #[must_use]
    pub fn peak_dbfs(&self) -> f32 {
        dbfs(self.peak)
    }

    /// 峰值保持 dBFS。
    #[must_use]
    pub fn peak_hold_dbfs(&self) -> f32 {
        dbfs(self.peak_hold)
    }

    /// 平滑 RMS 的 dBFS。
    #[must_use]
    pub fn rms_dbfs(&self) -> f32 {
        dbfs(self.rms_smoothed)
    }
}

/// 单节点电平检测器：**有状态**的峰值保持 + 平滑 RMS（零分配、零锁、零 I/O）。
///
/// 状态只有一个量子深度的推进：每个量子调一次
/// [`analyze`](Self::analyze) / [`analyze_stereo`](Self::analyze_stereo)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelDetector {
    /// 每量子峰值释放乘子（0..=1）。
    peak_release: f32,
    /// 每量子均方一阶低通系数（0..=1）。
    rms_coeff: f32,
    /// 峰值保持状态（线性）。
    peak_hold: f32,
    /// 平滑均方状态（线性平方域）。
    mean_square: f32,
}

impl Default for LevelDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl LevelDetector {
    /// **无弹道**检测器：峰值保持只升不降，平滑 RMS 等于本量子块 RMS。
    ///
    /// 用途：离线分析/测试里想要"本块读数"而不想要历史；以及定长数组的 `const` 初值
    /// （未激活槽）。它是**合法**配置，不是占位魔法：`peak_release = 1`（不释放）、
    /// `rms_coeff = 0`（不平滑）。
    #[must_use]
    pub const fn silent() -> Self {
        Self {
            peak_release: 1.0,
            rms_coeff: 0.0,
            peak_hold: 0.0,
            mean_square: 0.0,
        }
    }

    /// 按默认口径（375 量子/s、20 dB/s、τ=300 ms）新建。
    #[must_use]
    pub fn new() -> Self {
        Self::with_ballistics(
            DEFAULT_QUANTA_PER_SECOND,
            DEFAULT_PEAK_DECAY_DB_PER_SEC,
            DEFAULT_RMS_TIME_CONSTANT_SEC,
        )
    }

    /// 按显式弹道参数新建。
    ///
    /// - `quanta_per_second` 非法（非有限或 ≤ 0）⇒ 退回 [`DEFAULT_QUANTA_PER_SECOND`]；
    /// - `peak_decay_db_per_second < 0` ⇒ 当作 0（不释放）；
    /// - `rms_time_constant_seconds ≤ 0` ⇒ 当作一量子（系数 0，即不平滑）。
    #[must_use]
    pub fn with_ballistics(
        quanta_per_second: f32,
        peak_decay_db_per_second: f32,
        rms_time_constant_seconds: f32,
    ) -> Self {
        let mut detector = Self {
            peak_release: 1.0,
            rms_coeff: 0.0,
            peak_hold: 0.0,
            mean_square: 0.0,
        };
        detector.set_ballistics(
            quanta_per_second,
            peak_decay_db_per_second,
            rms_time_constant_seconds,
        );
        detector
    }

    /// 重设弹道系数（**保留**当前电平状态）。快照切换时调用一次。
    ///
    /// 内部只做 `powf`/`exp`，不分配、不加锁、不阻塞 —— 可在实时路径调用。
    pub fn set_ballistics(
        &mut self,
        quanta_per_second: f32,
        peak_decay_db_per_second: f32,
        rms_time_constant_seconds: f32,
    ) {
        let qps = if quanta_per_second.is_finite() && quanta_per_second > 0.0 {
            quanta_per_second
        } else {
            DEFAULT_QUANTA_PER_SECOND
        };
        let decay = if peak_decay_db_per_second.is_finite() {
            peak_decay_db_per_second.max(0.0)
        } else {
            DEFAULT_PEAK_DECAY_DB_PER_SEC
        };
        let tau = if rms_time_constant_seconds.is_finite() && rms_time_constant_seconds > 0.0 {
            rms_time_constant_seconds
        } else {
            1.0 / qps
        };
        // 1 秒后的幅度乘子 = 10^(-decay/20) ⇒ 每量子乘子取 qps 次根。
        self.peak_release = libm::powf(10.0, -decay / 20.0 / qps).clamp(0.0, 1.0);
        // 一阶低通：y ← c·y + (1-c)·x，c = exp(-1/(τ·qps))。
        self.rms_coeff = libm::expf(-1.0 / (tau * qps)).clamp(0.0, 1.0);
    }

    /// 按 `sample_rate / block_frames` 重设弹道（沿用默认 dB/s 与 τ）。
    pub fn set_quanta_per_second(&mut self, quanta_per_second: f32) {
        self.set_ballistics(
            quanta_per_second,
            DEFAULT_PEAK_DECAY_DB_PER_SEC,
            DEFAULT_RMS_TIME_CONSTANT_SEC,
        );
    }

    /// 清空电平状态（系数保留）。
    pub fn reset(&mut self) {
        self.peak_hold = 0.0;
        self.mean_square = 0.0;
    }

    /// 当前峰值保持（线性）。
    #[must_use]
    pub const fn peak_hold(&self) -> f32 {
        self.peak_hold
    }

    /// 当前平滑均方（线性平方域）。
    #[must_use]
    pub const fn mean_square(&self) -> f32 {
        self.mean_square
    }

    /// 分析一个**单声道**量子。
    ///
    /// 空切片等价于静音块：峰值 0、RMS 0，但峰值保持与平滑 RMS 仍在衰减
    /// （这正是"没有信号时表针要落下来"的语义）。
    pub fn analyze(&mut self, samples: &[f32]) -> LevelReading {
        if samples.iter().all(|&s| s == 0.0) {
            return self.commit(0.0, 0.0, 0.0, 0.0);
        }
        let mut peak = 0.0f32;
        let mut sum_squares = 0.0f64;
        for &raw in samples {
            let sample = sanitize_sample(raw);
            let magnitude = sample.abs();
            if magnitude > peak {
                peak = magnitude;
            }
            sum_squares += f64::from(sample) * f64::from(sample);
        }
        let mean_square = mean_of_squares(sum_squares, samples.len());
        // 单声道：那一路信号同时进左右两个声道 ⇒ 两侧峰值如实等于同一个读数。
        self.commit(peak, peak, peak, mean_square)
    }

    /// 分析一个**立体声联动**量子：峰值取两声道最大绝对值，
    /// 均方按两声道平均（每声道各计一次分母）。
    ///
    /// 长度不等时按较短者工作（实时尾块可能出现），**不 panic**。
    pub fn analyze_stereo(&mut self, left: &[f32], right: &[f32]) -> LevelReading {
        let frames = left.len().min(right.len());
        if left[..frames].iter().all(|&s| s == 0.0) && right[..frames].iter().all(|&s| s == 0.0) {
            return self.commit(0.0, 0.0, 0.0, 0.0);
        }
        let mut peak = 0.0f32;
        let mut peak_l = 0.0f32;
        let mut peak_r = 0.0f32;
        let mut sum_squares = 0.0f64;
        for index in 0..frames {
            let l = sanitize_sample(left[index]);
            let r = sanitize_sample(right[index]);
            let mag_l = l.abs();
            let mag_r = r.abs();
            if mag_l > peak_l {
                peak_l = mag_l;
            }
            if mag_r > peak_r {
                peak_r = mag_r;
            }
            let magnitude = mag_l.max(mag_r);
            if magnitude > peak {
                peak = magnitude;
            }
            sum_squares += f64::from(l) * f64::from(l) + f64::from(r) * f64::from(r);
        }
        let mean_square = mean_of_squares(sum_squares, frames.saturating_mul(2));
        // `peak` 仍是两声道最大（联动口径，RMS 与弹道不变）；
        // `peak_l`/`peak_r` 是**各自声道**的真实峰值——左强右弱时两者必然不同。
        self.commit(peak, peak_l, peak_r, mean_square)
    }

    /// 把本量子的 `peak` 与 `mean_square` 推进状态机并产出读数。
    fn commit(&mut self, peak: f32, peak_l: f32, peak_r: f32, mean_square: f32) -> LevelReading {
        self.peak_hold = (self.peak_hold * self.peak_release).max(peak);
        self.mean_square = self.rms_coeff * self.mean_square + (1.0 - self.rms_coeff) * mean_square;
        if !self.peak_hold.is_finite() {
            self.peak_hold = 0.0;
        }
        if !self.mean_square.is_finite() {
            self.mean_square = 0.0;
        }
        LevelReading {
            peak,
            peak_l,
            peak_r,
            peak_hold: self.peak_hold,
            rms: mean_square.max(0.0).sqrt(),
            rms_smoothed: self.mean_square.max(0.0).sqrt(),
        }
    }
}

/// 均方：`sum_squares / count`；`count == 0` 时返回 `0.0`（**不是** `0/0 = NaN`）。
fn mean_of_squares(sum_squares: f64, count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        (sum_squares / count as f64) as f32
    }
}

// ---------------------------------------------------------------------------
// 真峰值（true peak）：8× 多相过采样（按需 16×）
// ---------------------------------------------------------------------------
//
// HD-26：4× 在 `f = 0.4·fs` 处**固有**欠读 0.436 dB（连续峰值落在
// `t = 5/8` 样本上，而 4× 的网格步长是 1/4），母带/导出场景不可接受。
// 依 D43（1.0.0 之前直接推翻，不留兼容层）本线把核换成默认 **8×**，并另留 16×。
//
// 判据 [`tests::eight_times_oversampling_fixes_the_four_tenths_nyquist_underread`]
// 在**同一夹具、同一段测量代码**上同时给出改建前（冻结的 4× 核表）与改建后的读数。

/// 默认过采样倍数（= 多相核的相位数）：**8×**。
pub const TRUE_PEAK_PHASES: usize = 8;

/// 按需的高倍数：**16×**（用 [`TruePeakDetector::with_oversampling`] 选择）。
pub const TRUE_PEAK_PHASES_HIGH: usize = 16;

/// 每个相位的抽头数（原型总系数 = 相位数 × 本值）。
///
/// **必须是 2 的幂**：[`TruePeakDetector::process`] 用 `& (TRUE_PEAK_TAPS - 1)`
/// 代替 `% TRUE_PEAK_TAPS`（编译期断言见下）。
pub const TRUE_PEAK_TAPS: usize = 32;

const _: () = assert!(TRUE_PEAK_TAPS.is_power_of_two());

/// 多相核的 Kaiser 窗形状参数 β。
pub const TRUE_PEAK_KAISER_BETA: f64 = 8.0;

/// 真峰值检测器引入的延迟（**基础采样率**样本）= `TRUE_PEAK_TAPS / 2`。
///
/// 因果 FIR 不可能零延迟；真峰值是**幅度**量，因此这个延迟不影响读数，
/// 只影响"读到的是哪一段时间"（供需要对齐的调用方参考）。
pub const TRUE_PEAK_LATENCY_SAMPLES: usize = TRUE_PEAK_TAPS / 2;

/// 8× 多相插值核：`TRUE_PEAK_KERNEL_8X[phase][m]` 乘 `x[i − m]`。
///
/// **生成口径**（16× 表用同一条公式，只把相位数换成 16）：
///
/// ```text
/// C = T/2 = 16                      // sinc 中心 = 延迟（基础采样率样本）
/// h_p[m] = sinc(m − C + p/L) · Kaiser(m; β = 8, 中心 (T−1)/2, 支撑 [0, T−1])
/// L = 8（相位数）, T = 32（每相抽头数）, β = 8
/// 逐相位归一化: h_p[m] ← h_p[m] / Σ_k h_p[k]     // 每相直流增益 = 1
/// 相位 0 强制为 δ(m − C)                         // 过采样输出含原始样本
/// ```
///
/// **这不是另起一套口径**：同一条公式（β = 8、窗中心 (T−1)/2、逐相位归一化）
/// 能复现本仓库**旧的 4× 核表**到 1.3e-8 以内（残余是 f32 最短往返表示的舍入），
/// 本线只是把 L 从 4 提到 8。复现脚本与逐项对照见
/// `docs/ledger/dsp-loudness-notes.md` §2。
///
/// 系数按**最短往返表示**写成 `f32` 字面量（与 `crate::oversample` 同一纪律：
/// 数值不变，只是不再触发 `clippy::excessive_precision`）。
///
/// 判据 [`tests::true_peak_kernel_is_coherent`] 钉住：每相直流增益为 1、相位 0 是 δ、
/// **每个相位**的频响幅度在 `f ≤ 0.42·fs` 处都落在 `1 ± 2e-3`（实测最坏 −7.6e-4），
/// 以及带边（`f = 0.49·fs`）**如实**下垂（实测最小相位幅度 0.2655）——
/// 后一条是"T = 32 的带边极限"这个事实的机械记录，不是要修的 bug。
///
/// 16× 表的偶数相位与 8× 表逐位相同（16× 的相位 2k 就是 8× 的相位 k）——
/// 判据 [`tests::sixteen_times_contains_eight_times_phases_bit_for_bit`] 钉住这一点。
#[rustfmt::skip]
const TRUE_PEAK_KERNEL_8X: [[f32; TRUE_PEAK_TAPS]; 8] = [
    // phase 0
        [
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ],
    // phase 1
        [
        0.0, 8.152421e-05, -0.0002190799, 0.0004751827, -0.00090775196, 0.0015891907, -0.0026080068, 0.0040724045,
        -0.0061187544, 0.008931006, -0.012784809, 0.018151874, -0.025972238, 0.03850026, -0.06286008, 0.13897151,
        0.9728006, -0.1047668, 0.05208859, -0.032205574, 0.021452215, -0.014655756, 0.010024599, -0.006762834,
        0.0044483184, -0.0028223635, 0.0017069085, -0.0009689487, 0.00050457544, -0.00023159875, 8.585293e-05, 0.0,
        ],
    // phase 2
        [
        0.0, 0.00015172423, -0.0004079775, 0.0008855254, -0.0016930365, 0.0029668813, -0.004874663, 0.007622801,
        -0.0114740115, 0.016786985, -0.024106693, 0.034379996, -0.04952827, 0.07428005, -0.12429153, 0.2992099,
        0.8976297, -0.17400815, 0.09078673, -0.057148006, 0.038424704, -0.026402568, 0.018129943, -0.012265322,
        0.008084789, -0.005138158, 0.0031116072, -0.0017682825, 0.00092166936, -0.00042337287, 0.00015704789, 0.0,
        ],
    // phase 3
        [
        0.0, 0.00019978156, -0.00053753494, 0.0011675733, -0.0022341665, 0.003919079, -0.006446927, 0.01009643,
        -0.015225845, 0.022330316, -0.03217268, 0.046099056, -0.06689301, 0.101596765, -0.17475536, 0.46877182,
        0.78128636, -0.20652907, 0.112291165, -0.07184805, 0.048733287, -0.033669084, 0.023206016, -0.015741976,
        0.010397815, -0.006618845, 0.0040135146, -0.002283269, 0.0011911606, -0.0005475823, 0.00020325602, 0.0,
        ],
    // phase 4
        [
        0.0, 0.0002180515, -0.0005870637, 0.00127609, -0.002443917, 0.0042914045, -0.0070681493, 0.011086228,
        -0.01675081, 0.0246288, -0.03560598, 0.051270444, -0.07497156, 0.11543699, -0.20486532, 0.6340848,
        0.6340848, -0.20486532, 0.11543699, -0.07497156, 0.051270444, -0.03560598, 0.0246288, -0.01675081,
        0.011086228, -0.0070681493, 0.0042914045, -0.002443917, 0.00127609, -0.0005870637, 0.0002180515, 0.0,
        ],
    // phase 5
        [
        0.0, 0.00020325602, -0.0005475823, 0.0011911606, -0.002283269, 0.0040135146, -0.006618845, 0.010397815,
        -0.015741976, 0.023206016, -0.033669084, 0.048733287, -0.07184805, 0.112291165, -0.20652907, 0.78128636,
        0.46877182, -0.17475536, 0.101596765, -0.06689301, 0.046099056, -0.03217268, 0.022330316, -0.015225845,
        0.01009643, -0.006446927, 0.003919079, -0.0022341665, 0.0011675733, -0.00053753494, 0.00019978156, 0.0,
        ],
    // phase 6
        [
        0.0, 0.00015704789, -0.00042337287, 0.00092166936, -0.0017682825, 0.0031116072, -0.005138158, 0.008084789,
        -0.012265322, 0.018129943, -0.026402568, 0.038424704, -0.057148006, 0.09078673, -0.17400815, 0.8976297,
        0.2992099, -0.12429153, 0.07428005, -0.04952827, 0.034379996, -0.024106693, 0.016786985, -0.0114740115,
        0.007622801, -0.004874663, 0.0029668813, -0.0016930365, 0.0008855254, -0.0004079775, 0.00015172423, 0.0,
        ],
    // phase 7
        [
        0.0, 8.585293e-05, -0.00023159875, 0.00050457544, -0.0009689487, 0.0017069085, -0.0028223635, 0.0044483184,
        -0.006762834, 0.010024599, -0.014655756, 0.021452215, -0.032205574, 0.05208859, -0.1047668, 0.9728006,
        0.13897151, -0.06286008, 0.03850026, -0.025972238, 0.018151874, -0.012784809, 0.008931006, -0.0061187544,
        0.0040724045, -0.0026080068, 0.0015891907, -0.00090775196, 0.0004751827, -0.0002190799, 8.152421e-05, 0.0,
        ],
];

/// 16× 多相插值核（同一条公式，`L = 16`；偶数相位与 8× 表逐位相同）。
#[rustfmt::skip]
const TRUE_PEAK_KERNEL_16X: [[f32; TRUE_PEAK_TAPS]; 16] = [
    // phase 0
        [
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ],
    // phase 1
        [
        0.0, 4.1420284e-05, -0.00011127512, 0.00024127089, -0.00046071765, 0.00080618483, -0.0013222577, 0.002063244,
        -0.0030972573, 0.0045156213, -0.0064542517, 0.0091440035, -0.013040911, 0.019225208, -0.031037157, 0.06617744,
        0.99266165, -0.05659717, 0.027381359, -0.016766885, 0.011113482, -0.0075698015, 0.0051673604, -0.0034809883,
        0.002287162, -0.001449924, 0.0008762879, -0.0004971586, 0.0002587724, -0.00011872895, 4.399755e-05, 0.0,
        ],
    // phase 2
        [
        0.0, 8.152421e-05, -0.0002190799, 0.0004751827, -0.00090775196, 0.0015891907, -0.0026080068, 0.0040724045,
        -0.0061187544, 0.008931006, -0.012784809, 0.018151874, -0.025972238, 0.03850026, -0.06286008, 0.13897151,
        0.9728006, -0.1047668, 0.05208859, -0.032205574, 0.021452215, -0.014655756, 0.010024599, -0.006762834,
        0.0044483184, -0.0028223635, 0.0017069085, -0.0009689487, 0.00050457544, -0.00023159875, 8.585293e-05, 0.0,
        ],
    // phase 3
        [
        0.0, 0.00011877271, -0.0003192748, 0.00069274823, -0.001323916, 0.0023188924, -0.0038077426, 0.005950063,
        -0.00894798, 0.013075792, -0.01874738, 0.026676374, -0.038297698, 0.057096623, -0.094340816, 0.21712604,
        0.9408795, -0.14399388, 0.073409945, -0.04580705, 0.030657921, -0.0210061, 0.014396579, -0.009726065,
        0.006404266, -0.0040667728, 0.0024611556, -0.0013978778, 0.00072827376, -0.00033440633, 0.00012400499, 0.0,
        ],
    // phase 4
        [
        0.0, 0.00015172423, -0.0004079775, 0.0008855254, -0.0016930365, 0.0029668813, -0.004874663, 0.007622801,
        -0.0114740115, 0.016786985, -0.024106693, 0.034379996, -0.04952827, 0.07428005, -0.12429153, 0.2992099,
        0.8976297, -0.17400815, 0.09078673, -0.057148006, 0.038424704, -0.026402568, 0.018129943, -0.012265322,
        0.008084789, -0.005138158, 0.0031116072, -0.0017682825, 0.00092166936, -0.00042337287, 0.00015704789, 0.0,
        ],
    // phase 5
        [
        0.0, 0.00017908959, -0.00048171042, 0.0010459392, -0.0020005703, 0.0035075492, -0.0057664528, 0.009024,
        -0.013595748, 0.019915165, -0.02864543, 0.040947694, -0.059200272, 0.089336246, -0.15149806, 0.3836505,
        0.84403116, -0.19478323, 0.1038232, -0.06590219, 0.044508364, -0.03066746, 0.021098245, -0.014292966,
        0.009431098, -0.005998659, 0.0036350966, -0.0020668877, 0.0010777952, -0.00049527973, 0.0001837819, 0.0,
        ],
    // phase 6
        [
        0.0, 0.00019978156, -0.00053753494, 0.0011675733, -0.0022341665, 0.003919079, -0.006446927, 0.01009643,
        -0.015225845, 0.022330316, -0.03217268, 0.046099056, -0.06689301, 0.101596765, -0.17475536, 0.46877182,
        0.78128636, -0.20652907, 0.112291165, -0.07184805, 0.048733287, -0.033669084, 0.023206016, -0.015741976,
        0.010397815, -0.006618845, 0.0040135146, -0.002283269, 0.0011911606, -0.0005475823, 0.00020325602, 0.0,
        ],
    // phase 7
        [
        0.0, 0.00021295718, -0.000573166, 0.0012454217, -0.0023841509, 0.004184304, -0.0068874587, 0.010794519,
        -0.016294193, 0.023927009, -0.034531604, 0.04959956, -0.07224551, 0.11046439, -0.19290383, 0.5528356,
        0.71078855, -0.20967807, 0.11612923, -0.07487262, 0.050996736, -0.035325434, 0.024391612, -0.016568046,
        0.010954439, -0.0069786836, 0.004234415, -0.0024102072, 0.0012579384, -0.00057849777, 0.00021480097, 0.0,
        ],
    // phase 8
        [
        0.0, 0.0002180515, -0.0005870637, 0.00127609, -0.002443917, 0.0042914045, -0.0070681493, 0.011086228,
        -0.01675081, 0.0246288, -0.03560598, 0.051270444, -0.07497156, 0.11543699, -0.20486532, 0.6340848,
        0.6340848, -0.20486532, 0.11543699, -0.07497156, 0.051270444, -0.03560598, 0.0246288, -0.01675081,
        0.011086228, -0.0070681493, 0.0042914045, -0.002443917, 0.00127609, -0.0005870637, 0.0002180515, 0.0,
        ],
    // phase 9
        [
        0.0, 0.00021480097, -0.00057849777, 0.0012579384, -0.0024102072, 0.004234415, -0.0069786836, 0.010954439,
        -0.016568046, 0.024391612, -0.035325434, 0.050996736, -0.07487262, 0.11612923, -0.20967807, 0.71078855,
        0.5528356, -0.19290383, 0.11046439, -0.07224551, 0.04959956, -0.034531604, 0.023927009, -0.016294193,
        0.010794519, -0.0068874587, 0.004184304, -0.0023841509, 0.0012454217, -0.000573166, 0.00021295718, 0.0,
        ],
    // phase 10
        [
        0.0, 0.00020325602, -0.0005475823, 0.0011911606, -0.002283269, 0.0040135146, -0.006618845, 0.010397815,
        -0.015741976, 0.023206016, -0.033669084, 0.048733287, -0.07184805, 0.112291165, -0.20652907, 0.78128636,
        0.46877182, -0.17475536, 0.101596765, -0.06689301, 0.046099056, -0.03217268, 0.022330316, -0.015225845,
        0.01009643, -0.006446927, 0.003919079, -0.0022341665, 0.0011675733, -0.00053753494, 0.00019978156, 0.0,
        ],
    // phase 11
        [
        0.0, 0.0001837819, -0.00049527973, 0.0010777952, -0.0020668877, 0.0036350966, -0.005998659, 0.009431098,
        -0.014292966, 0.021098245, -0.03066746, 0.044508364, -0.06590219, 0.1038232, -0.19478323, 0.84403116,
        0.3836505, -0.15149806, 0.089336246, -0.059200272, 0.040947694, -0.02864543, 0.019915165, -0.013595748,
        0.009024, -0.0057664528, 0.0035075492, -0.0020005703, 0.0010459392, -0.00048171042, 0.00017908959, 0.0,
        ],
    // phase 12
        [
        0.0, 0.00015704789, -0.00042337287, 0.00092166936, -0.0017682825, 0.0031116072, -0.005138158, 0.008084789,
        -0.012265322, 0.018129943, -0.026402568, 0.038424704, -0.057148006, 0.09078673, -0.17400815, 0.8976297,
        0.2992099, -0.12429153, 0.07428005, -0.04952827, 0.034379996, -0.024106693, 0.016786985, -0.0114740115,
        0.007622801, -0.004874663, 0.0029668813, -0.0016930365, 0.0008855254, -0.0004079775, 0.00015172423, 0.0,
        ],
    // phase 13
        [
        0.0, 0.00012400499, -0.00033440633, 0.00072827376, -0.0013978778, 0.0024611556, -0.0040667728, 0.006404266,
        -0.009726065, 0.014396579, -0.0210061, 0.030657921, -0.04580705, 0.073409945, -0.14399388, 0.9408795,
        0.21712604, -0.094340816, 0.057096623, -0.038297698, 0.026676374, -0.01874738, 0.013075792, -0.00894798,
        0.005950063, -0.0038077426, 0.0023188924, -0.001323916, 0.00069274823, -0.0003192748, 0.00011877271, 0.0,
        ],
    // phase 14
        [
        0.0, 8.585293e-05, -0.00023159875, 0.00050457544, -0.0009689487, 0.0017069085, -0.0028223635, 0.0044483184,
        -0.006762834, 0.010024599, -0.014655756, 0.021452215, -0.032205574, 0.05208859, -0.1047668, 0.9728006,
        0.13897151, -0.06286008, 0.03850026, -0.025972238, 0.018151874, -0.012784809, 0.008931006, -0.0061187544,
        0.0040724045, -0.0026080068, 0.0015891907, -0.00090775196, 0.0004751827, -0.0002190799, 8.152421e-05, 0.0,
        ],
    // phase 15
        [
        0.0, 4.399755e-05, -0.00011872895, 0.0002587724, -0.0004971586, 0.0008762879, -0.001449924, 0.002287162,
        -0.0034809883, 0.0051673604, -0.0075698015, 0.011113482, -0.016766885, 0.027381359, -0.05659717, 0.99266165,
        0.06617744, -0.031037157, 0.019225208, -0.013040911, 0.0091440035, -0.0064542517, 0.0045156213, -0.0030972573,
        0.002063244, -0.0013222577, 0.00080618483, -0.00046071765, 0.00024127089, -0.00011127512, 4.1420284e-05, 0.0,
        ],
];

/// 取某个过采样倍数对应的核表；只认 8× 与 16×。
const fn kernel_for(oversampling: usize) -> Option<&'static [[f32; TRUE_PEAK_TAPS]]> {
    match oversampling {
        TRUE_PEAK_PHASES => Some(&TRUE_PEAK_KERNEL_8X),
        TRUE_PEAK_PHASES_HIGH => Some(&TRUE_PEAK_KERNEL_16X),
        _ => None,
    }
}

/// 多相过采样真峰值检测器（[ARCH-UI-002] 的"真峰值"字面要求）。
///
/// **为什么需要它**：样本峰值会漏掉采样点之间的过冲（intersample peak）。
/// 一个在 `fs/4` 上相位偏移 45° 的满幅正弦，样本全是 `±0.7071`
/// （采样峰值 −3.01 dBFS），而它真实的连续峰值是 1.0（0 dBFS）——
/// 只按样本峰值做限制器就会在真峰值上失真/超限。
///
/// **口径**：`L×` 多相插值（默认 `L = 8`，[`TRUE_PEAK_KERNEL_8X`]），
/// 取**插值后样本与原始样本**的 `max abs`。相位 0 是精确的 `δ`，
/// 因此过采样输出天然包含原始样本 ⇒ [`真峰值 ≥ 采样峰值`](Self::process) 恒成立。
///
/// **诚实的边界**（不要误读为"精确真峰值"）：
///
/// 1. `L×` 是**估计**：真正峰值可能落在 `1/L` 网格之间。本线实测（同一夹具、同一段测量代码）：
///    4× 在 `f = 0.4·fs` 读 `cos(π/10) = 0.9511`（**−0.436 dB**）；换成 8× 后同一频点
///    读 **−0.0005 dB**（8× 的网格步长 `1/8` 恰好覆盖该频点的真峰 `t = 5/8`）。
///    **频率轴上真正的最坏点在相称频率**（真峰与网格的相对位置固定）：
///    `f = 4/9·fs` 处 8× 读到 **0.984808（−0.133 dB）** —— 这是 8× 的**固有**残余，
///    如实钉在
///    [`tests::true_peak_steady_state_underread_is_within_the_documented_budget`] 里。
///    同一批频点上 4× 的最坏读数是 `f = 0.4·fs` 的 **−0.436 dB** ⇒ 8× 把**最坏值**
///    收紧 **0.303 dB**；16× 的最坏读数是 `6/13·fs` 的 **−0.064 dB**
///    （`4/9·fs` 处比 8× 收紧 **0.106 dB**）—— "要不要 16×"的完整数字见
///    [`tests::sixteen_times_tightens_the_worst_case_grid_comb_by_the_documented_margin`]
///    与 notes §2.5。一般频率（分母大、相对位置遍历整周）上 8× 的读数 ≥ 0.9998。
/// 2. **冷启动瞬态过读**：FIR 从零状态起步时，窗化 sinc 的暂态可以读到
///    `f = 0.4·fs` 的 **1.0568**（+0.48 dB，实测）。这是"头一个窗还没填满"的暂态，
///    不是稳态失准；要稳态读数请先喂满至少 [`TRUE_PEAK_TAPS`] 个样本（判据
///    [`tests::true_peak_is_transparent_at_dc_and_low_frequency`] 就是这么做的）。
///    过读方向在**安全侧**（限制器不会因此漏拦），但把它当稳态值会误判。
/// 3. 输入经 [`sanitize_sample`]（`NaN → 0`、`±∞`/越界 → `±16`）。
/// 4. 通道口径沿用调用方：本类型只处理**给定的一路样本流**，
///    多声道的联动/求和由调用方决定（与 [`LevelDetector`] 的分工一致）。
///
/// **零分配**：状态是定长数组（`[f32; 2 × 32]` 镜像环 + `head` + `f32` + 一个 `'static` 表引用`），
/// `process` 内只有乘加与"写两个槽 + 一次按位与"（⛔ 不再整窗右移）[ARCH-RT-001]。
///
/// ```
/// use yeban_dsp::meter::TruePeakDetector;
///
/// // fs/4 上相位偏移 45° 的满幅正弦: 样本峰值只有 0.7071, 真峰值接近 1.0。
/// let mut detector = TruePeakDetector::new();
/// let samples: Vec<f32> = (0..512)
///     .map(|i| (std::f32::consts::FRAC_PI_4 + std::f32::consts::FRAC_PI_2 * (i % 4) as f32).sin())
///     .collect();
/// let sample_peak = samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
/// let true_peak = detector.process(&samples);
/// assert!(sample_peak < 0.72);
/// assert!(true_peak > 0.999, "真峰值应接近 1.0, 实际 {true_peak}");
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TruePeakDetector {
    /// 多相核（`'static` 表，按过采样倍数选）。
    kernel: &'static [[f32; TRUE_PEAK_TAPS]],
    /// 最近 [`TRUE_PEAK_TAPS`] 个样本的**环形窗**（镜像双写，`2 × 32` 槽）。
    ///
    /// 逻辑下标 `tap`（`tap = 0` 为最新样本）的物理下标是 `self.head + tap`
    /// （**无需取模**：每样本同时写 `head` 与 `head + 32`，`[head, head+32)`
    /// 恒是连续的最近 32 个样本）。`head` 每样本退一格（mod 32），等价于
    /// 旧实现把整窗右移一格（`while index > 0` 的 31 次拷贝），但每样本
    /// 只有 2 次写、内层 FIR 保持顺序访问。
    window: [f32; 2 * TRUE_PEAK_TAPS],
    /// 环形窗写头：**最新**样本的物理下标（`0..TRUE_PEAK_TAPS`）。
    head: usize,
    /// 自上次 [`reset`](Self::reset) 以来的真峰值。
    peak: f32,
}

impl Default for TruePeakDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl TruePeakDetector {
    /// 新建默认（**8×**，历史归零）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            kernel: &TRUE_PEAK_KERNEL_8X,
            window: [0.0; 2 * TRUE_PEAK_TAPS],
            head: 0,
            peak: 0.0,
        }
    }

    /// 按过采样倍数新建；只接受 [`TRUE_PEAK_PHASES`]（8）与 [`TRUE_PEAK_PHASES_HIGH`]（16），
    /// 其余返回 `None`（**不静默回落**：不支持的倍数会让"真峰值"口径立刻失真）。
    #[must_use]
    pub const fn with_oversampling(oversampling: usize) -> Option<Self> {
        match kernel_for(oversampling) {
            Some(kernel) => Some(Self {
                kernel,
                window: [0.0; 2 * TRUE_PEAK_TAPS],
                head: 0,
                peak: 0.0,
            }),
            None => None,
        }
    }

    /// 本实例的过采样倍数（相位数）。
    #[must_use]
    pub const fn oversampling(&self) -> usize {
        self.kernel.len()
    }

    /// 丢弃历史与峰值（换流/关流时用）。
    pub fn reset(&mut self) {
        self.window = [0.0; 2 * TRUE_PEAK_TAPS];
        self.head = 0;
        self.peak = 0.0;
    }

    /// 本实例的延迟（基础采样率样本）。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        TRUE_PEAK_LATENCY_SAMPLES
    }

    /// 自上次 [`reset`](Self::reset) 以来的真峰值。
    #[must_use]
    pub const fn true_peak(&self) -> f32 {
        self.peak
    }

    /// 喂入一段样本，返回**本段**的真峰值（并把全局峰值并进 [`true_peak`](Self::true_peak)）。
    ///
    /// 空切片返回 `0.0` 且不改状态。`NaN`/`±∞` 经 [`sanitize_sample`] 钳位，
    /// 因此返回的永远是有限数。
    ///
    /// 相位 0 的核是精确 `δ(m − 16)` ⇒ 每段输出里都**原样包含**样本峰值
    /// ⇒ 返回值恒 `≥` 该段的样本峰值（判据
    /// [`tests::true_peak_preserves_the_sample_grid`]）。
    pub fn process(&mut self, samples: &[f32]) -> f32 {
        if self.window[..TRUE_PEAK_TAPS].iter().all(|&s| s == 0.0)
            && samples.iter().all(|&s| s == 0.0)
        {
            self.head = (self.head + TRUE_PEAK_TAPS - (samples.len() & (TRUE_PEAK_TAPS - 1)))
                & (TRUE_PEAK_TAPS - 1);
            return 0.0;
        }
        let mut block_peak = 0.0f32;
        for &raw in samples {
            let sample = sanitize_sample(raw);
            // 镜像双写：`window[head..head+32)` 恒是连续的最近 32 个样本
            //（`tap = 0` 为最新）。写头每样本退一格（mod 32）⇔ 旧实现把整窗
            // 右移一格的 31 次拷贝；逻辑窗内容逐位不变（见字段 `head` 的文档）。
            self.window[self.head] = sample;
            self.window[self.head + TRUE_PEAK_TAPS] = sample;
            let head = self.head;
            let w: &[f32; TRUE_PEAK_TAPS] = (&self.window[head..head + TRUE_PEAK_TAPS])
                .try_into()
                .expect("window len == TRUE_PEAK_TAPS");
            // 相位 0 是精确 δ(m - 16)，直接取中心样本，跳过 32 次零乘加。
            block_peak = block_peak.max(w[TRUE_PEAK_LATENCY_SAMPLES].abs());
            for kernel in &self.kernel[1..] {
                let mut acc = 0.0f32;
                for (&coefficient, &sample_tap) in kernel.iter().zip(w.iter()) {
                    acc += coefficient * sample_tap;
                }
                let magnitude = acc.abs();
                if magnitude > block_peak {
                    block_peak = magnitude;
                }
            }
            self.head = (head + TRUE_PEAK_TAPS - 1) & (TRUE_PEAK_TAPS - 1);
        }
        if block_peak > self.peak {
            self.peak = block_peak;
        }
        block_peak
    }
}
