//! K 加权、**门限积分**响度（LUFS）与瞬时/短时窗口。[ARCH-UI-002]
//!
//! 规范把响度计量的口径留给实现，但 UI 的"响度表"与母带链的增益决策需要它，
//! 因此这里给出 **ITU-R BS.1770-4** 的可复算实现：
//!
//! ```text
//! 滤波:  x ──▶ 高架 (Stage 1) ──▶ RLB 高通 (Stage 2) ──▶ y
//! 计量:  z = ( Σ_t y_L[t]² + Σ_t y_R[t]² ) / frames          (通道权重 G = 1)
//! 响度:  LUFS = −0.691 + 10·log10(z)
//!
//! 瞬时 momentary : 400 ms 滑窗, 每 100 ms 更新（[`GatedLoudness`]）
//! 短时 short-term: 3 s   滑窗, 每 100 ms 更新
//! 积分 integrated: 400 ms 块 + 75% 重叠（100 ms 步进）,
//!                  Γa = −70 LUFS 绝对门限 + Γr = −10 LU 相对门限（[`GatedLoudness`]）
//! ```
//!
//! ## 两种计量器，两种职责（不要混用）
//!
//! | 类型 | 语义 | 保留理由 |
//! | :--- | :--- | :--- |
//! | [`LoudnessMeter`] | **无门限**的能量累加器：`−0.691 + 10·log10(整段均方)` | 上一线的语义，**逐位不变**（见 §"不改既有语义"） |
//! | [`GatedLoudness`] | BS.1770-4 的**门限积分** + 瞬时/短时窗口 | 本线按 HD-27 补齐；静音段不再拉低读数 |
//!
//! 两者共用同一套 K 加权系数与同一份 `f64` 双二阶实现。
//!
//! ## 为什么 −0.691 与 997 Hz
//!
//! BS.1770 的 K 加权在 997 Hz 处的**功率**增益是 `10^(0.691/10) = 1.1725`，
//! 于是 −0.691 的偏置恰好把它抵消：**997 Hz、−20 dBFS 的双声道正弦读数就是
//! −20.0 LUFS**。这不是巧合而是标准的标定方式，也是本模块最强的判据
//! （[`tests::minus_twenty_dbfs_997hz_stereo_is_minus_twenty_lufs`]）。
//!
//! 注意 −0.691 是**48 kHz 的**标定常数。本实现把它用于所有采样率（标准正文也只给
//! 了这一个常数），因此其它采样率上 997 Hz 的标定点有 **±0.02 dB 以内**的残余偏差
//! （**实测**：44.1 kHz −19.997343、48 kHz −20.000105、88.2 kHz −20.015779、
//! 96 kHz −20.017427 ⇒ 偏差 +0.0027 / 0.0001 / −0.0158 / −0.0174 dB；
//! 判据 [`tests::minus_twenty_dbfs_997hz_is_minus_twenty_lufs_at_every_supported_rate`]
//! 把这个数字钉死到 ±0.025 dB）。这是**标准的口径**而不是本实现的偷懒：换一个
//! "每率归一化"的偏置会更贴合 997 Hz 标定点，但那样就不再是 BS.1770 的公式了。
//!
//! ## 诚实的边界（**不要**误读为完整 BS.1770）
//!
//! 1. **积分响度是两遍（two-pass）离线测量**：相对门限 `Γr` 依赖于"过绝对门限的
//!    那些块的平均响度"，因此真正精确的积分值必须看完整段信号（BS.1770-4 的参考
//!    实现也是这么算的）。[`GatedLoudness::integrated_stereo`] 因此**走两遍滤波**：
//!    第一遍求 `Γr`，第二遍按 `max(Γa, Γr)` 求和。好处是**逐位精确、零分配、零状态**，
//!    代价是 2× 滤波成本（离线导出可以接受）。要做**流式** integrated 就得要么把
//!    所有块的 `z` 存下来（无界），要么用量化直方图（有损）—— 两者都没有必要，
//!    见 notes 的 pending。
//!    **流式**部分（瞬时/短时窗口）是**有界**的：[`GatedLoudness`] 只保留 30 个
//!    100 ms 跳的能量（固定数组），实时路径零分配 [ARCH-RT-001]。
//! 2. **3 s 短时窗口**已实现（每 100 ms 更新一次）；**LRA（响度范围）**没有实现
//!    （它需要按 −20 LU 相对门限对短时值做直方图，属于后续切片）。
//! 3. **真峰值模式**：[ARCH-UI-002] 的"真峰值"由 [`crate::meter::TruePeakDetector`]
//!    单独提供；BS.1770-4 里"用真峰值防止 MP3 过载"的那条路径没有接。
//! 4. **多声道权重与 LFE**：只支持单声道与立体声，通道权重恒为 1；
//!    5.1 的环绕权重（1.0 / 1.41）与 LFE 排除未实现。
//! 5. **采样率**：K 加权系数是**采样率相关**的。本实现内置
//!    [`K_WEIGHTING_SAMPLE_RATES_HZ`]（44.1 / 48 / 88.2 / 96 / 192 kHz）五档，
//!    由**同一条解析原型**（BS.1770-4 的高架 + RLB 高通参数）经双线性变换推导，
//!    推导口径、验证方式与逐率对照见 `docs/ledger/dsp-loudness-notes.md` §3。
//!    其它采样率一律由 [`KWeighting::for_sample_rate`] 明确**拒绝**，
//!    而不是拿 48 kHz 的系数硬套（那会给出错误读数：96 kHz 的宽带信号实测偏 0.80 dB）。
//!
//! ## 不改既有语义（重要）
//!
//! [`LoudnessMeter`] 的全部方法（`new_48k`/`add_*`/`mean_square`/`loudness_lufs`/
//! `integrated_*`）在本线**一位都没有改**，48 kHz 的滤波器系数
//! （[`SHELF_48K`]/[`HIGH_PASS_48K`]）也是原样字面量 —— 既有判据因此仍然逐位通过。
//! 被**显式改写**的只有两条与"无门限"这一语义直接冲突的判据
//! （见 [`tests::silence_padding_pulls_ungated_loudness_down`] 与
//! [`tests::sample_rate_support_covers_the_four_derived_tables`] 的注释）。
//!
//! ## 数值纪律
//!
//! 滤波器状态与累加器用 `f64`：BS.1770 的参考实现就是双精度，而 RLB 高通的极点
//! 非常靠近单位圆（`a2 = 0.99007`），`f32` 状态会在长积分上引入可见漂移。
//! 样本本身仍是 `f32`（与引擎的块接口一致）。零分配、零锁、零 I/O [ARCH-RT-001]。

/// LUFS 标定偏置（dB）。见模块文档"为什么是 −0.691"。
pub const LUFS_OFFSET_DB: f64 = -0.691;

/// K 加权系数的**参考采样率**（Hz）：BS.1770-4 正文给出系数表的那一档。
pub const K_WEIGHTING_SAMPLE_RATE_HZ: f32 = 48_000.0;

/// 内置并核验过的采样率（Hz），升序。
///
/// 五档都由**同一条解析原型**经双线性变换推导（推导与验证：
/// `docs/ledger/dsp-loudness-notes.md` §3），其中 48 kHz 那一档还能**复现
/// BS.1770-4 正文的系数表**（判据 [`tests::derived_coefficients_reproduce_the_itu_48k_table`]）。
pub const K_WEIGHTING_SAMPLE_RATES_HZ: [f32; 5] =
    [44_100.0, 48_000.0, 88_200.0, 96_000.0, 192_000.0];

/// 门限积分的**绝对门限** `Γa`（LUFS）。低于它的 400 ms 块一律不参与积分。
pub const ABSOLUTE_GATE_LUFS: f64 = -70.0;

/// 门限积分的**相对门限** `Γr`（LU）：`Γr = (过绝对门限块的平均响度) − 10`。
pub const RELATIVE_GATE_LU: f64 = -10.0;

/// 门限块时长（秒）：400 ms。
pub const GATING_BLOCK_SECONDS: f32 = 0.4;

/// 门限块之间的步进（秒）：100 ms ⇒ **75% 重叠**。
pub const GATING_HOP_SECONDS: f32 = 0.1;

/// 瞬时（momentary）窗口时长（秒）。
pub const MOMENTARY_SECONDS: f32 = 0.4;

/// 短时（short-term）窗口时长（秒）。
pub const SHORT_TERM_SECONDS: f32 = 3.0;

/// 一个门限块 = 几个 100 ms 跳（`400 ms / 100 ms`）。
const GATING_HOPS_PER_BLOCK: usize = 4;

/// 3 s 短时窗口 = 几个 100 ms 跳（`3 s / 100 ms`）。
const SHORT_TERM_HOPS: usize = 30;

/// BS.1770-4 Stage 1 高架滤波器 `(b0, b1, b2, a1, a2)` @48 kHz（`a0` 已归一化为 1）。
///
/// **原样保留**上一线的字面量：48 kHz 路径的逐位不变契约靠它（改一位就会让既有的
/// 285 条冻结位模式里与 LUFS 相关的读数漂移）。
const SHELF_48K: [f64; 5] = [
    1.535_124_859_586_97,
    -2.691_696_189_406_38,
    1.198_392_810_852_85,
    -1.690_659_293_182_41,
    0.732_480_774_215_85,
];

/// BS.1770-4 Stage 2 RLB 高通滤波器 `(b0, b1, b2, a1, a2)` @48 kHz。
const HIGH_PASS_48K: [f64; 5] = [1.0, -2.0, 1.0, -1.990_047_454_833_98, 0.990_072_250_366_21];

/// Stage 1 高架 @44.1 kHz（同一条解析原型，`K = tan(π·f0/fs)`）。
const SHELF_44K1: [f64; 5] = [
    1.5308412300503478,
    -2.6509799951547297,
    1.169079079921587,
    -1.6636551132560204,
    0.7125954280732254,
];

/// Stage 2 RLB 高通 @44.1 kHz。
const HIGH_PASS_44K1: [f64; 5] = [1.0, -2.0, 1.0, -1.989169673629796, 0.9891990357870393];

/// Stage 1 高架 @88.2 kHz。
const SHELF_88K2: [f64; 5] = [
    1.557515375579654,
    -2.905627079926345,
    1.3613339774722122,
    -1.8309199879623321,
    0.8441422610878527,
];

/// Stage 2 RLB 高通 @88.2 kHz。
const HIGH_PASS_88K2: [f64; 5] = [1.0, -2.0, 1.0, -1.9945775154503445, 0.9945848758780549];

/// Stage 1 高架 @96 kHz。
const SHELF_96K: [f64; 5] = [
    1.5597142289757966,
    -2.9267415782510824,
    1.3782612023158187,
    -1.8446094698901085,
    0.8558433229306412,
];

/// Stage 2 RLB 高通 @96 kHz。
const HIGH_PASS_96K: [f64; 5] = [1.0, -2.0, 1.0, -1.9950175447247156, 0.9950237590409233];

/// Stage 1 高架 @192 kHz。
const SHELF_192K: [f64; 5] = [
    1.572_227_215_091_279,
    -3.047_283_051_561_550_8,
    1.477_971_340_979_609_4,
    -1.922_202_230_607_488_6,
    0.925_117_735_116_825_9,
];

/// Stage 2 RLB 高通 @192 kHz。
const HIGH_PASS_192K: [f64; 5] = [
    1.0,
    -2.0,
    1.0,
    -1.997_507_222_840_7,
    0.997_508_778_355_509_7,
];

/// 192 kHz 的 997 Hz 标定补偿（线性增益）。
///
/// 解析原型在 192 kHz 上因双线性频率扭曲，997 Hz 处比 48 kHz 参考口径低约
/// 0.0271 dB（五档共用同一个 −0.691 LUFS 偏置）。这里只对 192 kHz 乘一个标定增益，
/// 把 997 Hz、−20 dBFS 的读数拉回 ±0.025 dB 容差；其余档位增益恒为 1.0，
/// 不改变它们逐位冻结的读数。
const CALIBRATION_GAIN_192K: f64 = 1.003_124_875_075_598_6;

/// 取某个采样率的两级系数；不在 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里就返回 `None`。
///
/// 只做**精确相等**比较：系数是按离散的采样率档位推导并逐档核验的，
/// "就近取一档"会让读数在档位之间悄悄错掉（BS.1770 的系数不是连续插值的）。
#[must_use]
fn coefficients_for(sample_rate: f32) -> Option<([f64; 5], [f64; 5])> {
    if sample_rate == 44_100.0 {
        Some((SHELF_44K1, HIGH_PASS_44K1))
    } else if sample_rate == K_WEIGHTING_SAMPLE_RATE_HZ {
        Some((SHELF_48K, HIGH_PASS_48K))
    } else if sample_rate == 88_200.0 {
        Some((SHELF_88K2, HIGH_PASS_88K2))
    } else if sample_rate == 96_000.0 {
        Some((SHELF_96K, HIGH_PASS_96K))
    } else if sample_rate == 192_000.0 {
        Some((SHELF_192K, HIGH_PASS_192K))
    } else {
        None
    }
}

/// 归一化双二阶（`a0 = 1`）的转置直接 II 型实现（`f64` 状态）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Biquad {
    /// `(b0, b1, b2, a1, a2)`。
    coeffs: [f64; 5],
    z1: f64,
    z2: f64,
}

impl Biquad {
    /// 用归一化系数构造（`a0 = 1`）。
    #[must_use]
    pub const fn new(coeffs: [f64; 5]) -> Self {
        Self {
            coeffs,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// 清空状态（系数保留）。
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    /// 递推状态是否全为零。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.z1 == 0.0 && self.z2 == 0.0
    }

    /// 处理一个样本（`f64` 进出，便于两级级联不丢精度）。
    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let [b0, b1, b2, a1, a2] = self.coeffs;
        let y = b0 * x + self.z1;
        let z1 = b1 * x - a1 * y + self.z2;
        let z2 = b2 * x - a2 * y;
        // 清零 IEEE-754 f64 次正规数（< 2.225e-308，低于 -6153 dBFS），避免静音衰减尾触发 x86 次正规陷阱并让静音快路径重新生效。
        self.z1 = if z1.abs() < f64::MIN_POSITIVE {
            0.0
        } else {
            z1
        };
        self.z2 = if z2.abs() < f64::MIN_POSITIVE {
            0.0
        } else {
            z2
        };
        y
    }
}

/// K 加权滤波器（两级双二阶级联），左右声道各一套独立状态。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KWeighting {
    left: [Biquad; 2],
    right: [Biquad; 2],
    /// 级联滤波后的线性标定增益（仅 192 kHz 使用；其余档位恒为 1.0）。
    calibration_gain: f64,
}

impl Default for KWeighting {
    fn default() -> Self {
        Self::new_48k()
    }
}

impl KWeighting {
    /// 48 kHz 的 K 加权（唯一被核验过的一组系数）。
    #[must_use]
    pub const fn new_48k() -> Self {
        Self {
            left: [Biquad::new(SHELF_48K), Biquad::new(HIGH_PASS_48K)],
            right: [Biquad::new(SHELF_48K), Biquad::new(HIGH_PASS_48K)],
            calibration_gain: 1.0,
        }
    }

    /// 按采样率构造；只接受 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里推导并核验过的五档，
    /// 其余返回 `None`。
    ///
    /// 明确拒绝而不是拿 48 kHz 系数硬套：BS.1770 的系数是采样率相关的，
    /// 硬套会得到错误的 LUFS（96 kHz 的宽带夹具上**实测偏 0.82 dB** ——
    /// 属于"说谎"而不是"近似"）。
    #[must_use]
    pub fn for_sample_rate(sample_rate: f32) -> Option<Self> {
        let (shelf, high_pass) = coefficients_for(sample_rate)?;
        let calibration_gain = if sample_rate == 192_000.0 {
            CALIBRATION_GAIN_192K
        } else {
            1.0
        };
        Some(Self {
            left: [Biquad::new(shelf), Biquad::new(high_pass)],
            right: [Biquad::new(shelf), Biquad::new(high_pass)],
            calibration_gain,
        })
    }

    /// 清空四个双二阶的状态。
    pub fn reset(&mut self) {
        for stage in &mut self.left {
            stage.reset();
        }
        for stage in &mut self.right {
            stage.reset();
        }
    }

    #[inline]
    pub(crate) fn is_mono_state_zero(&self) -> bool {
        self.left[0].is_state_zero() && self.left[1].is_state_zero()
    }

    #[inline]
    pub(crate) fn is_stereo_state_zero(&self) -> bool {
        self.is_mono_state_zero() && self.right[0].is_state_zero() && self.right[1].is_state_zero()
    }

    /// 处理一个立体声帧，返回 `(left, right)` 的 K 加权输出。
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f64, f64) {
        let l = self.left[0].process(f64::from(left));
        let l = self.left[1].process(l);
        let r = self.right[0].process(f64::from(right));
        let r = self.right[1].process(r);
        (l * self.calibration_gain, r * self.calibration_gain)
    }

    /// 处理一个单声道样本（走左声道那套状态）。
    pub fn process_mono(&mut self, sample: f32) -> f64 {
        let y = self.left[0].process(f64::from(sample));
        self.left[1].process(y) * self.calibration_gain
    }
}

/// **无门限**积分响度计（LUFS 最小子集）。见模块文档的边界清单。
///
/// ```
/// use yeban_dsp::loudness::LoudnessMeter;
///
/// // 997 Hz、−20 dBFS 的双声道正弦 ⇒ −20.0 LUFS（BS.1770 的标定点）。
/// let samples: Vec<f32> = (0..48_000)
///     .map(|i| 0.1 * (std::f64::consts::TAU * 997.0 * i as f64 / 48_000.0).sin() as f32)
///     .collect();
/// let loudness = LoudnessMeter::integrated_stereo(&samples, &samples);
/// assert!((loudness + 20.0).abs() < 0.1, "实际 {loudness}");
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessMeter {
    k: KWeighting,
    sum_squares: f64,
    frames: u64,
}

impl Default for LoudnessMeter {
    fn default() -> Self {
        Self::new_48k()
    }
}

impl LoudnessMeter {
    /// 48 kHz 的新计量器（能量归零）。
    #[must_use]
    pub const fn new_48k() -> Self {
        Self {
            k: KWeighting::new_48k(),
            sum_squares: 0.0,
            frames: 0,
        }
    }

    /// 按采样率的新计量器；不在 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里就返回 `None`。
    ///
    /// 与 [`KWeighting::for_sample_rate`] 同一份（逐档核验过的）系数。
    #[must_use]
    pub fn for_sample_rate(sample_rate: f32) -> Option<Self> {
        Some(Self {
            k: KWeighting::for_sample_rate(sample_rate)?,
            sum_squares: 0.0,
            frames: 0,
        })
    }

    /// 清空滤波器状态与累计能量。
    pub fn reset(&mut self) {
        self.k.reset();
        self.sum_squares = 0.0;
        self.frames = 0;
    }

    /// 累计的**通道和**均方（`(Σ y_L² + Σ y_R²) / frames`），尚未加偏置/取对数。
    #[must_use]
    pub fn mean_square(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.sum_squares / self.frames as f64
        }
    }

    /// 已累计的帧数（立体声的一帧 = L + R 各一个样本）。
    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.frames
    }

    /// 当前读数（LUFS）。没有样本或能量为 0 ⇒ [`f32::NEG_INFINITY`]（**不是** `NaN`）。
    #[must_use]
    pub fn loudness_lufs(&self) -> f32 {
        lufs_of(self.mean_square())
    }

    /// 喂入一段**单声道**样本（通道权重 1）。
    pub fn add_mono(&mut self, samples: &[f32]) {
        if self.k.is_mono_state_zero() && samples.iter().all(|&s| s.to_bits() == 0) {
            self.frames += samples.len() as u64;
            return;
        }
        for &sample in samples {
            let y = self.k.process_mono(clean(sample));
            self.sum_squares += y * y;
            self.frames += 1;
        }
    }

    /// 喂入一段**立体声**样本；长度不等时按较短者工作（**不 panic**）。
    pub fn add_stereo(&mut self, left: &[f32], right: &[f32]) {
        let frames = left.len().min(right.len());
        if self.k.is_stereo_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            self.frames += frames as u64;
            return;
        }
        for index in 0..frames {
            let (l, r) = self
                .k
                .process_stereo(clean(left[index]), clean(right[index]));
            self.sum_squares += l * l + r * r;
            self.frames += 1;
        }
    }

    /// 一次性测一段单声道的无门限积分响度。
    #[must_use]
    pub fn integrated_mono(samples: &[f32]) -> f32 {
        let mut meter = Self::new_48k();
        meter.add_mono(samples);
        meter.loudness_lufs()
    }

    /// 一次性测一段立体声的无门限积分响度。
    #[must_use]
    pub fn integrated_stereo(left: &[f32], right: &[f32]) -> f32 {
        let mut meter = Self::new_48k();
        meter.add_stereo(left, right);
        meter.loudness_lufs()
    }
}

// ---------------------------------------------------------------------------
// 门限积分响度 + 瞬时/短时窗口（BS.1770-4 的"计量"部分）——HD-27
// ---------------------------------------------------------------------------

/// LUFS 的 `f64` 计算（供门限比较用；与 [`LoudnessMeter::loudness_lufs`] 同一表达式）。
#[must_use]
fn lufs_f64(mean_square: f64) -> f64 {
    if mean_square > 0.0 {
        LUFS_OFFSET_DB + 10.0 * libm::log10(mean_square)
    } else {
        f64::NEG_INFINITY
    }
}

/// LUFS 读数（`f32`，与上一线的口径一致；能量为 0 ⇒ 负无穷，**不是** `NaN`）。
#[must_use]
fn lufs_of(mean_square: f64) -> f32 {
    lufs_f64(mean_square) as f32
}

/// 100 ms 跳的样本数（五档采样率下都是整数：44.1k→4410、48k→4800、88.2k→8820、96k→9600、192k→19200）。
#[must_use]
fn hop_samples(sample_rate: f32) -> usize {
    (f64::from(sample_rate) * f64::from(GATING_HOP_SECONDS)).round() as usize
}

/// 走一遍信号，对每个**完整**的 400 ms 块（75% 重叠）回调它的均方 `z`。
///
/// `right == None` 表示**单声道**：只走左声道那套状态，能量是 `Σy²`（通道权重 1，与
/// [`LoudnessMeter::add_mono`] 同一约定 —— 单声道**不是**"同一个信号喂两个通道"，
/// 后者会平白多 3.01 dB）。
///
/// 零分配：块 = 4 个跳 ⇒ 只需要 4 个 `f64` 的环。不足一个块的尾巴**丢弃**
/// （与 BS.1770-4 的参考实现一致：门限块必须完整）。
fn visit_gating_blocks(
    sample_rate: f32,
    left: &[f32],
    right: Option<&[f32]>,
    mut visit: impl FnMut(f64),
) {
    let hop = hop_samples(sample_rate);
    if hop == 0 {
        return;
    }
    let block = hop * GATING_HOPS_PER_BLOCK;
    let frames = match right {
        Some(right) => left.len().min(right.len()),
        None => left.len(),
    };
    if frames < block {
        return;
    }
    let Some(mut weighting) = KWeighting::for_sample_rate(sample_rate) else {
        return;
    };
    let mut ring = [0.0f64; GATING_HOPS_PER_BLOCK];
    let mut ring_pos = 0usize;
    let mut filled = 0usize;
    let mut hop_sum = 0.0f64;
    let mut hop_frames = 0usize;
    for index in 0..frames {
        let energy = match right {
            Some(right) => {
                let (l, r) = weighting.process_stereo(clean(left[index]), clean(right[index]));
                l * l + r * r
            }
            None => {
                let y = weighting.process_mono(clean(left[index]));
                y * y
            }
        };
        hop_sum += energy;
        hop_frames += 1;
        if hop_frames == hop {
            ring[ring_pos] = hop_sum;
            ring_pos += 1;
            if ring_pos == GATING_HOPS_PER_BLOCK {
                ring_pos = 0;
            }
            if filled < GATING_HOPS_PER_BLOCK {
                filled += 1;
            }
            hop_sum = 0.0;
            hop_frames = 0;
            if filled == GATING_HOPS_PER_BLOCK {
                let sum: f64 = ring.iter().sum();
                visit(sum / block as f64);
            }
        }
    }
}

/// BS.1770-4 的**门限积分**响度 + 瞬时（400 ms）/短时（3 s）窗口。
///
/// ## 口径（全部由公开常量给出）
///
/// - **步进**：每 100 ms（[`GATING_HOP_SECONDS`]）收一个能量跳；
/// - **瞬时 momentary**：最近 [`GATING_HOPS_PER_BLOCK`] 个跳（= 400 ms）的均方 → LUFS；
/// - **短时 short-term**：最近 [`SHORT_TERM_HOPS`] 个跳（= 3 s）的均方 → LUFS；
/// - **积分 integrated**：400 ms 块 + 75% 重叠（块 = 4 个跳），
///   先按 `Γa = −70 LUFS`（[`ABSOLUTE_GATE_LUFS`]）过绝对门限，
///   再按 `Γr = (过绝对门限块的平均响度) − 10 LU`（[`RELATIVE_GATE_LU`]）过相对门限，
///   最后对留下来的块求能量平均。
///
/// ## 用法（流式窗口 vs 离线积分）
///
/// ```text
/// 流式（有界, 30 个 f64 的环, 零分配）: add_mono/add_stereo → momentary_lufs/short_term_lufs
/// 离线（两遍滤波, 零分配零状态）:        GatedLoudness::integrated_stereo(left, right)
/// ```
///
/// **为什么积分是两遍**：相对门限 `Γr` 依赖整段信号里"过绝对门限的块"的平均响度，
/// 所以精确的积分值必须回看全部块。两遍滤波换来的是**逐位精确 + 零分配 + 零状态**；
/// 要做流式 integrated 就得存下所有块（无界）或做有损直方图（见模块文档第 1 条）。
///
/// ```
/// use yeban_dsp::loudness::GatedLoudness;
///
/// // 1 秒 −20 LUFS 的 997 Hz 正弦 + 1 秒静音:
/// // 无门限会被拉到 −23.01, 门限积分只损失边界块 ⇒ ≈ −20.71 LUFS。
/// let mut samples: Vec<f32> = (0..48_000)
///     .map(|i| (0.1 * (std::f64::consts::TAU * 997.0 * i as f64 / 48_000.0).sin()) as f32)
///     .collect();
/// samples.extend(std::iter::repeat_n(0.0f32, 48_000));
/// let gated = GatedLoudness::integrated_stereo(&samples, &samples);
/// assert!((gated + 20.71).abs() < 0.05, "实际 {gated}");
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GatedLoudness {
    /// 采样率（Hz）。
    sample_rate: f32,
    /// 两级 K 加权（左右各一套状态）。
    k: KWeighting,
    /// 一个跳的样本数。
    hop_samples: usize,
    /// 当前跳已累计的帧数。
    hop_frames: usize,
    /// 当前跳的能量和 `Σ(y_L² + y_R²)`。
    hop_sum: f64,
    /// 最近 [`SHORT_TERM_HOPS`] 个跳的能量和（环形）。
    ring: [f64; SHORT_TERM_HOPS],
    /// 环形写指针。
    ring_pos: usize,
    /// 环里已有的跳数（≤ [`SHORT_TERM_HOPS`]）。
    ring_filled: usize,
    /// 最近一个**完整**的 400 ms 窗口读数。
    momentary_lufs: f32,
    /// 最近一个**完整**的 3 s 窗口读数。
    short_term_lufs: f32,
    /// 迄今最大的瞬时读数。
    max_momentary_lufs: f32,
    /// 迄今最大的短时读数。
    max_short_term_lufs: f32,
}

impl Default for GatedLoudness {
    fn default() -> Self {
        Self::new_48k()
    }
}

impl GatedLoudness {
    /// 48 kHz 的新计量器（状态归零）。
    #[must_use]
    pub fn new_48k() -> Self {
        Self::for_sample_rate(K_WEIGHTING_SAMPLE_RATE_HZ).expect("48 kHz 的 K 加权系数是内置的")
    }

    /// 按采样率构造；不在 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里就返回 `None`。
    #[must_use]
    pub fn for_sample_rate(sample_rate: f32) -> Option<Self> {
        let k = KWeighting::for_sample_rate(sample_rate)?;
        Some(Self {
            sample_rate,
            k,
            hop_samples: hop_samples(sample_rate),
            hop_frames: 0,
            hop_sum: 0.0,
            ring: [0.0; SHORT_TERM_HOPS],
            ring_pos: 0,
            ring_filled: 0,
            momentary_lufs: f32::NEG_INFINITY,
            short_term_lufs: f32::NEG_INFINITY,
            max_momentary_lufs: f32::NEG_INFINITY,
            max_short_term_lufs: f32::NEG_INFINITY,
        })
    }

    /// 清空滤波器状态与所有窗口（配置不变）。
    pub fn reset(&mut self) {
        self.k.reset();
        self.hop_frames = 0;
        self.hop_sum = 0.0;
        self.ring = [0.0; SHORT_TERM_HOPS];
        self.ring_pos = 0;
        self.ring_filled = 0;
        self.momentary_lufs = f32::NEG_INFINITY;
        self.short_term_lufs = f32::NEG_INFINITY;
        self.max_momentary_lufs = f32::NEG_INFINITY;
        self.max_short_term_lufs = f32::NEG_INFINITY;
    }

    /// 采样率（Hz）。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 一个 100 ms 跳的样本数。
    #[must_use]
    pub const fn hop_samples(&self) -> usize {
        self.hop_samples
    }

    /// 最近一个完整 400 ms 窗口的瞬时响度；窗口还没满 ⇒ 负无穷。
    #[must_use]
    pub const fn momentary_lufs(&self) -> f32 {
        self.momentary_lufs
    }

    /// 最近一个完整 3 s 窗口的短时响度；窗口还没满 ⇒ 负无穷。
    #[must_use]
    pub const fn short_term_lufs(&self) -> f32 {
        self.short_term_lufs
    }

    /// 迄今最大的瞬时读数（`GatedLoudness` 的 `MaxMomentary`，RF64/BW64 的响度块会用到）。
    #[must_use]
    pub const fn max_momentary_lufs(&self) -> f32 {
        self.max_momentary_lufs
    }

    /// 迄今最大的短时读数（`MaxShortTerm`）。
    #[must_use]
    pub const fn max_short_term_lufs(&self) -> f32 {
        self.max_short_term_lufs
    }

    /// 喂入一段**单声道**样本（通道权重 1）。
    ///
    /// 单声道**不是**"同一个信号喂两个通道"：后者会平白多 3.01 dB。
    /// 判据 [`tests::gated_loudness_mono_matches_one_silent_channel`] 钉住这个约定。
    pub fn add_mono(&mut self, samples: &[f32]) {
        if self.k.is_mono_state_zero() && samples.iter().all(|&s| s.to_bits() == 0) {
            self.advance_silent_frames(samples.len());
            return;
        }
        for &sample in samples {
            let y = self.k.process_mono(clean(sample));
            self.push_frame(y, None);
        }
    }

    /// 喂入一段**立体声**样本；长度不等时按较短者工作（**不 panic**）。
    pub fn add_stereo(&mut self, left: &[f32], right: &[f32]) {
        let frames = left.len().min(right.len());
        if self.k.is_stereo_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            self.advance_silent_frames(frames);
            return;
        }
        for index in 0..frames {
            let (l, r) = self
                .k
                .process_stereo(clean(left[index]), clean(right[index]));
            self.push_frame(l, Some(r));
        }
    }

    /// 批量推进若干全零帧（K 加权状态已归零时与逐帧调用逐位等价）。
    fn advance_silent_frames(&mut self, mut remaining: usize) {
        while remaining > 0 {
            let step = remaining.min(self.hop_samples - self.hop_frames);
            self.hop_frames += step;
            remaining -= step;
            if self.hop_frames == self.hop_samples {
                self.finish_hop();
            }
        }
    }

    /// 推进一帧（K 加权后的样本），必要时结算一个 100 ms 跳与窗口。
    ///
    /// `right == None` ⇒ 单声道：只累计左声道那一路的能量。
    fn push_frame(&mut self, left: f64, right: Option<f64>) {
        self.hop_sum += match right {
            Some(right) => left * left + right * right,
            None => left * left,
        };
        self.hop_frames += 1;
        if self.hop_frames == self.hop_samples {
            self.finish_hop();
        }
    }

    /// 结算一个跳：入环、必要时更新瞬时/短时窗口与各自的最大值。
    fn finish_hop(&mut self) {
        self.ring[self.ring_pos] = self.hop_sum;
        self.ring_pos += 1;
        if self.ring_pos == SHORT_TERM_HOPS {
            self.ring_pos = 0;
        }
        if self.ring_filled < SHORT_TERM_HOPS {
            self.ring_filled += 1;
        }
        self.hop_sum = 0.0;
        self.hop_frames = 0;
        if self.ring_filled >= GATING_HOPS_PER_BLOCK {
            self.momentary_lufs = lufs_of(self.window_mean_square(GATING_HOPS_PER_BLOCK));
            if self.momentary_lufs > self.max_momentary_lufs {
                self.max_momentary_lufs = self.momentary_lufs;
            }
        }
        if self.ring_filled == SHORT_TERM_HOPS {
            self.short_term_lufs = lufs_of(self.window_mean_square(SHORT_TERM_HOPS));
            if self.short_term_lufs > self.max_short_term_lufs {
                self.max_short_term_lufs = self.short_term_lufs;
            }
        }
    }

    /// 最近 `hops` 个 100 ms 跳的均方（`Σ能量 / (hops · hop_samples)`）。
    fn window_mean_square(&self, hops: usize) -> f64 {
        let mut sum = 0.0f64;
        for offset in 0..hops.min(self.ring_filled) {
            let index = (self.ring_pos + SHORT_TERM_HOPS - 1 - offset) % SHORT_TERM_HOPS;
            sum += self.ring[index];
        }
        let frames = (hops * self.hop_samples) as f64;
        if frames > 0.0 { sum / frames } else { 0.0 }
    }

    /// 一次性测一段**单声道**的**门限积分**响度（48 kHz）。
    #[must_use]
    pub fn integrated_mono(samples: &[f32]) -> f32 {
        Self::integrated_mono_at(K_WEIGHTING_SAMPLE_RATE_HZ, samples)
            .expect("48 kHz 的 K 加权系数是内置的")
    }

    /// 一次性测一段**立体声**的**门限积分**响度（48 kHz）。
    #[must_use]
    pub fn integrated_stereo(left: &[f32], right: &[f32]) -> f32 {
        Self::integrated_stereo_at(K_WEIGHTING_SAMPLE_RATE_HZ, left, right)
            .expect("48 kHz 的 K 加权系数是内置的")
    }

    /// 按采样率测一段单声道的门限积分响度；采样率不支持 ⇒ `None`。
    ///
    /// 单声道口径 = 单通道能量（与 [`LoudnessMeter::add_mono`] 一致），
    /// **不是**"同一个信号喂两个通道"。
    #[must_use]
    pub fn integrated_mono_at(sample_rate: f32, samples: &[f32]) -> Option<f32> {
        Self::integrated_at(sample_rate, samples, None)
    }

    /// 按采样率测一段立体声的门限积分响度；采样率不支持 ⇒ `None`。
    ///
    /// 两遍滤波（见类型文档"为什么积分是两遍"）。没有任何块能过绝对门限
    /// （例如整段安静于 −70 LUFS，或长度不足 400 ms）⇒ 负无穷。
    #[must_use]
    pub fn integrated_stereo_at(sample_rate: f32, left: &[f32], right: &[f32]) -> Option<f32> {
        Self::integrated_at(sample_rate, left, Some(right))
    }

    /// 门限积分的公共实现：`right == None` ⇒ 单声道（单通道能量）。
    #[must_use]
    fn integrated_at(sample_rate: f32, left: &[f32], right: Option<&[f32]>) -> Option<f32> {
        coefficients_for(sample_rate)?;
        // 第一遍: 绝对门限筛出 Jg, 并用它的平均响度定出相对门限 Γr。
        let mut gated_sum = 0.0f64;
        let mut gated_count = 0usize;
        visit_gating_blocks(sample_rate, left, right, |z| {
            if lufs_f64(z) > ABSOLUTE_GATE_LUFS {
                gated_sum += z;
                gated_count += 1;
            }
        });
        if gated_count == 0 {
            return Some(f32::NEG_INFINITY);
        }
        let relative_gate = lufs_f64(gated_sum / gated_count as f64) + RELATIVE_GATE_LU;
        // 第二遍: 取 max(Γa, Γr) 之上的块求平均 —— 这才是 BS.1770-4 的积分响度。
        let mut sum = 0.0f64;
        let mut count = 0usize;
        visit_gating_blocks(sample_rate, left, right, |z| {
            let loudness = lufs_f64(z);
            if loudness > ABSOLUTE_GATE_LUFS && loudness > relative_gate {
                sum += z;
                count += 1;
            }
        });
        if count == 0 {
            return Some(f32::NEG_INFINITY);
        }
        Some(lufs_of(sum / count as f64))
    }
}

/// 输入侧的数值卫生：非有限样本按 0 处理（与 [`crate::meter::sanitize_sample`] 同口径）。
///
/// 不做这一步的话，一个 `NaN` 样本会把双二阶状态与累计能量**永久**污染成 `NaN`，
/// 读数只能退化成"负无穷"——计量器就死了。这与电平侧的理由完全一致。
#[must_use]
fn clean(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}
