//! 零堆分配、无延迟双向声固耦合实时物理建模内核。
//!
//! 严格遵守 `#![forbid(unsafe_code)]`、48 kHz 音频线程零堆分配（纯栈/定长泛型数组）、
//! 纯 `libm` 数学运算与 SoA 自动 SIMD 向量化内存布局。
//!
//! 核心组件：
//! 1. [`CoupledVibroAcousticBody`]: 频率预畸变梯形法则（Tustin）声固耦合模态共鸣体 +
//!    预求逆零延迟 MIMO 桥散射矩阵 $\mathbf{S}_{\text{bridge}}$ + 双路径近场立体声空间辐射。
//! 2. [`HystereticBowJunction`]: 二胡带 Friedlander 迟滞分支判据的隐式粘滑弓弦求解器。
//! 3. [`TensionModulator`]: O(1) 增量张力调制与纵向快波“金石声”前驱力生成器。
//! 4. [`WindingFrictionSource`]: 古琴走手音缠弦螺距调制物理摩擦源。
//! 5. [`FretCollisionJunction`]: 琵琶品柱/复手单边包络微碰撞（“煞音”谐波展宽器）。

/// M: 声固耦合复共轭模态阶数（例如：古琴 M=44, 二胡 M=20, 三弦 M=24, 琵琶 M=28, 古筝 M=36）
/// P: 弦端双向耦合端口数（双极化：古琴 7弦×2=14, 二胡 2弦×2=4, 三弦 3弦×2=6, 琵琶 4弦×2=8）
/// D_PORT: 底孔（龙池/凤沼+琴桌）或后端音窗的声程延迟采样数上限（48 kHz 下 32 ≈ 0.67 ms）
#[derive(Clone)]
pub struct CoupledVibroAcousticBody<const M: usize, const P: usize, const D_PORT: usize> {
    // --- SoA 布局的预计算离散模态常数（利于 LLVM 自动生成 AVX2/NEON 向量指令）---
    /// 物理建模参数或接口成员。
    pub h_c: [f32; M],
    /// 物理建模参数或接口成员。
    pub h_s: [f32; M],
    /// 物理建模参数或接口成员。
    pub b_tilde_0: [[f32; M]; P],
    /// 物理建模参数或接口成员。
    pub b_tilde_1: [[f32; M]; P],
    /// 物理建模参数或接口成员。
    pub c_tilde_0: [[f32; M]; P],
    /// 物理建模参数或接口成员。
    pub c_tilde_1: [[f32; M]; P],

    // --- 空间双路径辐射投影权重 ---
    /// 物理建模参数或接口成员。
    pub w_top_0: [f32; M],
    /// 物理建模参数或接口成员。
    pub w_top_1: [f32; M],
    /// 物理建模参数或接口成员。
    pub w_port_0: [f32; M],
    /// 物理建模参数或接口成员。
    pub w_port_1: [f32; M],

    // --- 局部面板敲击/按音/走手摩擦注入权重 ---
    /// 物理建模参数或接口成员。
    pub b_plate_0: [f32; M],
    /// 物理建模参数或接口成员。
    pub b_plate_1: [f32; M],

    /// 物理建模参数或接口成员。
    pub port_gain: f32,
    /// 物理建模参数或接口成员。
    pub port_delay_samples: usize,

    // --- 零延迟双向耦合矩阵（音色加载时预求逆）---
    /// 物理建模参数或接口成员。
    pub y_b0: [[f32; P]; P],
    /// 物理建模参数或接口成员。
    pub s_bridge: [[f32; P]; P],

    // --- 实时运行态（零堆分配）---
    xi_0: [f32; M],
    xi_1: [f32; M],
    port_delay_line: [f32; D_PORT],
    port_write_idx: usize,
}

impl<const M: usize, const P: usize, const D_PORT: usize> CoupledVibroAcousticBody<M, P, D_PORT> {
    /// 耦合声学引擎接口。
    #[allow(clippy::too_many_arguments)]
    pub fn from_precomputed(
        h_c: [f32; M],
        h_s: [f32; M],
        b_tilde_0: [[f32; M]; P],
        b_tilde_1: [[f32; M]; P],
        c_tilde_0: [[f32; M]; P],
        c_tilde_1: [[f32; M]; P],
        w_top_0: [f32; M],
        w_top_1: [f32; M],
        w_port_0: [f32; M],
        w_port_1: [f32; M],
        b_plate_0: [f32; M],
        b_plate_1: [f32; M],
        port_gain: f32,
        port_delay_samples: usize,
        y_b0: [[f32; P]; P],
        s_bridge: [[f32; P]; P],
    ) -> Self {
        Self {
            h_c,
            h_s,
            b_tilde_0,
            b_tilde_1,
            c_tilde_0,
            c_tilde_1,
            w_top_0,
            w_top_1,
            w_port_0,
            w_port_1,
            b_plate_0,
            b_plate_1,
            port_gain,
            port_delay_samples,
            y_b0,
            s_bridge,
            xi_0: [0.0; M],
            xi_1: [0.0; M],
            port_delay_line: [0.0; D_PORT],
            port_write_idx: 0,
        }
    }

    /// 按乐器真实形制尺寸重调 28/M 阶耦合腔体与面板本征模态（保持严格无源 `r < 1`）：
    /// - `low_freq_scale` / `high_freq_scale`：低频腔体模态与高频面板模态的频率缩放因子（由琴体宽深/板材刚度决定）；
    /// - `damp_scale`：模态衰减系数指数（`< 1.0` 略延长共鸣余韵，`> 1.0` 略增阻尼）；
    /// - `port_gain` / `port_delay_samples`：音孔（如半月孔）辐射增益与腔体深度声程延迟。
    pub fn retune_geometry(
        &mut self,
        low_freq_scale: f32,
        high_freq_scale: f32,
        damp_scale: f32,
        port_gain: f32,
        port_delay_samples: usize,
    ) {
        let damp = damp_scale.clamp(0.65, 1.50);
        for m in 0..M {
            let hc = self.h_c[m];
            let hs = self.h_s[m];
            let r = libm::hypotf(hc, hs).clamp(0.0, 0.9999);
            let w = libm::atan2f(hs, hc).max(0.0);
            let frac = if M > 1 {
                (m as f32) / ((M - 1) as f32)
            } else {
                0.0
            };
            let f_scale = low_freq_scale + frac * (high_freq_scale - low_freq_scale);
            let w_new = (w * f_scale).clamp(0.004, core::f32::consts::PI * 0.88);
            let r_new = libm::powf(r.max(1e-6), damp).clamp(0.0, 0.9998);
            self.h_c[m] = r_new * libm::cosf(w_new);
            self.h_s[m] = r_new * libm::sinf(w_new);
        }
        self.port_gain = port_gain.clamp(0.0, 1.25);
        self.port_delay_samples = port_delay_samples.clamp(1, D_PORT.saturating_sub(1).max(1));
    }

    /// 耦合声学引擎接口。
    #[inline(always)]
    pub fn reset(&mut self) {
        self.xi_0 = [0.0; M];
        self.xi_1 = [0.0; M];
        self.port_delay_line = [0.0; D_PORT];
        self.port_write_idx = 0;
    }

    /// 单采样帧零延迟双向弦-体耦合与多极空间辐射计算。
    #[inline]
    pub fn process_sample(
        &mut self,
        v_plus: &[f32; P],
        f_ext_bridge: &[f32; P],
    ) -> ([f32; P], (f32, f32)) {
        self.process_sample_with_plate_tap(v_plus, f_ext_bridge, 0.0)
    }

    /// 含面板局部激励（古琴按音“罨/搯起”低频击板咚声、走手音木腔摩擦共鸣）的零延迟双向更新。
    #[inline]
    pub fn process_sample_with_plate_tap(
        &mut self,
        v_plus: &[f32; P],
        f_ext_bridge: &[f32; P],
        f_plate_tap: f32,
    ) -> ([f32; P], (f32, f32)) {
        // 1. 汇总琴体历史自由桥速度 v_{b,free}
        let mut v_b_free = [0.0_f32; P];
        for p in 0..P {
            let mut acc = 0.0_f32;
            let c0 = &self.c_tilde_0[p];
            let c1 = &self.c_tilde_1[p];
            for m in 0..M {
                acc += c0[m] * self.xi_0[m] + c1[m] * self.xi_1[m];
            }
            v_b_free[p] = acc;
        }

        // 2. 零延迟双向 MIMO 桥散射求解接触力 f_str 与反射波 v_minus
        let mut rhs = [0.0_f32; P];
        for p in 0..P {
            rhs[p] = 2.0 * v_plus[p] - v_b_free[p];
        }

        let mut f_str = [0.0_f32; P];
        for p in 0..P {
            let mut f_acc = f_ext_bridge[p];
            let s_row = &self.s_bridge[p];
            for q in 0..P {
                f_acc += s_row[q] * rhs[q];
            }
            f_str[p] = f_acc;
        }

        let mut v_minus = [0.0_f32; P];
        for p in 0..P {
            let mut dy = 0.0_f32;
            let y_row = &self.y_b0[p];
            for q in 0..P {
                dy += y_row[q] * f_str[q];
            }
            let v_b = v_b_free[p] + dy;
            v_minus[p] = v_b - v_plus[p];
        }

        // 3. 更新全部耦合振子状态并同步累加面板/孔口辐射声压
        let mut rad_top = 0.0_f32;
        let mut rad_port = 0.0_f32;

        for m in 0..M {
            let mut drive_0 = self.b_plate_0[m] * f_plate_tap;
            let mut drive_1 = self.b_plate_1[m] * f_plate_tap;
            for p in 0..P {
                drive_0 += self.b_tilde_0[p][m] * f_str[p];
                drive_1 += self.b_tilde_1[p][m] * f_str[p];
            }

            let old_0 = self.xi_0[m];
            let old_1 = self.xi_1[m];
            let hc = self.h_c[m];
            let hs = self.h_s[m];

            let new_0 = hc * old_0 - hs * old_1 + drive_0;
            let new_1 = hs * old_0 + hc * old_1 + drive_1;

            self.xi_0[m] = new_0;
            self.xi_1[m] = new_1;

            // Tustin 输出状态 z_m[n] = xi_m[n] + xi_m[n-1]
            let z0 = new_0 + old_0;
            let z1 = new_1 + old_1;

            rad_top += self.w_top_0[m] * z0 + self.w_top_1[m] * z1;
            rad_port += self.w_port_0[m] * z0 + self.w_port_1[m] * z1;
        }

        // 4. 孔口/琴桌障板延迟线读写与近场立体声双路辐射合成
        self.port_delay_line[self.port_write_idx] = rad_port;
        let delay = self.port_delay_samples.min(D_PORT - 1);
        let read_idx = (self.port_write_idx + D_PORT - delay) % D_PORT;
        let delayed_port = self.port_delay_line[read_idx] * self.port_gain;
        self.port_write_idx = (self.port_write_idx + 1) % D_PORT;

        let out_l = rad_top + 0.85 * delayed_port;
        let out_r = 0.92 * rad_top + 1.05 * delayed_port;

        (v_minus, (out_l, out_r))
    }

    /// 诊断方法：返回当前所有模态的能量平方和（用于单元测试验证无源衰减）。
    pub fn modal_energy(&self) -> f32 {
        let mut e = 0.0_f32;
        for m in 0..M {
            e += self.xi_0[m] * self.xi_0[m] + self.xi_1[m] * self.xi_1[m];
        }
        e
    }
}

/// 二胡带 Friedlander 迟滞分支判据的隐式粘滑弓弦求解器（纯 `libm`，零堆分配）。
#[derive(Clone, Copy)]
pub struct HystereticBowJunction {
    /// 静摩擦系数 mu_s。
    pub mu_s: f32,
    /// 动摩擦系数 mu_d。
    pub mu_d: f32,
    /// 双曲摩擦特征速度 v0 (m/s)，控制负斜率带宽与松香粘滑锐度。
    pub v0: f32,
    is_sticking: bool,
    prev_v_rel: f32,
}

impl HystereticBowJunction {
    /// 物理建模参数或接口成员。
    pub fn new(mu_s: f32, mu_d: f32, v0: f32) -> Self {
        Self {
            mu_s,
            mu_d,
            v0: v0.max(1e-3),
            is_sticking: true,
            prev_v_rel: 0.0,
        }
    }

    /// 耦合声学引擎接口。
    #[inline(always)]
    pub fn reset(&mut self) {
        self.is_sticking = true;
        self.prev_v_rel = 0.0;
    }

    /// 耦合声学引擎接口。
    #[inline(always)]
    pub fn is_sticking(&self) -> bool {
        self.is_sticking
    }

    /// 精确闭式双曲 Friedlander 弓弦散射（McIntyre-Schumacher-Woodhouse 滞回外侧根）：
    /// 输入来自指端与琴码的入射行波速度，输出发往两端的反射行波速度 `(v_to_bridge, v_to_nut)`。
    #[inline]
    pub fn scatter(
        &mut self,
        v_left_in: f32,
        v_right_in: f32,
        v_bow: f32,
        f_normal: f32,
        z0_string: f32,
    ) -> (f32, f32) {
        if f_normal <= 1e-5 {
            self.is_sticking = false;
            self.prev_v_rel = v_left_in + v_right_in - v_bow;
            return (v_left_in, v_right_in);
        }

        let two_z0 = 2.0 * z0_string;
        let v_hist = v_left_in + v_right_in - v_bow;
        let h = libm::fabsf(v_hist);
        let a = (f_normal * self.mu_d) / two_z0;
        let b = (f_normal * (self.mu_s - self.mu_d).max(0.0)) / two_z0;
        let stick_limit = a + b;

        // 1. 粘着分支保持判据：|v_hist| <= (mu_s * F_N) / (2 * Z0)
        if self.is_sticking && h <= stick_limit {
            self.prev_v_rel = 0.0;
            return (v_left_in - v_hist, v_right_in - v_hist);
        }

        // 2. 双曲摩擦定律精确二次闭式外侧滑动根：
        //    u^2 + (v0 + a - h)*u + v0*(a + b - h) = 0,  u = |v_rel| > 0
        let b_quad = self.v0 + a - h;
        let c_quad = self.v0 * (stick_limit - h);
        let disc = b_quad * b_quad - 4.0 * c_quad;

        if disc < 0.0 {
            // 触及 Friedlander 切线分岔边界 -> 精确重捕获进入粘着分支
            self.is_sticking = true;
            self.prev_v_rel = 0.0;
            return (v_left_in - v_hist, v_right_in - v_hist);
        }

        let u = 0.5 * (-b_quad + libm::sqrtf(disc));
        if u <= 1e-6 && h <= stick_limit {
            self.is_sticking = true;
            self.prev_v_rel = 0.0;
            return (v_left_in - v_hist, v_right_in - v_hist);
        }

        self.is_sticking = false;
        let sgn = if v_hist >= 0.0 { 1.0_f32 } else { -1.0_f32 };
        let v_rel = sgn * u.max(0.0);
        self.prev_v_rel = v_rel;

        // dv = v_hist - v_rel = -F_bow / (2 * Z0)
        let dv = v_hist - v_rel;
        (v_left_in - dv, v_right_in - dv)
    }
}

/// O(1) 增量式弦张力调制器：计算非线性音高微下沉（延迟缩短量）与纵向快波“金石声”前驱力。
#[derive(Clone, Copy)]
pub struct TensionModulator {
    energy_lp: f32,
    hp_x1: f32,
    hp_y1: f32,
    /// 物理建模参数或接口成员。
    pub stiffness_coeff: f32,
    /// 物理建模参数或接口成员。
    pub sin_break_angle: f32,
}

impl TensionModulator {
    /// 物理建模参数或接口成员。
    pub fn new(stiffness_coeff: f32, break_angle_deg: f32) -> Self {
        Self {
            energy_lp: 0.0,
            hp_x1: 0.0,
            hp_y1: 0.0,
            stiffness_coeff,
            sin_break_angle: libm::sinf(break_angle_deg * core::f32::consts::PI / 180.0),
        }
    }

    /// 耦合声学引擎接口。
    #[inline(always)]
    pub fn reset(&mut self) {
        self.energy_lp = 0.0;
        self.hp_x1 = 0.0;
        self.hp_y1 = 0.0;
    }

    /// 输入双极化入射/反射速度波，返回 `(相对延迟缩短比例 delta_d_ratio, 去直流纵向轴向力 f_axial)`。
    #[inline]
    pub fn step(&mut self, vp_v: f32, vm_v: f32, vp_h: f32, vm_h: f32) -> (f32, f32) {
        let e_inst = (vp_v * vp_v + vm_v * vm_v + vp_h * vp_h + vm_h * vm_h).min(16.0);
        // 约 4 ms 平滑窗口追踪平均斜率能量
        self.energy_lp += 0.005 * (e_inst - self.energy_lp);
        let delta_t_ratio = (self.stiffness_coeff * self.energy_lp).min(0.035);
        // 纵向快波高通去直流（保留拨弦瞬间金石声前驱瞬态）
        let raw_axial = delta_t_ratio * self.sin_break_angle;
        let f_axial = 0.992 * (self.hp_y1 + raw_axial - self.hp_x1);
        self.hp_x1 = raw_axial;
        self.hp_y1 = f_axial;
        (0.5 * delta_t_ratio, f_axial)
    }
}

/// 古琴走手音（Zoushouyin）缠弦螺距物理摩擦激励源。
#[derive(Clone, Copy)]
pub struct WindingFrictionSource {
    phase: f32,
    rng_state: u32,
    lp_lo: f32,
    lp_hi: f32,
    /// 物理建模参数或接口成员。
    pub pitch_mm: f32,
    /// 物理建模参数或接口成员。
    pub lacquer_mu: f32,
    /// 物理建模参数或接口成员。
    pub tonal_mix: f32,
}

impl WindingFrictionSource {
    /// 物理建模参数或接口成员。
    pub fn new(pitch_mm: f32, lacquer_mu: f32, tonal_mix: f32, seed: u32) -> Self {
        Self {
            phase: 0.0,
            rng_state: seed.max(1),
            lp_lo: 0.0,
            lp_hi: 0.0,
            pitch_mm: pitch_mm.max(0.2),
            lacquer_mu,
            tonal_mix,
        }
    }

    /// 耦合声学引擎接口。
    #[inline(always)]
    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.lp_lo = 0.0;
        self.lp_hi = 0.0;
    }

    /// 根据滑音速度 `v_slide_mm_s` (mm/s) 与按弦压力 `f_press` (0..1) 生成温润木质螺距调制摩擦激励力。
    #[inline]
    pub fn step(&mut self, v_slide_mm_s: f32, f_press: f32, fs: f32) -> f32 {
        let abs_v = libm::fabsf(v_slide_mm_s);
        if abs_v < 0.5 || f_press <= 1e-4 {
            return 0.0;
        }
        // Xorshift32 白噪 -> 400-1500 Hz 温润木质带通（彻底消除高频“沙沙”白噪感）
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        let white = ((x as f32) * (1.0 / 2147483648.0)) - 1.0;
        self.lp_hi += 0.16 * (white - self.lp_hi);
        self.lp_lo += 0.04 * (self.lp_hi - self.lp_lo);
        let warm_bp = self.lp_hi - self.lp_lo;

        let d_phi = (abs_v / self.pitch_mm) / fs;
        self.phase += d_phi;
        if self.phase >= 1.0 {
            self.phase -= libm::floorf(self.phase);
        }
        let rib_mod = 1.0 + self.tonal_mix * 0.35 * libm::sinf(core::f32::consts::TAU * self.phase);
        let vel_env = libm::tanhf(abs_v / 180.0);
        f_press * self.lacquer_mu * vel_env * 0.18 * warm_bp * rib_mod
    }
}

/// 琵琶品柱/复手单边包络微碰撞非线性（“煞音”宽带高频泛音展宽器）。
#[derive(Clone, Copy)]
pub struct FretCollisionJunction {
    /// 物理建模参数或接口成员。
    pub clearance: f32,
    /// 物理建模参数或接口成员。
    pub stiffness: f32,
    /// 物理建模参数或接口成员。
    pub damping: f32,
}

impl FretCollisionJunction {
    /// 物理建模参数或接口成员。
    pub fn new(clearance: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            clearance,
            stiffness,
            damping,
        }
    }

    /// 当弦垂直速度波超过品柱/复手间隙时施加单边无源压缩限幅与高频谐波展宽。
    #[inline]
    pub fn process(&self, v_wave: f32) -> f32 {
        if v_wave > self.clearance {
            let pen = v_wave - self.clearance;
            // 无源单边软碰撞：向弦内反弹一部分非线性高次谐波但不注入净能量
            v_wave - self.stiffness * (pen / (1.0 + self.damping * pen))
        } else {
            v_wave
        }
    }
}
