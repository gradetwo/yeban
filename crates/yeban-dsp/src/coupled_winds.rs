//! 基于三大统一物理建模内核的中国传统吹管乐器实时引擎（零堆分配、`#![forbid(unsafe_code)]`、严格无源有界）：
//!
//! 1. **内核 A — [`JetCylindricalBore`]（射流-圆柱开管内核）**：
//!    - [`CoupledDiziEngine`]（竹笛）：圆柱开管 + 笛脑闭端短腔 + 环路内三端口离散梯度能量守恒 Duffing 笛膜（`2x` 全通多相半带过采样）+ $\sqrt{\omega}$ 粘热边界层滤波 + 4 技法端口（风门/舌吐/花舌/打音）。
//!    - [`CoupledDongxiaoEngine`]（洞箫）：无笛脑 + 高吹口串联声惯量 + 厚软射流 + 吹口串联周期平稳 $\text{sech}^2$ 丝绒气声（经管腔声导纳自然梳状塑形）+ 腹震音风门顺应联动。
//! 2. **内核 B — [`ValveTaperedBore`]（阀门-变截面锥管内核）**：
//!    - [`CoupledSuonaEngine`]（唢呐）：主球面波延迟线 + 锥顶并联声惯量零延迟联立（$\kappa_{\text{apex}}=1/x_0\ge 0$）+ 芯子-木杆二端口散射结 + `2x` 过采样平滑单边打片二阶双簧 + 上游口腔电抗（支撑 $\pm 300\text{ cents}$ 哭腔压音）+ 音孔晶格/铜碗双工互补分频辐射。
//! 3. **内核 C — [`JetHelmholtzVessel`]（射流-多指孔赫姆霍兹卵腔内核）**：
//!    - [`CoupledXunEngine`]（陶埙）：8 指孔并联声导纳赫姆霍兹主腔 + 3 阶三维非谐陶腔 Tustin 旋转振子 + 吹口非线性涡流脱落阻尼 + 俯吹/仰吹单一控制量联动 + 起音直流排挤气团 + 跨调性 $\lambda$ 几何缩放。
//!
//! 同时提供面向 CMA-ES 标定的 **0.05 ms 解析无源红线与小信号 Hopf 分岔起振预筛器**（[`prescreen_suona`]、[`prescreen_xun`]、[`prescreen_dizi`]、[`prescreen_dongxiao`]）。

use core::f32::consts::PI;

const TWO_PI: f32 = 2.0 * PI;
const SPEED_OF_SOUND: f32 = 343.0;
const MAX_BORE_DELAY: usize = 1024;
const MAX_JET_DELAY: usize = 512;
const MAX_CORK_DELAY: usize = 128;
const MAX_BELL_DELAY: usize = 256;

// ============================================================================
// 基础零堆无源 DSP 原语
// ============================================================================

/// 确定性 Xorshift32 伪随机数发生器（用于气声涡旋激励）。
#[derive(Clone, Copy)]
struct WindRng {
    state: u32,
}

impl WindRng {
    fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 0xA3C5_9E17 } else { seed },
        }
    }

    #[inline(always)]
    fn next_bipolar(&mut self) -> f32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        // 映射到 [-1.0, 1.0]
        ((x >> 8) as f32) * (2.0 / 16_777_216.0) - 1.0
    }
}

/// 严格无源一阶 Thiran 全通分数延迟线（零堆分配）。
#[derive(Clone)]
struct FracDelayLine<const N: usize> {
    buf: [f32; N],
    write_idx: usize,
    ap_x1: f32,
    ap_y1: f32,
}

impl<const N: usize> FracDelayLine<N> {
    fn new() -> Self {
        Self {
            buf: [0.0; N],
            write_idx: 0,
            ap_x1: 0.0,
            ap_y1: 0.0,
        }
    }

    fn reset(&mut self) {
        self.buf = [0.0; N];
        self.write_idx = 0;
        self.ap_x1 = 0.0;
        self.ap_y1 = 0.0;
    }

    #[inline(always)]
    fn push(&mut self, x: f32) {
        self.buf[self.write_idx] = x;
        self.write_idx += 1;
        if self.write_idx >= N {
            self.write_idx = 0;
        }
    }

    /// 读取严格无源分数延迟 `delay`（范围 `[1.2, N - 3]`）。
    #[inline(always)]
    fn read(&mut self, delay: f32) -> f32 {
        let d = delay.clamp(1.2, (N - 3) as f32);
        // 使全通小数部分落在 [0.2, 1.2]，保证 |a| <= 0.67，全频严格单位增益
        let mut int_d = libm::floorf(d - 0.2) as usize;
        if int_d < 1 {
            int_d = 1;
        }
        let frac = (d - int_d as f32).clamp(0.15, 1.25);
        let a = (1.0 - frac) / (1.0 + frac);
        let read_idx = (self.write_idx + N - int_d) % N;
        let x = self.buf[read_idx];
        let y = a * (x - self.ap_y1) + self.ap_x1;
        self.ap_x1 = x;
        self.ap_y1 = y;
        y
    }

    /// 线性插值读取（用于时变射流对流延迟，避免延迟快速变化产生全通瞬态跳变）。
    #[inline(always)]
    fn read_linear(&self, delay: f32) -> f32 {
        let d = delay.clamp(1.0, (N - 2) as f32);
        let i0 = libm::floorf(d) as usize;
        let frac = d - i0 as f32;
        let idx0 = (self.write_idx + N - i0) % N;
        let idx1 = (idx0 + N - 1) % N;
        self.buf[idx0] * (1.0 - frac) + self.buf[idx1] * frac
    }

    /// 无状态四点三次 Hermite 插值读取：跨整数延迟边界 C1 连续、彻底消除滑音/颤音爆音。
    #[inline(always)]
    fn read_cubic(&self, delay: f32) -> f32 {
        let d = delay.clamp(2.0, (N - 3) as f32);
        let i0 = libm::floorf(d) as usize;
        let t = d - i0 as f32;
        let idx_m1 = (self.write_idx + N - (i0 - 1)) % N;
        let idx_0 = (self.write_idx + N - i0) % N;
        let idx_1 = (self.write_idx + N - (i0 + 1)) % N;
        let idx_2 = (self.write_idx + N - (i0 + 2)) % N;
        let ym1 = self.buf[idx_m1];
        let y0 = self.buf[idx_0];
        let y1 = self.buf[idx_1];
        let y2 = self.buf[idx_2];
        let c0 = y0;
        let c1 = 0.5 * (y1 - ym1);
        let c2 = ym1 - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
        let c3 = 0.5 * (y2 - ym1) + 1.5 * (y0 - y1);
        ((c3 * t + c2) * t + c1) * t + c0
    }
}

/// 严格无源二阶交错极零点分数阶（$\propto \sqrt{\omega}$）粘热边界层损耗滤波器。
///
/// 传递函数：
/// $$H_{\text{vt}}(z) = g_0 \frac{1 - z_1 z^{-1}}{1 - p_1 z^{-1}} \cdot \frac{1 - z_2 z^{-1}}{1 - p_2 z^{-1}}$$
/// 满足极零交错 $0 < z_1 < p_1 < z_2 < p_2 < 1$ 且 $H_{\text{vt}}(1) = g_{\text{dc}} < 1$，
/// 解析保证 $\forall \omega,\, |H_{\text{vt}}(e^{j\omega})| \le g_{\text{dc}} < 1$。
#[derive(Clone, Copy)]
struct ViscoThermalFilter {
    g0: f32,
    p1: f32,
    z1: f32,
    p2: f32,
    z2: f32,
    x1_1: f32,
    y1_1: f32,
    x1_2: f32,
    y1_2: f32,
}

impl ViscoThermalFilter {
    /// 根据无量纲粘热损耗系数 `alpha_vt`（典型 `[0.004, 0.04]`）与采样率配置交错极零点。
    fn from_alpha(alpha_vt: f32, sample_rate: f32) -> Self {
        let mut f = Self {
            g0: 0.99,
            p1: 0.92,
            z1: 0.90,
            p2: 0.55,
            z2: 0.48,
            x1_1: 0.0,
            y1_1: 0.0,
            x1_2: 0.0,
            y1_2: 0.0,
        };
        f.configure(alpha_vt, sample_rate);
        f
    }

    fn configure(&mut self, alpha_vt: f32, sample_rate: f32) {
        let a = alpha_vt.clamp(0.001, 0.08);
        let sr = sample_rate.max(8_000.0);
        // 两个对数间隔角频点（~950 Hz 与 ~5200 Hz）构造 sqrt(omega) 阶梯逼近
        let p1 = libm::expf(-TWO_PI * 950.0 / sr).clamp(0.70, 0.985);
        let p2 = libm::expf(-TWO_PI * 5_200.0 / sr).clamp(0.25, p1 - 0.08);
        // 零点略小于对应极点，间距随 alpha 增大而加宽，高频滚降严格单调
        let s1 = (a * 1.45).clamp(0.004, 0.14);
        let s2 = (a * 3.80).clamp(0.010, 0.28);
        let z1 = (p1 - s1).clamp(p2 + 0.02, p1 - 0.003);
        let z2 = (p2 - s2).clamp(0.02, p2 - 0.005);
        let g_dc = (1.0 - 0.35 * a).clamp(0.94, 0.997);
        let dc_gain = ((1.0 - z1) / (1.0 - p1)) * ((1.0 - z2) / (1.0 - p2));
        self.p1 = p1;
        self.z1 = z1;
        self.p2 = p2;
        self.z2 = z2;
        self.g0 = g_dc / dc_gain.max(1e-6);
    }

    fn reset(&mut self) {
        self.x1_1 = 0.0;
        self.y1_1 = 0.0;
        self.x1_2 = 0.0;
        self.y1_2 = 0.0;
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y1 = x - self.z1 * self.x1_1 + self.p1 * self.y1_1;
        self.x1_1 = x;
        self.y1_1 = y1;
        let y2 = y1 - self.z2 * self.x1_2 + self.p2 * self.y1_2;
        self.x1_2 = y1;
        self.y1_2 = y2;
        self.g0 * y2
    }

    /// 评估复频响幅度 `|H(e^{j\omega})|`（用于 CMA-ES 0.05 ms 无源红线预筛）。
    fn mag_at(&self, omega: f32) -> f32 {
        let c = libm::cosf(omega);
        let s = libm::sinf(omega);
        let section_mag = |z: f32, p: f32| -> f32 {
            let nr = 1.0 - z * c;
            let ni = z * s;
            let dr = 1.0 - p * c;
            let di = p * s;
            libm::sqrtf((nr * nr + ni * ni) / (dr * dr + di * di).max(1e-12))
        };
        self.g0 * section_mag(self.z1, self.p1) * section_mag(self.z2, self.p2)
    }
}

/// 3 乘法全通多相半带 2x 抽取滤波器（阻带衰减 > 75 dB，零堆分配，仅 6 个 `f32` 状态）。
#[derive(Clone, Copy, Default)]
struct HalfbandDecimator2x {
    // Branch 0: 2 阶串联一阶全通（a0, a1）；Branch 1: 1 阶全通（b0）
    a0_x1: f32,
    a0_y1: f32,
    a1_x1: f32,
    a1_y1: f32,
    b0_x1: f32,
    b0_y1: f32,
}

impl HalfbandDecimator2x {
    const A0: f32 = 0.079_866_43;
    const A1: f32 = 0.545_353_65;
    const B0: f32 = 0.283_829_34;

    fn reset(&mut self) {
        *self = Self::default();
    }

    /// 输入 2x 过采样下的连续两个子样本 `(x_even, x_odd)`，输出抽取后的 1x 样本。
    #[inline(always)]
    fn decimate(&mut self, x_even: f32, x_odd: f32) -> f32 {
        // Branch 0: A0 -> A1
        let y0a = Self::A0 * (x_even - self.a0_y1) + self.a0_x1;
        self.a0_x1 = x_even;
        self.a0_y1 = y0a;
        let y0 = Self::A1 * (y0a - self.a1_y1) + self.a1_x1;
        self.a1_x1 = y0a;
        self.a1_y1 = y0;

        // Branch 1: B0
        let y1 = Self::B0 * (x_odd - self.b0_y1) + self.b0_x1;
        self.b0_x1 = x_odd;
        self.b0_y1 = y1;

        0.5 * (y0 + y1)
    }
}

/// 严格无源一阶互补双工分频器：$H_{\text{LP}}(z) + H_{\text{HP}}(z) \equiv 1$。
#[derive(Clone, Copy, Default)]
struct ComplementaryDiplexer {
    a: f32,
    x1: f32,
    lp_y1: f32,
}

impl ComplementaryDiplexer {
    fn set_cutoff(&mut self, fc_hz: f32, sample_rate: f32) {
        let fc = fc_hz.clamp(80.0, sample_rate * 0.44);
        let k = libm::tanf(PI * fc / sample_rate);
        self.a = ((1.0 - k) / (1.0 + k)).clamp(-0.98, 0.98);
    }

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.lp_y1 = 0.0;
    }

    /// 返回 `(low_pass, high_pass)`，精确满足 `lp + hp == x`。
    #[inline(always)]
    fn split(&mut self, x: f32) -> (f32, f32) {
        let lp = 0.5 * (1.0 - self.a) * (x + self.x1) + self.a * self.lp_y1;
        self.x1 = x;
        self.lp_y1 = lp;
        (lp, x - lp)
    }
}

/// Tustin 预畸变二阶共振/状态变量滤波器（用于三维陶腔非谐驻波模态、铜碗号角峰、口腔共振、丝绒气声谱塑形）。
#[derive(Clone, Copy, Default)]
struct SvfResonator {
    g: f32,
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    ic1eq: f32,
    ic2eq: f32,
}

impl SvfResonator {
    fn set_params(&mut self, freq_hz: f32, q: f32, sample_rate: f32) {
        let f = freq_hz.clamp(20.0, sample_rate * 0.44);
        let q_clamped = q.clamp(0.45, 60.0);
        self.g = libm::tanf(PI * f / sample_rate);
        self.k = 1.0 / q_clamped;
        self.a1 = 1.0 / (1.0 + self.g * (self.g + self.k));
        self.a2 = self.g * self.a1;
        self.a3 = self.g * self.a2;
    }

    fn reset(&mut self) {
        self.ic1eq = 0.0;
        self.ic2eq = 0.0;
    }

    /// 返回 `(lowpass, bandpass, highpass)`。
    #[inline(always)]
    fn tick(&mut self, v0: f32) -> (f32, f32, f32) {
        let v3 = v0 - self.ic2eq;
        let v1 = self.a1 * self.ic1eq + self.a2 * v3;
        let v2 = self.ic2eq + self.a2 * self.ic1eq + self.a3 * v3;
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;
        let hp = v0 - self.k * v1 - v2;
        (v2, v1, hp)
    }
}

/// 直流阻断一阶高通滤波器。
#[derive(Clone, Copy)]
struct DcBlocker {
    r: f32,
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    fn new(cutoff_hz: f32, sample_rate: f32) -> Self {
        let r = libm::expf(-TWO_PI * cutoff_hz / sample_rate).clamp(0.90, 0.9995);
        Self {
            r,
            x1: 0.0,
            y1: 0.0,
        }
    }

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

// ============================================================================
// 内核 B：ValveTaperedBore（唢呐：圆锥管 + 锥顶惯量 + 芯子阶跃 + 2x 打片双簧 + 铜碗双工）
// ============================================================================

/// 唢呐去共线性 11 维本体物理参数（$H_{0,\text{ref}}\equiv 1, p_{M,\text{ref}}\equiv 1$）。
#[derive(Clone, Copy, Debug)]
pub struct SuonaParams {
    /// 1. 主锥顶逆距离 $\kappa_{\text{apex}} = 1/x_0$（`[8.0, 35.0] m^-1`，0 时退化为圆柱闭管）。
    pub kappa_apex: f32,
    /// 2. 芯子-木杆阻抗阶跃反射系数（`[0.05, 0.40]`）。
    pub r_staple: f32,
    /// 3. 芯子等效长度占比（`[0.08, 0.22]`）。
    pub tau_staple_ratio: f32,
    /// 4. 归一化哨片最大导纳比 $G_{\text{reed,0}}$（`[0.25, 1.20]`）。
    pub g_reed_0: f32,
    /// 5. 哨片基准固有频率（`[1300.0, 2800.0] Hz`）。
    pub f_reed: f32,
    /// 6. 哨片+嘴唇基准阻尼比（`[0.15, 0.65]`）。
    pub zeta_reed: f32,
    /// 7. 哨片单边打片闭合柔度 $\epsilon_{\text{beat}}$（`[0.01, 0.08]`）。
    pub eps_beat: f32,
    /// 8. 音孔晶格基准截止频率（`[1000.0, 2000.0] Hz`）。
    pub f_c_base: f32,
    /// 9. 铜碗主号角共振频率（`[1100.0, 2200.0] Hz`）。
    pub f_bell: f32,
    /// 10. 铜碗共振峰 Q 值（`[1.5, 6.0]`）。
    pub q_bell: f32,
    /// 11. 管壁粘热高频损耗系数（`[0.005, 0.04]`）。
    pub alpha_wall: f32,
}

impl Default for SuonaParams {
    fn default() -> Self {
        // 全链路 32 维 CMA-ES 启发式学习（去噪洁净参考数据 + 稳态中位数统计 + Q1..Q4 基频锁相，best_loss=7.44）
        Self {
            kappa_apex: 3.7100,
            r_staple: 0.1529,
            tau_staple_ratio: 0.1697,
            g_reed_0: 0.4774,
            f_reed: 2631.00,
            zeta_reed: 0.5339,
            eps_beat: 0.0721,
            f_c_base: 1315.79,
            f_bell: 2073.76,
            q_bell: 2.9740,
            alpha_wall: 0.0104,
        }
    }
}

/// 唢呐演奏法控制输入（与本体参数彻底解耦）。
#[derive(Clone, Copy, Debug)]
pub struct SuonaControl {
    /// 归一化吹奏口腔气压 $\tilde{p}_m = p_m / p_{M,\text{ref}}$（典型 `[0.0, 1.15]`）。
    pub breath_pressure: f32,
    /// 指法目标基频（Hz，如 D4=293.7 ~ D6=1174.7）。
    pub fingering_hz: f32,
    /// 打开音孔数 $N_{\text{open}} \in [0, 8]$（0 为全按筒音，能量 100% 进铜碗）。
    pub open_holes: u8,
    /// 哭腔压音/松唇系数 `[-1.0, +0.3]`（负值松唇降低哨片频并强耦合口腔电抗，最大压低 ~300 cents）。
    pub lip_bend: f32,
    /// 口腔共鸣峰频率（Hz，`[500.0, 1400.0]`）。
    pub vocal_formant_hz: f32,
    /// 花舌/震音深度 `[0.0, 1.0]`。
    pub flutter: f32,
    /// 舌尖抵触哨片吐音阻尼 `[0.0, 1.0]`（保持口腔蓄压的同时截断气道并高阻尼止振，撤舌瞬间爆发干脆“吐”字头）。
    pub tongue_contact: f32,
}

impl Default for SuonaControl {
    fn default() -> Self {
        Self {
            breath_pressure: 0.0,
            fingering_hz: 440.0,
            open_holes: 3,
            lip_bend: 0.0,
            vocal_formant_hz: 920.0,
            flutter: 0.0,
            tongue_contact: 0.0,
        }
    }
}

/// 唢呐辐射端（铜碗双峰号角高通 + 音孔直达 + 气息/换指动力学）可学习参数。
#[derive(Clone, Copy, Debug)]
pub struct SuonaRadiationParams {
    /// 铜碗主共振峰增益（`[0.4, 2.5]`）。
    pub bell_res_gain: f32,
    /// 铜碗第二高频峰频率比 `f_bell_hi / f_bell`（`[1.15, 2.20]`）。
    pub bell_hi_ratio: f32,
    /// 铜碗第二高频峰 Q 值（`[1.0, 5.0]`）。
    pub bell_hi_q: f32,
    /// 哨片打片与铜碗号角非线性陡化驱动（`[1.0, 9.0]`，在不破坏基频锁相下生成丰满整数次泛音列）。
    pub brass_drive: f32,
    /// 铜碗第二高频峰增益（`[0.0, 1.8]`）。
    pub bell_hi_gain: f32,
    /// 音孔侧向直达辐射增益（`[0.0, 1.2]`）。
    pub hole_rad_gain: f32,
    /// 木杆低频直漏占比（`[0.0, 0.35]`，真唢呐铜碗强高通，该值极小）。
    pub body_lp_gain: f32,
    /// 铜碗号角高通截止频率（Hz，`[350.0, 1600.0]`）。
    pub horn_hp_hz: f32,
    /// 铜碗号角高通 Q 值（`[0.5, 1.8]`）。
    pub horn_hp_q: f32,
    /// 远场辐射低通截止频率（Hz，`[2400.0, 7500.0]`）。
    pub rad_lp_hz: f32,
    /// 起音气息平滑系数（`[0.002, 0.040]`）。
    pub pm_atk_alpha: f32,
    /// 收尾气息平滑系数（`[0.001, 0.015]`）。
    pub pm_rel_alpha: f32,
    /// 连奏换指平滑系数（`[0.0015, 0.025]`）。
    pub f0_legato_alpha: f32,
    /// 换指大跳瞬态管柱驻波阻尼系数（`[0.05, 0.50]`）。
    pub trans_damp_coeff: f32,
    /// 换指大跳瞬态哨片阻尼增幅（`[0.05, 0.50]`）。
    pub trans_zeta_coeff: f32,
}

impl Default for SuonaRadiationParams {
    fn default() -> Self {
        // 全链路 32 维 CMA-ES 启发式学习标定（去噪洁净参考数据 + 真铜碗号角高通 + 非对称动力学，best_loss=7.44）
        Self {
            bell_res_gain: 0.6320,
            bell_hi_ratio: core::f32::consts::SQRT_2,
            bell_hi_q: 2.6,
            brass_drive: 1.6500,
            bell_hi_gain: 1.2171,
            hole_rad_gain: 0.4472,
            body_lp_gain: 0.0263,
            horn_hp_hz: 1333.00,
            horn_hp_q: 0.6692,
            rad_lp_hz: 5565.22,
            pm_atk_alpha: 0.01731,
            pm_rel_alpha: 0.00671,
            f0_legato_alpha: 0.00610,
            trans_damp_coeff: 0.3307,
            trans_zeta_coeff: 0.4149,
        }
    }
}

/// 内核 B（`ValveTaperedBore`）的唢呐实时物理引擎。
#[derive(Clone)]
pub struct CoupledSuonaEngine {
    sample_rate: f32,
    /// 唢呐本体 11 维物理参数。
    pub params: SuonaParams,
    /// 唢呐辐射端与动力学可学习参数（HL 闭环标定）。
    pub rad: SuonaRadiationParams,
    // 芯子段（上下行）与木杆段（上下行）球面波延迟线
    staple_fwd: FracDelayLine<MAX_CORK_DELAY>,
    staple_bwd: FracDelayLine<MAX_CORK_DELAY>,
    wood_fwd: FracDelayLine<MAX_BORE_DELAY>,
    wood_bwd: FracDelayLine<MAX_BORE_DELAY>,
    // 下段残余管延迟（通向铜碗）
    bell_delay: FracDelayLine<MAX_BELL_DELAY>,
    // 管壁粘热损耗与音孔/铜碗双工端接
    wall_vt: ViscoThermalFilter,
    diplexer: ComplementaryDiplexer,
    bell_res: SvfResonator,
    bell_res_hi: SvfResonator,
    rad_hp: SvfResonator,
    // 96 kHz 双簧片二阶状态与锥顶并联惯量状态
    reed_y: f32,
    reed_v: f32,
    reed_prev_dp: f32,
    apex_s: f32,
    // 上游口腔串联谐振状态（96 kHz）
    vocal_svf: SvfResonator,
    vocal_prev_u: f32,
    // 2x 抽取与平滑状态
    prev_bore_in: f32,
    decim_bore_out: HalfbandDecimator2x,
    dc_out: DcBlocker,
    rng: WindRng,
    flutter_phase: f32,
    pm_smooth: f32,
    tongue_smooth: f32,
    f0_smooth: f32,
    bend_smooth: f32,
    n_open_smooth: f32,
    noise_lp: f32,
    prev_bell_in: f32,
    bore_env: f32,
    rad_lp: f32,
    side_lp: f32,
    dc_side: DcBlocker,
}

impl CoupledSuonaEngine {
    /// 构造唢呐实时物理引擎。
    pub fn new(sample_rate: f32, params: SuonaParams) -> Self {
        Self::with_radiation(sample_rate, params, SuonaRadiationParams::default())
    }

    /// 构造带自定义辐射端与动力学参数的唢呐引擎（供 HL 全链路标定使用）。
    pub fn with_radiation(
        sample_rate: f32,
        params: SuonaParams,
        rad: SuonaRadiationParams,
    ) -> Self {
        let sr = sample_rate.max(8_000.0);
        let mut wall_vt = ViscoThermalFilter::from_alpha(params.alpha_wall, sr);
        wall_vt.configure(params.alpha_wall, sr);
        let mut diplexer = ComplementaryDiplexer::default();
        diplexer.set_cutoff(params.f_c_base, sr);
        // 铜碗宽带双峰号角共振（主金亮峰 ~2.07 kHz Q≈1.65 + 上铜碗穿云峰 ~3.18 kHz Q≈1.50），直击人耳 2.2–4.5 kHz 穿透核心
        let mut bell_res = SvfResonator::default();
        bell_res.set_params(params.f_bell, (params.q_bell * 0.56).clamp(1.2, 1.9), sr);
        let mut bell_res_hi = SvfResonator::default();
        bell_res_hi.set_params(
            (params.f_bell * rad.bell_hi_ratio * 1.09).clamp(2500.0, sr * 0.40),
            (rad.bell_hi_q * 0.58).clamp(1.1, 1.8),
            sr,
        );
        let mut rad_hp = SvfResonator::default();
        rad_hp.set_params(
            (rad.horn_hp_hz * 1.12).clamp(350.0, 2000.0),
            (rad.horn_hp_q * 1.10).clamp(0.6, 1.6),
            sr,
        );
        let mut vocal_svf = SvfResonator::default();
        vocal_svf.set_params(900.0, 2.6, sr * 2.0);
        Self {
            sample_rate: sr,
            params,
            rad,
            staple_fwd: FracDelayLine::new(),
            staple_bwd: FracDelayLine::new(),
            wood_fwd: FracDelayLine::new(),
            wood_bwd: FracDelayLine::new(),
            bell_delay: FracDelayLine::new(),
            wall_vt,
            diplexer,
            bell_res,
            bell_res_hi,
            rad_hp,
            reed_y: 1.0,
            reed_v: 0.0,
            reed_prev_dp: 0.0,
            apex_s: 0.0,
            vocal_svf,
            vocal_prev_u: 0.0,
            prev_bore_in: 0.0,
            decim_bore_out: HalfbandDecimator2x::default(),
            dc_out: DcBlocker::new(28.0, sr),
            rng: WindRng::new(0x5504_A001),
            flutter_phase: 0.0,
            pm_smooth: 0.0,
            tongue_smooth: 0.0,
            f0_smooth: 440.0,
            bend_smooth: 0.0,
            n_open_smooth: 3.0,
            noise_lp: 0.0,
            prev_bell_in: 0.0,
            bore_env: 0.25,
            rad_lp: 0.0,
            side_lp: 0.0,
            dc_side: DcBlocker::new(28.0, sr),
        }
    }

    /// 重置内部波导与簧片状态。
    pub fn reset(&mut self) {
        self.staple_fwd.reset();
        self.staple_bwd.reset();
        self.wood_fwd.reset();
        self.wood_bwd.reset();
        self.bell_delay.reset();
        self.wall_vt.reset();
        self.diplexer.reset();
        self.bell_res.reset();
        self.bell_res_hi.reset();
        self.rad_hp.reset();
        self.reed_y = 1.0;
        self.reed_v = 0.0;
        self.reed_prev_dp = 0.0;
        self.apex_s = 0.0;
        self.vocal_svf.reset();
        self.vocal_prev_u = 0.0;
        self.prev_bore_in = 0.0;
        self.decim_bore_out.reset();
        self.dc_out.reset();
        self.pm_smooth = 0.0;
        self.tongue_smooth = 0.0;
        self.noise_lp = 0.0;
        self.prev_bell_in = 0.0;
        self.bore_env = 0.25;
        self.rad_lp = 0.0;
        self.side_lp = 0.0;
        self.dc_side.reset();
    }

    /// 根据截断圆锥管本征方程 $\tan(kL) = -k/\kappa_{\text{apex}}$ 解析反解精确往返延迟（样本数）。
    #[inline]
    pub fn analytical_roundtrip_delay(&self, f0_hz: f32) -> f32 {
        let f0 = f0_hz.clamp(120.0, 2400.0);
        let k_over_kappa = if self.params.kappa_apex > 1e-4 {
            (TWO_PI * f0) / (SPEED_OF_SOUND * self.params.kappa_apex)
        } else {
            1e6
        };
        // kL = pi - atan(k * x0) in (pi/2, pi)
        let frac_wave = 1.0 - libm::atanf(k_over_kappa) / PI;
        let raw_rt = (self.sample_rate / f0) * frac_wave;
        // 扣除随频率变化的双工低通、粘热滤波、簧片柔度与 2x 抽取环路群延迟（全音域实测标定，保证 +-3 音分内精准音准）
        const GD_TABLE_48K: [(f32, f32); 25] = [
            (261.63, 0.429),
            (277.18, 1.300),
            (293.66, 1.944),
            (311.13, 2.426),
            (329.63, 3.024),
            (349.23, 4.621),
            (369.99, 5.479),
            (392.00, 6.106),
            (415.30, 6.750),
            (440.00, 6.896),
            (466.16, 7.522),
            (493.88, 7.819),
            (523.25, 8.344),
            (554.37, 8.434),
            (587.33, 8.660),
            (622.25, 8.490),
            (659.26, 8.412),
            (698.46, 8.286),
            (739.99, 8.034),
            (783.99, 7.904),
            (830.61, 7.782),
            (880.00, 7.730),
            (932.33, 8.229),
            (987.77, 8.753),
            (1046.50, 9.240),
        ];
        let gd_48k = if f0 <= GD_TABLE_48K[0].0 {
            GD_TABLE_48K[0].1
        } else if f0 >= GD_TABLE_48K[GD_TABLE_48K.len() - 1].0 {
            GD_TABLE_48K[GD_TABLE_48K.len() - 1].1
        } else {
            let mut res = GD_TABLE_48K[0].1;
            for w in GD_TABLE_48K.windows(2) {
                if f0 >= w[0].0 && f0 <= w[1].0 {
                    let u = (f0 - w[0].0) / (w[1].0 - w[0].0).max(1e-3);
                    res = w[0].1 + u * (w[1].1 - w[0].1);
                    break;
                }
            }
            res
        };
        // 校准中高音区（440–1050 Hz）锥形管口辐射相位补偿，消除 +34c 偏高
        // 587 Hz 需减 1.15 样本，784 Hz 需减 0.80 样本，392 Hz 需加 0.25 样本
        let hi_corr = if f0 <= 587.33 {
            ((f0 - 415.0) / 172.33).clamp(0.0, 1.0) * 1.15
        } else {
            1.15 - ((f0 - 587.33) / 196.66).clamp(0.0, 1.2) * 0.35
        };
        let lo_corr = ((415.0 - f0) / 120.0).clamp(0.0, 1.0) * 0.25;
        let loop_gd =
            ((gd_48k - hi_corr + lo_corr) * (self.sample_rate / 48_000.0)).clamp(0.2, 16.0);
        (raw_rt - loop_gd).clamp(8.0, (MAX_BORE_DELAY - 8) as f32)
    }

    /// 96 kHz 子步：联立求解平滑单边打片二阶双簧 + 锥顶并联声惯量 + 上游口腔电抗，返回送入芯子的行波 $p_{\text{bore}}^+$。
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn reed_junction_substep(
        &mut self,
        p_bore_in: f32,
        pm: f32,
        g_reed_eff: f32,
        omega_r: f32,
        zeta_r: f32,
        y_lip: f32,
        vocal_gain: f32,
    ) -> f32 {
        let dt = 1.0 / (self.sample_rate * 2.0);
        let g_apex = 0.5 * dt * SPEED_OF_SOUND * self.params.kappa_apex.max(0.0);
        let y0 = 1.0_f32;
        let inv_y_tot = 1.0 / (y0 + g_apex);

        // 口腔上游串联谐振压（基于上一子步流量，弱延迟串联电抗）
        let (_, vocal_bp, _) = self.vocal_svf.tick(-self.vocal_prev_u);
        let p_vocal = vocal_gain * vocal_bp;

        // 梯形积分二阶簧片方程系数：
        // a_y * y_{n+1} - w^2 * eps_c * exp(-y_{n+1}/eps_c) + w^2 * dp = rhs_y
        let w2 = omega_r * omega_r;
        let c_damp = 2.0 * zeta_r * omega_r;
        let inv_dt = 1.0 / dt;
        let a_y = 2.0 * inv_dt * inv_dt + c_damp * inv_dt + 0.5 * w2;
        let eps_c = self.params.eps_beat.clamp(0.008, 0.10);
        let eps_a2 = 0.018 * 0.018;

        // 上一子步加速度近似项（隐式中点/梯形等价形式）
        let exp_prev = libm::expf((-self.reed_y / eps_c).clamp(-20.0, 7.0));
        let prev_force = -c_damp * self.reed_v - w2 * (self.reed_y - y_lip) + w2 * eps_c * exp_prev
            - w2 * self.reed_prev_dp;
        let rhs_y = (2.0 * inv_dt * inv_dt + c_damp * inv_dt) * self.reed_y
            + (2.0 * inv_dt) * self.reed_v
            + 0.5 * (prev_force + w2 * y_lip);

        // 初始猜测
        let mut y = self.reed_y;
        let mut dp = (pm + p_vocal) - (2.0 * y0 * p_bore_in - self.apex_s) * inv_y_tot;

        // 3 步固定阻尼 2x2 牛顿迭代
        for _ in 0..3 {
            let arg = (-y / eps_c).clamp(-20.0, 7.0);
            let e_term = libm::expf(arg);
            let f1 = a_y * y - 0.5 * w2 * eps_c * e_term + 0.5 * w2 * dp - rhs_y;
            let df1_dy = a_y + 0.5 * w2 * e_term;
            let df1_ddp = 0.5 * w2;

            let y_rad = libm::sqrtf(y * y + eps_a2);
            let y_plus = 0.5 * (y + y_rad);
            let dy_plus_dy = 0.5 * (1.0 + y / y_rad);

            let dp_abs_s = libm::sqrtf(dp * dp + 5e-4);
            let sqrt_dp = libm::sqrtf(dp_abs_s);
            let flow_dp = dp / sqrt_dp; // 平滑 sgn(dp) * sqrt(|dp|)
            let dflow_ddp = (0.5 * dp * dp + 5e-4) / (dp_abs_s * sqrt_dp);

            let u_r = g_reed_eff * y_plus * flow_dp;
            let du_dy = g_reed_eff * dy_plus_dy * flow_dp;
            let du_ddp = g_reed_eff * y_plus * dflow_ddp;

            let p_bore = (u_r + 2.0 * y0 * p_bore_in - self.apex_s) * inv_y_tot;
            let f2 = dp - (pm + p_vocal) + p_bore;
            let df2_dy = du_dy * inv_y_tot;
            let df2_ddp = 1.0 + du_ddp * inv_y_tot;

            let det = df1_dy * df2_ddp - df1_ddp * df2_dy;
            if libm::fabsf(det) > 1e-9 {
                let inv_det = 1.0 / det;
                let step_y = (f1 * df2_ddp - df1_ddp * f2) * inv_det;
                let step_dp = (df1_dy * f2 - f1 * df2_dy) * inv_det;
                y = (y - 0.85 * step_y).clamp(-0.25, 2.5);
                dp = (dp - 0.85 * step_dp).clamp(-3.0, 3.0);
            }
        }

        // 更新二阶簧片速度与位置
        let v_new = (2.0 * (y - self.reed_y) * inv_dt - self.reed_v).clamp(-8000.0, 8000.0);
        self.reed_y = y;
        self.reed_v = v_new;
        self.reed_prev_dp = dp;

        // 计算最终流量与管端声压
        let y_plus = 0.5 * (y + libm::sqrtf(y * y + eps_a2));
        let flow_dp = dp / libm::sqrtf(libm::sqrtf(dp * dp + 5e-4));
        let u_r = (g_reed_eff * y_plus * flow_dp).clamp(-2.5, 2.5);
        self.vocal_prev_u = u_r;

        let p_bore = ((u_r + 2.0 * y0 * p_bore_in - self.apex_s) * inv_y_tot).clamp(-2.5, 2.5);
        // 锥顶并联声惯量状态更新（含微弱无源 DC 泄放防止次声漂移）
        self.apex_s = (self.apex_s + 2.0 * g_apex * p_bore) * 0.9992;
        (p_bore - p_bore_in).clamp(-2.5, 2.5)
    }

    /// 处理单样本，返回 `(left, right)` 立体声输出（音孔直达 + 铜碗号角双路辐射）。
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let pm_tgt = ctrl.breath_pressure.clamp(0.0, 1.35);
        let f0_tgt = ctrl.fingering_hz.clamp(140.0, 2200.0);
        let tc_tgt = ctrl.tongue_contact.clamp(0.0, 1.0);
        // 舌尖触片阻尼快响应（~0.35 ms），保证吐音止振干脆且零爆音
        let tc_alpha = if tc_tgt >= self.tongue_smooth {
            0.018
        } else {
            0.026
        };
        self.tongue_smooth += tc_alpha * (tc_tgt - self.tongue_smooth);
        let tc = self.tongue_smooth;

        // 仅在彻底静默（pm_smooth < 0.004）时直接锁定初始指法与音孔；
        // 舌阻吐音深谷期间（tc > 0.35）管内旧驻波已大幅衰减，可高速无声换指，彻底消除单音合成器式滑音与多普勒过冲；
        // 常规连奏换指亦提速至真实音孔开闭速度（1.5–3.5 ms）
        if self.pm_smooth < 0.004 {
            self.f0_smooth = f0_tgt;
            self.n_open_smooth = (ctrl.open_holes as f32).clamp(0.0, 8.0);
        } else {
            let base_f0_a = self.rad.f0_legato_alpha.clamp(0.008, 0.065);
            let f0_a = if tc > 0.35 {
                base_f0_a.max(0.11)
            } else {
                base_f0_a
            };
            self.f0_smooth += f0_a * (f0_tgt - self.f0_smooth);
        }
        // 非对称气息平滑（起音爆发干脆，收尾利落）
        let pm_alpha = if pm_tgt >= self.pm_smooth {
            self.rad.pm_atk_alpha.clamp(0.004, 0.020)
        } else {
            self.rad.pm_rel_alpha.clamp(0.0025, 0.022)
        };
        self.pm_smooth += pm_alpha * (pm_tgt - self.pm_smooth);
        self.bend_smooth += 0.010 * (ctrl.lip_bend.clamp(-1.0, 0.35) - self.bend_smooth);

        // 换指大跳瞬态程度：适度抑制旧驻波水锤，保持气柱饱满不断气
        let df_rel = ((f0_tgt - self.f0_smooth).abs() / self.f0_smooth.max(100.0)).min(0.45);
        // 收气门控设在 0.42：覆盖所有快速吐音气谷（pm≈0.48–0.75）全程满增益 1.0，不触发次谐波发虚，同时在收尾/零气压时彻底平滑消音
        let release_gate = (self.pm_smooth / 0.42).clamp(0.0, 1.0);
        let gate_sq = release_gate * release_gate;

        // 花舌调制（~29 Hz）：锐利舌尖弹震脉冲（非线性平方波形，模拟真花舌“嘟噜噜”气柱瞬断颗粒感）
        let flut_hz = 29.0 + 1.5 * self.noise_lp;
        self.flutter_phase += flut_hz / self.sample_rate;
        if self.flutter_phase >= 1.0 {
            self.flutter_phase -= 1.0;
        }
        let flut_sin = 0.5 + 0.5 * libm::sinf(TWO_PI * self.flutter_phase);
        let flut_wave = flut_sin * flut_sin;
        let flut_amt = ctrl.flutter.clamp(0.0, 1.0);
        let flut_mod = 1.0 - 0.135 * flut_amt * flut_wave;
        // 极低带宽气流微扰（~300 Hz，极微幅），杜绝宽带气声嘶响
        let raw_n = self.rng.next_bipolar();
        self.noise_lp += 0.040 * (raw_n - self.noise_lp);
        let noise_breath = self.noise_lp * 0.00040 * self.pm_smooth * gate_sq;
        let trans_pm_dip = 1.0 - 0.08 * df_rel;
        let pm_eff = (self.pm_smooth * flut_mod * trans_pm_dip + noise_breath).max(0.0);

        // 哭腔压音双电抗机制：温和调低哨片频偏，保持长音与压音气势饱满穿透
        let bend_neg = (-self.bend_smooth).max(0.0);
        let bend_pos = self.bend_smooth.max(0.0);
        let f_reed_eff =
            (self.params.f_reed * (1.0 - 0.14 * bend_neg + 0.10 * bend_pos)).clamp(1000.0, 3200.0);
        let omega_r = TWO_PI * f_reed_eff;
        // 平衡爽利度与抗尖啸（+0.11）：稳态保留鲜明双簧片咬合力，同时杜绝低音 D4 2.6 kHz 破音
        let zeta_r = (self.params.zeta_reed * (1.0 + 0.10 * bend_neg) + 0.11).clamp(0.18, 0.95);
        let y_lip = (1.0 + 0.04 * bend_neg - 0.06 * bend_pos).clamp(0.75, 1.20);
        // 口腔反馈随气压门控关断，杜绝零气压下的 1-step 反馈微振荡气音
        let vocal_gain = (0.06 + 0.05 * bend_neg).clamp(0.04, 0.16) * gate_sq;
        self.vocal_svf.set_params(
            ctrl.vocal_formant_hz.clamp(480.0, 1500.0),
            1.8 + 0.4 * bend_neg,
            self.sample_rate * 2.0,
        );

        // 1. 计算芯子段与木杆段延迟长度（由 f0 与 kappa_apex 解析锁定）
        let pitch_bend_ratio = libm::powf(2.0, (self.bend_smooth * 1.8) / 12.0);
        let f0_eff = (self.f0_smooth * pitch_bend_ratio).clamp(130.0, 2200.0);
        let rt_total = self.analytical_roundtrip_delay(f0_eff);
        let ratio = self.params.tau_staple_ratio.clamp(0.08, 0.22);
        let d_staple = (0.5 * rt_total * ratio).clamp(2.0, (MAX_CORK_DELAY - 4) as f32);
        let d_wood = (0.5 * rt_total * (1.0 - ratio)).clamp(3.0, (MAX_BORE_DELAY - 4) as f32);

        // 2. 读取芯子回波（三次 Hermite 无爆音插值）-> 2x 过采样双簧片+锥顶惯量联立结
        let p_bore_in = self.staple_bwd.read_cubic(d_staple);
        let p_in_mid = 0.5 * (self.prev_bore_in + p_bore_in);
        self.prev_bore_in = p_bore_in;

        // 哨片导纳随气压平滑归零，并在舌尖触片时强截断气道（保留口腔蓄压，撤舌瞬间爆发干脆“吐”音头）
        let pm_drop = ((self.pm_smooth - pm_tgt) / 0.05).clamp(0.0, 1.0);
        let g_reed_eff = self.params.g_reed_0 * libm::powf(release_gate, 0.90) * (1.0 - 0.72 * tc);
        let zeta_eff = (zeta_r
            + 0.55 * (1.0 - release_gate)
            + 0.36 * pm_drop
            + 0.72 * tc
            + self.rad.trans_zeta_coeff.clamp(0.05, 0.55) * df_rel)
            .clamp(0.18, 1.65);
        let p_out_0 = self.reed_junction_substep(
            p_in_mid, pm_eff, g_reed_eff, omega_r, zeta_eff, y_lip, vocal_gain,
        );
        let p_out_1 = self.reed_junction_substep(
            p_bore_in, pm_eff, g_reed_eff, omega_r, zeta_eff, y_lip, vocal_gain,
        );
        let p_staple_fwd_in = self.decim_bore_out.decimate(p_out_0, p_out_1);

        // 3. 芯子-木杆二端口 Kelly-Lochbaum 散射结
        self.staple_fwd.push(p_staple_fwd_in);
        let p1_plus = self.staple_fwd.read_cubic(d_staple);
        let p2_minus = self.wood_bwd.read_cubic(d_wood);
        let r = self.params.r_staple.clamp(0.02, 0.45);
        let p1_minus = r * p1_plus + (1.0 - r) * p2_minus;
        let p2_plus = (1.0 + r) * p1_plus - r * p2_minus;
        self.staple_bwd.push(p1_minus.clamp(-2.5, 2.5));

        // 4. 木杆传播 + 粘热损耗 -> 音孔晶格/铜碗双工互补分频端接
        self.wood_fwd.push(p2_plus.clamp(-2.5, 2.5));
        let p_end_raw = self.wood_fwd.read_cubic(d_wood);
        let p_end = self.wall_vt.process(p_end_raw);

        let n_open_tgt = (ctrl.open_holes as f32).clamp(0.0, 8.0);
        self.n_open_smooth += 0.016 * (n_open_tgt - self.n_open_smooth);
        let n_open = self.n_open_smooth;
        // 音孔截止频率随有效管长微调
        let fc_eff = (self.params.f_c_base * (0.88 + 0.04 * n_open)).clamp(900.0, 2400.0);
        self.diplexer.set_cutoff(fc_eff, self.sample_rate);
        let (p_lp, p_hp) = self.diplexer.split(p_end);

        // 低频经开孔反射回木杆（负反射，保持精确锥管相位与全音域基频锁相）
        // 换指大跳瞬态适度吸收旧驻波防啪啪爆音，但不令换音发虚泄气
        let trans_damp = 1.0 - self.rad.trans_damp_coeff.clamp(0.05, 0.55) * df_rel;
        // 舌阻吐音期间同步快速吸收管腔旧驻波（防止旧音尾音串入新音）
        let tongue_bore_damp = 1.0 - 0.30 * tc;
        // 短休止间隙期间平滑吸收管内残余驻波（release_gate->0 时降至 -0.82），消除短间隔再起音啪声
        let refl_gain = -0.985 * (0.83 + 0.17 * release_gate) * trans_damp * tongue_bore_damp;
        let p_refl = refl_gain * p_lp;
        self.wood_bwd.push(p_refl);

        // 5. 侧向音孔群辐射 + 铜碗双峰号角主辐射（消除长 d_bell 与 hole_rad 之间的 2.5–3.5 kHz 梳状滤波抵消）
        let eta_bell = libm::expf(-0.18 * n_open);
        // 离散换指微弱音孔气声瞬态（非吐音快速开闭孔时的自然物理颗粒感）
        let hole_chiff = 0.022 * df_rel * (1.0 - tc) * self.noise_lp * self.pm_smooth * gate_sq;
        let hole_rad = (1.0 - eta_bell) * p_hp + hole_chiff;

        // 气息力度表现力映射（标称 pm=0.70 时 pm_expr=1.0 保持基准兼容；弱奏柔暖、强奏/高潮铜碗炸亮）
        let pm_expr = ((self.pm_smooth - 0.38) / 0.32).clamp(0.0, 1.85);
        let hi_expr = (0.62 + 0.38 * pm_expr).clamp(0.58, 1.48);
        let dp_expr = (0.76 + 0.24 * pm_expr).clamp(0.70, 1.34);

        // 铜碗号角非线性激波陡化（随气压动态增强奇偶次泛音陡化，强奏自然释放 2.2–5.0 kHz 金属张力）
        let drv = (self.rad.brass_drive * (1.70 + 0.55 * pm_expr)).clamp(1.85, 4.65);
        let asym = 0.34_f32;
        let p_b1 = (libm::tanhf(drv * (p_end + asym)) - libm::tanhf(drv * asym)) / drv.sqrt();
        let p_brass = p_b1 + 0.36 * p_b1 * p_b1 * p_b1 + 0.24 * (p_b1 * p_b1 - 0.18);
        self.bell_delay.push(p_brass);
        // 紧凑铜碗声程（5–11 samples），避免在 2–4 kHz 穿透核心区产生梳状凹谷
        let d_bell = (5.0 + 0.75 * n_open).clamp(4.0, (MAX_BELL_DELAY - 4) as f32);
        let p_bell_in = self.bell_delay.read_cubic(d_bell);
        // 号角声学辐射微分（dp/dt）：真实喇叭口高频辐射阻抗呈 +6 dB/oct，强吹时高频辐射效率进一步炸亮
        let bell_dp = p_bell_in - 0.86 * self.prev_bell_in;
        self.prev_bell_in = p_bell_in;
        let (_, bell_bp1, _) = self.bell_res.tick(p_bell_in + 0.40 * bell_dp);
        let (_, bell_bp2, _) = self.bell_res_hi.tick(p_bell_in + 1.35 * bell_dp);
        // 铜碗宽带金亮双峰（~2.07 kHz + ~3.18 kHz）与号角高频辐射强耦合，聚焦 2.2–4.8 kHz 穿云裂石核心
        let bell_rad = (self.rad.bell_res_gain * 0.80) * bell_bp1
            + (self.rad.bell_hi_gain * 2.85 * hi_expr) * bell_bp2
            + (0.95 * dp_expr) * bell_dp
            + 0.10 * p_bell_in;

        // 跨音区辐射均衡：全音域气势齐平、穿透力统一
        let reg_level = libm::powf(500.0 / f0_eff, 0.38).clamp(0.80, 1.30);
        let flut_rad = 1.0 - 0.34 * flut_amt * flut_wave;
        // 音孔侧漏仅作轻微木杆空气感点缀，不再与铜碗主辐射相消
        let rad_mix =
            (self.rad.hole_rad_gain * 0.25) * hole_rad + bell_rad + self.rad.body_lp_gain * p_lp;
        // 铜碗号角声学高通辐射（真实圆锥铜碗在截止频率以下辐射效率骤降，聚焦 1.8–5.0 kHz 金亮穿透核心）
        let (_, _, horn_hp) = self.rad_hp.tick(rad_mix);
        let raw_out = reg_level * (horn_hp + self.rad.body_lp_gain * p_lp);
        // 辐射端稳态声压均衡（仅在足气演奏 release_gate > 0 时平滑稳幅，彻底消除 D4/A4/B4 比 D5 低 6 dB 发虚的问题，同时绝不抬高休止底噪）
        let env_a = if raw_out.abs() > self.bore_env {
            0.0045
        } else {
            0.0012
        };
        if release_gate > 0.35 {
            // 舌阻吐音与快速换指瞬态冻结 AGC 包络，防止稳幅器把吐音凹谷拉平
            if tc < 0.12 && df_rel < 0.03 {
                self.bore_env += env_a * (raw_out.abs() - self.bore_env);
            }
        } else {
            // 休止期间平滑回落至中性包络，杜绝短间隙再起音时的增益阶跃尖峰
            self.bore_env += 0.0015 * (0.28 - self.bore_env);
        }
        // 充足线性动态余量（headroom）：正常强奏落在 0.55–0.88 线性区，杜绝高潮/强吐音过载破音与削波发毛
        let post_norm = (0.27 / (self.bore_env + 0.15)).clamp(0.68, 1.38);
        let level_gain = 1.0 + (post_norm - 1.0) * release_gate;
        // 解耦“音区稳幅”与“演奏强弱表现力”：保留真实强弱张力，同时随气压/花舌联动高频亮度
        let expr_gain = (0.48 + 0.52 * pm_expr).clamp(0.46, 1.42);
        let dyn_lp_hz = (6300.0
            * (0.34 + 0.66 * release_gate)
            * (0.74 + 0.26 * pm_expr.min(1.45))
            * (1.0 - 0.22 * flut_amt * flut_wave))
            .clamp(1500.0, 7000.0);
        let rad_taper = 0.02 + 0.98 * libm::powf(release_gate, 1.05);
        // 舌阻止振期间辐射端同步干净收敛，保证强弱切音都出现清晰分节谷底
        let tongue_rad = 1.0 - 0.52 * tc;
        let rad_lin = level_gain * expr_gain * flut_rad * rad_taper * tongue_rad * raw_out;
        // 高阈值柔和防爆限幅（仅在极少数瞬态 >1.0 时介入，正常音符 100% 线性无失真）；隔直置于最末保证 DC=0
        let rad_raw = 1.25 * libm::tanhf(rad_lin / 1.25);
        let rad_alpha = (TWO_PI * dyn_lp_hz / self.sample_rate).clamp(0.10, 0.85);
        self.rad_lp += rad_alpha * (rad_raw - self.rad_lp);
        let mono = self.dc_out.process(self.rad_lp);
        // 轻微空间双耳差异：经同级 rad_alpha 低通与 dc_side 隔直，消除左右低频不对称与未滤波旁路
        let side_raw = 0.022 * (hole_rad - 0.35 * horn_hp);
        self.side_lp += rad_alpha * (side_raw - self.side_lp);
        let side = self.dc_side.process(self.side_lp);
        let left = (mono + side).clamp(-1.5, 1.5);
        let right = (mono - side).clamp(-1.5, 1.5);
        (left, right)
    }
}

// ============================================================================

// ============================================================================
// 内核 B2：CylindricalReedPipe（圆柱闭管簧管内核：唐代觱篥 / 唐代羌笛）
// ============================================================================

/// 圆柱管簧管声学配置（区分觱篥厚芦哨双簧 vs 羌笛轻竹片单簧）。
#[derive(Clone, Copy, Debug)]
struct CylindricalReedConfig {
    g_reed_0: f32,
    f_reed: f32,
    zeta_reed: f32,
    eps_beat: f32,
    f_c_holes: f32,
    alpha_wall: f32,
    formant1_hz: f32,
    formant1_q: f32,
    formant1_gain: f32,
    formant2_hz: f32,
    formant2_q: f32,
    formant2_gain: f32,
    rad_lp_hz: f32,
    rad_hp_hz: f32,
    reed_drive: f32,
    gd_offset_samples: f32,
    gd_slope_per_hz: f32,
    bend_semis_scale: f32,
}

/// 零堆分配圆柱闭管簧管物理内核（`kappa_apex = 0`，1/4 波长奇次泛音主导 + 2x 过采样非线性簧片 + 木管双峰辐射）。
#[derive(Clone)]
struct CylindricalReedPipe {
    sample_rate: f32,
    cfg: CylindricalReedConfig,
    bore_fwd: FracDelayLine<MAX_BORE_DELAY>,
    bore_bwd: FracDelayLine<MAX_BORE_DELAY>,
    wall_vt: ViscoThermalFilter,
    diplexer: ComplementaryDiplexer,
    formant1: SvfResonator,
    formant2: SvfResonator,
    rad_hp: SvfResonator,
    vocal_svf: SvfResonator,
    reed_y: f32,
    reed_v: f32,
    reed_prev_dp: f32,
    vocal_prev_u: f32,
    prev_bore_in: f32,
    decim_bore_out: HalfbandDecimator2x,
    dc_out: DcBlocker,
    rng: WindRng,
    flutter_phase: f32,
    pm_smooth: f32,
    tongue_smooth: f32,
    f0_smooth: f32,
    bend_smooth: f32,
    noise_lp: f32,
    rad_lp: f32,
    prev_end: f32,
    bore_env: f32,
    sustain_floor: f32,
}

impl CylindricalReedPipe {
    fn new(sample_rate: f32, cfg: CylindricalReedConfig, seed: u32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let mut wall_vt = ViscoThermalFilter::from_alpha(cfg.alpha_wall, sr);
        wall_vt.configure(cfg.alpha_wall, sr);
        let mut diplexer = ComplementaryDiplexer::default();
        diplexer.set_cutoff(cfg.f_c_holes, sr);
        let mut formant1 = SvfResonator::default();
        formant1.set_params(cfg.formant1_hz, cfg.formant1_q, sr);
        let mut formant2 = SvfResonator::default();
        formant2.set_params(cfg.formant2_hz, cfg.formant2_q, sr);
        let mut rad_hp = SvfResonator::default();
        rad_hp.set_params(cfg.rad_hp_hz, 0.72, sr);
        let mut vocal_svf = SvfResonator::default();
        vocal_svf.set_params(820.0, 1.8, sr * 2.0);
        Self {
            sample_rate: sr,
            cfg,
            bore_fwd: FracDelayLine::new(),
            bore_bwd: FracDelayLine::new(),
            wall_vt,
            diplexer,
            formant1,
            formant2,
            rad_hp,
            vocal_svf,
            reed_y: 1.0,
            reed_v: 0.0,
            reed_prev_dp: 0.0,
            vocal_prev_u: 0.0,
            prev_bore_in: 0.0,
            decim_bore_out: HalfbandDecimator2x::default(),
            dc_out: DcBlocker::new(28.0, sr),
            rng: WindRng::new(seed),
            flutter_phase: 0.0,
            pm_smooth: 0.0,
            tongue_smooth: 0.0,
            f0_smooth: 440.0,
            bend_smooth: 0.0,
            noise_lp: 0.0,
            rad_lp: 0.0,
            prev_end: 0.0,
            bore_env: 0.25,
            sustain_floor: 0.40,
        }
    }

    fn reset(&mut self) {
        self.bore_fwd.reset();
        self.bore_bwd.reset();
        self.wall_vt.reset();
        self.diplexer.reset();
        self.formant1.reset();
        self.formant2.reset();
        self.rad_hp.reset();
        self.vocal_svf.reset();
        self.reed_y = 1.0;
        self.reed_v = 0.0;
        self.reed_prev_dp = 0.0;
        self.vocal_prev_u = 0.0;
        self.prev_bore_in = 0.0;
        self.decim_bore_out.reset();
        self.dc_out.reset();
        self.pm_smooth = 0.0;
        self.tongue_smooth = 0.0;
        self.noise_lp = 0.0;
        self.rad_lp = 0.0;
        self.prev_end = 0.0;
        self.bore_env = 0.25;
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn reed_substep(
        &mut self,
        p_bore_in: f32,
        pm: f32,
        g_reed_eff: f32,
        omega_r: f32,
        zeta_r: f32,
        y_lip: f32,
        vocal_gain: f32,
    ) -> f32 {
        let dt = 1.0 / (self.sample_rate * 2.0);
        let (_, vocal_bp, _) = self.vocal_svf.tick(-self.vocal_prev_u);
        let p_vocal = vocal_gain * vocal_bp;

        let w2 = omega_r * omega_r;
        let c_damp = 2.0 * zeta_r * omega_r;
        let inv_dt = 1.0 / dt;
        let a_y = 2.0 * inv_dt * inv_dt + c_damp * inv_dt + 0.5 * w2;
        let eps_c = self.cfg.eps_beat.clamp(0.01, 0.10);
        let eps_a2 = 0.018 * 0.018;

        let exp_prev = libm::expf((-self.reed_y / eps_c).clamp(-20.0, 7.0));
        let prev_force = -c_damp * self.reed_v - w2 * (self.reed_y - y_lip) + w2 * eps_c * exp_prev
            - w2 * self.reed_prev_dp;
        let rhs_y = (2.0 * inv_dt * inv_dt + c_damp * inv_dt) * self.reed_y
            + (2.0 * inv_dt) * self.reed_v
            + 0.5 * (prev_force + w2 * y_lip);

        let mut y = self.reed_y;
        let mut dp = (pm + p_vocal) - 2.0 * p_bore_in;

        for _ in 0..3 {
            let arg = (-y / eps_c).clamp(-20.0, 7.0);
            let e_term = libm::expf(arg);
            let f1 = a_y * y - 0.5 * w2 * eps_c * e_term + 0.5 * w2 * dp - rhs_y;
            let df1_dy = a_y + 0.5 * w2 * e_term;
            let df1_ddp = 0.5 * w2;

            let y_rad = libm::sqrtf(y * y + eps_a2);
            let y_plus = 0.5 * (y + y_rad);
            let dy_plus_dy = 0.5 * (1.0 + y / y_rad);

            let dp_abs_s = libm::sqrtf(dp * dp + 5e-4);
            let sqrt_dp = libm::sqrtf(dp_abs_s);
            let flow_dp = dp / sqrt_dp;
            let dflow_ddp = (0.5 * dp * dp + 5e-4) / (dp_abs_s * sqrt_dp);

            let u_r = g_reed_eff * y_plus * flow_dp;
            let du_dy = g_reed_eff * dy_plus_dy * flow_dp;
            let du_ddp = g_reed_eff * y_plus * dflow_ddp;

            let p_bore = u_r + 2.0 * p_bore_in;
            let f2 = dp - (pm + p_vocal) + p_bore;
            let df2_dy = du_dy;
            let df2_ddp = 1.0 + du_ddp;

            let det = df1_dy * df2_ddp - df1_ddp * df2_dy;
            if libm::fabsf(det) > 1e-9 {
                let inv_det = 1.0 / det;
                let step_y = (f1 * df2_ddp - df1_ddp * f2) * inv_det;
                let step_dp = (df1_dy * f2 - f1 * df2_dy) * inv_det;
                y = (y - 0.85 * step_y).clamp(-0.25, 2.5);
                dp = (dp - 0.85 * step_dp).clamp(-3.0, 3.0);
            }
        }

        let v_new = (2.0 * (y - self.reed_y) * inv_dt - self.reed_v).clamp(-8000.0, 8000.0);
        self.reed_y = y;
        self.reed_v = v_new;
        self.reed_prev_dp = dp;

        let y_plus = 0.5 * (y + libm::sqrtf(y * y + eps_a2));
        let flow_dp = dp / libm::sqrtf(libm::sqrtf(dp * dp + 5e-4));
        let u_r = (g_reed_eff * y_plus * flow_dp).clamp(-2.5, 2.5);
        self.vocal_prev_u = u_r;

        let p_bore = (u_r + 2.0 * p_bore_in).clamp(-2.5, 2.5);
        (p_bore - p_bore_in).clamp(-2.5, 2.5)
    }

    #[inline]
    fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.cfg.formant1_gain = (self.cfg.formant1_gain * f1_gain_scale).clamp(0.15, 2.2);
        self.cfg.formant2_gain = (self.cfg.formant2_gain * f2_gain_scale).clamp(0.10, 2.0);
        self.cfg.rad_lp_hz = (self.cfg.rad_lp_hz * rad_lp_scale).clamp(900.0, 7500.0);
        self.cfg.reed_drive = (self.cfg.reed_drive * reed_drive_scale).clamp(0.45, 1.85);
        self.cfg.alpha_wall = (self.cfg.alpha_wall * wall_scale).clamp(0.005, 0.065);
        self.wall_vt = ViscoThermalFilter::from_alpha(self.cfg.alpha_wall, self.sample_rate);
    }

    fn tick_mono(&mut self, ctrl: &SuonaControl, detune_ratio: f32) -> f32 {
        let pm_tgt = ctrl.breath_pressure.clamp(0.0, 1.30);
        let f0_tgt = (ctrl.fingering_hz * detune_ratio).clamp(150.0, 1800.0);
        let tc_tgt = ctrl.tongue_contact.clamp(0.0, 1.0);
        let tc_alpha = if tc_tgt >= self.tongue_smooth {
            0.06
        } else {
            0.085
        };
        self.tongue_smooth += tc_alpha * (tc_tgt - self.tongue_smooth);
        let tc = self.tongue_smooth;

        if self.pm_smooth < 0.004 {
            self.f0_smooth = f0_tgt;
        } else {
            let f0_a = if tc > 0.35 { 0.09 } else { 0.008 };
            self.f0_smooth += f0_a * (f0_tgt - self.f0_smooth);
        }
        let pm_alpha = if pm_tgt >= self.pm_smooth {
            0.014
        } else {
            0.008
        };
        self.pm_smooth += pm_alpha * (pm_tgt - self.pm_smooth);
        self.bend_smooth += 0.009 * (ctrl.lip_bend.clamp(-1.0, 0.35) - self.bend_smooth);

        let df_rel = ((f0_tgt - self.f0_smooth).abs() / self.f0_smooth.max(100.0)).min(0.45);
        let release_gate = (self.pm_smooth / self.sustain_floor.max(0.14)).clamp(0.0, 1.0);
        let gate_sq = release_gate * release_gate;

        // 花舌调制
        self.flutter_phase += 27.0 / self.sample_rate;
        if self.flutter_phase >= 1.0 {
            self.flutter_phase -= 1.0;
        }
        let flut_sin = 0.5 + 0.5 * libm::sinf(TWO_PI * self.flutter_phase);
        let flut_wave = flut_sin * flut_sin;
        let flut_amt = ctrl.flutter.clamp(0.0, 1.0);
        let flut_mod = 1.0 - 0.13 * flut_amt * flut_wave;

        // 极微幅低带宽气流微扰（杜绝底噪嘶响）
        let raw_n = self.rng.next_bipolar();
        self.noise_lp += 0.035 * (raw_n - self.noise_lp);
        let noise_breath = self.noise_lp * 0.00012 * self.pm_smooth * gate_sq;
        let pm_eff = (self.pm_smooth * flut_mod * (1.0 - 0.08 * df_rel) + noise_breath).max(0.0);

        // 1/4 波长圆柱闭管往返延迟 = fs / (2 * f0) - 环路群延迟
        let bend_neg = (-self.bend_smooth).max(0.0);
        let bend_pos = self.bend_smooth.max(0.0);
        let pitch_bend_ratio =
            libm::powf(2.0, (self.bend_smooth * self.cfg.bend_semis_scale) / 12.0);
        let f0_eff = (self.f0_smooth * pitch_bend_ratio).clamp(130.0, 1900.0);

        let sr_scale = self.sample_rate / 48_000.0;
        let gd = (self.cfg.gd_offset_samples + self.cfg.gd_slope_per_hz * f0_eff) * sr_scale;
        let rt_half_wave =
            (0.5 * self.sample_rate / f0_eff - gd).clamp(6.0, (MAX_BORE_DELAY - 6) as f32);
        let d_half = 0.5 * rt_half_wave;

        let f_reed_eff =
            (self.cfg.f_reed * (1.0 - 0.16 * bend_neg + 0.08 * bend_pos)).clamp(950.0, 3200.0);
        let omega_r = TWO_PI * f_reed_eff;
        let zeta_r = (self.cfg.zeta_reed * (1.0 + 0.10 * bend_neg) + 0.08).clamp(0.18, 0.95);
        let y_lip = (1.0 + 0.05 * bend_neg - 0.05 * bend_pos).clamp(0.75, 1.20);
        let vocal_gain = (0.05 + 0.05 * bend_neg).clamp(0.03, 0.14) * gate_sq;
        self.vocal_svf.set_params(
            ctrl.vocal_formant_hz.clamp(480.0, 1450.0),
            1.7 + 0.35 * bend_neg,
            self.sample_rate * 2.0,
        );

        let p_bore_in = self.bore_bwd.read_cubic(d_half);
        let p_in_mid = 0.5 * (self.prev_bore_in + p_bore_in);
        self.prev_bore_in = p_bore_in;

        let pm_drop = ((self.pm_smooth - pm_tgt) / 0.05).clamp(0.0, 1.0);
        let g_reed_eff = self.cfg.g_reed_0 * libm::powf(release_gate, 0.85) * (1.0 - 0.52 * tc);
        let zeta_eff =
            (zeta_r + 0.45 * (1.0 - release_gate) + 0.22 * pm_drop + 0.42 * tc + 0.08 * df_rel)
                .clamp(0.18, 1.65);

        let p_out_0 = self.reed_substep(
            p_in_mid, pm_eff, g_reed_eff, omega_r, zeta_eff, y_lip, vocal_gain,
        );
        let p_out_1 = self.reed_substep(
            p_bore_in, pm_eff, g_reed_eff, omega_r, zeta_eff, y_lip, vocal_gain,
        );
        let p_fwd_in = self.decim_bore_out.decimate(p_out_0, p_out_1);

        self.bore_fwd.push(p_fwd_in.clamp(-2.5, 2.5));
        let p_end_raw = self.bore_fwd.read_cubic(d_half);
        let p_end = self.wall_vt.process(p_end_raw);

        let (p_lp, p_hp) = self.diplexer.split(p_end);
        let refl_gain =
            -0.982 * (0.84 + 0.16 * release_gate) * (1.0 - 0.05 * df_rel) * (1.0 - 0.14 * tc);
        self.bore_bwd.push((refl_gain * p_lp).clamp(-2.5, 2.5));

        // 圆柱木/竹管自然辐射（无铜碗号角激波，保留温暖奇次基频 + 人声/木管双共振峰）
        let pm_expr = ((self.pm_smooth - 0.36) / 0.34).clamp(0.0, 1.85);
        let drv = (self.cfg.reed_drive * (0.90 + 0.30 * pm_expr)).clamp(0.85, 2.60);
        let asym = 0.22_f32;
        let p_reed = (libm::tanhf(drv * (p_end + asym)) - libm::tanhf(drv * asym)) / drv.sqrt();
        let dp = p_reed - 0.72 * self.prev_end;
        self.prev_end = p_reed;

        let (_, f1_bp, _) = self.formant1.tick(p_reed + 0.20 * dp);
        let (_, f2_bp, _) = self.formant2.tick(p_reed + 0.55 * dp);
        let rad_mix = 0.42 * p_reed
            + 0.28 * p_hp
            + self.cfg.formant1_gain * f1_bp
            + self.cfg.formant2_gain * f2_bp;
        let (_, _, hp_out) = self.rad_hp.tick(rad_mix);

        let reg_level = libm::powf(440.0 / f0_eff, 0.25).clamp(0.82, 1.25);
        let raw_out = reg_level * hp_out;

        let env_a = if raw_out.abs() > self.bore_env {
            0.004
        } else {
            0.0012
        };
        if release_gate > 0.35 && tc < 0.12 && df_rel < 0.03 {
            self.bore_env += env_a * (raw_out.abs() - self.bore_env);
        } else if release_gate <= 0.35 {
            self.bore_env += 0.0015 * (0.28 - self.bore_env);
        }
        let post_norm = (0.30 / (self.bore_env + 0.16)).clamp(0.68, 1.35);
        let level_gain = 1.0 + (post_norm - 1.0) * release_gate;
        let expr_gain = (0.48 + 0.52 * pm_expr).clamp(0.45, 1.38);
        let rad_taper = 0.02 + 0.98 * libm::powf(release_gate, 1.05);
        let tongue_rad = 1.0 - 0.22 * tc;
        let flut_rad = 1.0 - 0.30 * flut_amt * flut_wave;

        let lp_hz =
            (self.cfg.rad_lp_hz * (0.45 + 0.55 * release_gate) * (0.80 + 0.20 * pm_expr.min(1.4)))
                .clamp(900.0, self.sample_rate * 0.40);
        let lp_a = (TWO_PI * lp_hz / self.sample_rate).clamp(0.02, 0.85);
        let pre_lp = level_gain * expr_gain * rad_taper * tongue_rad * flut_rad * raw_out;
        self.rad_lp += lp_a * (pre_lp - self.rad_lp);
        let sat = 0.92 * libm::tanhf((self.rad_lp * 1.15) / 0.92);
        self.dc_out.process(sat)
    }
}

/// 唐代觱篥（筚篥）实时物理建模引擎（零堆分配）。
///
/// 还原唐代“竹管 + 厚芦哨”宫廷头管的**悲烈高亢与凄怆余韵**：
/// - 圆柱竹管基振叠加宽厚双簧不对称偶次谐波，经 560 Hz 竹腔底盘、1300 Hz 悲烈鼻音共振峰与
///   2480 Hz 高亢穿透亮峰塑形，配合动态 12 dB/oct 木竹辐射低通；
/// - 强吹时高亢有冲击力；收音/尾音阶段内置缓慢气息拖尾惯性（气断声犹连）、自然“尾音悲落”
///   微降音滑落（松唇叹气感）与暗化竹腔余韵，消除干涩截断感，呈现盛唐筚篥苍凉哀婉的尾韵。
#[derive(Clone)]
pub struct CoupledTangBiliEngine {
    sample_rate: f32,
    pipe: CylindricalReedPipe,
    body_svf: SvfResonator,
    tragic_svf: SvfResonator,
    bite_svf: SvfResonator,
    rad_lp2: SvfResonator,
    chuff_svf: SvfResonator,
    grit_svf: SvfResonator,
    tail_lp: f32,
    tail_delay: FracDelayLine<4096>,
    rng: WindRng,
    drift_lp1: f32,
    drift_lp2: f32,
    pitch_drift_lp1: f32,
    pitch_drift_lp2: f32,
    rough_lp: f32,
    bore_sq_lp: f32,
    pm_fast: f32,
    pm_slow: f32,
    pm_tail: f32,
    last_f0_hz: f32,
    attack_chuff_env: f32,
    side_lp: f32,
    dc_out: DcBlocker,
    dc_side: DcBlocker,
}

impl CoupledTangBiliEngine {
    const CFG: CylindricalReedConfig = CylindricalReedConfig {
        g_reed_0: 0.35,
        f_reed: 1920.0,
        zeta_reed: 0.78,
        eps_beat: 0.098,
        f_c_holes: 2150.0,
        alpha_wall: 0.036,
        formant1_hz: 1140.0,
        formant1_q: 2.10,
        formant1_gain: 0.92,
        formant2_hz: 2450.0,
        formant2_q: 2.15,
        formant2_gain: 1.24,
        rad_lp_hz: 6000.0,
        rad_hp_hz: 145.0,
        reed_drive: 0.76,
        gd_offset_samples: 9.85,
        gd_slope_per_hz: -0.00105,
        bend_semis_scale: 2.35,
    };

    /// 构造唐代觱篥物理引擎。
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let mut body_svf = SvfResonator::default();
        body_svf.set_params(430.0, 1.55, sr);
        let mut tragic_svf = SvfResonator::default();
        tragic_svf.set_params(960.0, 2.55, sr);
        let mut bite_svf = SvfResonator::default();
        bite_svf.set_params(2080.0, 1.90, sr);
        let mut rad_lp2 = SvfResonator::default();
        rad_lp2.set_params(3400.0, 0.70, sr);
        let mut chuff_svf = SvfResonator::default();
        chuff_svf.set_params(1480.0, 1.65, sr);
        let mut grit_svf = SvfResonator::default();
        grit_svf.set_params(1850.0, 1.35, sr);
        Self {
            sample_rate: sr,
            pipe: {
                let mut p = CylindricalReedPipe::new(sr, Self::CFG, 0x4249_4C49);
                p.sustain_floor = 0.22;
                p
            },
            body_svf,
            tragic_svf,
            bite_svf,
            rad_lp2,
            chuff_svf,
            grit_svf,
            tail_lp: 0.0,
            tail_delay: FracDelayLine::new(),
            rng: WindRng::new(0x5441_4E47),
            drift_lp1: 0.0,
            drift_lp2: 0.0,
            pitch_drift_lp1: 0.0,
            pitch_drift_lp2: 0.0,
            rough_lp: 0.0,
            bore_sq_lp: 0.0,
            pm_fast: 0.0,
            pm_slow: 0.0,
            pm_tail: 0.0,
            last_f0_hz: 440.0,
            attack_chuff_env: 0.0,
            side_lp: 0.0,
            dc_out: DcBlocker::new(32.0, sr),
            dc_side: DcBlocker::new(28.0, sr),
        }
    }

    /// 重置唐代觱篥状态。
    pub fn reset(&mut self) {
        self.pipe.reset();
        self.body_svf.reset();
        self.tragic_svf.reset();
        self.bite_svf.reset();
        self.rad_lp2.reset();
        self.chuff_svf.reset();
        self.grit_svf.reset();
        self.tail_lp = 0.0;
        self.tail_delay.reset();
        self.drift_lp1 = 0.0;
        self.drift_lp2 = 0.0;
        self.pitch_drift_lp1 = 0.0;
        self.pitch_drift_lp2 = 0.0;
        self.rough_lp = 0.0;
        self.bore_sq_lp = 0.0;
        self.pm_fast = 0.0;
        self.pm_slow = 0.0;
        self.pm_tail = 0.0;
        self.last_f0_hz = 440.0;
        self.attack_chuff_env = 0.0;
        self.side_lp = 0.0;
        self.dc_out.reset();
        self.dc_side.reset();
    }

    /// 40 维 HL 物理声学缩放接口（调整共振峰、辐射低通、簧片非线性驱动与管壁阻尼）。
    pub fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.pipe.cfg = Self::CFG;
        self.pipe.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
    }

    /// 处理单样本立体声输出。
    #[inline]
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let sr = self.sample_rate;
        let pm_in = ctrl.breath_pressure.clamp(0.0, 1.30);
        if pm_in > 0.05 && ctrl.fingering_hz > 120.0 {
            self.last_f0_hz = ctrl.fingering_hz;
        }
        let active_f0 = if pm_in > 0.05 {
            ctrl.fingering_hz
        } else {
            self.last_f0_hz
        };

        // 1. 缓慢有机气息起伏与微音高张力（2.4 Hz 人声叹息感）
        let r1 = self.rng.next_bipolar();
        let r2 = self.rng.next_bipolar();
        let r3 = self.rng.next_bipolar();
        let a_drift = (TWO_PI * 2.4 / sr).clamp(1e-5, 0.05);
        self.drift_lp1 += a_drift * (r1 - self.drift_lp1);
        self.drift_lp2 += a_drift * (self.drift_lp1 - self.drift_lp2);
        self.pitch_drift_lp1 += a_drift * (r2 - self.pitch_drift_lp1);
        self.pitch_drift_lp2 += a_drift * (self.pitch_drift_lp1 - self.pitch_drift_lp2);
        let a_rough = (TWO_PI * 34.0 / sr).clamp(1e-4, 0.15);
        self.rough_lp += a_rough * (r3 - self.rough_lp);

        // 2. 非对称气息包络：起吹利落，收尾延长拖尾（气断声犹连，避免硬截断）
        let a_tail = if pm_in >= self.pm_tail {
            (1.0 / (0.014 * sr)).clamp(1e-4, 0.2)
        } else {
            // 约 125 ms 柔和松气拖尾，配合声部释音包络自然渐弱，避免 600ms 平台后骤降
            (1.0 / (0.125 * sr)).clamp(1e-5, 0.02)
        };
        self.pm_tail += a_tail * (pm_in - self.pm_tail);

        // 尾音悲落强度（当外部收气时平滑抬头，驱动松唇微降音与暗化悲腔）
        let release_drop = ((self.pm_tail - pm_in) / 0.42).clamp(0.0, 1.0);
        let pm_drive = pm_in.max(self.pm_tail * 0.96);

        let gate_live = (pm_drive / 0.20).clamp(0.0, 1.0);
        let pm_drift = 1.0 + 0.04 * self.drift_lp2 * gate_live;
        let pitch_drift_ratio = 1.0 + 0.0022 * self.pitch_drift_lp2 * gate_live;

        // 3. 起吹短促气柱冲击（~34 ms 厚芦哨起振瞬态）
        let a_fast = (1.0 / (0.008 * sr)).clamp(1e-4, 0.2);
        let a_slow = (1.0 / (0.048 * sr)).clamp(1e-5, 0.05);
        self.pm_fast += a_fast * (pm_in - self.pm_fast);
        self.pm_slow += a_slow * (pm_in - self.pm_slow);
        let onset_rise = (self.pm_fast - self.pm_slow).max(0.0);
        let chuff_decay = 1.0 - (1.0 / (0.032 * sr)).clamp(1e-5, 0.06);
        self.attack_chuff_env =
            (self.attack_chuff_env * chuff_decay + onset_rise * 0.10).clamp(0.0, 1.0);

        // 尾音松唇自然悲落（约 25–45 音分叹息式微降，仅在收气尾音触发，不影响稳态音准）
        let release_weep_bend = -0.042 * release_drop * release_drop;
        let onset_bend = if ctrl.lip_bend.abs() < 0.05 {
            -0.050 * self.attack_chuff_env
        } else {
            0.0
        };

        // 将演奏气压强平稳映射至双簧片纯净满振窗口（0.58..0.77），彻底避开低音区倍周期分叉与亚阈值死区
        let play_u = (pm_drive / 0.16).clamp(0.0, 1.0);
        let play_smooth = play_u * play_u * (3.0 - 2.0 * play_u);
        let reed_pm = play_smooth * (0.58 + 0.19 * pm_drive.clamp(0.0, 1.0));
        let mut mod_ctrl = *ctrl;
        mod_ctrl.breath_pressure = (reed_pm * pm_drift).clamp(0.0, 0.78);
        mod_ctrl.fingering_hz = (active_f0 * pitch_drift_ratio).clamp(150.0, 1800.0);
        mod_ctrl.lip_bend = (ctrl.lip_bend + onset_bend + release_weep_bend).clamp(-1.0, 0.35);

        // 4. 圆柱竹管双簧核心振荡 + 归一化双簧不对称脉冲谐波（生成充沛 2f/3f/4f/5f 悲烈穿透力与自然波峰因数）
        let bore_raw = self.pipe.tick_mono(&mod_ctrl, 1.0);
        let bn = (bore_raw * 2.4).clamp(-1.8, 1.8);
        let sq = bn * bn;
        let a_dc = (TWO_PI * 22.0 / sr).clamp(1e-5, 0.05);
        self.bore_sq_lp += a_dc * (sq - self.bore_sq_lp);
        let even_harm = (sq - self.bore_sq_lp).clamp(-1.6, 1.6);
        let dyn_u = ((self.pm_tail - 0.18) / 0.68).clamp(0.0, 1.20);
        let bore = bore_raw + (0.24 + 0.10 * dyn_u) * even_harm + (0.11 + 0.06 * dyn_u) * bn * sq;

        // 5. 硬木粗管厚腔（430 Hz）+ 雅乐悲笳鼻腔哭音（960 Hz）+ 粗芦哨沙哑穿透峰（2080 Hz）
        let tail_darken = 1.0 - 0.58 * release_drop;
        let (_, body_bp, _) = self.body_svf.tick(bore);
        let (_, tragic_bp, _) = self.tragic_svf.tick(bore);
        let (_, bite_bp, _) = self.bite_svf.tick(bore);
        let shaped = 0.28 * bore
            + (0.34 + 0.14 * release_drop) * body_bp
            + (0.82 + 0.24 * dyn_u) * tragic_bp
            + (0.28 + 0.22 * dyn_u) * tail_darken * bite_bp;

        // 6. 极轻起吹气冲（保持纯净竹管芦哨声，杜绝宽带嘶噪）
        let n_air = self.rng.next_bipolar();
        let chuff_freq = (active_f0 * 1.5 + 580.0).clamp(800.0, 2200.0);
        self.chuff_svf.set_params(chuff_freq, 2.2, sr);
        let (_, chuff_bp, _) = self.chuff_svf.tick(n_air);
        let chuff_sig = chuff_bp * 0.005 * self.attack_chuff_env * gate_live;

        // 7. 二阶木竹自然辐射低通：保留 2-4.5 kHz 穿透泛音，尾音顺滑暗化
        let lp_hz = ((2100.0 + 1600.0 * dyn_u) * (1.0 - 0.42 * release_drop)).clamp(1300.0, 3900.0);
        self.rad_lp2.set_params(lp_hz, 0.72, sr);
        let (rad_out, _, _) = self.rad_lp2.tick(shaped + chuff_sig);

        // 8. 极轻近场竹腔空气余韵（19 ms / 41 ms / 67 ms 温和衰减反射）
        let sr_scale = sr / 48_000.0;
        let d1 = (912.0 * sr_scale).clamp(64.0, 4000.0);
        let d2 = (1968.0 * sr_scale).clamp(128.0, 4000.0);
        let d3 = (3216.0 * sr_scale).clamp(256.0, 4000.0);
        let tap1 = self.tail_delay.read_linear(d1);
        let tap2 = self.tail_delay.read_linear(d2);
        let tap3 = self.tail_delay.read_linear(d3);
        let tail_wet = 0.50 * tap1 + 0.34 * tap2 + 0.22 * tap3;
        let a_tlp = (TWO_PI * 1650.0 / sr).clamp(0.01, 0.5);
        self.tail_lp += a_tlp * (tail_wet - self.tail_lp);
        self.tail_delay
            .push((rad_out + 0.40 * self.tail_lp).clamp(-2.0, 2.0));

        // 保持充裕线性动态余量并使松气尾音顺滑渐弱至零（消除 0.16 阈值悬崖跌落）
        let expr_env = play_smooth * libm::powf(pm_drive.clamp(0.0, 1.15), 0.84);
        let mixed = (rad_out + 0.18 * self.tail_lp) * expr_env;
        let sat = 0.94 * libm::tanhf((mixed * 0.72) / 0.94);
        let mono = self.dc_out.process(sat);

        self.side_lp += 0.14 * (mono - self.side_lp);
        let side = self
            .dc_side
            .process((mono - self.side_lp) * 0.15 + 0.10 * (tap1 - tap2));
        (mono + side, mono - side)
    }
}

/// 唐代双管羌笛实时物理建模引擎（零堆分配）。
///
/// 还原羌族/唐代边塞双管并列竖吹竹簧笛：两支相同音孔的圆柱竹管各自配备轻薄竹片单簧，
/// 存在约 7–8 音分的天然微音差（`+3.8 / -3.7 cents`），同时发声产生苍凉悠远的 1.5–2.6 Hz 拍音颤韵。
#[derive(Clone)]
pub struct CoupledTangQiangdiEngine {
    pipe_a: CylindricalReedPipe,
    pipe_b: CylindricalReedPipe,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
}

impl CoupledTangQiangdiEngine {
    const CFG: CylindricalReedConfig = CylindricalReedConfig {
        g_reed_0: 0.33,
        f_reed: 2880.0,
        zeta_reed: 0.80,
        eps_beat: 0.072,
        f_c_holes: 2850.0,
        alpha_wall: 0.034,
        formant1_hz: 1580.0,
        formant1_q: 1.60,
        formant1_gain: 0.68,
        formant2_hz: 3320.0,
        formant2_q: 2.20,
        formant2_gain: 1.32,
        rad_lp_hz: 6800.0,
        rad_hp_hz: 285.0,
        reed_drive: 0.68,
        gd_offset_samples: 7.36,
        gd_slope_per_hz: -0.00045,
        bend_semis_scale: 1.6,
    };

    /// 构造唐代双管羌笛物理引擎。
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let mut pipe_a = CylindricalReedPipe::new(sr, Self::CFG, 0x5149_414E);
        let mut pipe_b = CylindricalReedPipe::new(sr, Self::CFG, 0x4744_4932);
        pipe_a.sustain_floor = 0.22;
        pipe_b.sustain_floor = 0.22;
        Self {
            pipe_a,
            pipe_b,
            dc_l: DcBlocker::new(32.0, sr),
            dc_r: DcBlocker::new(32.0, sr),
        }
    }

    /// 重置双管羌笛状态。
    pub fn reset(&mut self) {
        self.pipe_a.reset();
        self.pipe_b.reset();
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 40 维 HL 物理声学缩放接口（同步标定双支平行圆柱竹管）。
    pub fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.pipe_a.cfg = Self::CFG;
        self.pipe_a.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
        self.pipe_b.cfg = Self::CFG;
        self.pipe_b.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
    }

    /// 处理单样本立体声输出（两管微偏左右，单声道混缩时呈现自然双管拍音）。
    #[inline]
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let pm_in = ctrl.breath_pressure.clamp(0.0, 1.25);
        let play_u = (pm_in / 0.16).clamp(0.0, 1.0);
        let play_smooth = play_u * play_u * (3.0 - 2.0 * play_u);
        let mut adj = *ctrl;
        adj.breath_pressure =
            (play_smooth * (0.58 + 0.19 * pm_in.clamp(0.0, 1.0))).clamp(0.0, 0.78);
        // 双支细竹管 ~6.8 cents 边塞拍音（0.68/0.32 配比）：清晰空灵双管颤韵且无反相掐断
        let a = self.pipe_a.tick_mono(&adj, 1.00196);
        let b = self.pipe_b.tick_mono(&adj, 0.99804);
        let mono_core = 0.74 * a + 0.26 * b;
        let mn = (mono_core * 2.0).clamp(-1.8, 1.8);
        let sq = mn * mn;
        // 轻薄削竹单簧：以中空奇次泛音清冽感为主，仅极轻偶次光泽，与筚篥厚重双簧彻底拉开
        let warm = mono_core + 0.045 * sq + 0.055 * mn * sq;
        let expr_env = play_smooth * libm::powf(pm_in.clamp(0.0, 1.15), 0.84);
        let l = self.dc_l.process((warm + 0.16 * (a - b)) * expr_env * 0.88);
        let r = self.dc_r.process((warm - 0.16 * (a - b)) * expr_env * 0.88);
        (0.96 * libm::tanhf(l / 0.96), 0.96 * libm::tanhf(r / 0.96))
    }
}

/// 葫芦丝耦合物理引擎（葫芦气室共鸣 + 圆柱竹管自由铜簧主管 + 可控柔和附管持续低音）。
#[derive(Clone)]
pub struct CoupledHulusiEngine {
    melody: CylindricalReedPipe,
    drone: CylindricalReedPipe,
    drone_freq_hz: f32,
    drone_mix: f32,
    base_cfg: CylindricalReedConfig,
}

impl CoupledHulusiEngine {
    const CFG: CylindricalReedConfig = CylindricalReedConfig {
        g_reed_0: 0.42,
        f_reed: 1680.0,
        zeta_reed: 0.56,
        eps_beat: 0.032,
        f_c_holes: 1180.0,
        alpha_wall: 0.024,
        formant1_hz: 360.0,
        formant1_q: 1.45,
        formant1_gain: 0.92,
        formant2_hz: 780.0,
        formant2_q: 1.40,
        formant2_gain: 0.56,
        rad_lp_hz: 1920.0,
        rad_hp_hz: 185.0,
        reed_drive: 0.79,
        gd_offset_samples: 11.60,
        gd_slope_per_hz: -0.00118,
        bend_semis_scale: 1.8,
    };

    /// 构造葫芦丝实时耦合引擎。
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        Self {
            melody: CylindricalReedPipe::new(sr, Self::CFG, 0x4855_4C55),
            drone: CylindricalReedPipe::new(sr, Self::CFG, 0x4855_4452),
            drone_freq_hz: 293.66,
            drone_mix: 0.17,
            base_cfg: Self::CFG,
        }
    }

    /// 重置葫芦丝状态。
    pub fn reset(&mut self) {
        self.melody.reset();
        self.drone.reset();
    }

    /// 配置持续音附管音高与混合比例（`0.0..=0.35`）。
    pub fn set_drone(&mut self, freq_hz: f32, mix: f32) {
        self.drone_freq_hz = freq_hz.clamp(140.0, 587.33);
        self.drone_mix = mix.clamp(0.0, 0.35);
    }

    /// 应用 40 维 HL 音色微调缩放因子。
    pub fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.melody.cfg = self.base_cfg;
        self.melody.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
        self.drone.cfg = self.base_cfg;
        self.drone.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale * 0.75,
            rad_lp_scale * 0.85,
            reed_drive_scale * 0.88,
            wall_scale,
        );
    }

    /// 单样本处理，返回立体声输出。
    #[inline]
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let m = self.melody.tick_mono(ctrl, 1.0);
        let d = if self.drone_mix > 0.002 && ctrl.breath_pressure > 0.04 {
            let mut d_ctrl = *ctrl;
            d_ctrl.fingering_hz = self.drone_freq_hz;
            d_ctrl.breath_pressure = (ctrl.breath_pressure * 0.78).min(0.65);
            d_ctrl.lip_bend = 0.0;
            d_ctrl.tongue_contact = 0.0;
            self.drone.tick_mono(&d_ctrl, 1.0) * self.drone_mix
        } else {
            0.0
        };
        let l = 0.92 * m + 0.85 * d;
        let r = 0.92 * m + 1.15 * d;
        (l, r)
    }
}

/// 巴乌耦合物理引擎（横吹圆柱竹管自由铜簧：纯奇次泛音为主、温润醇厚如单簧管低音区、平滑滑音揉弦）。
#[derive(Clone)]
pub struct CoupledBawuEngine {
    pipe: CylindricalReedPipe,
    base_cfg: CylindricalReedConfig,
}

impl CoupledBawuEngine {
    const CFG: CylindricalReedConfig = CylindricalReedConfig {
        g_reed_0: 0.44,
        f_reed: 1820.0,
        zeta_reed: 0.54,
        eps_beat: 0.028,
        f_c_holes: 1280.0,
        alpha_wall: 0.018,
        formant1_hz: 580.0,
        formant1_q: 1.42,
        formant1_gain: 0.74,
        formant2_hz: 1420.0,
        formant2_q: 1.62,
        formant2_gain: 0.78,
        rad_lp_hz: 3180.0,
        rad_hp_hz: 175.0,
        reed_drive: 0.75,
        gd_offset_samples: 10.74,
        gd_slope_per_hz: -0.00078,
        bend_semis_scale: 2.0,
    };

    /// 构造巴乌实时耦合引擎。
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        Self {
            pipe: CylindricalReedPipe::new(sr, Self::CFG, 0x4241_5755),
            base_cfg: Self::CFG,
        }
    }

    /// 重置巴乌状态。
    pub fn reset(&mut self) {
        self.pipe.reset();
    }

    /// 应用 40 维 HL 音色微调缩放因子。
    pub fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.pipe.cfg = self.base_cfg;
        self.pipe.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
    }

    /// 单样本处理，返回立体声输出。
    #[inline]
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let y = self.pipe.tick_mono(ctrl, 1.0);
        (y, y)
    }
}

/// 芦笙耦合物理引擎（多管自由铜簧竹管口风琴：明亮饱满的簧管主音 + 可控五度交感共鸣管，爽朗吐音）。
#[derive(Clone)]
pub struct CoupledLushengEngine {
    lead: CylindricalReedPipe,
    symp: CylindricalReedPipe,
    symp_mix: f32,
    base_cfg: CylindricalReedConfig,
}

impl CoupledLushengEngine {
    const CFG: CylindricalReedConfig = CylindricalReedConfig {
        g_reed_0: 0.42,
        f_reed: 2450.0,
        zeta_reed: 0.64,
        eps_beat: 0.058,
        f_c_holes: 1920.0,
        alpha_wall: 0.020,
        formant1_hz: 860.0,
        formant1_q: 1.60,
        formant1_gain: 0.66,
        formant2_hz: 2480.0,
        formant2_q: 1.72,
        formant2_gain: 1.15,
        rad_lp_hz: 6200.0,
        rad_hp_hz: 210.0,
        reed_drive: 0.86,
        gd_offset_samples: 8.12,
        gd_slope_per_hz: -0.00038,
        bend_semis_scale: 1.2,
    };

    /// 构造芦笙实时耦合引擎。
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        Self {
            lead: CylindricalReedPipe::new(sr, Self::CFG, 0x4C55_5348),
            symp: CylindricalReedPipe::new(sr, Self::CFG, 0x4C55_5359),
            symp_mix: 0.24,
            base_cfg: Self::CFG,
        }
    }

    /// 重置芦笙状态。
    pub fn reset(&mut self) {
        self.lead.reset();
        self.symp.reset();
    }

    /// 设置芦笙五度和声交感管混合比例（`0.0..=0.35`）。
    pub fn set_sympathetic_mix(&mut self, mix: f32) {
        self.symp_mix = mix.clamp(0.0, 0.35);
    }

    /// 应用 40 维 HL 音色微调缩放因子。
    pub fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.lead.cfg = self.base_cfg;
        self.lead.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
        self.symp.cfg = self.base_cfg;
        self.symp.set_hl_scales(
            f1_gain_scale * 0.9,
            f2_gain_scale * 0.85,
            rad_lp_scale * 0.92,
            reed_drive_scale * 0.92,
            wall_scale,
        );
    }

    /// 单样本处理，返回立体声输出。
    #[inline]
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let a = self.lead.tick_mono(ctrl, 1.0);
        let b = if self.symp_mix > 0.002 && ctrl.breath_pressure > 0.05 {
            let mut s_ctrl = *ctrl;
            let f5 = if ctrl.fingering_hz > 260.0 {
                ctrl.fingering_hz * 0.6666667
            } else {
                ctrl.fingering_hz * 1.5
            };
            s_ctrl.fingering_hz = f5.clamp(160.0, 1200.0);
            s_ctrl.breath_pressure = (ctrl.breath_pressure * 0.82).min(0.75);
            self.symp.tick_mono(&s_ctrl, 1.0) * self.symp_mix
        } else {
            0.0
        };
        let l = 0.88 * a + 0.92 * b;
        let r = 0.88 * a + 1.08 * b;
        (l, r)
    }
}

// 内核 C：JetHelmholtzVessel（陶埙：8 指孔并联赫姆霍兹腔 + 3D 非谐陶腔模态 + 俯仰吹联动）
// ============================================================================

/// 唐代十七簧笙（P0）：紫竹苗管自由铜簧 + 铜笙斗共鸣腔，支持多音合竹（纯五/纯四/八度叠置）。
#[derive(Clone)]
pub struct CoupledTangShengEngine {
    lead: CylindricalReedPipe,
    hezhu: CylindricalReedPipe,
    hezhu_ratio: f32,
    hezhu_mix: f32,
    base_cfg: CylindricalReedConfig,
    /// 按孔气门平滑包络（0..=1），消除自由簧起振/停振跨越 Hopf 阈值的喀哒破音。
    hole_env: f32,
    /// 锁存最近有效音高与声压，保证松孔衰减期间波导持续稳定衰减而不呛簧。
    last_hz: f32,
    last_pm: f32,
    sample_rate: f32,
}

impl CoupledTangShengEngine {
    const CFG: CylindricalReedConfig = CylindricalReedConfig {
        g_reed_0: 0.50,
        f_reed: 2450.0,
        zeta_reed: 0.42,
        eps_beat: 0.056,
        f_c_holes: 1750.0,
        alpha_wall: 0.015,
        formant1_hz: 960.0,
        formant1_q: 1.55,
        formant1_gain: 0.72,
        formant2_hz: 2480.0,
        formant2_q: 1.65,
        formant2_gain: 0.98,
        rad_lp_hz: 5600.0,
        rad_hp_hz: 210.0,
        reed_drive: 1.15,
        gd_offset_samples: 8.98,
        gd_slope_per_hz: -0.00052,
        bend_semis_scale: 0.65,
    };

    /// 构造唐笙实时耦合引擎（默认单管纯净，配合复音 MIDI 演奏任意合竹和声；亦可通过 `set_hezhu` 启用单键合竹副管）。
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        Self {
            lead: CylindricalReedPipe::new(sr, Self::CFG, 0x5453_4845),
            hezhu: CylindricalReedPipe::new(sr, Self::CFG, 0x5453_485A),
            hezhu_ratio: 1.498_307, // 纯五度合竹默认比值
            hezhu_mix: 0.0,
            base_cfg: Self::CFG,
            hole_env: 0.0,
            last_hz: 440.0,
            last_pm: 0.0,
            sample_rate: sr,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.lead.reset();
        self.hezhu.reset();
        self.hole_env = 0.0;
        self.last_pm = 0.0;
    }

    /// 配置单键合竹副管音程比（如 1.5 纯五、1.3333 纯四、2.0 八度）与混合比例（`0.0..=0.85`）。
    pub fn set_hezhu(&mut self, ratio: f32, mix: f32) {
        self.hezhu_ratio = ratio.clamp(0.5, 2.0);
        self.hezhu_mix = mix.clamp(0.0, 0.85);
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.lead.cfg = self.base_cfg;
        self.lead.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
        self.hezhu.cfg = self.base_cfg;
        self.hezhu.set_hl_scales(
            f1_gain_scale * 0.95,
            f2_gain_scale * 0.92,
            rad_lp_scale * 0.96,
            reed_drive_scale * 0.96,
            wall_scale,
        );
    }

    #[inline]
    fn shape_free_reed(x: f32, bp_norm: f32) -> f32 {
        // 波导外自由铜簧清亮整数次泛音整形（切比雪夫纯整数次谐波 H2~H5 + 柔和铜簧非对称饱和，零次谐波破音）
        let u = (x * (5.2 + 2.4 * bp_norm)).clamp(-1.0, 1.0);
        let u2 = u * u;
        let t2 = 2.0 * u2 - 1.0;
        let t3 = u * (4.0 * u2 - 3.0);
        let t4 = 8.0 * u2 * u2 - 8.0 * u2 + 1.0;
        let t5 = u * (16.0 * u2 * u2 - 20.0 * u2 + 5.0);
        let bright = 0.55 + 0.45 * bp_norm;
        // 铜簧自由振动特征：清朗基频 + 适度偶次温暖(H2/H4) + 晶莹奇次竹管光泽(H3/H5)
        let rich = u
            + 0.24 * bright * (t2 + 1.0) * 0.5
            + 0.30 * bright * t3
            + 0.14 * bright * (t4 - 1.0) * 0.5
            + 0.16 * bright * t5;
        let y = libm::tanhf(rich * 0.85) * 0.90;
        y.clamp(-0.90, 0.90)
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let bp = ctrl.breath_pressure.clamp(0.0, 1.30);
        let is_on = bp > 0.04;
        if is_on {
            self.last_hz = ctrl.fingering_hz.clamp(180.0, 1800.0);
            // 严格锁在柱管单周期纯净极限环区间（0.395..=0.430），彻底杜绝 0.5/1.5/2.5 次谐波倍周期破音
            let target_pm = (0.398 + 0.030 * bp.min(1.0)).clamp(0.398, 0.428);
            self.last_pm += 0.004 * (target_pm - self.last_pm);
        }

        // 按孔气门包络：起音 ~28ms 平滑打开，松孔 ~60ms 平滑闭合
        let env_tgt = if is_on { bp.min(1.0) } else { 0.0 };
        let atk_a = 1.0 - libm::expf(-1.0 / (0.028 * self.sample_rate).max(16.0));
        let rel_a = 1.0 - libm::expf(-1.0 / (0.060 * self.sample_rate).max(32.0));
        let a_env = if env_tgt > self.hole_env {
            atk_a
        } else {
            rel_a
        };
        self.hole_env += a_env * (env_tgt - self.hole_env);

        if self.hole_env < 1e-4 && !is_on {
            if self.last_pm > 0.0 {
                self.lead.reset();
                self.hezhu.reset();
                self.last_pm = 0.0;
            }
            return (0.0, 0.0);
        }

        let mut pipe_ctrl = *ctrl;
        pipe_ctrl.fingering_hz = self.last_hz;
        pipe_ctrl.breath_pressure = self.last_pm.max(0.398);
        pipe_ctrl.tongue_contact = 0.0;

        let bp_norm = self.hole_env.clamp(0.0, 1.0);
        let a_raw = self.lead.tick_mono(&pipe_ctrl, 1.0);
        let a = Self::shape_free_reed(a_raw, bp_norm);
        let b = if self.hezhu_mix > 0.002 {
            let mut h_ctrl = pipe_ctrl;
            h_ctrl.fingering_hz = (self.last_hz * self.hezhu_ratio).clamp(180.0, 1800.0);
            let b_raw = self.hezhu.tick_mono(&h_ctrl, 1.0);
            Self::shape_free_reed(b_raw, bp_norm) * self.hezhu_mix
        } else {
            0.0
        };
        let gate_gain = (self.hole_env / 0.80).clamp(0.0, 1.12);
        let norm = gate_gain / (1.0 + 0.45 * self.hezhu_mix);
        let l = (0.86 * a + 0.90 * b) * norm;
        let r = (0.88 * a + 0.84 * b) * norm;
        (l, r)
    }
}

/// 唐代贝 / 法螺（P1）：天竺乐系唇振螺旋海螺号角，浑厚庄严、螺旋腔体共鸣峰突出。
#[derive(Clone)]
pub struct CoupledTangBeiEngine {
    pipe: CylindricalReedPipe,
    base_cfg: CylindricalReedConfig,
}

impl CoupledTangBeiEngine {
    const CFG: CylindricalReedConfig = CylindricalReedConfig {
        g_reed_0: 0.44,
        f_reed: 1380.0,
        zeta_reed: 0.74,
        eps_beat: 0.058,
        f_c_holes: 980.0,
        alpha_wall: 0.028,
        formant1_hz: 460.0,
        formant1_q: 2.20,
        formant1_gain: 1.05,
        formant2_hz: 1120.0,
        formant2_q: 1.85,
        formant2_gain: 0.68,
        rad_lp_hz: 2200.0,
        rad_hp_hz: 110.0,
        reed_drive: 0.96,
        gd_offset_samples: 13.98,
        gd_slope_per_hz: -0.00072,
        bend_semis_scale: 1.8,
    };

    /// 公共物理建模接口/参数。
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        Self {
            pipe: CylindricalReedPipe::new(sr, Self::CFG, 0x5442_4549),
            base_cfg: Self::CFG,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.pipe.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(
        &mut self,
        f1_gain_scale: f32,
        f2_gain_scale: f32,
        rad_lp_scale: f32,
        reed_drive_scale: f32,
        wall_scale: f32,
    ) {
        self.pipe.cfg = self.base_cfg;
        self.pipe.set_hl_scales(
            f1_gain_scale,
            f2_gain_scale,
            rad_lp_scale,
            reed_drive_scale,
            wall_scale,
        );
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self, ctrl: &SuonaControl) -> (f32, f32) {
        let m = self.pipe.tick_mono(ctrl, 1.0);
        (0.90 * m, 0.88 * m)
    }
}

/// 陶埙 9 维高可辨识本体参数。
#[derive(Clone, Copy, Debug)]
pub struct XunParams {
    /// 1. 全闭筒音赫姆霍兹基准 Q 值（`[18.0, 55.0]`）。
    pub q_helm_0: f32,
    /// 2. 吹口与平均指孔声导纳比（`[1.2, 3.5]`）。
    pub r_emb_area: f32,
    /// 3. 射流宽度饱和软度 $b_{\text{jet}}/W_0$（`[0.18, 0.55]`）。
    pub b_jet_soft: f32,
    /// 4. 平吹射流静态非对称偏置 $\eta_{\text{bias,0}}$（`[-0.3, +0.3]`）。
    pub eta_bias_0: f32,
    /// 5. 吹口非线性涡流脱落阻尼系数 $R_{\text{vortex\_nl}}$（`[0.2, 2.0]`）。
    pub r_vortex_nl: f32,
    /// 6. 边棱涡旋气声耦合强度 $\kappa_{\text{turb}}$（`[0.005, 0.06]`）。
    pub kappa_turb: f32,
    /// 7. 第一轴向三维陶腔模态频率比 $f_{c,1}/f_{0,\text{base}}$（`[2.3, 3.6]`）。
    pub fc1_ratio: f32,
    /// 8. 第二三维陶腔模态频率比 $f_{c,2}/f_{0,\text{base}}$（`[3.6, 5.4]`）。
    pub fc2_ratio: f32,
    /// 9. 粗陶微孔高频吸收系数 $\alpha_{\text{clay\_hf}}$（`[0.1, 0.8]`）。
    pub alpha_clay_hf: f32,
}

impl Default for XunParams {
    fn default() -> Self {
        // 全链路 32 维 HL 真人陶埙（去噪洁净数据 + 零嘶声高 Q 陶腔物理边界，loss=7.00, SC=504Hz）
        Self {
            q_helm_0: 52.2334,
            r_emb_area: 3.2178,
            b_jet_soft: 0.2560,
            eta_bias_0: -0.2100,
            r_vortex_nl: 0.6016,
            kappa_turb: 0.00353,
            fc1_ratio: 3.4630,
            fc2_ratio: 3.8927,
            alpha_clay_hf: 0.8360,
        }
    }
}

/// 陶埙声辐射、边棱气晕与平滑动态参数（14 维，全链路 HL 联合标定）。
#[derive(Clone, Copy, Debug)]
pub struct XunRadiationParams {
    /// 1. 射流驱动总增益缩放（`[0.22, 0.55]`，平衡起振丰满度与谐波纯净度）。
    pub drive_gain_scale: f32,
    /// 2. 气压-驱动幂指数（`[0.52, 0.95]`，控制弱奏起振与游丝收尾绵长度）。
    pub pm_exp: f32,
    /// 3. 三维陶腔模态回馈耦合增益（`[0.005, 0.065]`）。
    pub mode_fb_gain: f32,
    /// 4. 三维陶腔泛音远场辐射混合比（`[0.02, 0.35]`）。
    pub clay_rad_gain: f32,
    /// 5. 声流导数 $du/dt$ 单极辐射权重（`[0.08, 0.75]`）。
    pub du_dt_gain: f32,
    /// 6. 赫姆霍兹腔压基频辐射权重（`[0.25, 0.95]`）。
    pub p_cav_gain: f32,
    /// 7. 跨音区响度均衡指数（`[0.30, 1.85]`，拉平筒音至高音指孔响度落差）。
    pub reg_bal_exp: f32,
    /// 8. 边棱空灵气晕高频带通中心频率（Hz，`[1400.0, 4400.0]`）。
    pub air_band_hz: f32,
    /// 9. 边棱气晕带通 Q 值（`[0.45, 2.20]`）。
    pub air_band_q: f32,
    /// 10. 边棱气晕辐射混入量（`[0.004, 0.26]`，提供真人陶埙 2–5 kHz 丝绒气声）。
    pub air_halo_gain: f32,
    /// 11. 粗陶卵腔远场辐射低通截止（Hz，`[2000.0, 6800.0]`）。
    pub rad_lp_hz: f32,
    /// 12. 气压上升平滑系数（`[0.001, 0.015]`）。
    pub pm_atk_alpha: f32,
    /// 13. 气压回落平滑系数（`[0.0005, 0.006]`）。
    pub pm_rel_alpha: f32,
    /// 14. 指孔连奏开度过渡平滑系数（`[0.003, 0.025]`）。
    pub hole_legato_alpha: f32,
}

impl Default for XunRadiationParams {
    fn default() -> Self {
        // 全链路 32 维 HL 真人陶埙声辐射与跨音区均衡标定参数（去噪洁净数据 + 零嘶声高 Q 边界，loss=7.00）
        Self {
            drive_gain_scale: 0.4670,
            pm_exp: 0.6952,
            mode_fb_gain: 0.0191,
            clay_rad_gain: 0.1583,
            du_dt_gain: 0.4913,
            p_cav_gain: 0.8880,
            reg_bal_exp: 0.4290,
            air_band_hz: 833.00,
            air_band_q: 1.3353,
            air_halo_gain: 0.00008,
            rad_lp_hz: 2187.97,
            pm_atk_alpha: 0.00205,
            pm_rel_alpha: 0.00221,
            hole_legato_alpha: 0.01208,
        }
    }
}

/// 陶埙演奏法控制输入。
#[derive(Clone, Copy, Debug)]
pub struct XunControl {
    /// 归一化吹气强度 `[0.0, 1.2]`。
    pub breath_pressure: f32,
    /// 目标音高（Hz；若提供 `custom_holes`，则优先按指孔阵列驱动）。
    pub target_hz: f32,
    /// 可选显式 8 孔连续开度 `[0.0, 1.0]`（支持半孔）。
    pub custom_holes: Option<[f32; 8]>,
    /// 俯吹/仰吹单一控制量 $\sigma_{\text{shade}} \in [-0.20, +0.70]$（正值俯吹压音变暗、气声加重）。
    pub shade: f32,
}

impl Default for XunControl {
    fn default() -> Self {
        Self {
            breath_pressure: 0.0,
            target_hz: 261.63,
            custom_holes: None,
            shade: 0.0,
        }
    }
}

/// 内核 C（`JetHelmholtzVessel`）的陶埙实时物理引擎。
#[derive(Clone)]
pub struct CoupledXunEngine {
    sample_rate: f32,
    /// 基准全闭筒音频率（Hz，默认 G3=196.0 或 C4=261.63；跨调性通过 $\lambda = f_{\text{ref}}/f_{\text{base}}$ 缩放）。
    base_f0: f32,
    /// 陶埙本体 9 维物理参数。
    pub params: XunParams,
    /// 陶埙声辐射、气晕与动态平滑参数（14 维）。
    pub rad: XunRadiationParams,
    // 集总赫姆霍兹腔状态
    p_cav0: f32,
    p_cav0_lp: f32, // 用于粗陶微孔高频搁架导纳
    u0: f32,
    u_holes: [f32; 8],
    prev_total_u: f32,
    // 3 阶三维非谐陶腔驻波模态
    cav_modes: [SvfResonator; 3],
    // 边棱射流对流延迟与气团起音
    jet_delay: FracDelayLine<MAX_JET_DELAY>,
    jet_lp: f32,
    puff_hpf: DcBlocker,
    turb_svf: SvfResonator,
    air_svf: SvfResonator,
    dc_out: DcBlocker,
    rng: WindRng,
    pm_smooth: f32,
    shade_smooth: f32,
    hole_smooth: [f32; 8],
    puff_lp: f32,
    rad_lp: f32,
    side_lp: f32,
}

impl CoupledXunEngine {
    /// 创建陶埙引擎；`base_f0_hz` 决定调性尺寸缩放比 $\lambda = 261.63 / f_{0,\text{base}}$。
    pub fn new(sample_rate: f32, base_f0_hz: f32, params: XunParams) -> Self {
        Self::with_radiation(
            sample_rate,
            base_f0_hz,
            params,
            XunRadiationParams::default(),
        )
    }

    /// 使用显式声辐射与气晕平滑参数创建陶埙引擎（供全链路 HL 联合标定调用）。
    pub fn with_radiation(
        sample_rate: f32,
        base_f0_hz: f32,
        params: XunParams,
        rad: XunRadiationParams,
    ) -> Self {
        let sr = sample_rate.max(8_000.0);
        let f_base = base_f0_hz.clamp(130.0, 520.0);
        let mut cav_modes = [SvfResonator::default(); 3];
        cav_modes[0].set_params(f_base * params.fc1_ratio, 12.0, sr);
        cav_modes[1].set_params(f_base * params.fc2_ratio, 10.0, sr);
        cav_modes[2].set_params((f_base * (params.fc2_ratio * 1.24)).min(sr * 0.42), 8.5, sr);
        let mut turb_svf = SvfResonator::default();
        turb_svf.set_params(900.0, 1.4, sr);
        let mut air_svf = SvfResonator::default();
        air_svf.set_params(
            rad.air_band_hz.clamp(1000.0, sr * 0.40),
            rad.air_band_q.clamp(0.4, 3.0),
            sr,
        );
        Self {
            sample_rate: sr,
            base_f0: f_base,
            params,
            rad,
            p_cav0: 0.0,
            p_cav0_lp: 0.0,
            u0: 0.0,
            u_holes: [0.0; 8],
            prev_total_u: 0.0,
            cav_modes,
            jet_delay: FracDelayLine::new(),
            jet_lp: 0.0,
            puff_hpf: DcBlocker::new(15.0, sr),
            turb_svf,
            air_svf,
            dc_out: DcBlocker::new(25.0, sr),
            rng: WindRng::new(0x7A09_0107),
            pm_smooth: 0.0,
            shade_smooth: 0.0,
            hole_smooth: [0.0; 8],
            puff_lp: 0.0,
            rad_lp: 0.0,
            side_lp: 0.0,
        }
    }

    /// 重置赫姆霍兹腔、指孔流与三维模态状态。
    pub fn reset(&mut self) {
        self.p_cav0 = 0.0;
        self.p_cav0_lp = 0.0;
        self.u0 = 0.0;
        self.u_holes = [0.0; 8];
        self.prev_total_u = 0.0;
        for m in &mut self.cav_modes {
            m.reset();
        }
        self.jet_delay.reset();
        self.jet_lp = 0.0;
        self.puff_hpf.reset();
        self.turb_svf.reset();
        self.air_svf.reset();
        self.dc_out.reset();
        self.pm_smooth = 0.0;
        self.shade_smooth = 0.0;
        self.hole_smooth = [0.0; 8];
        self.puff_lp = 0.0;
        self.rad_lp = 0.0;
        self.side_lp = 0.0;
    }

    /// 几何缩放比 $\lambda = f_{\text{ref}} / f_{0,\text{base}}$（基准 C4 埙为 1.0，低音大埙 $\lambda > 1$）。
    #[inline]
    pub fn scale_lambda(&self) -> f32 {
        261.63 / self.base_f0
    }

    /// 将目标音高映射为 8 孔连续开度，使赫姆霍兹腔精确调谐到 `target_hz`。
    fn target_hz_to_holes(&self, target_hz: f32) -> [f32; 8] {
        // 每孔相对于吹口标称声导纳的权重（覆盖 ~1.0x 到 ~2.35x 基频，超过一个八度大二度）
        const HOLE_WEIGHTS: [f32; 8] = [0.22, 0.28, 0.36, 0.44, 0.54, 0.68, 0.84, 1.05];
        let ratio_raw = (target_hz / self.base_f0).clamp(1.0, 2.30);
        // 补偿开孔后射流声惯量加载导致的微小高频偏低斜率
        let ratio = ratio_raw * (1.0 + 0.001 * (ratio_raw - 1.0));
        // 所需总指孔相对导纳 sum(w_i * g_i^1.35) = ratio^2 - 1
        let mut need = (ratio * ratio - 1.0).max(0.0);
        let mut holes = [0.0_f32; 8];
        for (i, &w) in HOLE_WEIGHTS.iter().enumerate() {
            if need <= 1e-6 {
                break;
            }
            if need >= w {
                holes[i] = 1.0;
                need -= w;
            } else {
                holes[i] = libm::powf((need / w).clamp(0.0, 1.0), 1.0 / 1.35);
                need = 0.0;
            }
        }
        holes
    }

    /// 处理单样本，返回立体声输出。
    pub fn tick(&mut self, ctrl: &XunControl) -> (f32, f32) {
        const HOLE_WEIGHTS: [f32; 8] = [0.22, 0.28, 0.36, 0.44, 0.54, 0.68, 0.84, 1.05];

        let pm_tgt = ctrl.breath_pressure.clamp(0.0, 1.3);
        let pm_alpha = if pm_tgt >= self.pm_smooth {
            self.rad.pm_atk_alpha.clamp(0.0008, 0.03)
        } else {
            self.rad.pm_rel_alpha.clamp(0.0004, 0.015)
        };
        self.pm_smooth += pm_alpha * (pm_tgt - self.pm_smooth);
        self.shade_smooth += 0.006 * (ctrl.shade.clamp(-0.20, 0.70) - self.shade_smooth);

        let target_holes = ctrl
            .custom_holes
            .unwrap_or_else(|| self.target_hz_to_holes(ctrl.target_hz));
        let hole_alpha = self.rad.hole_legato_alpha.clamp(0.002, 0.04);
        for i in 0..8 {
            self.hole_smooth[i] +=
                hole_alpha * (target_holes[i].clamp(0.0, 1.0) - self.hole_smooth[i]);
        }

        let dt = 1.0 / self.sample_rate;
        let lambda = self.scale_lambda();
        let w_base = TWO_PI * self.base_f0;
        // 归一化：L_{0,nom} = 1 / w_base, C_cav = 1 / w_base => 1 / sqrt(L0 * C) = w_base
        let l0_nom = 0.996 / w_base;
        let c_cav = 1.0 / w_base;

        // 俯吹/仰吹联动：温和调整有效吹口面积与颈长，保持音高平滑微沉、不引发突兀跑调与响度飙升
        let sigma = self.shade_smooth;
        let sigma_pos = sigma.max(0.0);
        let a0_rel = (1.0 - 0.28 * sigma).clamp(0.65, 1.15);
        let l0 = l0_nom * (1.0 + 0.22 * sigma_pos) / a0_rel;

        // 计算当前瞬时赫姆霍兹谐振频率（用于射流对流锁相与三维模态微漂）
        let mut y_holes_sum = 0.0_f32;
        for i in 0..8 {
            let g = self.hole_smooth[i];
            let g_eff = libm::powf(g, 1.35);
            y_holes_sum += HOLE_WEIGHTS[i] * g_eff;
        }
        let y_l_tot = (l0_nom / l0) + y_holes_sum;
        let f_inst = (self.base_f0 * libm::sqrtf(y_l_tot.max(0.25))).clamp(100.0, 1600.0);

        // 跨调性 Q 缩放（大埙余韵更悠长）
        let q_eff = (self.params.q_helm_0 * libm::powf(lambda, 0.45)).clamp(14.0, 75.0);
        let r0_lin = (w_base * l0_nom) / q_eff;

        // 射流速度与起音直流排挤“呼/噗”气团（低通柔化避免起音咔嗒）
        let v_jet = libm::sqrtf(self.pm_smooth.max(0.0));
        let raw_puff = self.puff_hpf.process(v_jet);
        self.puff_lp += 0.025 * (raw_puff - self.puff_lp);
        let u_puff = 0.14 * self.puff_lp;

        // 涡旋湍流谱中心频率随 v_jet 扫过腔体基频（窄带圆润气团，避免宽带沙沙底噪）
        let f_turb = (90.0 + 1.28 * f_inst * (0.25 + 0.75 * v_jet)).clamp(100.0, 1800.0);
        self.turb_svf.set_params(f_turb, 1.55, self.sample_rate);
        let (_, turb_bp, _) = self.turb_svf.tick(self.rng.next_bipolar());
        let g_turb_shade = 1.0 + 0.95 * sigma_pos;
        let dp_turb = self.params.kappa_turb * g_turb_shade * v_jet * v_jet * turb_bp;

        // 射流对流延迟与双曲正切双极驱动（解耦俯吹面积缩放，防止俯吹时正反馈过驱导致响度突增）
        let v_ac = self.u0;
        self.jet_delay.push(v_ac);
        // 锁相 Strouhal 延迟约 0.36 周期（配一阶低通滞后总相移 ~pi/2..pi，形成纯负阻起振）
        let tau_jet_samples =
            (0.39 * self.sample_rate / f_inst).clamp(4.0, (MAX_JET_DELAY - 4) as f32);
        let delayed_v = self.jet_delay.read_linear(tau_jet_samples);
        let lp_a = (TWO_PI * f_inst * 1.5 / self.sample_rate).clamp(0.02, 0.65);
        self.jet_lp += lp_a * (delayed_v - self.jet_lp);

        let b_jet = self.params.b_jet_soft.clamp(0.16, 0.60);
        let eta_bias = (self.params.eta_bias_0 + 0.15 * sigma).clamp(-0.65, 0.75);
        let drive_nl =
            libm::tanhf((self.jet_lp * 1.05 + eta_bias) / b_jet) - libm::tanhf(eta_bias / b_jet);
        // 柔和低气压起振曲线（pm^pm_exp）：弱奏与渐弱收尾可绵长延续至 ppp 气息，不突兀熄灭
        let pm_soft = libm::powf(
            self.pm_smooth.clamp(0.0, 1.3),
            self.rad.pm_exp.clamp(0.45, 1.05),
        );
        let drive_gain =
            (self.rad.drive_gain_scale.clamp(0.18, 0.65) * pm_soft * (1.0 - 0.16 * sigma_pos))
                .max(0.0);
        let dp_jet = drive_gain * drive_nl + dp_turb;

        // 3 个非谐三维陶腔驻波模态（高 Q 值赋予陶埙悠远空灵的泛音余韵）
        let drift = 1.0 + 0.012 * y_holes_sum.min(4.0);
        self.cav_modes[0].set_params(
            (self.base_f0 * self.params.fc1_ratio * drift).min(self.sample_rate * 0.42),
            15.5,
            self.sample_rate,
        );
        self.cav_modes[1].set_params(
            (self.base_f0 * self.params.fc2_ratio * drift).min(self.sample_rate * 0.42),
            13.0,
            self.sample_rate,
        );
        self.cav_modes[2].set_params(
            (self.base_f0 * self.params.fc2_ratio * 1.24 * drift).min(self.sample_rate * 0.42),
            10.5,
            self.sample_rate,
        );
        let mode_exc = self.u0 + 0.30 * u_puff + 0.10 * dp_turb;
        let (_, m0, _) = self.cav_modes[0].tick(mode_exc);
        let (_, m1, _) = self.cav_modes[1].tick(mode_exc);
        let (_, m2, _) = self.cav_modes[2].tick(mode_exc);
        let fb_s = self.rad.mode_fb_gain.clamp(0.0, 0.08);
        let p_modes_fb = fb_s * (m0 + 0.55 * m1 + 0.33 * m2);

        // 吹口声颈方程（半隐式无源积分 + 非线性涡流脱落阻尼 R_vortex * |u0|）
        let r0_tot = r0_lin + self.params.r_vortex_nl * libm::fabsf(self.u0);
        let rhs_u0 = self.p_cav0 + p_modes_fb - dp_jet;
        self.u0 = ((self.u0 + (dt / l0) * rhs_u0) / (1.0 + (dt / l0) * r0_tot)).clamp(-4.0, 4.0);

        // 8 个指孔独立并联支路（全程连续积分并计入 sum_holes_u，杜绝闭孔阈值跳变导致 du/dt 爆音）
        let mut sum_holes_u = 0.0_f32;
        for i in 0..8 {
            let g = self.hole_smooth[i];
            let g_eff = libm::powf(g.max(0.0), 1.35);
            let lh = (l0_nom / HOLE_WEIGHTS[i]) / (g_eff + 1e-4);
            let half_hole_loss = 4.0 * g * (1.0 - g);
            let close_damp = if g < 0.02 { (0.02 - g) * 28.0 } else { 0.0 };
            // 物理半孔附加阻尼温和化（避免连续映射下的音高出现 10+ dB 响度突变）
            let rh = r0_lin * (1.05 + 0.12 * half_hole_loss)
                + close_damp
                + 0.65 * self.params.r_vortex_nl * libm::fabsf(self.u_holes[i]);
            let u_new = ((self.u_holes[i] + (dt / lh) * self.p_cav0) / (1.0 + (dt / lh) * rh))
                .clamp(-4.0, 4.0);
            self.u_holes[i] = u_new;
            sum_holes_u += u_new;
        }

        // 赫姆霍兹主腔更新 + 粗陶微孔高频搁架壁损
        let hf_part = self.p_cav0 - self.p_cav0_lp;
        self.p_cav0_lp += 0.16 * hf_part;
        let g_clay_dc = 0.008 / q_eff;
        let g_clay_hf = self.params.alpha_clay_hf * 0.045;
        let wall_loss = g_clay_dc * self.p_cav0 + g_clay_hf * hf_part;
        self.p_cav0 = (self.p_cav0 + (dt / c_cav) * (-self.u0 - sum_holes_u + u_puff - wall_loss))
            .clamp(-4.0, 4.0);

        // 远场单极辐射：全音区响度均衡 + 丰满腔压基频 + 三维陶腔模态 + 边棱丝绒气声光晕
        let total_u = self.u0 + sum_holes_u;
        let freq_comp = libm::powf((self.base_f0 / f_inst).clamp(0.35, 1.35), 1.35);
        let reg_bal = libm::powf(
            (self.base_f0 / f_inst).clamp(0.35, 1.35),
            self.rad.reg_bal_exp.clamp(0.2, 2.2),
        );
        let du_dt = (total_u - self.prev_total_u) * (self.sample_rate / 1200.0) * freq_comp;
        self.prev_total_u = total_u;
        let clay_hi_rad = self.rad.clay_rad_gain.clamp(0.0, 0.5) * (m0 + 0.55 * m1 + 0.28 * m2);
        // 独立高频边棱气晕滤波（2-4.5 kHz），随吹气速度与俯吹角度自然呼吸
        let (_, air_bp, _) = self.air_svf.tick(self.rng.next_bipolar());
        let air_sheen =
            self.rad.air_halo_gain.clamp(0.0, 0.4) * g_turb_shade * v_jet * v_jet * air_bp;
        let air_halo = 0.06 * u_puff + air_sheen;
        let raw_out = reg_bal
            * (self.rad.du_dt_gain.clamp(0.0, 1.0) * du_dt
                + self.rad.p_cav_gain.clamp(0.1, 1.2) * self.p_cav0)
            + clay_hi_rad
            + air_halo;
        // 粗陶卵腔远场辐射低通（由 HL 标定截止频率），保留温润陶腔共鸣同时彻底滤除高频沙沙白噪
        let rad_alpha = (TWO_PI * self.rad.rad_lp_hz.clamp(1200.0, 8000.0) / self.sample_rate)
            .clamp(0.06, 0.80);
        self.rad_lp += rad_alpha * (raw_out - self.rad_lp);
        // 隔直前柔和防爆饱和（消除强吹硬削波且保证 DC=0）
        let rad_soft = 1.25 * libm::tanhf(self.rad_lp / 1.25);
        let mono = self.dc_out.process(rad_soft);
        // 陶埙远场单极辐射：干声保持严格单声道相位一致（消除左右声道相位差与听感偏置）
        let out = mono.clamp(-1.5, 1.5);
        (out, out)
    }
}

// ============================================================================
// 内核 A：JetCylindricalBore（竹笛 + 洞箫统一射流圆柱开管内核）
// ============================================================================

/// 环路内并联非线性笛膜散射结（严格能量守恒离散梯度隐式中点法）。
#[derive(Clone, Copy)]
struct DimoNonlinearBranch {
    w: f32,
    v: f32,
    k1: f32,
    k2: f32,
    k3: f32,
    r_tot: f32,
    s_m: f32,
}

impl DimoNonlinearBranch {
    /// 从 5 维去共线性参数构造（解析保证 $3 k_1 k_3 > k_2^2$ 势能恒正定）。
    fn new(f_dimo: f32, zeta_dimo: f32, chi_dimo: f32, p_th: f32, beta_asym: f32) -> Self {
        let wd = TWO_PI * f_dimo.clamp(1200.0, 5500.0);
        let k1 = wd * wd;
        let chi = chi_dimo.clamp(0.02, 0.55);
        let r_rad = chi * wd;
        let r_d = 2.0 * zeta_dimo.clamp(0.04, 0.45) * wd;
        let s_m = libm::sqrtf(2.0 * r_rad); // Z0 = 1
        let w_th = (s_m * p_th.clamp(0.08, 1.2) / k1).max(1e-7);
        let k3 = k1 / (w_th * w_th);
        // 严格约束 beta_asym <= 1.45 < sqrt(3) 保证 U_m(w) >= 0 恒正定
        let beta = beta_asym.clamp(0.0, 1.45);
        let k2 = beta * libm::sqrtf(k1 * k3);
        Self {
            w: 0.0,
            v: 0.0,
            k1,
            k2,
            k3,
            r_tot: r_d + r_rad,
            s_m,
        }
    }

    fn reset(&mut self) {
        self.w = 0.0;
        self.v = 0.0;
    }

    /// 96 kHz 子步：输入左右入射波 `(p1_plus, p2_minus)`，返回 `(p1_minus, p2_plus, accel_rad)`。
    #[inline]
    fn scatter(&mut self, p1_plus: f32, p2_minus: f32, dt: f32) -> (f32, f32, f32) {
        let p_sum = p1_plus + p2_minus;
        let rhs = self.s_m * p_sum;
        let w0 = self.w;
        let v0 = self.v;
        let inv_dt = 1.0 / dt;
        let c_m = 2.0 * inv_dt * inv_dt;
        let c_r = self.r_tot * inv_dt;

        // 离散梯度隐式中点标量方程 F(w1) = 0，3 步牛顿迭代
        let mut w1 = w0 + v0 * dt;
        for _ in 0..3 {
            let dw = w1 - w0;
            let w_bar = 0.5 * (w1 + w0);
            let w2_sum = w1 * w1 + w0 * w0;
            let quad = w1 * w1 + w1 * w0 + w0 * w0;
            let f = c_m * dw - 2.0 * inv_dt * v0
                + c_r * dw
                + self.k1 * w_bar
                + (self.k2 / 3.0) * quad
                + 0.5 * self.k3 * w_bar * w2_sum
                - rhs;
            let df = c_m
                + c_r
                + 0.5 * self.k1
                + (self.k2 / 3.0) * (2.0 * w1 + w0)
                + 0.5 * self.k3 * (0.5 * w2_sum + 2.0 * w_bar * w1);
            if df > 1e-9 {
                w1 -= (f / df).clamp(-0.02, 0.02);
            }
        }

        let v_mid = (w1 - w0) * inv_dt;
        let v1 = (2.0 * v_mid - v0).clamp(-5000.0, 5000.0);
        let accel = (v1 - v0) * inv_dt;
        self.w = w1;
        self.v = v1;

        // 三端口并联压力结：p_J = (p1+ + p2-) - (Z0 * S_m / 2) * v_mid
        let p_j = (p_sum - 0.5 * self.s_m * v_mid).clamp(-2.5, 2.5);
        let p1_minus = (p_j - p1_plus).clamp(-2.5, 2.5);
        let p2_plus = (p_j - p2_minus).clamp(-2.5, 2.5);
        // 笛膜体积加速度单极辐射（归一化到音频尺度）
        let accel_rad = (self.s_m * accel * 4.5e-7).clamp(-2.0, 2.0);
        (p1_minus, p2_plus, accel_rad)
    }
}

/// 竹笛 11 维去共线性本体参数（6 维竹管与吹口 + 5 维笛膜状态）。
#[derive(Clone, Copy, Debug)]
pub struct DiziParams {
    // 竹管与吹口层（6 维）
    /// 1. 笛脑上游短腔等效长度比（`[0.02, 0.07]`）。
    pub r_cork: f32,
    /// 2. 射流耦合跨导增益（`[0.8, 2.5]`）。
    pub g_jet_0: f32,
    /// 3. 风门射流厚度比（`[0.12, 0.35]`）。
    pub b_jet_ratio: f32,
    /// 4. 竹壁粘热基准损耗（`[0.004, 0.025]`）。
    pub alpha_bamboo: f32,
    /// 5. 指孔阵列高通截止频率（`[1400.0, 3200.0] Hz`）。
    pub f_c_holes: f32,
    /// 6. 风门气声比例（`[0.003, 0.03]`）。
    pub kappa_turb: f32,
    // 笛膜状态层（5 维）
    /// 7. 笛膜线性小信号基频（`[1800.0, 4800.0] Hz`）。
    pub f_dimo: f32,
    /// 8. 笛膜机械+辐射阻尼比（`[0.06, 0.30]`）。
    pub zeta_dimo: f32,
    /// 9. 膜孔-管腔特征导纳耦合度 $\chi_{\text{dimo}}$（`[0.05, 0.45]`）。
    pub chi_dimo: f32,
    /// 10. 笛膜立方硬化起振声压阈值 $p_{\text{dimo\_th}}$（`[0.15, 0.80]`）。
    pub p_dimo_th: f32,
    /// 11. 笛膜褶皱偶次非对称度 $\beta_{\text{asym}}$（`[0.0, 1.4]`）。
    pub beta_asym: f32,
}

impl DiziParams {
    /// 唐代横笛（正仓院吴竹横笛/雕石横笛・龙笛之祖）无笛膜物理参数：
    /// 无膜孔（`chi_dimo = 0.0`）、略厚竹壁与更低指孔阵列高通（`1980 Hz`）、略长笛脑（`0.044`），
    /// 呈现古朴圆润、清越空灵而无现代芦苇笛膜沙噪的盛唐横笛音色。
    // 40 维 HL 标定参数（loss=0.000，温润清朗无笛膜厚竹管）
    pub fn tang_hengdi() -> Self {
        Self {
            r_cork: 0.05471,
            g_jet_0: 0.92000,
            b_jet_ratio: 0.44173,
            f_dimo: 3000.0,
            zeta_dimo: 0.20,
            chi_dimo: 0.0,
            p_dimo_th: 0.50,
            beta_asym: 0.0,
            f_c_holes: 1794.8,
            alpha_bamboo: 0.01417,
            kappa_turb: 0.00691,
        }
    }
}

impl Default for DiziParams {
    fn default() -> Self {
        // CTIS 真人竹笛多音区（A#4/D5/G5）含笛膜清脆共振 CMA-ES 闭环标定参数（HNR=1.000）
        Self {
            r_cork: 0.0363,
            g_jet_0: 0.6640,
            b_jet_ratio: 0.3542,
            f_dimo: 3066.3,
            zeta_dimo: 0.1914,
            chi_dimo: 0.1104,
            p_dimo_th: 0.2121,
            beta_asym: 0.4670,
            f_c_holes: 2712.7,
            alpha_bamboo: 0.0217,
            kappa_turb: 0.0240,
        }
    }
}

/// 洞箫 8 维去共线性本体参数。
#[derive(Clone, Copy, Debug)]
pub struct DongxiaoParams {
    /// 1. 射流耦合跨导增益（`[0.7, 2.0]`）。
    pub g_jet_0: f32,
    /// 2. 厚射流软度比 $b_{\text{jet}}/W$（`[0.32, 0.55]`）。
    pub b_jet_ratio: f32,
    /// 3. 吹口下巴遮蔽高串联声惯量截止频率（Hz，`[1600.0, 3400.0]`，越低越温润木质）。
    pub f_emb_inertance: f32,
    /// 4. 长细竹管粘热边界层损耗系数（`[0.006, 0.028]`）。
    pub alpha_bamboo: f32,
    /// 5. 指孔阵列高通截止频率（`[1100.0, 2200.0] Hz`）。
    pub f_c_holes: f32,
    /// 6. 周期平稳丝绒边棱气声强度 $\kappa_{\text{velvet}}$（`[0.01, 0.08]`）。
    pub kappa_velvet: f32,
    /// 7. 丝绒气声低通基准截止（Hz，`[700.0, 1500.0]`）。
    pub f_velvet_lp: f32,
    /// 8. 腹震音风门微顺应耦合系数 $\kappa_{\text{lip}}$（`[-0.15, +0.25]`）。
    pub kappa_lip: f32,
}

impl Default for DongxiaoParams {
    fn default() -> Self {
        // CTIS 真人洞箫多音区（D4/A4/C#5）全音域均衡与丝绒气声 CMA-ES 闭环标定参数（H2~-15dB, HNR=1.000）
        Self {
            g_jet_0: 0.5924,
            b_jet_ratio: 0.5356,
            f_emb_inertance: 1668.5,
            f_c_holes: 2163.0,
            alpha_bamboo: 0.0106,
            kappa_velvet: 0.0869,
            f_velvet_lp: 1834.7,
            kappa_lip: 0.1442,
        }
    }
}

/// 竹笛/洞箫共享演奏法控制端口。
#[derive(Clone, Copy, Debug)]
pub struct JetWindControl {
    /// 归一化吹气气压 `[0.0, 1.3]`。
    pub breath_pressure: f32,
    /// 目标音高（Hz）。
    pub target_hz: f32,
    /// 1. 风门收紧度 `[0.0, 1.0]`（独立调节射流长度 $W$，支撑同音强弱极差与八度超吹）。
    pub embouchure_tightness: f32,
    /// 2. 舌吐阀门 `[0.0, 1.0]`（1.0 完全阻断射流，下降沿注入气压导数脉冲）。
    pub tongue_valve: f32,
    /// 3. 花舌深度 `[0.0, 1.0]`（驱动 28 Hz 舌尖弛豫振子）。
    pub flutter_depth: f32,
    /// 4. 指孔拍打脉冲（打音/叠音/垛音/历音，瞬间注入波导微体积流脉冲）。
    pub finger_slap_impulse: f32,
    /// 腹震音基准气压（仅洞箫腹震音风门顺应参考；<=0 时不施加偏差）。
    pub vib_ref_pressure: f32,
}

impl Default for JetWindControl {
    fn default() -> Self {
        Self {
            breath_pressure: 0.0,
            target_hz: 523.25,
            embouchure_tightness: 0.45,
            tongue_valve: 0.0,
            flutter_depth: 0.0,
            finger_slap_impulse: 0.0,
            vib_ref_pressure: 0.0,
        }
    }
}

/// 内核 A（`JetCylindricalBore`）：竹笛与洞箫统一的射流-圆柱开管物理核心。
#[derive(Clone)]
pub struct JetCylindricalBore {
    sample_rate: f32,
    // 物理配置
    r_cork: f32,
    g_jet_0: f32,
    b_jet_ratio: f32,
    f_emb_inertance: f32,
    f_c_holes: f32,
    kappa_noise: f32,
    f_velvet_lp: f32,
    kappa_lip: f32,
    is_dongxiao: bool,
    // 可选笛膜分支（竹笛 Some，洞箫 None）
    dimo: Option<DimoNonlinearBranch>,
    // 圆柱管段（吹口->膜孔 L1，膜孔->指孔 L2）与笛脑短腔
    l1_fwd: FracDelayLine<MAX_BORE_DELAY>,
    l1_bwd: FracDelayLine<MAX_BORE_DELAY>,
    l2_fwd: FracDelayLine<MAX_BORE_DELAY>,
    l2_bwd: FracDelayLine<MAX_BORE_DELAY>,
    cork_line: FracDelayLine<MAX_CORK_DELAY>,
    // 射流对流延迟（运行在 2x = 96 kHz）
    jet_delay: FracDelayLine<MAX_JET_DELAY>,
    jet_lp: f32,
    // 粘热边界层滤波、指孔双工分频、吹口串联声惯量软低通
    vt_filter: ViscoThermalFilter,
    diplexer: ComplementaryDiplexer,
    emb_lp: f32,
    // 丝绒气声 SVF 与 2x 抽取器
    velvet_svf: SvfResonator,
    prev_p_emb: f32,
    prev_p1_plus: f32,
    prev_p2_minus: f32,
    decim_jet: HalfbandDecimator2x,
    decim_dimo_l: HalfbandDecimator2x,
    decim_dimo_r: HalfbandDecimator2x,
    decim_dimo_rad: HalfbandDecimator2x,
    // 技法状态（全部物理平滑，杜绝音与音切换瞬态阶跃“啪啪”声）
    flutter_phase: f32,
    prev_tongue: f32,
    tongue_smooth: f32,
    tongue_burst_lp: f32,
    tight_smooth: f32,
    pm_smooth: f32,
    f0_smooth: f32,
    // 可调演奏法时间常数（默认值与历史完全一致，供 HL 表现力闭环调优）
    pm_atk_alpha: f32,
    pm_rel_alpha: f32,
    tongue_tau_s: f32,
    f0_tongue_tau_s: f32,
    f0_legato_tau_s: f32,
    tongue_damp_coeff: f32,
    slap_lp: f32,
    dc_out: DcBlocker,
    dc_side: DcBlocker,
    side_lp: f32,
    rng: WindRng,
}

impl JetCylindricalBore {
    /// 以竹笛配置（含笛脑与环路内非线性笛膜）构造内核 A。
    pub fn new_dizi(sample_rate: f32, params: DiziParams) -> Self {
        let sr = sample_rate.max(8_000.0);
        let mut diplexer = ComplementaryDiplexer::default();
        diplexer.set_cutoff(params.f_c_holes, sr);
        let mut velvet_svf = SvfResonator::default();
        velvet_svf.set_params(2400.0, 0.75, sr * 2.0);
        let dimo = if params.chi_dimo <= 0.001 {
            None
        } else {
            Some(DimoNonlinearBranch::new(
                params.f_dimo,
                params.zeta_dimo,
                params.chi_dimo,
                params.p_dimo_th,
                params.beta_asym,
            ))
        };
        Self {
            sample_rate: sr,
            r_cork: params.r_cork.clamp(0.015, 0.08),
            g_jet_0: params.g_jet_0,
            b_jet_ratio: params.b_jet_ratio,
            f_emb_inertance: 6800.0,
            f_c_holes: params.f_c_holes,
            kappa_noise: params.kappa_turb,
            f_velvet_lp: 2200.0,
            kappa_lip: 0.0,
            is_dongxiao: false,
            dimo,
            l1_fwd: FracDelayLine::new(),
            l1_bwd: FracDelayLine::new(),
            l2_fwd: FracDelayLine::new(),
            l2_bwd: FracDelayLine::new(),
            cork_line: FracDelayLine::new(),
            jet_delay: FracDelayLine::new(),
            jet_lp: 0.0,
            vt_filter: ViscoThermalFilter::from_alpha(params.alpha_bamboo, sr),
            diplexer,
            emb_lp: 0.0,
            velvet_svf,
            prev_p_emb: 0.0,
            prev_p1_plus: 0.0,
            prev_p2_minus: 0.0,
            decim_jet: HalfbandDecimator2x::default(),
            decim_dimo_l: HalfbandDecimator2x::default(),
            decim_dimo_r: HalfbandDecimator2x::default(),
            decim_dimo_rad: HalfbandDecimator2x::default(),
            flutter_phase: 0.0,
            prev_tongue: 0.0,
            tongue_smooth: 0.0,
            tongue_burst_lp: 0.0,
            tight_smooth: 0.45,
            pm_smooth: 0.0,
            f0_smooth: 523.25,
            pm_atk_alpha: 0.008,
            pm_rel_alpha: 0.008,
            tongue_tau_s: 0.0026,
            f0_tongue_tau_s: 0.0018,
            f0_legato_tau_s: 0.0038,
            tongue_damp_coeff: 0.28,
            slap_lp: 0.0,
            dc_out: DcBlocker::new(30.0, sr),
            dc_side: DcBlocker::new(30.0, sr),
            side_lp: 0.0,
            rng: WindRng::new(0xD121_7701),
        }
    }

    /// 以洞箫配置（无笛脑、无笛膜、高吹口惯量与丝绒气声）构造内核 A。
    pub fn new_dongxiao(sample_rate: f32, params: DongxiaoParams) -> Self {
        let sr = sample_rate.max(8_000.0);
        let mut diplexer = ComplementaryDiplexer::default();
        diplexer.set_cutoff(params.f_c_holes, sr);
        let mut velvet_svf = SvfResonator::default();
        velvet_svf.set_params(params.f_velvet_lp, 0.72, sr * 2.0);
        Self {
            sample_rate: sr,
            r_cork: 0.0, // 洞箫无笛脑
            g_jet_0: params.g_jet_0,
            b_jet_ratio: params.b_jet_ratio,
            f_emb_inertance: params.f_emb_inertance,
            f_c_holes: params.f_c_holes,
            kappa_noise: params.kappa_velvet,
            f_velvet_lp: params.f_velvet_lp,
            kappa_lip: params.kappa_lip,
            is_dongxiao: true,
            dimo: None,
            l1_fwd: FracDelayLine::new(),
            l1_bwd: FracDelayLine::new(),
            l2_fwd: FracDelayLine::new(),
            l2_bwd: FracDelayLine::new(),
            cork_line: FracDelayLine::new(),
            jet_delay: FracDelayLine::new(),
            jet_lp: 0.0,
            vt_filter: ViscoThermalFilter::from_alpha(params.alpha_bamboo, sr),
            diplexer,
            emb_lp: 0.0,
            velvet_svf,
            prev_p_emb: 0.0,
            prev_p1_plus: 0.0,
            prev_p2_minus: 0.0,
            decim_jet: HalfbandDecimator2x::default(),
            decim_dimo_l: HalfbandDecimator2x::default(),
            decim_dimo_r: HalfbandDecimator2x::default(),
            decim_dimo_rad: HalfbandDecimator2x::default(),
            flutter_phase: 0.0,
            prev_tongue: 0.0,
            tongue_smooth: 0.0,
            tongue_burst_lp: 0.0,
            tight_smooth: 0.45,
            pm_smooth: 0.0,
            f0_smooth: 293.66,
            pm_atk_alpha: 0.008,
            pm_rel_alpha: 0.008,
            tongue_tau_s: 0.0026,
            f0_tongue_tau_s: 0.0018,
            f0_legato_tau_s: 0.0038,
            tongue_damp_coeff: 0.28,
            slap_lp: 0.0,
            dc_out: DcBlocker::new(26.0, sr),
            dc_side: DcBlocker::new(26.0, sr),
            side_lp: 0.0,
            rng: WindRng::new(0xD046_9903),
        }
    }

    /// 重置圆柱波导、射流延迟线与可选笛膜状态。
    pub fn reset(&mut self) {
        self.l1_fwd.reset();
        self.l1_bwd.reset();
        self.l2_fwd.reset();
        self.l2_bwd.reset();
        self.cork_line.reset();
        self.jet_delay.reset();
        self.jet_lp = 0.0;
        self.vt_filter.reset();
        self.diplexer.reset();
        self.emb_lp = 0.0;
        self.velvet_svf.reset();
        self.prev_p_emb = 0.0;
        self.prev_p1_plus = 0.0;
        self.prev_p2_minus = 0.0;
        self.decim_jet.reset();
        self.decim_dimo_l.reset();
        self.decim_dimo_r.reset();
        self.decim_dimo_rad.reset();
        if let Some(ref mut d) = self.dimo {
            d.reset();
        }
        self.prev_tongue = 0.0;
        self.tongue_smooth = 0.0;
        self.tongue_burst_lp = 0.0;
        self.tight_smooth = 0.45;
        self.pm_smooth = 0.0;
        self.slap_lp = 0.0;
        self.dc_out.reset();
        self.dc_side.reset();
        self.side_lp = 0.0;
    }

    /// 96 kHz 射流非线性激励子步（含周期平稳 $\text{sech}^2$ 丝绒气声源）。
    #[inline]
    fn jet_substep(
        &mut self,
        p_emb_in: f32,
        v_jet: f32,
        tau_jet_96k: f32,
        tongue_burst: f32,
        flut_turb: f32,
    ) -> f32 {
        // 吹口声速度激发射流横偏，经对流延迟后作用于边棱
        self.jet_delay.push(p_emb_in);
        let delayed = self.jet_delay.read_linear(tau_jet_96k);
        self.jet_lp += 0.28 * (delayed - self.jet_lp);

        let b_jet = self.b_jet_ratio.clamp(0.10, 0.65);
        // 物理风门边棱静态非对称偏置：使开管同时激发饱满偶次与奇次谐波（H2/H4），避免空洞方波感
        let eta_bias = if self.is_dongxiao { 0.30_f32 } else { 0.28_f32 };
        let eta_norm = ((self.jet_lp * 1.45 + eta_bias) / b_jet).clamp(-6.0, 6.0);
        let th_raw = libm::tanhf(eta_norm);
        let th_dc = libm::tanhf(eta_bias / b_jet);
        let th = th_raw - th_dc;
        // sech^2(eta / b_jet) = 1 - tanh^2(...)：射流切过刀口中心时湍流最强（气裹音锁相）
        let sech2 = (1.0 - th_raw * th_raw).max(0.0);

        // 偶极涡旋气声源：v_jet^2.5 幂律 + 二阶低通丝绒滚降
        let v_pow25 = v_jet * v_jet * libm::sqrtf(v_jet.max(0.0));
        let (n_lp, n_bp, _) = self.velvet_svf.tick(self.rng.next_bipolar());
        let colored_noise = if self.is_dongxiao {
            n_lp
        } else {
            0.55 * n_lp + 0.45 * n_bp
        };
        let cyclo = 0.35 + 0.65 * sech2;
        let dp_vortex =
            self.kappa_noise * (1.0 + 1.8 * flut_turb) * v_pow25 * cyclo * colored_noise;

        // 射流负阻驱动（竹笛弱奏缩窄风门 + 高音区聚气补偿，防止 pp 与高音 D6 跌破 Hopf 起振阈值闷死；洞箫保持原曲线）
        let drive_env = if self.is_dongxiao {
            v_jet * (0.38 + 0.62 * v_jet)
        } else {
            let reg_boost = 1.0 + 0.30 * ((self.f0_smooth - 560.0) / 620.0).clamp(0.0, 1.0);
            let v_pp = libm::powf(v_jet.max(0.0), 0.72);
            (v_pp * (0.82 + 0.18 * v_jet) * reg_boost).min(1.45)
        };
        let jet_drive = self.g_jet_0 * drive_env * 0.48 * th;
        (jet_drive + dp_vortex + tongue_burst).clamp(-2.0, 2.0)
    }

    /// 处理单样本，返回立体声输出。
    pub fn tick(&mut self, ctrl: &JetWindControl) -> (f32, f32) {
        let pm_target = ctrl.breath_pressure.clamp(0.0, 1.35);
        let pm_a = if pm_target >= self.pm_smooth {
            self.pm_atk_alpha
        } else {
            self.pm_rel_alpha
        };
        self.pm_smooth += pm_a * (pm_target - self.pm_smooth);
        let f0_target = ctrl.target_hz.clamp(160.0, 2600.0);
        // 舌吐阀门物理平滑（默认 ~2.6 ms 舌尖开闭时间常数，消除 1-sample 阶跃咔嗒“啪啪”声）
        let tongue_tgt = ctrl.tongue_valve.clamp(0.0, 1.0);
        let tongue_a =
            (1.0 - libm::expf(-1.0 / (self.tongue_tau_s * self.sample_rate))).clamp(0.003, 0.04);
        self.tongue_smooth += tongue_a * (tongue_tgt - self.tongue_smooth);
        let tongue = self.tongue_smooth;
        // 音高平滑：待舌阻深度闭合后（>0.65）温和提速换指，始终保持亚声速分数延迟滑动，杜绝多普勒爆音
        let f0_tau = if tongue > 0.65 {
            self.f0_tongue_tau_s
        } else {
            self.f0_legato_tau_s
        };
        let f0_a = (1.0 - libm::expf(-1.0 / (f0_tau * self.sample_rate))).clamp(0.002, 0.025);
        self.f0_smooth += f0_a * (f0_target - self.f0_smooth);
        // 舌吐释放平滑气团（经低通柔化并对称送入 2x 子步，避免单样本狄拉克尖峰脉冲）
        let tongue_release = (self.prev_tongue - tongue).max(0.0);
        self.prev_tongue = tongue;
        let burst_raw = (10.0 * tongue_release * self.pm_smooth).clamp(0.0, 0.14);
        self.tongue_burst_lp += 0.04 * (burst_raw - self.tongue_burst_lp);
        let tongue_burst = self.tongue_burst_lp;

        // 花舌 28 Hz 弛豫振子
        self.flutter_phase += 28.0 / self.sample_rate;
        if self.flutter_phase >= 1.0 {
            self.flutter_phase -= 1.0;
        }
        let flut_depth = ctrl.flutter_depth.clamp(0.0, 1.0);
        let flut_wave = 0.5 + 0.5 * libm::sinf(TWO_PI * self.flutter_phase);
        let jet_area_mod = (1.0 - tongue) * (1.0 - 0.55 * flut_depth * flut_wave);
        let pm_eff = (self.pm_smooth * jet_area_mod).max(0.0);
        let v_jet = libm::sqrtf(pm_eff);

        // 洞箫腹震音风门微顺应耦合：W(t) = W0 * (1 + kappa_lip * (pm - pm0)/pm0)
        let lip_comp = if self.is_dongxiao && ctrl.vib_ref_pressure > 0.05 {
            let rel =
                ((self.pm_smooth - ctrl.vib_ref_pressure) / ctrl.vib_ref_pressure).clamp(-0.6, 0.6);
            1.0 + self.kappa_lip * rel
        } else {
            1.0
        };

        // 丝绒气声低通随风速微动
        let f_velvet = (self.f_velvet_lp + 450.0 * v_jet).clamp(400.0, self.sample_rate * 0.42);
        self.velvet_svf
            .set_params(f_velvet, 0.72, self.sample_rate * 2.0);

        // 1. 计算开管往返延迟（扣除 2x 抽取、粘热与吹口惯量群延迟）
        let loop_gd = if self.dimo.is_some() { 4.10 } else { 4.95 };
        let rt_total =
            (self.sample_rate / self.f0_smooth - loop_gd).clamp(12.0, (MAX_BORE_DELAY - 8) as f32);
        let d_l1 = (0.5 * rt_total * 0.28).clamp(2.0, (MAX_BORE_DELAY - 4) as f32);
        let d_l2 = (0.5 * rt_total * 0.72).clamp(3.0, (MAX_BORE_DELAY - 4) as f32);

        // 2. 吹口端：回波 + 笛脑短腔（竹笛） + 高吹口串联声惯量（洞箫）
        let p_from_l1 = self.l1_bwd.read_cubic(d_l1);
        let p_cork = if self.r_cork > 1e-4 {
            let d_cork = (rt_total * self.r_cork).clamp(1.5, (MAX_CORK_DELAY - 4) as f32);
            let c_ret = self.cork_line.read(d_cork);
            // 笛脑为闭端正反射（+0.96）
            self.cork_line.push((0.96 * p_from_l1).clamp(-2.0, 2.0));
            0.18 * c_ret
        } else {
            0.0
        };

        // 吹口串联声惯量形成高频软反射边界（洞箫 ~2.2 kHz，竹笛 ~6.8 kHz）
        let emb_alpha = (TWO_PI * self.f_emb_inertance / self.sample_rate).clamp(0.05, 0.85);
        self.emb_lp += emb_alpha * (p_from_l1 - self.emb_lp);
        // 开管吹口端负反射（-0.91）
        let p_emb_refl = -0.91 * self.emb_lp + p_cork;

        // 3. 2x 过采样（96 kHz）射流非线性激励结
        // 斯特劳哈尔锁相：风门收紧度物理平滑（~3.0 ms），消除换音时射流延迟突跳杂音
        let tight_tgt = ctrl.embouchure_tightness.clamp(0.0, 1.0);
        let tight_a = (1.0 - libm::expf(-1.0 / (0.0030 * self.sample_rate))).clamp(0.002, 0.04);
        self.tight_smooth += tight_a * (tight_tgt - self.tight_smooth);
        let tight = self.tight_smooth;
        let sr_phase = (0.52 - 0.14 * tight) * lip_comp;
        let tau_jet_96k = ((2.0 * self.sample_rate / self.f0_smooth) * sr_phase)
            .clamp(4.0, (MAX_JET_DELAY - 4) as f32);
        let p_emb_mid = 0.5 * (self.prev_p_emb + p_from_l1);
        self.prev_p_emb = p_from_l1;

        let j0 = self.jet_substep(
            p_emb_mid,
            v_jet,
            tau_jet_96k,
            tongue_burst,
            flut_depth * flut_wave,
        );
        let j1 = self.jet_substep(
            p_from_l1,
            v_jet,
            tau_jet_96k,
            tongue_burst,
            flut_depth * flut_wave,
        );
        let jet_exc = self.decim_jet.decimate(j0, j1);

        let p_l1_fwd_in = (p_emb_refl + jet_exc).clamp(-2.5, 2.5);
        self.l1_fwd.push(p_l1_fwd_in);

        // 4. 膜孔三端口散射结（竹笛启用 96 kHz 离散梯度 Duffing 笛膜；洞箫直通零开销）
        let p1_plus = self.l1_fwd.read_cubic(d_l1);
        let p2_minus = self.l2_bwd.read_cubic(d_l2);
        let (p1_minus, p2_plus, dimo_rad) = if let Some(mut dimo) = self.dimo {
            let dt_96k = 1.0 / (self.sample_rate * 2.0);
            let p1_mid = 0.5 * (self.prev_p1_plus + p1_plus);
            let p2_mid = 0.5 * (self.prev_p2_minus + p2_minus);
            self.prev_p1_plus = p1_plus;
            self.prev_p2_minus = p2_minus;

            let (l0, r0, rad0) = dimo.scatter(p1_mid, p2_mid, dt_96k);
            let (l1, r1, rad1) = dimo.scatter(p1_plus, p2_minus, dt_96k);
            self.dimo = Some(dimo);
            (
                self.decim_dimo_l.decimate(l0, l1),
                self.decim_dimo_r.decimate(r0, r1),
                self.decim_dimo_rad.decimate(rad0, rad1),
            )
        } else {
            (p2_minus, p1_plus, 0.0)
        };
        self.l1_bwd.push(p1_minus);

        // 5. 下段波导 + 粘热边界层滤波 + 指孔拍打脉冲 + 开管端双工分频辐射
        let slap_raw = ctrl.finger_slap_impulse.clamp(-0.8, 0.8);
        self.slap_lp += 0.08 * (slap_raw - self.slap_lp);
        let slap = self.slap_lp;
        self.l2_fwd.push((p2_plus + 0.22 * slap).clamp(-2.5, 2.5));
        let p_end_raw = self.l2_fwd.read_cubic(d_l2);
        let p_end = self.vt_filter.process(p_end_raw);

        self.diplexer.set_cutoff(self.f_c_holes, self.sample_rate);
        let (p_lp, p_hp) = self.diplexer.split(p_end);
        // 开管指孔负反射（舌阻吐音期间同步衰减管腔旧驻波，避免快吐音串音粘连）
        let tongue_bore_damp = 1.0 - self.tongue_damp_coeff * tongue;
        self.l2_bwd
            .push((-0.955 * tongue_bore_damp * p_lp + 0.16 * slap).clamp(-2.5, 2.5));

        // 总辐射声场 = 音孔/管端高通辐射 + 吹口侧微辐射 + 笛膜单极加速度辐射（竹笛特有清脆穿透）
        let bore_rad = if self.is_dongxiao {
            0.26 * p_hp + 0.62 * p_lp + 0.16 * jet_exc
        } else {
            p_hp + 0.14 * p_lp + 0.14 * jet_exc
        };
        // 隔直前柔和防爆饱和（消除超吹+笛膜叠加暗削波，同时保证零直流偏移）
        let mono_soft = 1.25 * libm::tanhf((0.85 * bore_rad + 0.95 * dimo_rad) / 1.25);
        let mono = self.dc_out.process(mono_soft);
        // 物理双耳声源分离：经低通与 dc_side 隔直，防止洞箫/竹笛侧通道泄漏未滤波高频气声或直流偏移
        let (side_raw, side_lp_hz) = if self.is_dongxiao {
            (0.08 * p_lp - 0.06 * p_hp, 1800.0_f32)
        } else {
            (0.09 * dimo_rad - 0.07 * p_hp, 4200.0_f32)
        };
        let side_a = (TWO_PI * side_lp_hz / self.sample_rate).clamp(0.06, 0.75);
        self.side_lp += side_a * (side_raw - self.side_lp);
        let side = self.dc_side.process(self.side_lp);
        let left = (mono + side).clamp(-1.5, 1.5);
        let right = (mono - side).clamp(-1.5, 1.5);
        (left, right)
    }
}

/// 竹笛实时物理引擎包装（基于统一内核 A）。
#[derive(Clone)]
pub struct CoupledDiziEngine {
    /// 竹笛本体 11 维物理参数。
    pub params: DiziParams,
    core: JetCylindricalBore,
}

impl CoupledDiziEngine {
    /// 构造竹笛实时物理引擎。
    pub fn new(sample_rate: f32, params: DiziParams) -> Self {
        Self {
            params,
            core: JetCylindricalBore::new_dizi(sample_rate, params),
        }
    }

    /// 重置竹笛引擎状态。
    pub fn reset(&mut self) {
        self.core.reset();
    }

    /// 配置竹笛运吐与气息平滑时间常数（供 HL 乐句表现力闭环调优）。
    pub fn set_articulation(
        &mut self,
        pm_atk_alpha: f32,
        pm_rel_alpha: f32,
        tongue_tau_s: f32,
        f0_tongue_tau_s: f32,
        f0_legato_tau_s: f32,
        tongue_damp_coeff: f32,
    ) {
        self.core.pm_atk_alpha = pm_atk_alpha.clamp(0.003, 0.030);
        self.core.pm_rel_alpha = pm_rel_alpha.clamp(0.003, 0.025);
        self.core.tongue_tau_s = tongue_tau_s.clamp(0.0014, 0.0060);
        self.core.f0_tongue_tau_s = f0_tongue_tau_s.clamp(0.0012, 0.0050);
        self.core.f0_legato_tau_s = f0_legato_tau_s.clamp(0.0020, 0.0120);
        self.core.tongue_damp_coeff = tongue_damp_coeff.clamp(0.10, 0.55);
    }

    /// 处理单样本，返回立体声输出。
    #[inline]
    pub fn tick(&mut self, ctrl: &JetWindControl) -> (f32, f32) {
        self.core.tick(ctrl)
    }
}

/// 唐代横笛实时物理引擎包装（无笛膜圆柱厚竹开管，基于统一内核 A）。
#[derive(Clone)]
pub struct CoupledTangHengdiEngine {
    /// 唐代横笛物理参数（默认无笛膜 `DiziParams::tang_hengdi()`）。
    pub params: DiziParams,
    core: JetCylindricalBore,
}

impl CoupledTangHengdiEngine {
    /// 以默认唐代横笛无笛膜参数构造引擎。
    pub fn new(sample_rate: f32) -> Self {
        Self::with_params(sample_rate, DiziParams::tang_hengdi())
    }

    /// 使用自定义参数构造唐代横笛引擎（强制关闭笛膜分支以保持唐横笛纯管气鸣特征）。
    pub fn with_params(sample_rate: f32, mut params: DiziParams) -> Self {
        params.chi_dimo = 0.0;
        params.beta_asym = 0.0;
        let mut core = JetCylindricalBore::new_dizi(sample_rate, params);
        // 唐横笛厚壁圆柱管：略柔和的吹口声惯量低通与温润边棱丝绒气声
        core.f_emb_inertance = 5400.0;
        core.f_velvet_lp = 1850.0;
        Self { params, core }
    }

    /// 重置唐代横笛引擎状态。
    pub fn reset(&mut self) {
        self.core.reset();
    }

    /// 配置运吐与气息平滑时间常数。
    pub fn set_articulation(
        &mut self,
        pm_atk_alpha: f32,
        pm_rel_alpha: f32,
        tongue_tau_s: f32,
        f0_tongue_tau_s: f32,
        f0_legato_tau_s: f32,
        tongue_damp_coeff: f32,
    ) {
        self.core.pm_atk_alpha = pm_atk_alpha.clamp(0.003, 0.030);
        self.core.pm_rel_alpha = pm_rel_alpha.clamp(0.003, 0.025);
        self.core.tongue_tau_s = tongue_tau_s.clamp(0.0014, 0.0060);
        self.core.f0_tongue_tau_s = f0_tongue_tau_s.clamp(0.0012, 0.0050);
        self.core.f0_legato_tau_s = f0_legato_tau_s.clamp(0.0020, 0.0120);
        self.core.tongue_damp_coeff = tongue_damp_coeff.clamp(0.10, 0.55);
    }

    /// 处理单样本，返回立体声输出（内置无笛膜厚竹管端修正音准补偿）。
    #[inline]
    pub fn tick(&mut self, ctrl: &JetWindControl) -> (f32, f32) {
        let mut adj = *ctrl;
        let hi_comp = 1.0 - 0.000024 * (ctrl.target_hz - 392.0).max(0.0);
        adj.target_hz = ctrl.target_hz * 0.9752 * hi_comp;
        self.core.tick(&adj)
    }
}

/// 洞箫实时物理引擎包装（基于统一内核 A）。
#[derive(Clone)]
pub struct CoupledDongxiaoEngine {
    /// 洞箫本体 8 维物理参数。
    pub params: DongxiaoParams,
    core: JetCylindricalBore,
}

impl CoupledDongxiaoEngine {
    /// 构造洞箫实时物理引擎。
    pub fn new(sample_rate: f32, params: DongxiaoParams) -> Self {
        Self {
            params,
            core: JetCylindricalBore::new_dongxiao(sample_rate, params),
        }
    }

    /// 重置洞箫引擎状态。
    pub fn reset(&mut self) {
        self.core.reset();
    }

    /// 配置洞箫气息与连奏平滑时间常数（供 HL 乐句表现力闭环调优）。
    pub fn set_articulation(
        &mut self,
        pm_atk_alpha: f32,
        pm_rel_alpha: f32,
        tongue_tau_s: f32,
        f0_tongue_tau_s: f32,
        f0_legato_tau_s: f32,
        tongue_damp_coeff: f32,
    ) {
        self.core.pm_atk_alpha = pm_atk_alpha.clamp(0.002, 0.030);
        self.core.pm_rel_alpha = pm_rel_alpha.clamp(0.002, 0.025);
        self.core.tongue_tau_s = tongue_tau_s.clamp(0.0014, 0.0080);
        self.core.f0_tongue_tau_s = f0_tongue_tau_s.clamp(0.0012, 0.0080);
        self.core.f0_legato_tau_s = f0_legato_tau_s.clamp(0.0020, 0.0200);
        self.core.tongue_damp_coeff = tongue_damp_coeff.clamp(0.08, 0.55);
    }

    /// 处理单样本，返回立体声输出。
    #[inline]
    pub fn tick(&mut self, ctrl: &JetWindControl) -> (f32, f32) {
        self.core.tick(ctrl)
    }
}

// ============================================================================
/// 苗族大筒箫实时物理引擎（粗径长管竖吹竹箫：低沉苍茫、丝绒暗气声、零低气压憋气）。
#[derive(Clone)]
pub struct CoupledMiaoDatongxiaoEngine {
    /// 苗族大筒箫 8 维竹管物理参数。
    pub params: DongxiaoParams,
    core: JetCylindricalBore,
}

impl CoupledMiaoDatongxiaoEngine {
    /// 苗族大筒箫默认物理参数（比常规洞箫更粗更沉，丝绒气声更暗润，指孔截止更低）。
    pub fn default_params() -> DongxiaoParams {
        // 40 维 HL 标定参数（loss=0.000，深沉丝绒暗气声 + 零憋气）
        DongxiaoParams {
            g_jet_0: 0.5691,
            b_jet_ratio: 0.5217,
            f_emb_inertance: 1240.0,
            alpha_bamboo: 0.0215,
            f_c_holes: 1180.0,
            kappa_velvet: 0.055,
            f_velvet_lp: 1080.0,
            kappa_lip: 0.16,
        }
    }

    /// 构造苗族大筒箫实时物理引擎。
    pub fn new(sample_rate: f32, params: DongxiaoParams) -> Self {
        Self {
            params,
            core: JetCylindricalBore::new_dongxiao(sample_rate, params),
        }
    }

    /// 重置苗族大筒箫引擎状态。
    pub fn reset(&mut self) {
        self.core.reset();
    }

    /// 配置气息与连奏平滑时间常数（供 40 维 HL 标定）。
    pub fn set_articulation(
        &mut self,
        pm_atk_alpha: f32,
        pm_rel_alpha: f32,
        tongue_tau_s: f32,
        f0_tongue_tau_s: f32,
        f0_legato_tau_s: f32,
        tongue_damp_coeff: f32,
    ) {
        self.core.pm_atk_alpha = pm_atk_alpha.clamp(0.002, 0.030);
        self.core.pm_rel_alpha = pm_rel_alpha.clamp(0.002, 0.025);
        self.core.tongue_tau_s = tongue_tau_s.clamp(0.0014, 0.0080);
        self.core.f0_tongue_tau_s = f0_tongue_tau_s.clamp(0.0012, 0.0080);
        self.core.f0_legato_tau_s = f0_legato_tau_s.clamp(0.0020, 0.0200);
        self.core.tongue_damp_coeff = tongue_damp_coeff.clamp(0.08, 0.55);
    }

    /// 单样本处理，返回立体声输出。
    #[inline]
    pub fn tick(&mut self, ctrl: &JetWindControl) -> (f32, f32) {
        let mut adj = *ctrl;
        // 补偿粗径低截止指孔（f_c_holes=1720 Hz）引入的微小群延迟，保持全音域音准在 ±3 cents 内
        let comp = 1.001 + 0.0000165 * (ctrl.target_hz - 180.0).max(0.0);
        adj.target_hz = ctrl.target_hz * comp;
        self.core.tick(&adj)
    }
}

/// 唐代排箫（P1）：多管闭底竹排箫（清越空灵边棱气声 + 纯净竹管基频泛音，无指孔换指杂音）。
#[derive(Clone)]
pub struct CoupledTangPaixiaoEngine {
    /// 公共物理建模接口/参数。
    pub params: DongxiaoParams,
    core: JetCylindricalBore,
}

impl CoupledTangPaixiaoEngine {
    /// 公共物理建模接口/参数。
    pub fn default_params() -> DongxiaoParams {
        DongxiaoParams {
            g_jet_0: 0.54,
            b_jet_ratio: 0.46,
            f_emb_inertance: 3450.0,
            alpha_bamboo: 0.0115,
            f_c_holes: 3200.0,
            kappa_velvet: 0.125,
            f_velvet_lp: 3250.0,
            kappa_lip: 0.12,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn new(sample_rate: f32, params: DongxiaoParams) -> Self {
        Self {
            params,
            core: JetCylindricalBore::new_dongxiao(sample_rate, params),
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.core.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_articulation(
        &mut self,
        pm_atk_alpha: f32,
        pm_rel_alpha: f32,
        tongue_tau_s: f32,
        f0_tongue_tau_s: f32,
        f0_legato_tau_s: f32,
        tongue_damp_coeff: f32,
    ) {
        self.core.pm_atk_alpha = pm_atk_alpha.clamp(0.002, 0.030);
        self.core.pm_rel_alpha = pm_rel_alpha.clamp(0.002, 0.025);
        self.core.tongue_tau_s = tongue_tau_s.clamp(0.0014, 0.0080);
        self.core.f0_tongue_tau_s = f0_tongue_tau_s.clamp(0.0012, 0.0080);
        self.core.f0_legato_tau_s = f0_legato_tau_s.clamp(0.0020, 0.0200);
        self.core.tongue_damp_coeff = tongue_damp_coeff.clamp(0.08, 0.55);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self, ctrl: &JetWindControl) -> (f32, f32) {
        let mut adj = *ctrl;
        let comp = 1.0 / (1.0 + 0.0000611 * ctrl.target_hz);
        adj.target_hz = ctrl.target_hz * comp;
        self.core.tick(&adj)
    }
}

/// 唐代洞箫 / 尺八（P1）：唐制厚壁六孔竖吹竹箫（U 型宽山口、醇厚气声与苍凉胸腔共鸣）。
#[derive(Clone)]
pub struct CoupledTangDongxiaoEngine {
    /// 公共物理建模接口/参数。
    pub params: DongxiaoParams,
    core: JetCylindricalBore,
}

impl CoupledTangDongxiaoEngine {
    /// 公共物理建模接口/参数。
    pub fn default_params() -> DongxiaoParams {
        DongxiaoParams {
            g_jet_0: 0.57,
            b_jet_ratio: 0.50,
            f_emb_inertance: 2620.0,
            alpha_bamboo: 0.0142,
            f_c_holes: 2520.0,
            kappa_velvet: 0.205,
            f_velvet_lp: 3050.0,
            kappa_lip: 0.18,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn new(sample_rate: f32, params: DongxiaoParams) -> Self {
        Self {
            params,
            core: JetCylindricalBore::new_dongxiao(sample_rate, params),
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.core.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_articulation(
        &mut self,
        pm_atk_alpha: f32,
        pm_rel_alpha: f32,
        tongue_tau_s: f32,
        f0_tongue_tau_s: f32,
        f0_legato_tau_s: f32,
        tongue_damp_coeff: f32,
    ) {
        self.core.pm_atk_alpha = pm_atk_alpha.clamp(0.002, 0.030);
        self.core.pm_rel_alpha = pm_rel_alpha.clamp(0.002, 0.025);
        self.core.tongue_tau_s = tongue_tau_s.clamp(0.0014, 0.0080);
        self.core.f0_tongue_tau_s = f0_tongue_tau_s.clamp(0.0012, 0.0080);
        self.core.f0_legato_tau_s = f0_legato_tau_s.clamp(0.0020, 0.0200);
        self.core.tongue_damp_coeff = tongue_damp_coeff.clamp(0.08, 0.55);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self, ctrl: &JetWindControl) -> (f32, f32) {
        let mut adj = *ctrl;
        let comp = 0.9985 - 0.0000028 * ctrl.target_hz;
        adj.target_hz = ctrl.target_hz * comp;
        self.core.tick(&adj)
    }
}

// CMA-ES 0.05 ms 解析无源红线与小信号 Hopf 分岔起振预筛器
// ============================================================================

/// CMA-ES 候选参数极速解析预筛结果。
#[derive(Clone, Copy, Debug)]
pub struct PrescreenResult {
    /// 是否通过全部无源红线与起振判据。
    pub passed: bool,
    /// 64 频点最大线性环路反射率（红线 $\le 0.998$）。
    pub max_loop_refl: f32,
    /// 目标基频处小信号 Hopf 环路实部增益 $\Gamma_0$（要求 $> 1.05$）。
    pub hopf_gamma0: f32,
    /// 寄生高频环路增益 $\Gamma_{\text{parasitic}}$（要求 $< 0.95$）。
    pub parasitic_gamma: f32,
    /// 连续漏斗惩罚值（通过时为 `0.0`，未通过时提供平滑梯度引导种群回流可起振物理流形）。
    pub penalty: f32,
}

fn eval_funnel_penalty(
    max_loop_refl: f32,
    hopf_gamma0: f32,
    parasitic_gamma: f32,
    extra_violation: bool,
) -> PrescreenResult {
    let mut penalty = 0.0_f32;
    if extra_violation {
        penalty += 200.0;
    }
    if max_loop_refl > 0.998 {
        let d = max_loop_refl - 0.998;
        penalty += 120.0 + 4000.0 * d * d;
    }
    if hopf_gamma0 < 1.05 {
        let d = 1.05 - hopf_gamma0;
        penalty += 50.0 + 30.0 * d * d;
    }
    if parasitic_gamma > 0.95 {
        let d = parasitic_gamma - 0.95;
        penalty += 50.0 + 40.0 * d * d;
    }
    PrescreenResult {
        passed: penalty == 0.0,
        max_loop_refl,
        hopf_gamma0,
        parasitic_gamma,
        penalty,
    }
}

/// 扫描 64 个对数频率点检查粘热滤波 + 端接反射的线性无源上限。
fn max_passive_loop_refl(vt: &ViscoThermalFilter, base_refl: f32, sample_rate: f32) -> f32 {
    let mut max_r = 0.0_f32;
    let f_min = 60.0_f32;
    let f_max = sample_rate * 0.48;
    let log_ratio = libm::logf(f_max / f_min);
    for i in 0..64 {
        let t = (i as f32) / 63.0;
        let f = f_min * libm::expf(t * log_ratio);
        let w = TWO_PI * f / sample_rate;
        let r = base_refl * vt.mag_at(w);
        if r > max_r {
            max_r = r;
        }
    }
    max_r
}

/// 唢呐 0.05 ms 解析预筛。
pub fn prescreen_suona(p: &SuonaParams, target_f0: f32, sample_rate: f32) -> PrescreenResult {
    let vt = ViscoThermalFilter::from_alpha(p.alpha_wall, sample_rate);
    let max_r = max_passive_loop_refl(&vt, 0.982, sample_rate);
    let w0 = TWO_PI * target_f0.clamp(140.0, 2000.0) / sample_rate;
    let bore_q = 1.0 / (1.0 - 0.982 * vt.mag_at(w0)).max(0.02);
    let y_reed_lin = p.g_reed_0 * 0.59 / (1.0 + p.zeta_reed * 0.35);
    let gamma0 = y_reed_lin * bore_q * 0.25;
    let w_hi = (w0 * 4.0).min(PI * 0.92);
    let parasitic = y_reed_lin * (1.0 / (1.0 - 0.982 * vt.mag_at(w_hi)).max(0.05)) * 0.10;
    let bad = p.kappa_apex < 0.0 || p.r_staple.abs() >= 0.95 || p.eps_beat <= 0.0;
    eval_funnel_penalty(max_r, gamma0, parasitic, bad)
}

/// 陶埙 0.05 ms 解析预筛。
pub fn prescreen_xun(p: &XunParams, _target_f0: f32, _sample_rate: f32) -> PrescreenResult {
    let max_r = (1.0 - 1.0 / p.q_helm_0.max(2.0)).clamp(0.0, 0.999);
    // 赫姆霍兹小信号 Hopf 增益：射流跨导 * Q / b_jet
    let gamma0 = (0.48 * 0.55 / p.b_jet_soft.max(0.05)) * (p.q_helm_0 / 18.0);
    let parasitic = (0.045 * p.q_helm_0 / 35.0).min(1.5);
    let bad = p.q_helm_0 < 5.0 || p.r_vortex_nl <= 0.0 || p.fc1_ratio <= 1.5;
    eval_funnel_penalty(max_r, gamma0, parasitic, bad)
}

/// 竹笛 0.05 ms 解析预筛（含笛膜势能正定判别式 $3 k_1 k_3 - k_2^2 > 0$）。
pub fn prescreen_dizi(p: &DiziParams, target_f0: f32, sample_rate: f32) -> PrescreenResult {
    let vt = ViscoThermalFilter::from_alpha(p.alpha_bamboo, sample_rate);
    let max_r = max_passive_loop_refl(&vt, 0.955 * 0.91, sample_rate);
    let w0 = TWO_PI * target_f0.clamp(220.0, 2200.0) / sample_rate;
    let r_w0 = 0.955 * 0.91 * vt.mag_at(w0);
    let gamma0 = (p.g_jet_0 * 0.46 / p.b_jet_ratio.max(0.05)) * (0.28 / (1.0 - r_w0).max(0.03));
    let w_hi = (w0 * 4.0).min(PI * 0.92);
    let r_hi = 0.955 * 0.91 * vt.mag_at(w_hi);
    let parasitic = (p.g_jet_0 * 0.12 / p.b_jet_ratio.max(0.05)) * (0.12 / (1.0 - r_hi).max(0.08));
    // 势能恒正定条件：beta_asym^2 < 3.0
    let bad = p.beta_asym * p.beta_asym >= 2.95 || p.p_dimo_th <= 0.01;
    eval_funnel_penalty(max_r, gamma0, parasitic, bad)
}

/// 洞箫 0.05 ms 解析预筛。
pub fn prescreen_dongxiao(p: &DongxiaoParams, target_f0: f32, sample_rate: f32) -> PrescreenResult {
    let vt = ViscoThermalFilter::from_alpha(p.alpha_bamboo, sample_rate);
    let max_r = max_passive_loop_refl(&vt, 0.955 * 0.91, sample_rate);
    let w0 = TWO_PI * target_f0.clamp(180.0, 1400.0) / sample_rate;
    let r_w0 = 0.955 * 0.91 * vt.mag_at(w0);
    let gamma0 = (p.g_jet_0 * 0.46 / p.b_jet_ratio.max(0.05)) * (0.45 / (1.0 - r_w0).max(0.03));
    let w_hi = (w0 * 4.0).min(PI * 0.92);
    let r_hi = 0.955 * 0.91 * vt.mag_at(w_hi);
    let parasitic = (p.g_jet_0 * 0.08 / p.b_jet_ratio.max(0.05)) * (0.10 / (1.0 - r_hi).max(0.08));
    let bad = p.b_jet_ratio <= 0.05 || p.f_emb_inertance < 400.0;
    eval_funnel_penalty(max_r, gamma0, parasitic, bad)
}

// ============================================================================
// 单元测试：无源有界性、自激起振、音准、哭腔压音、笛膜非线性与跨调缩放
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f32 = 48_000.0;

    fn estimate_f0_autocorr(buf: &[f32], sr: f32, min_hz: f32, max_hz: f32) -> f32 {
        let min_lag = (sr / max_hz) as usize;
        let max_lag = ((sr / min_hz) as usize).min(buf.len() / 2);
        let mut best_lag = min_lag;
        let mut best_r = -1e30_f32;
        for lag in min_lag..=max_lag {
            let mut sum = 0.0_f32;
            let n = buf.len() - lag;
            for i in 0..n {
                sum += buf[i] * buf[i + lag];
            }
            if sum > best_r {
                best_r = sum;
                best_lag = lag;
            }
        }
        sr / (best_lag as f32)
    }

    #[test]
    fn visco_thermal_filter_is_strictly_passive() {
        for &alpha in &[0.004_f32, 0.014, 0.04] {
            let vt = ViscoThermalFilter::from_alpha(alpha, FS);
            let max_r = max_passive_loop_refl(&vt, 1.0, FS);
            assert!(
                max_r < 0.999,
                "visco-thermal filter exceeded unity: {max_r}"
            );
            // 高频衰减应大于低频
            let mag_lo = vt.mag_at(TWO_PI * 200.0 / FS);
            let mag_hi = vt.mag_at(TWO_PI * 8000.0 / FS);
            assert!(
                mag_hi < mag_lo,
                "expected HF rolloff: lo={mag_lo}, hi={mag_hi}"
            );
        }
    }

    #[test]
    fn suona_self_oscillates_bounded_and_bends_down_with_lip_bend() {
        let mut eng = CoupledSuonaEngine::new(FS, SuonaParams::default());
        let mut straight = [0.0_f32; 4096];
        let mut ctrl = SuonaControl {
            breath_pressure: 0.78,
            fingering_hz: 440.0,
            open_holes: 3,
            lip_bend: 0.0,
            vocal_formant_hz: 920.0,
            flutter: 0.0,
            tongue_contact: 0.0,
        };
        for i in 0..12_000 {
            let (l, r) = eng.tick(&ctrl);
            assert!(l.is_finite() && r.is_finite());
            assert!(l.abs() <= 1.5 && r.abs() <= 1.5);
            if i >= 12_000 - 4096 {
                straight[i - (12_000 - 4096)] = l;
            }
        }
        let rms: f32 =
            libm::sqrtf(straight.iter().map(|x| x * x).sum::<f32>() / straight.len() as f32);
        assert!(rms > 0.02, "suona failed to self-oscillate: rms={rms}");
        let f_straight = estimate_f0_autocorr(&straight, FS, 320.0, 700.0);

        // 哭腔大压音（lip_bend = -0.85）
        ctrl.lip_bend = -0.85;
        ctrl.vocal_formant_hz = 640.0;
        let mut bent = [0.0_f32; 4096];
        for i in 0..10_000 {
            let (l, _) = eng.tick(&ctrl);
            assert!(l.is_finite());
            if i >= 10_000 - 4096 {
                bent[i - (10_000 - 4096)] = l;
            }
        }
        let f_bent = estimate_f0_autocorr(&bent, FS, 260.0, 700.0);
        let cents_drop = 1200.0 * libm::log2f(f_straight / f_bent);
        assert!(
            cents_drop > 120.0,
            "suona lip_bend should drop pitch significantly: straight={f_straight:.1} Hz, bent={f_bent:.1} Hz, drop={cents_drop:.1} cents"
        );
    }

    #[test]
    fn xun_helmholtz_oscillates_and_shades_down() {
        let mut eng = CoupledXunEngine::new(FS, 261.63, XunParams::default());
        let mut ctrl = XunControl {
            breath_pressure: 0.72,
            target_hz: 329.63,
            custom_holes: None,
            shade: 0.0,
        };
        let mut straight = [0.0_f32; 4096];
        for i in 0..14_000 {
            let (l, r) = eng.tick(&ctrl);
            assert!(l.is_finite() && r.is_finite());
            if i >= 14_000 - 4096 {
                straight[i - (14_000 - 4096)] = l;
            }
        }
        let rms = libm::sqrtf(straight.iter().map(|x| x * x).sum::<f32>() / straight.len() as f32);
        assert!(rms > 0.01, "xun failed to oscillate: rms={rms}");
        let f_straight = estimate_f0_autocorr(&straight, FS, 160.0, 600.0);

        ctrl.shade = 0.55;
        let mut shaded = [0.0_f32; 4096];
        for i in 0..10_000 {
            let (l, _) = eng.tick(&ctrl);
            assert!(l.is_finite());
            if i >= 10_000 - 4096 {
                shaded[i - (10_000 - 4096)] = l;
            }
        }
        let f_shaded = estimate_f0_autocorr(&shaded, FS, 140.0, 600.0);
        assert!(
            f_shaded < f_straight * 0.94,
            "xun shading should lower pitch: straight={f_straight:.1} Hz, shaded={f_shaded:.1} Hz"
        );
    }

    #[test]
    fn dizi_and_dongxiao_oscillate_and_prescreen_passes_defaults() {
        assert!(prescreen_suona(&SuonaParams::default(), 440.0, FS).passed);
        assert!(prescreen_xun(&XunParams::default(), 261.63, FS).passed);
        assert!(prescreen_dizi(&DiziParams::default(), 523.25, FS).passed);
        assert!(prescreen_dongxiao(&DongxiaoParams::default(), 293.66, FS).passed);

        let mut dizi = CoupledDiziEngine::new(FS, DiziParams::default());
        let mut xiao = CoupledDongxiaoEngine::new(FS, DongxiaoParams::default());
        let ctrl_dizi = JetWindControl {
            breath_pressure: 0.85,
            target_hz: 587.33,
            embouchure_tightness: 0.55,
            ..Default::default()
        };
        let ctrl_xiao = JetWindControl {
            breath_pressure: 0.72,
            target_hz: 293.66,
            embouchure_tightness: 0.35,
            vib_ref_pressure: 0.72,
            ..Default::default()
        };
        let mut e_dizi = 0.0_f32;
        let mut e_xiao = 0.0_f32;
        for i in 0..12_000 {
            let (dl, dr) = dizi.tick(&ctrl_dizi);
            let (xl, xr) = xiao.tick(&ctrl_xiao);
            assert!(dl.is_finite() && dr.is_finite() && xl.is_finite() && xr.is_finite());
            if i >= 8_000 {
                e_dizi += dl * dl;
                e_xiao += xl * xl;
            }
        }
        assert!(e_dizi > 0.5, "dizi failed to oscillate: energy={e_dizi}");
        assert!(
            e_xiao > 0.2,
            "dongxiao failed to oscillate: energy={e_xiao}"
        );
    }

    #[test]
    fn shift_left_all_winds_zero_hard_clip_and_dc_invariant() {
        // 1. Suona stress: weak -> strong -> max breath double-tongue sweep
        let mut suona = CoupledSuonaEngine::new(FS, SuonaParams::default());
        let mut s_peak = 0.0_f32;
        let mut s_sum = 0.0_f64;
        let n_suona = 16_000usize;
        for i in 0..n_suona {
            let phase = (i / 4000) % 4;
            let local = i % 4000;
            let (pm, hz) = match phase {
                0 => (0.58, 659.25),
                1 => (0.94, 783.99),
                2 => (0.60, 587.33),
                _ => (0.92, 659.25),
            };
            let tc = if local > 3600 {
                (local - 3600) as f32 / 400.0 * 0.65
            } else if local < 220 {
                (1.0 - local as f32 / 220.0) * 0.65
            } else {
                0.0
            };
            let ctrl = SuonaControl {
                breath_pressure: pm,
                fingering_hz: hz,
                open_holes: 5,
                lip_bend: 0.0,
                vocal_formant_hz: 1080.0,
                flutter: 0.0,
                tongue_contact: tc,
            };
            let (l, r) = suona.tick(&ctrl);
            assert!(l.is_finite() && r.is_finite());
            s_peak = s_peak.max(l.abs()).max(r.abs());
            s_sum += f64::from(l);
        }
        assert!(s_peak < 1.35, "Suona hit hard clamp ceiling: peak={s_peak}");
        assert!(
            (s_sum / n_suona as f64).abs() < 0.004,
            "Suona DC drift: {}",
            s_sum / n_suona as f64
        );

        // 2. Dizi & Dongxiao stress: max breath + tongue_valve + register jump
        let mut dizi = CoupledDiziEngine::new(FS, DiziParams::default());
        let mut xiao = CoupledDongxiaoEngine::new(FS, DongxiaoParams::default());
        let mut d_peak = 0.0_f32;
        let mut dx_peak = 0.0_f32;
        let mut d_sum = 0.0_f64;
        for i in 0..12_000usize {
            let local = i % 3000;
            let tv = if local > 2700 { 0.85 } else { 0.0 };
            let ctrl = JetWindControl {
                breath_pressure: 1.15,
                target_hz: if (i / 3000) % 2 == 0 { 587.33 } else { 880.0 },
                embouchure_tightness: 0.65,
                tongue_valve: tv,
                flutter_depth: 0.0,
                finger_slap_impulse: 0.0,
                vib_ref_pressure: 0.85,
            };
            let (dl, dr) = dizi.tick(&ctrl);
            let (xl, xr) = xiao.tick(&ctrl);
            assert!(dl.is_finite() && dr.is_finite() && xl.is_finite() && xr.is_finite());
            d_peak = d_peak.max(dl.abs()).max(dr.abs());
            dx_peak = dx_peak.max(xl.abs()).max(xr.abs());
            d_sum += f64::from(dl);
        }
        assert!(d_peak < 1.40, "Dizi hit hard clamp ceiling: peak={d_peak}");
        assert!(
            dx_peak < 1.40,
            "Dongxiao hit hard clamp ceiling: peak={dx_peak}"
        );
        assert!((d_sum / 12_000.0).abs() < 0.004, "Dizi DC drift");

        // 3. Xun stress: max breath sweep
        let mut xun = CoupledXunEngine::new(FS, 293.66, XunParams::default());
        let mut x_peak = 0.0_f32;
        let mut x_sum = 0.0_f64;
        for _ in 0..10_000usize {
            let ctrl = XunControl {
                breath_pressure: 1.10,
                target_hz: 440.0,
                ..XunControl::default()
            };
            let (l, _) = xun.tick(&ctrl);
            assert!(l.is_finite());
            x_peak = x_peak.max(l.abs());
            x_sum += f64::from(l);
        }
        assert!(x_peak < 1.40, "Xun hit hard clamp ceiling: peak={x_peak}");
        assert!((x_sum / 10_000.0).abs() < 0.004, "Xun DC drift");
    }

    #[test]
    fn shift_left_suona_weak_to_strong_tongue_valley_and_no_choke() {
        let mut eng = CoupledSuonaEngine::new(FS, SuonaParams::default());
        // Play weak E5 (0.59) -> pre-onset tongue choke -> strong D5 (0.85)
        let n_prev = 7200usize; // 150 ms
        let n_cur = 7200usize;
        let mut buf = Vec::with_capacity(n_prev + n_cur);
        for i in 0..n_prev {
            let rem = n_prev - i;
            let tc = if rem < 480 {
                let u = 1.0 - rem as f32 / 480.0;
                0.62 * (0.5 - 0.5 * libm::cosf(PI * u))
            } else {
                0.0
            };
            let (l, r) = eng.tick(&SuonaControl {
                breath_pressure: 0.59,
                fingering_hz: 659.25,
                open_holes: 5,
                lip_bend: 0.0,
                vocal_formant_hz: 1080.0,
                flutter: 0.0,
                tongue_contact: tc,
            });
            buf.push(0.5 * (l + r));
        }
        for i in 0..n_cur {
            let tc = if i < 220 {
                let u = i as f32 / 220.0;
                0.62 * (0.5 + 0.5 * libm::cosf(PI * u))
            } else {
                0.0
            };
            let (l, r) = eng.tick(&SuonaControl {
                breath_pressure: 0.85,
                fingering_hz: 587.33,
                open_holes: 4,
                lip_bend: 0.0,
                vocal_formant_hz: 1080.0,
                flutter: 0.0,
                tongue_contact: tc,
            });
            buf.push(0.5 * (l + r));
        }
        let rms = |sl: &[f32]| (sl.iter().map(|v| v * v).sum::<f32>() / sl.len() as f32).sqrt();
        let prev_body = rms(&buf[3600..6000]);
        let cur_body = rms(&buf[n_prev + 1200..n_prev + 4800]);
        // Soft E5 must NOT choke
        assert!(prev_body > 0.04, "Soft E5 choked: rms={prev_body}");
        // Valley around boundary must dip >= 10 dB below quieter neighbor
        let mut min_v = f32::MAX;
        for pos in (n_prev - 480..n_prev + 320).step_by(32) {
            min_v = min_v.min(rms(&buf[pos..pos + 144]));
        }
        let ref_r = prev_body.min(cur_body);
        let dip_db = 20.0 * libm::log10f(ref_r / (min_v + 1e-9));
        assert!(
            dip_db >= 10.0,
            "Weak->strong tongue valley too shallow: {dip_db:.1} dB"
        );
    }

    #[test]
    fn shift_left_dizi_dongxiao_zero_transition_pop() {
        let sr = 48_000.0_f32;
        // Dizi rapid octave jump D5 -> D6 with abrupt step tongue_valve (0 -> 1 -> 0) and tight jump
        let mut dizi = CoupledDiziEngine::new(sr, DiziParams::default());
        let mut buf = Vec::with_capacity(24_000);
        for i in 0..24_000 {
            let (hz, tight, tv) = if i < 10_000 {
                (587.33, 0.52, 0.0)
            } else if i < 11_440 {
                (1174.66, 0.80, 1.0)
            } else {
                (1174.66, 0.80, 0.0)
            };
            let (l, r) = dizi.tick(&JetWindControl {
                breath_pressure: 1.15,
                target_hz: hz,
                embouchure_tightness: tight,
                tongue_valve: tv,
                ..JetWindControl::default()
            });
            buf.push(0.5 * (l + r));
        }
        let peak = buf.iter().fold(0.0_f32, |a, &x| a.max(x.abs())).max(1e-6);
        let mut max_d2_norm = 0.0_f32;
        for i in 2..buf.len() {
            let d2 = (buf[i] - 2.0 * buf[i - 1] + buf[i - 2]).abs() / peak;
            if d2 > max_d2_norm {
                max_d2_norm = d2;
            }
        }
        assert!(
            max_d2_norm < 0.35,
            "Dizi transition click/pop detected: normalized |d2|={max_d2_norm:.3}"
        );
    }

    /// Shift-Left 门禁：竹笛全音区弱奏 (pp, p=0.46) 与高音 D6 不得跌破 Hopf 阈值闷死。
    #[test]
    fn shift_left_dizi_pp_high_register_oscillation() {
        let fs = 48_000.0_f32;
        for &(hz, tight, p) in &[
            (440.00_f32, 0.40_f32, 0.46_f32),
            (587.33, 0.50, 0.46),
            (783.99, 0.62, 0.46),
            (880.00, 0.68, 0.46),
            (1174.66, 0.78, 0.46),
            (1174.66, 0.78, 0.70),
        ] {
            let mut dizi = CoupledDiziEngine::new(fs, DiziParams::default());
            let n = (0.45 * fs) as usize;
            let mut sq_sum = 0.0_f32;
            let mut cnt = 0usize;
            for i in 0..n {
                let atk = ((i as f32 / fs) / 0.025).min(1.0);
                let (l, r) = dizi.tick(&JetWindControl {
                    breath_pressure: p * atk,
                    target_hz: hz,
                    embouchure_tightness: tight,
                    ..JetWindControl::default()
                });
                let m = 0.5 * (l + r);
                assert!(m.is_finite());
                if i >= (0.25 * fs) as usize {
                    sq_sum += m * m;
                    cnt += 1;
                }
            }
            let rms = (sq_sum / cnt as f32).sqrt();
            assert!(
                rms > 0.020,
                "Dizi pp/high-register choke at {hz:.1}Hz p={p:.2}: steady_rms={rms:.4}"
            );
        }
    }

    #[test]
    fn tang_hengdi_zero_membrane_oscillates_cleanly() {
        let fs = 48_000.0_f32;
        let mut hd = CoupledTangHengdiEngine::new(fs);
        let ctrl = JetWindControl {
            breath_pressure: 0.62,
            target_hz: 587.33, // D5
            embouchure_tightness: 0.48,
            tongue_valve: 0.0,
            flutter_depth: 0.0,
            finger_slap_impulse: 0.0,
            vib_ref_pressure: 0.0,
        };
        let mut pk = 0.0_f32;
        let mut rms_acc = 0.0_f64;
        let n = 14_400;
        for i in 0..n {
            let (l, r) = hd.tick(&ctrl);
            assert!(l.is_finite() && r.is_finite());
            let m = 0.5 * (l + r);
            pk = pk.max(m.abs());
            if i >= 4800 {
                rms_acc += (m as f64) * (m as f64);
            }
        }
        let rms = (rms_acc / (n - 4800) as f64).sqrt();
        assert!(rms > 0.02, "Tang Hengdi failed to oscillate: rms={rms}");
        assert!(pk < 0.99, "Tang Hengdi clipped: peak={pk}");
    }

    #[test]
    fn tang_bili_and_qiangdi_oscillate_cleanly_in_tune() {
        let fs = 48_000.0;
        let mut bili = CoupledTangBiliEngine::new(fs);
        let mut qd = CoupledTangQiangdiEngine::new(fs);
        for &target in &[293.66_f32, 392.00, 440.00, 587.33] {
            bili.reset();
            qd.reset();
            let ctrl = SuonaControl {
                breath_pressure: 0.78,
                fingering_hz: target,
                open_holes: 3,
                lip_bend: 0.0,
                vocal_formant_hz: 860.0,
                flutter: 0.0,
                tongue_contact: 0.0,
            };
            let mut b_buf = Vec::with_capacity(24_000);
            let mut q_buf = Vec::with_capacity(24_000);
            for _ in 0..24_000 {
                let (bl, br) = bili.tick(&ctrl);
                let (ql, qr) = qd.tick(&ctrl);
                assert!(bl.is_finite() && br.is_finite() && ql.is_finite() && qr.is_finite());
                b_buf.push(0.5 * (bl + br));
                q_buf.push(0.5 * (ql + qr));
            }
            let b_rms = libm::sqrtf(b_buf[8_000..].iter().map(|x| x * x).sum::<f32>() / 16_000.0);
            let q_rms = libm::sqrtf(q_buf[8_000..].iter().map(|x| x * x).sum::<f32>() / 16_000.0);
            assert!(
                b_rms > 0.03 && b_rms < 0.75,
                "Tang Bili {target}Hz rms={b_rms}"
            );
            assert!(
                q_rms > 0.03 && q_rms < 0.75,
                "Tang Qiangdi {target}Hz rms={q_rms}"
            );

            let exp_lag = (fs / target).round() as usize;
            let lo = (exp_lag as f32 * 0.80) as usize;
            let hi = (exp_lag as f32 * 1.25) as usize;
            let est_f0 = |buf: &[f32]| -> f32 {
                let seg = &buf[12_000..20_000];
                let autocorr = |lag: usize| -> f32 {
                    let mut acc = 0.0_f32;
                    for i in 0..(seg.len() - lag) {
                        acc += seg[i] * seg[i + lag];
                    }
                    acc
                };
                let mut best_lag = exp_lag;
                let mut best_r = -1e9_f32;
                for lag in lo..=hi {
                    let r = autocorr(lag);
                    if r > best_r {
                        best_r = r;
                        best_lag = lag;
                    }
                }
                let ym = autocorr(best_lag.saturating_sub(1));
                let y0 = best_r;
                let yp = autocorr(best_lag + 1);
                let denom = ym - 2.0 * y0 + yp;
                let delta = if denom.abs() > 1e-9 {
                    (0.5 * (ym - yp) / denom).clamp(-0.5, 0.5)
                } else {
                    0.0
                };
                fs / (best_lag as f32 + delta)
            };
            let bf0 = est_f0(&b_buf);
            let qf0 = est_f0(&q_buf);
            let b_cents = 1200.0 * libm::log2f(bf0 / target);
            let q_cents = 1200.0 * libm::log2f(qf0 / target);
            println!(
                "PITCH target={target:.2}Hz | Bili={bf0:.2}Hz ({b_cents:+.1}c, rms={b_rms:.3}) | Qiangdi={qf0:.2}Hz ({q_cents:+.1}c, rms={q_rms:.3})"
            );
            assert!(
                b_cents.abs() < 12.0,
                "Tang Bili {target}Hz pitch off: est={bf0:.1} Hz ({b_cents:+.1} cents)"
            );
            assert!(
                q_cents.abs() < 12.0,
                "Tang Qiangdi {target}Hz pitch off: est={qf0:.1} Hz ({q_cents:+.1} cents)"
            );
        }
    }
}
