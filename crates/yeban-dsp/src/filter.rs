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

#[cfg(test)]
mod tests {
    use super::*;

    /// **判据（新写，可红）**：`reset` 之后的梯形滤波器与**全新构造的同参数实例**
    /// 在同样输入下逐位一致（四级状态整组归零）。
    ///
    /// 量什么：256 个输出样本（`f32` 位型）。
    ///
    /// `reset` 的唯一动作是把四级状态整组清零。注入实测：把它改成只清第 0 级
    /// ⇒ 其余三级带旧状态 ⇒ 输出与全新实例不同，而**既有全量判据全绿**
    /// ⇒ 这条复位契约此前没有被守住。
    #[test]
    fn reset_reproduces_a_freshly_built_filter_bit_for_bit() {
        let build = || {
            let mut filter = LadderFilter::new();
            filter.configure(48_000.0, 1_200.0, 0.7, 0.5);
            filter
        };
        let drive = |filter: &mut LadderFilter| -> Vec<f32> {
            (0..256)
                .map(|index| {
                    let phase = core::f32::consts::TAU * 300.0 * index as f32 / 48_000.0;
                    filter.process(phase.sin())
                })
                .collect()
        };
        let mut used = build();
        let _ = drive(&mut used);
        used.reset();
        let after = drive(&mut used);
        let fresh = drive(&mut build());
        assert_eq!(after, fresh, "reset 之后与全新实例逐位不一致");
    }

    fn render(freq: f32, res: f32, drive: f32, seconds: f32) -> Vec<f32> {
        let sr = 48_000.0;
        let mut filter = LadderFilter::new();
        filter.configure(sr, freq, res, drive);
        let n = (seconds * sr) as usize;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let x = (core::f32::consts::TAU * 440.0 * i as f32 / sr).sin() * 0.5;
            out.push(filter.process(x));
        }
        out
    }

    /// 该配置下驱动级的小信号增益（过零点斜率）。
    fn slope(freq: f32, res: f32, drive: f32) -> f32 {
        let mut filter = LadderFilter::new();
        filter.configure(48_000.0, freq, res, drive);
        filter.drive_slope()
    }

    /// 纯正弦必须平滑输出：样本间跳变不得超过输入自身斜率允许的量。
    /// 这就是当年那个 bug 的回归——旧滤波器每个渲染块咔哒一次。
    ///
    /// ⚠ 驱动拧起来之后 `ideal` **必须乘上小信号增益**：饱和把峰值压平、
    /// 把过零点变陡，过零处斜率恰好是 `drive_slope()`。那不是爆音（爆音是块边界
    /// 丢样本，不按任何斜率放大），所以判据允许它，但只允许这么多 ——
    /// 若把驱动级误接到**输出**之后（先滤波再上增益），峰值会被抬起，
    /// 斜率不再受这条界约束，判据变红。
    #[test]
    fn stays_continuous_on_a_sine() {
        let sr = 48_000.0;
        for (freq, res, drive) in [(500.0, 0.1, 0.0), (4_000.0, 0.5, 0.3), (18_000.0, 0.0, 0.0)] {
            let out = render(freq, res, drive, 1.0);
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let mut worst = 0.0f32;
            for pair in out.windows(2) {
                worst = worst.max((pair[1] - pair[0]).abs());
            }
            // 这个峰值下的 440 Hz 正弦每样本最大步进是 2π·440/sr·peak；
            // 一个正常的低通不可能在此基础上多加多少。
            let ideal = core::f32::consts::TAU * 440.0 / sr * peak;
            let allowed = ideal * 2.5 * slope(freq, res, drive).max(1.0);
            assert!(
                worst < allowed,
                "cutoff {freq} res {res} drive {drive}: step {worst} vs allowed {allowed}"
            );
            assert!(
                !out.is_empty(),
                "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
            );
            assert!(out.iter().all(|v| v.is_finite()));
        }
    }

    /// 瞬态衰减后的稳态正弦幅度（这里峰值就够了：下面的测试看响应，
    /// 引擎级门禁才看失真）。
    fn amplitude(freq: f32, res: f32, tone: f32) -> f32 {
        let sr = 48_000.0;
        let mut filter = LadderFilter::new();
        filter.configure(sr, freq, res, 0.0);
        let mut peak = 0.0f32;
        let total = 48_000;
        for i in 0..total {
            let x = (core::f32::consts::TAU * tone * i as f32 / sr).sin();
            let y = filter.process(x);
            if i > total / 2 {
                peak = peak.max(y.abs());
            }
        }
        peak
    }

    #[test]
    fn low_pass_attenuates_above_the_cutoff() {
        let pass = amplitude(2_000.0, 0.0, 200.0);
        let stop = amplitude(2_000.0, 0.0, 8_000.0);
        assert!(pass > 0.8, "passband too quiet: {pass}");
        assert!(stop < pass * 0.1, "not a low-pass: {stop} vs {pass}");
    }

    #[test]
    fn resonance_lifts_the_cutoff() {
        let flat = amplitude(1_000.0, 0.0, 1_000.0);
        let resonant = amplitude(1_000.0, 0.9, 1_000.0);
        assert!(resonant > flat * 1.5, "no resonance: {resonant} vs {flat}");
    }

    #[test]
    fn full_resonance_stays_bounded() {
        let out = render(800.0, 1.0, 1.0, 2.0);
        assert!(
            !out.is_empty(),
            "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
        );
        assert!(out.iter().all(|v| v.is_finite()));
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 12.0, "ladder ran away: {peak}");
    }

    /// 滤波器必须在常规电平上透明：0.5 幅度的正弦过全开低通，输出里
    /// 不应有任何新增内容。这是 `stays_continuous_on_a_sine` 的频域孪生。
    ///
    /// **手写加窗 DFT**（刻意不复用 `math::fft`）：门禁要独立于被测代码。
    #[test]
    fn is_transparent_below_the_knee() {
        let sr = 48_000.0;
        let out = render(18_000.0, 0.05, 0.0, 1.0);
        let n = out.len();
        let mag = |f: f32| {
            let w = core::f32::consts::TAU * f / sr;
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, v) in out.iter().enumerate().skip(n / 2) {
                let win = 0.5
                    - 0.5 * (core::f32::consts::TAU * (i - n / 2) as f32 / (n / 2) as f32).cos();
                re += (*v * win) as f64 * (w * i as f32).cos() as f64;
                im -= (*v * win) as f64 * (w * i as f32).sin() as f64;
            }
            (re * re + im * im).sqrt() / (n / 2) as f64
        };
        let fundamental = mag(440.0);
        let mut junk = 0.0f64;
        for k in 2..=12 {
            junk += mag(440.0 * k as f32).powi(2);
        }
        // 基频之上的一切至少低 70 dB。
        let ratio = 20.0 * (junk.sqrt() / fundamental).log10();
        assert!(ratio < -70.0, "filter colours a clean sine: {ratio:.1} dB");
    }

    /// **判据（新写，可红）**：尾部永不输出次正规数 [ARCH-RT-003]。
    ///
    /// 硬件 FTZ/DAZ 在 CI 上不可断言（取决于 CPU 与编译标志），因此这里断言
    /// 的是**软件兜底**：脉冲之后 20 万个静音样本里，输出要么恰好是 0，
    /// 要么是正常数（`>= f32::MIN_POSITIVE`）；绝不允许出现 `0 < |v| < MIN_POSITIVE`
    /// 的次正规数。
    ///
    /// 把 `flush_denormals` 的阈值改成 0.0（等于删掉这道兜底），
    /// 衰减尾部会陆续落进次正规数区间，本测试立即变红。
    #[test]
    fn never_emits_subnormal_tail_values() {
        let mut filter = LadderFilter::new();
        filter.configure(48_000.0, 18_000.0, 0.5, 0.0);
        // 先把状态激励满。
        for _ in 0..64 {
            filter.process(1.0);
        }
        let mut reached_exact_zero = false;
        for sample in 0..200_000 {
            let value = filter.process(0.0);
            assert!(value.is_finite(), "sample {sample}: not finite");
            assert!(
                value == 0.0 || value.abs() >= f32::MIN_POSITIVE,
                "sample {sample}: subnormal output {value:e}"
            );
            reached_exact_zero |= value == 0.0;
            assert!(
                !filter.state.is_empty(),
                "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
            );
            assert!(filter.state.iter().all(|s| s.is_finite()));
        }
        assert!(reached_exact_zero, "tail never reached exact silence");
        assert_eq!(filter.state, [0.0; 4], "states were left unflushed");
    }

    #[test]
    fn degenerate_configuration_is_clamped() {
        let mut filter = LadderFilter::new();
        filter.configure(f32::NAN, f32::NAN, f32::NAN, f32::NAN);
        assert!(filter.coefficient().is_finite());
        assert!(filter.feedback().is_finite());
        // 截止频率必须留在 Nyquist 之下：极端参数下输出仍必须有界。
        filter.configure(48_000.0, 1.0e9, 1.0, 1.0);
        for i in 0..4096 {
            let x = (core::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin();
            assert!(filter.process(x).is_finite());
        }
        assert!(filter.coefficient() < 1.0);
    }
    // 平台感知（R135／裁决 R24-R25）：本位型比较只在本架构（冻结架构）上有意义，
    // 异平台不上比对绝对值（CI 的 windows 腿只跑非位型部分）。

    /// **判据（新写，可红）**：截止频率的**天花板**（`0.45 · fs`）被逐位钉住。
    ///
    /// 量什么：`LadderFilter::coefficient()` 的 `to_bits()`（单位：`f32` 位型），
    /// 五个截止频率之间的相等关系。
    ///
    /// 为什么需要它：[`degenerate_configuration_is_clamped`] 只断言
    /// `coefficient() < 1.0` 且有限。实测（本票注入 A31）：把 `sample_rate * 0.45`
    /// 放宽成 `sample_rate * 1.45` 之后，全量 417 条判据仍全绿 —— 越界的截止频率
    /// 让 `π · fc / fs` 越过 `π/2`，`tan` 翻成负数，`w / (1 + w)` 落进负区间再被
    /// `clamp(0.0, 0.999_99)` 抬成 `0.0`，于是读数变成"滤波器完全打开"，而
    /// `0.0 < 1.0` 与"有限"两条断言都仍然成立。
    ///
    /// 判据：`0.45·fs` 与它之上的四个截止频率必须给出**同一个**系数位型；
    /// 并带非空证明（天花板读数必须**不同于**下界读数）。链路只有 `tan`、除法、
    /// 钳位 ⇒ 超越函数类 ⇒ 只在同一架构内比对位型，⛔ 不与字面常量比。
    #[test]
    fn the_cutoff_ceiling_is_pinned_at_forty_five_percent_of_the_sample_rate() {
        const SR: f32 = 48_000.0;
        let coefficient = |cutoff_hz: f32| {
            let mut filter = LadderFilter::new();
            filter.configure(SR, cutoff_hz, 0.0, 0.0);
            filter.coefficient().to_bits()
        };
        let ceiling = coefficient(SR * 0.45);
        for cutoff_hz in [SR * 0.5, SR * 0.75, SR, SR * 1.45, 1.0e9] {
            assert_eq!(
                coefficient(cutoff_hz),
                ceiling,
                "截止频率 {cutoff_hz} Hz 必须与 0.45·fs 的天花板给出同一个系数"
            );
        }
        // 非空证明：天花板读数**不是**下界读数（否则"同一个"这句话没有内容）。
        assert_ne!(
            ceiling,
            coefficient(1.0),
            "天花板读数与下界读数相同 ⇒ 判据测不出这个边界"
        );
        // 正对照：天花板确实在 (0, 1) 内，不是被钳到 0 或 1。
        // （正浮点数的位型序与数值序同向 ⇒ 可以直接比位型。）
        assert!(
            ceiling > 0.0f32.to_bits() && ceiling < 1.0f32.to_bits(),
            "天花板读数 {ceiling:#010x} 越界"
        );
    }
    // 平台感知（R135／裁决 R24-R25）：本位型比较只在本架构（冻结架构）上有意义，
    // 异平台不上比对绝对值（CI 的 windows 腿只跑非位型部分）。

    /// **判据（重写，可红）**：驱动刻度是"等 dB、底部单位增益、顶部 +36 dB"。
    ///
    /// 量什么：`LadderFilter::drive()`（线性预增益）与 `drive_slope()`（小信号增益）
    /// 的读数；三处用 `20·log10(读数)` 换算成 dB 后与 `旋钮 × 36` 比对（容差 1e-3 dB）。
    ///
    /// 为什么需要它：[`degenerate_configuration_is_clamped`] 用 `drive = 1.0`
    /// 只断言输出有限。实测（本票注入 S08）：旧实现把 `* 0.8` 改成 `* 0.4` 之后，
    /// 全量 417 条判据仍全绿 —— 驱动量被砍掉一半，而没有任何判据读它。
    ///
    /// 这条判据在**本轮改动**（刻度从 `1.0 + 旋钮·0.8` 改成 `10^(旋钮·1.8)`）之后
    /// 仍然守住同一个位置：它钉的是"旋钮 → 增益"这条**映射**，不是某个常数。
    ///
    /// ⚠ **不与字面常量比位型**：链路含 `libm::powf` / `libm::log10f`
    /// ⇒ 超越函数类（[ADR-0001 D32]），按裁决 R24 只做同机容差比较。
    /// 底部是唯一的例外：那里 `drive_gain_for` **短路**返回 `1.0`（不经过 `powf`）
    /// ⇒ IEEE 精确类 ⇒ 硬断言位型。
    #[test]
    fn the_drive_range_is_pinned_to_a_uniform_decibel_scale() {
        let mut filter = LadderFilter::new();
        // 构造期的默认值。
        assert_eq!(filter.drive().to_bits(), 1.0f32.to_bits());
        assert_eq!(filter.drive_slope().to_bits(), 1.0f32.to_bits());
        // 旋钮底部：逐位单位增益（`drive_gain_for` 的短路分支）。
        filter.configure(48_000.0, 1_000.0, 0.0, 0.0);
        assert_eq!(
            filter.drive().to_bits(),
            1.0f32.to_bits(),
            "底部必须是逐位单位增益（`process` 靠 `> 1.0001` 判旁通）"
        );
        // 中间与顶部：等 dB。
        for knob in [0.125f32, 0.25, 0.5, 0.75, 1.0] {
            filter.configure(48_000.0, 1_000.0, 0.0, knob);
            let readback_db = 20.0 * libm::log10f(filter.drive());
            let expected_db = knob * DRIVE_MAX_DB;
            assert!(
                (readback_db - expected_db).abs() < 1e-3,
                "旋钮 {knob}：读回 {readback_db:.4} dB，应为 {expected_db:.1} dB"
            );
        }
        // 顶部就是 `DRIVE_MAX_DB`（36 dB ≈ 63×）：换一个数就得同步改文档里的表。
        filter.configure(48_000.0, 1_000.0, 0.0, 1.0);
        let top_db = 20.0 * libm::log10f(filter.drive());
        assert!((top_db - 36.0).abs() < 1e-3, "顶部刻度漂了：{top_db:.3} dB");
        // 越界与非有限：钳到两端。
        filter.configure(48_000.0, 1_000.0, 0.0, 1.0e9);
        assert_eq!(filter.drive().to_bits(), top_gain_bits());
        filter.configure(48_000.0, 1_000.0, 0.0, -3.0);
        assert_eq!(filter.drive().to_bits(), 1.0f32.to_bits());
        filter.configure(48_000.0, 1_000.0, 0.0, f32::NAN);
        assert_eq!(filter.drive().to_bits(), 1.0f32.to_bits());
        // 非空证明：两端必须真的不同 —— 比的是**两次观测到的读数**，
        // ⛔ 不是两个字面量（编译期恒真、不涉及被测对象 ⇒ 裁决 R69 的**假探针**）。
        filter.configure(48_000.0, 1_000.0, 0.0, 1.0);
        let top = filter.drive();
        filter.configure(48_000.0, 1_000.0, 0.0, 0.0);
        let bottom = filter.drive();
        assert_ne!(
            top.to_bits(),
            bottom.to_bits(),
            "驱动旋钮的两端必须给出不同的读数（{top} vs {bottom}）"
        );
    }

    /// 顶部增益的位型：用**同一函数**在同一台机器上取一次，供越界断言复用。
    fn top_gain_bits() -> u32 {
        let mut filter = LadderFilter::new();
        filter.configure(48_000.0, 1_000.0, 0.0, 1.0);
        filter.drive().to_bits()
    }

    /// **判据（新写，可红）**：驱动真的是失真级 —— 谐波随旋钮单调增长，且
    /// **0.25 峰值的正弦在任何档位下峰值都不变**。
    ///
    /// 量什么：440 Hz、0.25 峰值正弦穿过几乎全开的滤波器（fc = 18 kHz）之后，
    /// 手写加窗 DFT 给出的 2–15 次谐波总能量相对基频（dB），以及时域峰值。
    ///
    /// ## 为什么需要它
    ///
    /// 修前 `drive` 最大只有 `1.8×`：在 0.25 峰值上给出 `tanh(0.45)`，三次谐波
    /// **−31 dB**；在 0.05 峰值的合成器声部上只有 **−57 dB**，也就是
    /// "旋钮拧到底、频谱不动"。而 `LadderFilter` 同时是**合成器唯一的失真级**
    /// （`polysynth` 的声部滤波器）与**通道条唯一的失真级**（`filter_drive`）
    /// ⇒ 这条缺口就是"合成器做不出失真"。旧判据全部只读参数、不读输出频谱
    /// （注入实测：整条驱动级删掉，全量判据仍绿）。
    ///
    /// ## 判据（四条同时成立才算过）
    ///
    /// 1. 零位透明：THD < −70 dB（与 [`is_transparent_below_the_knee`] 同一条门槛）；
    /// 2. 单调：旋钮每上一档，THD 严格增大；
    /// 3. 到顶够脏：`drive = 1.0` 时 THD > −10 dB（≈ 30% 谐波）—— 这是"能当失真器"
    ///    与"只是有点味道"的分界；
    /// 4. 电平自补偿：五档的时域峰值两两相差 < 0.3 dB。
    ///
    /// ⚠ 第 3 条是**这轮改动的存在理由**，修前实测 −31 dB，必红。
    #[test]
    fn drive_actually_distorts_a_sine() {
        let sr = 48_000.0;
        let amplitude = DRIVE_REFERENCE;
        /// 把一段输出做手写加窗 DFT，返回（基频幅度, 2..=15 次谐波总幅度）。
        fn harmonics(out: &[f32], sr: f32) -> (f64, f64) {
            let n = out.len();
            let half = n / 2;
            let mag = |f: f32| {
                let w = core::f32::consts::TAU * f / sr;
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (i, v) in out.iter().enumerate().skip(half) {
                    let win = 0.5
                        - 0.5 * (core::f32::consts::TAU * (i - half) as f32 / half as f32).cos();
                    re += (*v * win) as f64 * (w * i as f32).cos() as f64;
                    im -= (*v * win) as f64 * (w * i as f32).sin() as f64;
                }
                (re * re + im * im).sqrt() / half as f64
            };
            let fundamental = mag(440.0);
            let mut junk = 0.0f64;
            for k in 2..=15 {
                junk += mag(440.0 * k as f32).powi(2);
            }
            (fundamental, junk.sqrt())
        }

        let mut previous_thd = f64::NEG_INFINITY;
        let mut peaks = [0.0f32; 5];
        for (index, knob) in [0.0f32, 0.25, 0.5, 0.75, 1.0].into_iter().enumerate() {
            let mut filter = LadderFilter::new();
            filter.configure(sr, 18_000.0, 0.0, knob);
            let total = 48_000;
            let mut out = Vec::with_capacity(total);
            let mut peak = 0.0f32;
            for i in 0..total {
                let x = (core::f32::consts::TAU * 440.0 * i as f32 / sr).sin() * amplitude;
                let y = filter.process(x);
                if i > total / 2 {
                    peak = peak.max(y.abs());
                }
                out.push(y);
            }
            peaks[index] = peak;
            let (fundamental, junk) = harmonics(&out, sr);
            let thd_db = 20.0 * (junk / fundamental).log10();
            println!("drive {knob:>4} → THD {thd_db:7.2} dB, peak {peak:.4}");
            if knob == 0.0 {
                assert!(
                    thd_db < -70.0,
                    "零位必须透明（THD {thd_db:.1} dB）—— 判据 D3：既有工程逐位不变"
                );
            } else {
                assert!(
                    thd_db > previous_thd,
                    "旋钮 {knob}：THD 没有随驱动增大（{thd_db:.2} vs {previous_thd:.2} dB）"
                );
            }
            previous_thd = thd_db;
        }
        // 到顶够脏。
        assert!(
            previous_thd > -10.0,
            "驱动拧到底仍不像失真器（THD {previous_thd:.1} dB）—— 这正是修前的 −31 dB 缺口"
        );
        // 电平自补偿：参考幅度的正弦，峰值不随驱动变化。
        let loudest = peaks.iter().fold(0.0f32, |m, v| m.max(*v));
        let quietest = peaks.iter().fold(f32::INFINITY, |m, v| m.min(*v));
        let spread = 20.0 * libm::log10f(loudest / quietest);
        assert!(
            spread < 0.3,
            "驱动改变了电平（峰值 {quietest:.4}…{loudest:.4}，跨度 {spread:.2} dB）"
        );
    }

    #[test]
    fn process_block_matches_sample_by_sample() {
        let mut blockwise = LadderFilter::new();
        blockwise.configure(48_000.0, 1_200.0, 0.6, 0.4);
        let mut single = LadderFilter::new();
        single.configure(48_000.0, 1_200.0, 0.6, 0.4);
        let mut buffer: Vec<f32> = (0..128)
            .map(|i| (core::f32::consts::TAU * 300.0 * i as f32 / 48_000.0).sin())
            .collect();
        let expected: Vec<f32> = buffer.iter().map(|x| single.process(*x)).collect();
        blockwise.process_block(&mut buffer);
        assert_eq!(buffer, expected);
    }
    // 平台感知（R135／裁决 R24-R25）：本位型比较只在本架构（冻结架构）上有意义，
    // 异平台不上比对绝对值（CI 的 windows 腿只跑非位型部分）。

    /// **判据（新写，可红）**：截止频率天花板是 `0.45 · fs` 这个**比例**本身。
    ///
    /// 量什么：`coefficient()` 的 `f32` 位型（三处）。
    ///
    /// 既有判据只断言"`0.45 · fs` 与更大的请求给出**同一个**位型" —— 把比例改成
    /// `0.40` 时所有越界请求仍被钳到同一个点 ⇒ 那条判据照样绿（注入实测 0.45→0.40
    /// **全绿**）。本判据补上另一半：天花板**之下**（`0.44 · fs`）必须仍然改变系数
    /// ⇒ 比例本身被钉住。三处比较都在同一台机器的同一次运行内 ⇒ 与 `tan` 的跨架构
    /// 差异无关（裁决 R24）。
    #[test]
    fn the_cutoff_ceiling_ratio_is_pinned_by_a_literal() {
        let mut filter = LadderFilter::new();
        filter.configure(48_000.0, 48_000.0 * 0.45, 0.0, 0.0);
        let at_ceiling = filter.coefficient();
        filter.configure(48_000.0, 1.0e9, 0.0, 0.0);
        assert_eq!(
            filter.coefficient().to_bits(),
            at_ceiling.to_bits(),
            "天花板之上的请求必须与 0.45·fs 给出同一位型"
        );
        filter.configure(48_000.0, 48_000.0 * 0.44, 0.0, 0.0);
        assert_ne!(
            filter.coefficient().to_bits(),
            at_ceiling.to_bits(),
            "0.44·fs 必须给出与 0.45·fs 不同的系数（否则天花板比例不是 0.45）"
        );
        assert!(
            at_ceiling > 0.0 && at_ceiling < 1.0,
            "天花板处的单极点系数必须落在 (0, 1) 内：{at_ceiling}"
        );
    }
    // 平台感知（R135／裁决 R24-R25）：本位型比较只在本架构（冻结架构）上有意义，
    // 异平台不上比对绝对值（CI 的 windows 腿只跑非位型部分）。

    /// **判据（新写，可红）**：谐振满量程是字面量 `3.9`（旋钮 `1.0` 给出它）。
    ///
    /// 量什么：`feedback()` 的 `f32` 位型（满量程、半量程、越界三处）。
    ///
    /// 既有判据只测"谐振会抬起截止点附近的增益"这类**相对**性质，对满量程的绝对
    /// 刻度不敏感。注入实测：`resonance.clamp(0.0, 1.0) * 3.9` 改成 `* 3.0`
    /// ⇒ 既有全量判据**全绿** ⇒ 本判据变红。§`full_resonance_stays_bounded`
    /// 仍然绿，因为 3.0 也有界 —— 那正是这条判据要补的位置。
    #[test]
    fn the_full_resonance_feedback_is_pinned_by_a_literal() {
        let mut filter = LadderFilter::new();
        filter.configure(48_000.0, 1_000.0, 1.0, 0.0);
        assert_eq!(filter.feedback().to_bits(), 3.9f32.to_bits());
        filter.configure(48_000.0, 1_000.0, 0.5, 0.0);
        assert_eq!(filter.feedback().to_bits(), 1.95f32.to_bits());
        for over in [2.0f32, 1.0e9, f32::NAN, f32::INFINITY] {
            filter.configure(48_000.0, 1_000.0, over, 0.0);
            assert!(
                filter.feedback() <= 3.9,
                "谐振旋钮 {over} 必须钳到满量程（实测 {}）",
                filter.feedback()
            );
        }
    }

    /// **判据（新写，可红）**：饱和拐点由字面量 `0.7` 从**两侧**钉住 —— 拐点以下
    /// （含拐点本身）逐位恒等，拐点以上立刻开始塑形。
    ///
    /// 量什么：`bounded_saturate` 在 5 个拐点以下取值上的 `f32` 位型，以及 5 个拐点
    /// 以上取值的幅度是否**严格变小**。
    ///
    /// 拐点常量只在"拐点之上"生效，而既有判据 `is_transparent_below_the_knee` 用的
    /// 幅度全在拐点之下，且只测谐波比例（相对量）⇒ 拐点改成 `0.5` 或 `0.8` 都
    /// **全绿**（注入实测两次都绿）。本判据两侧同时钉：改小 ⇒ 拐点以下的逐位恒等
    /// 失败；改大 ⇒ 拐点以上的"严格变小"失败。`pade_tanh` 是代数式（无超越函数），
    /// 且全部断言在同一台机器上比较同一函数的输出 ⇒ 跨架构无关。
    #[test]
    fn the_saturation_knee_is_pinned_from_both_sides() {
        for sample in [0.0f32, 0.1, 0.5, 0.7, -0.7] {
            assert_eq!(
                bounded_saturate(sample).to_bits(),
                sample.to_bits(),
                "拐点以下（含拐点本身）必须逐位恒等：{sample}"
            );
        }
        for sample in [0.71f32, 0.8, 1.0, -0.71, -1.0] {
            let out = bounded_saturate(sample);
            assert!(
                out.abs() < sample.abs(),
                "拐点以上 {sample} 必须被塑形，实际 {out}"
            );
            assert!(out.is_finite() && out.abs() < 1.0, "饱和输出越界：{out}");
        }
    }
}
