//! 四极谐振低通（TPT / 零延迟反馈梯形滤波器）。[ARCH-DSP-001] [ARCH-RT-003]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/ladder.rs`（含其两条关键回归测试）。
//!
//! 反馈环里有四级单极点与一个有界饱和级，这就是经典的 24 dB/oct 合成器低通。
//! 取自研实现而不是 vendored DaisySP，原因见来源文件头：那份 C++ 在 wasm 构建下
//! 每个渲染块边界都会丢一个样本（每 128 采样一次咔哒声），而同一份 C++ 在宿主上
//! 是干净的。自己拥有这个滤波器就消除了该依赖，并且在每个目标上行为一致。
//!
//! ## 与来源的差异
//!
//! 1. [`LadderFilter::set`] 改名 [`LadderFilter::configure`]（`set` 在夜半的读法里
//!    太含糊），并显式钳制采样率；
//! 2. `fast_tanh` 收敛到 [`crate::math::pade_tanh`]，避免两份 Padé 系数漂移；
//! 3. 私有 `soft_clip` 改名 `bounded_saturate`：来源里有两个不同的 `soft_clip`
//!    （本文件的膝点 0.7 与 `util.rs` 的膝点 0.82），同名会让后来者接错线；
//! 4. **新增次正规数软件兜底**（来源依赖硬件 FTZ/DAZ）：见 [`DENORMAL_FLOOR`]。
//!
//! ## 来源回归测试全部保留
//!
//! - `stays_continuous_on_a_sine`：纯正弦过滤波器不得出现超过输入自身斜率的
//!   样本间跳变——这正是当年"每个渲染块咔哒一次"的化石；
//! - `is_transparent_below_the_knee`：**手写加窗 DFT**，断言 2–12 次谐波总能量
//!   比基频低 70 dB 以上。一个滤波器在未被驱动时必须透明。
//!
//! ## 非有限输入样本（本轮补齐）
//!
//! 四级积分器状态是**递归**的（`state = 2y − state`，且解出的 `u` 里含
//! `feedback · state_sum`）。一个 `NaN`／`±∞` 样本会在同一样本就写进四级状态，
//! 此后每一级都把它原样留下（`NaN · 系数 = NaN`），`flush_denormals` 也清不掉，
//! **输入恢复干净也回不来** —— [`LadderFilter::reset`] 是唯一出路。
//! 实时路径上无法报错，只能在入口回落。
//!
//! ⇒ [`LadderFilter::process`] 在计算之前过 `math::finite_or_zero`：`NaN` 与 `±∞`
//! 归 `0.0`，**有限样本逐位不变**（既有音色与两条来源回归判据一个比特都不改）。
//! [`LadderFilter::process_block`] 逐样本转调 `process`，因此自动继承这条守卫。
//!
//! ⚠ 守卫**不**覆盖"有限但极大"的输入：`3e38 · drive` 仍可能溢出成 `∞`。那条归
//! 调用方的电平口径管（同 `math::finite_or_zero` 的文档）。

use crate::math::{finite_or_zero, pade_saturate, pade_tanh, sanitise_sample_rate};

/// 输出级的软饱和拐点：以下**完全线性**，以上平滑饱和，最多到 1.0。
///
/// 用朴素的 `tanh(v)` 会给一切染色：在再普通不过的 0.5 电平上它已经压缩 3%，
/// 频谱门禁会把它量成 −46 dB 的谐波。滤波器在"真的被驱动"之前必须是透明的，
/// 因此饱和只从拐点之上开始——而那仍然足以约束自激振荡，因为自激远在拐点之上。
const SOFT_KNEE: f32 = 0.7;

/// 输出微调。被替换掉的 vendored 梯形滤波器通带增益是 0.5，所有既有音色都是
/// 对着"比单位增益低 6.02 dB"的滤波器配平的；保持一致才能让既有音色、余量与
/// 音频门禁停在原处。夜半版本取 1.0（不额外衰减）。
const PASSBAND_TRIM: f32 = 1.0;

/// 驱动旋钮拧到底时的预增益（dB）。**36 dB ≈ 63×**。
///
/// 这个上限是被"能不能当失真器用"倒推出来的，不是拍脑袋的整数：
/// 一个合成器声部在混音前的典型峰值是 0.2–0.3（≈ −12 dBFS），要让 `tanh` 在这一
/// 电平上真进饱和，预增益至少要 `1/0.25 = 4×`（12 dB）**才刚起步**；
/// 要听到明显的方波化（三次谐波 −12 dB 以内）需要 `20×` 以上。
/// 旧的 `1.0 + 旋钮 · 0.8`（最大 1.8×）在 0.25 的输入上给出 `tanh(0.45)`，
/// 三次谐波只有 **−31 dB** —— 旋钮拧到底，听感仍是"没反应"，这就是
/// "合成器做不出失真"的全部原因。
const DRIVE_MAX_DB: f32 = 36.0;

/// 驱动级自补偿的**参考幅度**：0.25（≈ −12 dBFS）。
///
/// `tanh(g·x)/g` 是"低电平归一"的写法：小信号增益恒为 1，但**峰值**会随驱动
/// 一起塌下去（`g·x = 3` 时峰值掉到 `1/g`）⇒ 旋钮越拧越大、音量越来越小，
/// 用户只会觉得"这个旋钮是坏的"，不会觉得"更脏了"。
///
/// 这里改成按**参考幅度**归一：`makeup(g) = REF / tanh(g·REF)`。于是
/// **一个 0.25 峰值的正弦，在任何驱动档位下峰值都恰好是 0.25** —— 只换谐波、
/// 不换音量。这比"按满刻度归一"（`1/tanh(g)`）更贴近实际：满刻度归一在低驱动
/// 档位会把一个小信号整体抬起 1.3 倍（`tanh` 在 0.25 处已压缩 1.8%），
/// 那是旋钮一离开零位就跳一下电平。
const DRIVE_REFERENCE: f32 = 0.25;

/// 驱动旋钮 → 线性预增益。
///
/// **对数**映射（等 dB 步进）：线性映射会让旋钮前 1/10 就吃掉一半量程，
/// 失真器的手感全在"最后那几 dB"。`libm::powf` 与 [`crate::math`] 的
/// 同一条纪律（纯 Rust libm，⛔ 不碰宿主 `f32::powf`）。
#[inline]
#[must_use]
fn drive_gain_for(knob: f32) -> f32 {
    let knob = if knob.is_finite() {
        knob.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if knob <= 0.0 {
        // 零位必须**逐位**是 1.0：`process` 靠 `> 1.0001` 判旁通，
        // 差的这一点点会让"没拧"和"拧了一点"在输出上分不开（判据 D3）。
        return 1.0;
    }
    libm::powf(10.0, knob * DRIVE_MAX_DB / 20.0)
}

/// 驱动级的输出补偿：让 `DRIVE_REFERENCE` 幅度的正弦穿过驱动级后**峰值不变**。
#[inline]
#[must_use]
fn drive_makeup_for(gain: f32) -> f32 {
    if gain <= 1.0 {
        return 1.0;
    }
    DRIVE_REFERENCE / pade_saturate(DRIVE_REFERENCE * gain)
}

/// 状态冲刷门限 [ARCH-RT-003]。
///
/// 规范要求音频线程显式开启硬件 FTZ/DAZ 来根除次正规数导致的 100× 周期惩罚，
/// 但那依赖目标 CPU 与平台。这里加一道**纯软件、跨平台确定**的兜底：
/// 四级状态全部落到 `1e-30` 以下时直接归零。`1e-30` 远高于 f32 的次正规数
/// 下界（≈1.18e-38），因此输出永远不会进入次正规区间；而 `-600 dB` 的尾部
/// 在听感上早就是静音。
pub const DENORMAL_FLOOR: f32 = 1e-30;

/// 有界输出级：`|x| <= SOFT_KNEE` 时完全线性，之上平滑饱和并收敛到 ±1。
#[inline]
fn bounded_saturate(x: f32) -> f32 {
    let magnitude = x.abs();
    if magnitude <= SOFT_KNEE {
        return x;
    }
    let over = (magnitude - SOFT_KNEE) / (1.0 - SOFT_KNEE);
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    sign * (SOFT_KNEE + (1.0 - SOFT_KNEE) * pade_tanh(over))
}

/// TPT/零延迟反馈四极梯形低通。
#[derive(Clone, Copy, Debug)]
pub struct LadderFilter {
    /// 单极点系数，已折算成 `g / (1 + g)`。
    coeff: f32,
    /// 反馈量：0（无谐振）到接近 4（自激）。
    feedback: f32,
    /// 进入饱和级的输入增益（线性，`1.0` = 零位）。
    drive: f32,
    /// 驱动级的输出补偿（见 [`DRIVE_REFERENCE`]）：与 `drive` 成对，构造期算一次。
    makeup: f32,
    /// 四级积分器状态。
    state: [f32; 4],
}

impl LadderFilter {
    /// 构造：系数 0.1、无谐振、单位驱动、状态归零。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            coeff: 0.1,
            feedback: 0.0,
            drive: 1.0,
            makeup: 1.0,
            state: [0.0; 4],
        }
    }

    /// 四级积分器状态是否全为零（用于通道条重入静音快速路径）。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.state.iter().all(|&x| x == 0.0)
    }

    /// 清空状态（换音符/复位）。
    pub fn reset(&mut self) {
        self.state = [0.0; 4];
    }

    /// 配置：`cutoff_hz` 单位 Hz，`resonance` / `drive` 都是 0..1 的旋钮值。
    ///
    /// ## `drive` 的刻度（本轮补齐）
    ///
    /// 旋钮 `0` 是**逐位旁通**（`process` 里走 `else` 分支，一个算术都不做），
    /// `1` 是 **+36 dB** 的预增益，中间按**等 dB** 分布：
    ///
    /// | 旋钮 | 0.0 | 0.25 | 0.5 | 0.75 | 1.0 |
    /// | :--- | :--- | :--- | :--- | :--- | :--- |
    /// | 预增益 | 1.0× (0 dB) | 2.8× (9 dB) | 7.9× (18 dB) | 22.4× (27 dB) | 63.1× (36 dB) |
    /// | THD（0.25 峰值正弦，实测） | 旁通 | −29.5 dB | −15.4 dB | −9.0 dB | −7.4 dB |
    /// | 输出峰值 | 0.2499 | 0.2499 | 0.2500 | 0.2500 | 0.2532 |
    ///
    /// ⚠ 旧刻度是 `1.0 + 旋钮 · 0.8`（最大 **1.8×**），在同一个 0.25 峰值正弦上
    /// 最大只到 **−31 dB** 三次谐波 —— 也就是"旋钮拧到底，频谱几乎不动"。
    /// 那一刻度是按"给滤波器一点味道"设计的，而本器件同时是**合成器的唯一
    /// 失真级**（声部滤波器）与**通道条的唯一失真级**（`filter_drive`），
    /// 两处都需要"能当失真器用"。判据 `drive_actually_distorts_a_sine` 钉住右侧一列。
    ///
    /// 输出侧配 [`DRIVE_REFERENCE`] 自补偿：**0.25 峰值的正弦，任何驱动档位下
    /// 峰值都保持 0.25**（±0.2 dB）⇒ 拧旋钮只换谐波，不换音量。
    pub fn configure(&mut self, sample_rate: f32, cutoff_hz: f32, resonance: f32, drive: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        // 把截止频率留在 Nyquist 之下：`tan()` 在 sr/2 处爆炸，
        // 而 0.45 这个天花板是引擎其余部分一直在用的值。
        let cutoff_hz = if cutoff_hz.is_finite() {
            cutoff_hz.clamp(20.0, sample_rate * 0.45)
        } else {
            20.0
        };
        let w = libm::tanf(core::f32::consts::PI * cutoff_hz / sample_rate);
        self.coeff = (w / (1.0 + w)).clamp(0.0, 0.999_99);
        self.feedback = if resonance.is_finite() {
            resonance.clamp(0.0, 1.0) * 3.9
        } else {
            0.0
        };
        self.drive = drive_gain_for(drive);
        self.makeup = drive_makeup_for(self.drive);
    }

    /// 当前单极点系数（测试/调试可读）。
    #[must_use]
    pub const fn coefficient(&self) -> f32 {
        self.coeff
    }

    /// 当前反馈量（测试/调试可读）。
    #[must_use]
    pub const fn feedback(&self) -> f32 {
        self.feedback
    }

    /// 当前的输入驱动增益（进入饱和级之前，线性）。**旋钮底部逐位是 `1.0`**，
    /// 上限见 [`DRIVE_MAX_DB`]（36 dB ≈ 63.1×）。与 [`Self::coefficient`] /
    /// [`Self::feedback`] 同一条纪律：只读、无副作用、供判据与调试使用。
    #[must_use]
    pub const fn drive(&self) -> f32 {
        self.drive
    }

    /// 驱动级的**小信号增益**（`预增益 × 补偿`）—— 即波形过零点处的斜率。
    ///
    /// 驱动拧起来之后，饱和把峰值压平、把过零点变陡 ⇒ 样本间最大步进按这个
    /// 斜率放大。`stays_continuous_on_a_sine` 用它来判断"陡"是塑形还是爆音：
    /// 塑形允许斜率变大，爆音（块边界丢样本）不按任何斜率放大。
    #[must_use]
    pub const fn drive_slope(&self) -> f32 {
        self.drive * self.makeup
    }

    /// 处理一个样本。
    #[inline]
    pub fn process(&mut self, input: f32) -> f32 {
        let g = self.coeff;
        // 入口守卫：非有限样本会在同一样本写进四级递归状态并被永久留下
        // （`NaN · 系数 = NaN`），`flush_denormals` 清不掉 ⇒ 就地回落成 `0.0`。
        // 有限样本逐位不变。
        let input = finite_or_zero(input);
        // 零位是**逐位**旁通的：不加增益、不乘补偿、不做任何算术改写。
        // 这不是优化，是纪律 —— 既有工程里所有 `drive = 0` 的轨道必须一个比特
        // 都不变（判据 D3）。
        //
        // 用 `pade_saturate` 而不是 `pade_tanh`：后者在 `|x| > 3` 之后导数重新
        // 爬升、曲线朝 `x/9` 发散 ⇒ 驱动越拧大、"饱和"越反向。详见 crate::math。
        let x = if self.drive > 1.0001 {
            pade_saturate(input * self.drive) * self.makeup
        } else {
            input
        };

        // 零延迟反馈：解反馈环，而不是用上一个样本反馈。没有这一步，
        // 四极环在到达满谐振之前就会失稳；有了它，`feedback` 接近 4 时
        // 能干净地自激。每级是 `y = g*x + (1 - g)*z`。
        let one_minus_g = 1.0 - g;
        let b0 = one_minus_g * self.state[0];
        let b1 = one_minus_g * self.state[1];
        let b2 = one_minus_g * self.state[2];
        let b3 = one_minus_g * self.state[3];
        let u = if self.feedback == 0.0 {
            x
        } else {
            let g2 = g * g;
            let g3 = g2 * g;
            let g4 = g3 * g;
            let state_sum = g3 * b0 + g2 * b1 + g * b2 + b3;
            (x - self.feedback * state_sum) / (1.0 + self.feedback * g4)
        };
        let y0 = g * u + b0;
        self.state[0] = 2.0 * y0 - self.state[0];
        let y1 = g * y0 + b1;
        self.state[1] = 2.0 * y1 - self.state[1];
        let y2 = g * y1 + b2;
        self.state[2] = 2.0 * y2 - self.state[2];
        let v = g * y2 + b3;
        self.state[3] = 2.0 * v - self.state[3];
        self.flush_denormals();
        // 反馈路径里的饱和是自激保持有界的原因：没有它，环路会一直增长，
        // 直到被主限制器削平。
        bounded_saturate(v) * PASSBAND_TRIM
    }

    /// 渲染一个块（引擎使用的块 ABI，原地）。
    pub fn process_block(&mut self, buffer: &mut [f32]) {
        if self.state == [0.0; 4] && buffer.iter().all(|&s| s.to_bits() == 0) {
            return;
        }
        let g = self.coeff;
        let one_minus_g = 1.0 - g;
        let g2 = g * g;
        let g3 = g2 * g;
        let g4 = g3 * g;
        let feedback = self.feedback;
        let inv_denom = 1.0 / (1.0 + feedback * g4);
        let drive = self.drive;
        let makeup = self.makeup;
        let drive_active = drive > 1.0001;
        let mut st = self.state;
        for sample in buffer.iter_mut() {
            let input = finite_or_zero(*sample);
            let x = if drive_active {
                pade_saturate(input * drive) * makeup
            } else {
                input
            };
            let b0 = one_minus_g * st[0];
            let b1 = one_minus_g * st[1];
            let b2 = one_minus_g * st[2];
            let b3 = one_minus_g * st[3];
            let state_sum = g3 * b0 + g2 * b1 + g * b2 + b3;
            let u = (x - feedback * state_sum) * inv_denom;
            let y0 = g * u + b0;
            st[0] = 2.0 * y0 - st[0];
            let y1 = g * y0 + b1;
            st[1] = 2.0 * y1 - st[1];
            let y2 = g * y1 + b2;
            st[2] = 2.0 * y2 - st[2];
            let y3 = g * y2 + b3;
            st[3] = 2.0 * y3 - st[3];
            if st[0].abs() < DENORMAL_FLOOR
                && st[1].abs() < DENORMAL_FLOOR
                && st[2].abs() < DENORMAL_FLOOR
                && st[3].abs() < DENORMAL_FLOOR
            {
                st = [0.0; 4];
            }
            *sample = bounded_saturate(y3) * PASSBAND_TRIM;
        }
        self.state = st;
    }

    /// 四级状态全部进入次正规数区间之前主动归零 [ARCH-RT-003]。
    #[inline]
    fn flush_denormals(&mut self) {
        if self.state.iter().all(|state| state.abs() < DENORMAL_FLOOR) {
            self.state = [0.0; 4];
        }
    }
}

impl Default for LadderFilter {
    fn default() -> Self {
        Self::new()
    }
}
