//! 四极谐振低通（TPT / 零延迟反馈梯形滤波器）。[ARCH-DSP-001] [ARCH-RT-003]

use crate::math::{finite_or_zero, pade_saturate, pade_tanh, sanitise_sample_rate};

/// 输出级的软饱和拐点：以下**完全线性**，以上平滑饱和，最多到 1.0。
const SOFT_KNEE: f32 = 0.7;

/// 输出微调。被替换掉的 vendored 梯形滤波器通带增益是 0.5，所有既有音色都是
const PASSBAND_TRIM: f32 = 1.0;

/// 驱动旋钮拧到底时的预增益（dB）。**36 dB ≈ 63×**。
const DRIVE_MAX_DB: f32 = 36.0;

/// 驱动级自补偿的**参考幅度**：0.25（≈ −12 dBFS）。
const DRIVE_REFERENCE: f32 = 0.25;

/// 驱动旋钮 → 线性预增益。
#[inline]
#[must_use]
fn drive_gain_for(knob: f32) -> f32 {
    let knob = if knob.is_finite() {
        knob.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if knob <= 0.0 {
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

/// [`pade_saturate`] 在 `|x| = 3` 处的原函数值：`0.5 + (4/3)·ln(4)`。
const PADE_AD_BOUND: f32 = 2.348_392_5;

/// [`pade_saturate`] 的闭式原函数 `F(x) = ∫₀ˣ pade_saturate(t) dt`（偶函数、C² 连续、无溢出）。
#[inline]
fn pade_saturate_antiderivative(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 3.0 {
        let x2 = ax * ax;
        x2 * (1.0 / 18.0) + (4.0 / 3.0) * libm::logf(1.0 + x2 * (1.0 / 3.0))
    } else {
        PADE_AD_BOUND + (ax - 3.0)
    }
}

/// 一阶 ADAA（Antiderivative Anti-Aliasing）驱动饱和：在零延迟下抑制高驱动混叠。
#[inline]
fn adaa_pade_saturate(x: f32, prev_x: &mut f32, prev_ad: &mut f32) -> f32 {
    let ad = pade_saturate_antiderivative(x);
    let diff = x - *prev_x;
    let out = if diff.abs() > 1.0e-5 {
        (ad - *prev_ad) / diff
    } else {
        pade_saturate(0.5 * (x + *prev_x))
    };
    *prev_x = x;
    *prev_ad = ad;
    out
}

/// 11 阶椭圆多相全通半带 IIR（2× 上/下采样共用系数，阻带衰减 > 85 dB，零分配且 `Copy`）。
#[derive(Clone, Copy, Debug)]
struct HalfbandIir2x {
    ap0: [f32; 3],
    ap1: [f32; 2],
}

impl HalfbandIir2x {
    const C0: [f32; 3] = [0.056_185_01, 0.408_017_34, 0.867_025_8];
    const C1: [f32; 2] = [0.205_842_2, 0.629_913_4];

    const fn new() -> Self {
        Self {
            ap0: [0.0; 3],
            ap1: [0.0; 2],
        }
    }

    #[inline]
    fn is_zero(&self) -> bool {
        self.ap0 == [0.0; 3] && self.ap1 == [0.0; 2]
    }

    #[inline]
    fn eq_state(&self, other: &Self) -> bool {
        self.ap0 == other.ap0 && self.ap1 == other.ap1
    }

    #[inline]
    fn reset(&mut self) {
        self.ap0 = [0.0; 3];
        self.ap1 = [0.0; 2];
    }

    #[inline]
    fn run_branch0(state: &mut [f32; 3], mut x: f32) -> f32 {
        for (st, &c) in state.iter_mut().zip(Self::C0.iter()) {
            let y = c * x + *st;
            let next = x - c * y;
            *st = if next.abs() < DENORMAL_FLOOR {
                0.0
            } else {
                next
            };
            x = y;
        }
        x
    }

    #[inline]
    fn run_branch1(state: &mut [f32; 2], mut x: f32) -> f32 {
        for (st, &c) in state.iter_mut().zip(Self::C1.iter()) {
            let y = c * x + *st;
            let next = x - c * y;
            *st = if next.abs() < DENORMAL_FLOOR {
                0.0
            } else {
                next
            };
            x = y;
        }
        x
    }

    /// 1× → 2× 上采样：`[A0(x), A1(x)]`。
    #[inline]
    fn upsample(&mut self, x: f32) -> (f32, f32) {
        let s0 = Self::run_branch0(&mut self.ap0, x);
        let s1 = Self::run_branch1(&mut self.ap1, x);
        (s0, s1)
    }

    /// 2× → 1× 下采样：`0.5 * (A0(s1) + A1(s0))`（`s0` 相对 `s1` 滞后 1 采样，对应 `z^-1`）。
    #[inline]
    fn downsample(&mut self, s0: f32, s1: f32) -> f32 {
        let a0 = Self::run_branch0(&mut self.ap0, s1);
        let a1 = Self::run_branch1(&mut self.ap1, s0);
        0.5 * (a0 + a1)
    }
}

/// 驱动级 2× 过采样 + 一阶 ADAA 饱和器（仅在 `drive > 1.0001` 时启用，零分配且 `Copy`）。
#[derive(Clone, Copy, Debug)]
struct DriveStage2x {
    up: HalfbandIir2x,
    down: HalfbandIir2x,
    prev_x: f32,
    prev_ad: f32,
}

impl DriveStage2x {
    const fn new() -> Self {
        Self {
            up: HalfbandIir2x::new(),
            down: HalfbandIir2x::new(),
            prev_x: 0.0,
            prev_ad: 0.0,
        }
    }

    #[inline]
    fn is_zero(&self) -> bool {
        self.up.is_zero() && self.down.is_zero() && self.prev_x == 0.0 && self.prev_ad == 0.0
    }

    #[inline]
    fn eq_state(&self, other: &Self) -> bool {
        self.up.eq_state(&other.up)
            && self.down.eq_state(&other.down)
            && self.prev_x == other.prev_x
            && self.prev_ad == other.prev_ad
    }

    #[inline]
    fn reset(&mut self) {
        self.up.reset();
        self.down.reset();
        self.prev_x = 0.0;
        self.prev_ad = 0.0;
    }

    #[inline]
    fn process(&mut self, input: f32, drive: f32, makeup: f32) -> f32 {
        let (u0, u1) = self.up.upsample(input);
        let y0 = adaa_pade_saturate(u0 * drive, &mut self.prev_x, &mut self.prev_ad);
        let y1 = adaa_pade_saturate(u1 * drive, &mut self.prev_x, &mut self.prev_ad);
        self.down.downsample(y0, y1) * makeup
    }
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
    /// 驱动级 2× 过采样 + 一阶 ADAA 饱和状态。
    drive_stage: DriveStage2x,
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
            drive_stage: DriveStage2x::new(),
        }
    }

    /// 四级积分器状态是否全为零（用于通道条重入静音快速路径）。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.state.iter().all(|&x| x == 0.0) && self.drive_stage.is_zero()
    }

    /// 两个滤波器实例的四级积分器状态是否逐位一致（供单声道通道条同步 L/R 滤波）。
    #[inline]
    pub(crate) fn state_eq(&self, other: &Self) -> bool {
        self.state == other.state && self.drive_stage.eq_state(&other.drive_stage)
    }

    /// 复制四级积分器状态（供单声道通道条复用左声道滤波计算）。
    #[inline]
    pub(crate) fn copy_state_from(&mut self, other: &Self) {
        self.state = other.state;
        self.drive_stage = other.drive_stage;
    }

    /// 清空状态（换音符/复位）。
    pub fn reset(&mut self) {
        self.state = [0.0; 4];
        self.drive_stage.reset();
    }

    /// 配置：`cutoff_hz` 单位 Hz，`resonance` / `drive` 都是 0..1 的旋钮值。
    pub fn configure(&mut self, sample_rate: f32, cutoff_hz: f32, resonance: f32, drive: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let cutoff_hz = if cutoff_hz.is_finite() {
            cutoff_hz.clamp(20.0, sample_rate * 0.45)
        } else {
            sample_rate * 0.45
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

    /// 复用同参数声道的滤波系数（保留本声道积分器状态，免重复算 `tanf`/`powf`）。
    pub(crate) fn copy_coeffs_from(&mut self, other: &Self) {
        self.coeff = other.coeff;
        self.feedback = other.feedback;
        self.drive = other.drive;
        self.makeup = other.makeup;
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
    #[must_use]
    pub const fn drive(&self) -> f32 {
        self.drive
    }

    /// 驱动级的**小信号增益**（`预增益 × 补偿`）—— 即波形过零点处的斜率。
    #[must_use]
    pub const fn drive_slope(&self) -> f32 {
        self.drive * self.makeup
    }

    /// 处理一个样本。
    #[inline]
    pub fn process(&mut self, input: f32) -> f32 {
        let g = self.coeff;
        let input = finite_or_zero(input);
        let x = if self.drive > 1.0001 {
            self.drive_stage.process(input, self.drive, self.makeup)
        } else {
            input
        };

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
        bounded_saturate(v) * PASSBAND_TRIM
    }

    /// 无谐振、单位驱动专用单样本快速路径（`feedback == 0.0 && drive <= 1.0001`，与 [`Self::process`] 逐位一致）。
    #[inline(always)]
    pub(crate) fn process_zero_fb_unity_drive(&mut self, input: f32) -> f32 {
        let g = self.coeff;
        let x = finite_or_zero(input);
        let one_minus_g = 1.0 - g;
        let mut st = self.state;
        let b0 = one_minus_g * st[0];
        let b1 = one_minus_g * st[1];
        let b2 = one_minus_g * st[2];
        let b3 = one_minus_g * st[3];
        let y0 = g * x + b0;
        st[0] = 2.0 * y0 - st[0];
        let y1 = g * y0 + b1;
        st[1] = 2.0 * y1 - st[1];
        let y2 = g * y1 + b2;
        st[2] = 2.0 * y2 - st[2];
        let v = g * y2 + b3;
        st[3] = 2.0 * v - st[3];
        self.state = st;
        self.flush_denormals();
        bounded_saturate(v) * PASSBAND_TRIM
    }

    /// 渲染一个块（引擎使用的块 ABI，原地）。
    pub fn process_block(&mut self, buffer: &mut [f32]) {
        if self.is_state_zero() && buffer.iter().all(|&s| s.to_bits() == 0) {
            return;
        }
        let g = self.coeff;
        let one_minus_g = 1.0 - g;
        let feedback = self.feedback;
        let drive = self.drive;
        let makeup = self.makeup;
        let drive_active = drive > 1.0001;
        let mut st = self.state;
        if feedback == 0.0 && !drive_active {
            for sample in buffer.iter_mut() {
                let x = finite_or_zero(*sample);
                let b0 = one_minus_g * st[0];
                let b1 = one_minus_g * st[1];
                let b2 = one_minus_g * st[2];
                let b3 = one_minus_g * st[3];
                let y0 = g * x + b0;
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
        } else {
            let g2 = g * g;
            let g3 = g2 * g;
            let g4 = g3 * g;
            let inv_denom = 1.0 / (1.0 + feedback * g4);
            let mut drive_stage = self.drive_stage;
            for sample in buffer.iter_mut() {
                let input = finite_or_zero(*sample);
                let x = if drive_active {
                    drive_stage.process(input, drive, makeup)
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
            self.drive_stage = drive_stage;
        }
        self.state = st;
    }

    /// 立体声同参数块处理（供 `ChannelStrip` 使用，与逐帧调用 `process` 逐位等价）。
    pub(crate) fn process_stereo_block(
        left_f: &mut Self,
        right_f: &mut Self,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let g = left_f.coeff;
        let one_minus_g = 1.0 - g;
        let feedback = left_f.feedback;
        let drive = left_f.drive;
        let makeup = left_f.makeup;
        let drive_active = drive > 1.0001;
        let mut sl = left_f.state;
        let mut sr = right_f.state;

        if feedback == 0.0 && !drive_active {
            for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                let xl = finite_or_zero(*l_slot);
                let xr = finite_or_zero(*r_slot);

                let lb0 = one_minus_g * sl[0];
                let lb1 = one_minus_g * sl[1];
                let lb2 = one_minus_g * sl[2];
                let lb3 = one_minus_g * sl[3];
                let ly0 = g * xl + lb0;
                sl[0] = 2.0 * ly0 - sl[0];
                let ly1 = g * ly0 + lb1;
                sl[1] = 2.0 * ly1 - sl[1];
                let ly2 = g * ly1 + lb2;
                sl[2] = 2.0 * ly2 - sl[2];
                let ly3 = g * ly2 + lb3;
                sl[3] = 2.0 * ly3 - sl[3];
                if sl[0].abs() < DENORMAL_FLOOR
                    && sl[1].abs() < DENORMAL_FLOOR
                    && sl[2].abs() < DENORMAL_FLOOR
                    && sl[3].abs() < DENORMAL_FLOOR
                {
                    sl = [0.0; 4];
                }
                *l_slot = bounded_saturate(ly3) * PASSBAND_TRIM;

                let rb0 = one_minus_g * sr[0];
                let rb1 = one_minus_g * sr[1];
                let rb2 = one_minus_g * sr[2];
                let rb3 = one_minus_g * sr[3];
                let ry0 = g * xr + rb0;
                sr[0] = 2.0 * ry0 - sr[0];
                let ry1 = g * ry0 + rb1;
                sr[1] = 2.0 * ry1 - sr[1];
                let ry2 = g * ry1 + rb2;
                sr[2] = 2.0 * ry2 - sr[2];
                let ry3 = g * ry2 + rb3;
                sr[3] = 2.0 * ry3 - sr[3];
                if sr[0].abs() < DENORMAL_FLOOR
                    && sr[1].abs() < DENORMAL_FLOOR
                    && sr[2].abs() < DENORMAL_FLOOR
                    && sr[3].abs() < DENORMAL_FLOOR
                {
                    sr = [0.0; 4];
                }
                *r_slot = bounded_saturate(ry3) * PASSBAND_TRIM;
            }
        } else {
            let g2 = g * g;
            let g3 = g2 * g;
            let g4 = g3 * g;
            let denom = 1.0 + feedback * g4;
            let mut drive_l = left_f.drive_stage;
            let mut drive_r = right_f.drive_stage;
            for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                let in_l = finite_or_zero(*l_slot);
                let in_r = finite_or_zero(*r_slot);
                let xl = if drive_active {
                    drive_l.process(in_l, drive, makeup)
                } else {
                    in_l
                };
                let xr = if drive_active {
                    drive_r.process(in_r, drive, makeup)
                } else {
                    in_r
                };

                let lb0 = one_minus_g * sl[0];
                let lb1 = one_minus_g * sl[1];
                let lb2 = one_minus_g * sl[2];
                let lb3 = one_minus_g * sl[3];
                let lu = if feedback == 0.0 {
                    xl
                } else {
                    let state_sum = g3 * lb0 + g2 * lb1 + g * lb2 + lb3;
                    (xl - feedback * state_sum) / denom
                };
                let ly0 = g * lu + lb0;
                sl[0] = 2.0 * ly0 - sl[0];
                let ly1 = g * ly0 + lb1;
                sl[1] = 2.0 * ly1 - sl[1];
                let ly2 = g * ly1 + lb2;
                sl[2] = 2.0 * ly2 - sl[2];
                let ly3 = g * ly2 + lb3;
                sl[3] = 2.0 * ly3 - sl[3];
                if sl[0].abs() < DENORMAL_FLOOR
                    && sl[1].abs() < DENORMAL_FLOOR
                    && sl[2].abs() < DENORMAL_FLOOR
                    && sl[3].abs() < DENORMAL_FLOOR
                {
                    sl = [0.0; 4];
                }
                *l_slot = bounded_saturate(ly3) * PASSBAND_TRIM;

                let rb0 = one_minus_g * sr[0];
                let rb1 = one_minus_g * sr[1];
                let rb2 = one_minus_g * sr[2];
                let rb3 = one_minus_g * sr[3];
                let ru = if feedback == 0.0 {
                    xr
                } else {
                    let state_sum = g3 * rb0 + g2 * rb1 + g * rb2 + rb3;
                    (xr - feedback * state_sum) / denom
                };
                let ry0 = g * ru + rb0;
                sr[0] = 2.0 * ry0 - sr[0];
                let ry1 = g * ry0 + rb1;
                sr[1] = 2.0 * ry1 - sr[1];
                let ry2 = g * ry1 + rb2;
                sr[2] = 2.0 * ry2 - sr[2];
                let ry3 = g * ry2 + rb3;
                sr[3] = 2.0 * ry3 - sr[3];
                if sr[0].abs() < DENORMAL_FLOOR
                    && sr[1].abs() < DENORMAL_FLOOR
                    && sr[2].abs() < DENORMAL_FLOOR
                    && sr[3].abs() < DENORMAL_FLOOR
                {
                    sr = [0.0; 4];
                }
                *r_slot = bounded_saturate(ry3) * PASSBAND_TRIM;
            }
            left_f.drive_stage = drive_l;
            right_f.drive_stage = drive_r;
        }

        left_f.state = sl;
        right_f.state = sr;
    }

    /// 与逐样本 [`Self::process`] **逐位一致**的单声道块处理（寄存器驻留四级状态与系数）。
    #[inline]
    pub(crate) fn process_block_exact(&mut self, buffer: &mut [f32]) {
        if self.is_state_zero() && buffer.iter().all(|&s| s.to_bits() == 0) {
            return;
        }
        let drive_active = self.drive > 1.0001;
        let resonant = self.feedback != 0.0;
        match (drive_active, resonant) {
            (false, false) => self.process_exact_in_place::<false, false>(buffer),
            (true, false) => self.process_exact_in_place::<true, false>(buffer),
            (false, true) => self.process_exact_in_place::<false, true>(buffer),
            (true, true) => self.process_exact_in_place::<true, true>(buffer),
        }
    }

    /// 与逐样本 `*dst += self.process(*src)` **逐位一致**的块级滤波累加（供 `PolySynth` 声部复用）。
    #[inline]
    pub(crate) fn process_block_exact_add(&mut self, src: &[f32], dst: &mut [f32]) {
        let drive_active = self.drive > 1.0001;
        let resonant = self.feedback != 0.0;
        match (drive_active, resonant) {
            (false, false) => self.process_exact_add_kernel::<false, false>(src, dst),
            (true, false) => self.process_exact_add_kernel::<true, false>(src, dst),
            (false, true) => self.process_exact_add_kernel::<false, true>(src, dst),
            (true, true) => self.process_exact_add_kernel::<true, true>(src, dst),
        }
    }

    #[inline]
    fn process_exact_in_place<const DRIVE: bool, const RESONANT: bool>(
        &mut self,
        buffer: &mut [f32],
    ) {
        let g = self.coeff;
        let one_minus_g = 1.0 - g;
        let feedback = self.feedback;
        let drive = self.drive;
        let makeup = self.makeup;
        let g2 = g * g;
        let g3 = g2 * g;
        let g4 = g3 * g;
        let denom = 1.0 + feedback * g4;
        let mut st = self.state;
        let mut drive_stage = self.drive_stage;

        for sample in buffer.iter_mut() {
            let input = finite_or_zero(*sample);
            let x = if DRIVE {
                drive_stage.process(input, drive, makeup)
            } else {
                input
            };
            let b0 = one_minus_g * st[0];
            let b1 = one_minus_g * st[1];
            let b2 = one_minus_g * st[2];
            let b3 = one_minus_g * st[3];
            let u = if RESONANT {
                let state_sum = g3 * b0 + g2 * b1 + g * b2 + b3;
                (x - feedback * state_sum) / denom
            } else {
                x
            };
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
        if DRIVE {
            self.drive_stage = drive_stage;
        }
    }

    #[inline]
    fn process_exact_add_kernel<const DRIVE: bool, const RESONANT: bool>(
        &mut self,
        src: &[f32],
        dst: &mut [f32],
    ) {
        let g = self.coeff;
        let one_minus_g = 1.0 - g;
        let feedback = self.feedback;
        let drive = self.drive;
        let makeup = self.makeup;
        let g2 = g * g;
        let g3 = g2 * g;
        let g4 = g3 * g;
        let denom = 1.0 + feedback * g4;
        let mut st = self.state;
        let mut drive_stage = self.drive_stage;

        for (&raw, out_slot) in src.iter().zip(dst.iter_mut()) {
            let input = finite_or_zero(raw);
            let x = if DRIVE {
                drive_stage.process(input, drive, makeup)
            } else {
                input
            };
            let b0 = one_minus_g * st[0];
            let b1 = one_minus_g * st[1];
            let b2 = one_minus_g * st[2];
            let b3 = one_minus_g * st[3];
            let u = if RESONANT {
                let state_sum = g3 * b0 + g2 * b1 + g * b2 + b3;
                (x - feedback * state_sum) / denom
            } else {
                x
            };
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
            *out_slot += bounded_saturate(y3) * PASSBAND_TRIM;
        }
        self.state = st;
        if DRIVE {
            self.drive_stage = drive_stage;
        }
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
mod adaa_tests {
    use super::*;

    #[test]
    fn adaa_antiderivative_derivative_matches_pade_saturate() {
        let eps = 1.0e-3_f32;
        for step in -60..=60 {
            let x = step as f32 * 0.1;
            let numerical = (pade_saturate_antiderivative(x + eps)
                - pade_saturate_antiderivative(x - eps))
                / (2.0 * eps);
            let exact = pade_saturate(x);
            assert!(
                (numerical - exact).abs() < 2.0e-3,
                "x={x}: numerical={numerical} vs exact={exact}"
            );
        }
    }

    #[test]
    fn adaa_reduces_high_drive_aliasing_and_stays_bit_exact_across_paths() {
        let sr = 48_000.0_f32;
        let n = 4096;
        // 3.1 kHz sine driven at 32 dB: odd harmonics fold back heavily without ADAA.
        let freq = 3100.0_f32;
        let input: Vec<f32> = (0..n)
            .map(|i| 0.5 * (core::f32::consts::TAU * freq * i as f32 / sr).sin())
            .collect();

        let drive_gain = drive_gain_for(0.9);
        let makeup = drive_makeup_for(drive_gain);
        let raw_out: Vec<f32> = input
            .iter()
            .map(|&s| pade_saturate(s * drive_gain) * makeup)
            .collect();
        let mut px = 0.0_f32;
        let mut pad = 0.0_f32;
        let adaa_out: Vec<f32> = input
            .iter()
            .map(|&s| adaa_pade_saturate(s * drive_gain, &mut px, &mut pad) * makeup)
            .collect();

        // Measure non-harmonic (aliased) energy at 1400 Hz (48000 - 15*3100 = 1500 Hz, 17*3100 - 48000 = 4700 Hz).
        let probe_power = |buf: &[f32], f: f32| -> f32 {
            let mut re = 0.0_f32;
            let mut im = 0.0_f32;
            for (i, &s) in buf[512..].iter().enumerate() {
                let ph = core::f32::consts::TAU * f * i as f32 / sr;
                re += s * ph.cos();
                im += s * ph.sin();
            }
            (re * re + im * im).sqrt() / (buf.len() - 512) as f32
        };
        let raw_alias = probe_power(&raw_out, 1500.0) + probe_power(&raw_out, 4700.0);
        let adaa_alias = probe_power(&adaa_out, 1500.0) + probe_power(&adaa_out, 4700.0);
        assert!(
            adaa_alias < raw_alias * 0.5,
            "ADAA 应显著抑制高驱动折返混叠：raw={raw_alias:.5}, adaa={adaa_alias:.5}"
        );

        // Verify scalar process() == process_block_exact() bit-for-bit.
        let mut f_scalar = LadderFilter::new();
        f_scalar.configure(sr, 4000.0, 0.7, 0.9);
        let scalar_out: Vec<f32> = input.iter().map(|&s| f_scalar.process(s)).collect();

        let mut f_block = LadderFilter::new();
        f_block.configure(sr, 4000.0, 0.7, 0.9);
        let mut block_out = input.clone();
        f_block.process_block_exact(&mut block_out);

        assert_eq!(
            scalar_out, block_out,
            "process 与 process_block_exact 必须逐位一致"
        );
    }

    #[test]
    fn oversampled_drive_suppresses_high_frequency_folded_aliasing() {
        let sr = 48_000.0_f32;
        let n = 16_384;
        let mut flt = LadderFilter::new();
        flt.configure(sr, 18_000.0, 0.1, 1.0);
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let x = 0.6 * (core::f32::consts::TAU * 7000.0 * i as f32 / sr).sin();
            out.push(flt.process(x));
        }
        let dft_db = |freq_hz: f32| -> f32 {
            let slice = &out[4096..];
            let m = slice.len();
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            let w = core::f64::consts::TAU * f64::from(freq_hz) / f64::from(sr);
            for (i, &v) in slice.iter().enumerate() {
                let win = 0.5 - 0.5 * (core::f64::consts::TAU * i as f64 / m as f64).cos();
                let a = w * i as f64;
                re += f64::from(v) * win * a.cos();
                im -= f64::from(v) * win * a.sin();
            }
            let mag = (re * re + im * im).sqrt() * 4.0 / m as f64;
            20.0 * (mag as f32).max(1e-12).log10()
        };
        let fund = dft_db(7000.0);
        let folded_5th = dft_db(13_000.0); // 35 kHz folded to 13 kHz
        let folded_7th = dft_db(1_000.0); // 49 kHz folded to 1 kHz
        assert!(
            folded_5th - fund < -55.0,
            "2x 过采样驱动应强烈抑制 13kHz 折返混叠：fund={fund:.1} dB, 13k={folded_5th:.1} dB"
        );
        assert!(
            folded_7th - fund < -55.0,
            "2x 过采样驱动应强烈抑制 1kHz 折返混叠：fund={fund:.1} dB, 1k={folded_7th:.1} dB"
        );
    }

    #[test]
    fn non_finite_cutoff_defaults_to_transparent_upper_bound() {
        let mut flt_nan = LadderFilter::new();
        flt_nan.configure(48_000.0, f32::NAN, 0.0, 0.0);
        let mut flt_open = LadderFilter::new();
        flt_open.configure(48_000.0, 48_000.0 * 0.45, 0.0, 0.0);
        assert_eq!(flt_nan.coefficient(), flt_open.coefficient());
    }
}
