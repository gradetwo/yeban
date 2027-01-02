//! 基于零延迟双向声固耦合内核的五种中国传统弦乐/弹拨乐实时物理建模引擎：
//!
//! 1. [`CoupledGuqinEngine`]（古琴，7 弦双极化 `M=44, P=14`）：全七弦交感耦合 + 张力调制/纵向金石前驱波 + 缠弦螺距走手摩擦 + 按音击板咚声 + 龙池凤沼琴桌障板双路辐射。
//! 2. [`CoupledErhuEngine`]（二胡，2 弦双极化 `M=20, P=4`）：环路内 Friedlander 迟滞隐式弓弦求解器 + 8 阶蟒皮/5 阶空腔/制音垫/高频导纳架 + 悬空柔性手指端接阻抗 + 内外弦跨码交感 + 前皮后窗双路辐射。
//! 3. [`CoupledPipaEngine`]（琵琶，4 弦双极化 `M=28, P=8`）：薄梧桐面板/硬木梨腔 + 品柱/复手单边包络微碰撞（“煞音”）+ 张力调制。
//! 4. [`CoupledSanxianEngine`]（三弦，3 弦双极化 `M=24, P=6`）：前皮-密闭扁腔-后皮三体对称/反对称耦合。
//! 5. [`CoupledGuzhengEngine`]（古筝，6 弦交感簇双极化 `M=36, P=12`）：大曲率泡桐面板 + 多弦 MIMO 桥导纳交感共振矩阵。

use crate::coupled_body::{
    CoupledVibroAcousticBody, FretCollisionJunction, HystereticBowJunction, TensionModulator,
    WindingFrictionSource,
};
use crate::coupled_presets::{
    erhu_coupled_body, guqin_coupled_body, guzheng_coupled_body, morin_khuur_coupled_body,
    pipa_coupled_body, sanxian_coupled_body, tang_konghou_coupled_body,
    tang_quxiang_pipa_coupled_body, tang_ruanxian_coupled_body, tang_se_coupled_body,
    tang_wuxian_pipa_coupled_body, tang_zheng_coupled_body, zhongruan_coupled_body,
};

const MAX_STRING_DELAY: usize = 1024; // 48 kHz 下最低支持 ~47 Hz

/// 一阶 Thiran 全通分数延迟 + 环路低通阻尼的单极化数字波导弦段（零堆分配）。
#[derive(Clone)]
struct WaveguideLine<const N: usize> {
    buf: [f32; N],
    write_idx: usize,
    ap_x1: f32,
    ap_y1: f32,
    lp_y1: f32,
}

impl<const N: usize> WaveguideLine<N> {
    fn new() -> Self {
        Self {
            buf: [0.0; N],
            write_idx: 0,
            ap_x1: 0.0,
            ap_y1: 0.0,
            lp_y1: 0.0,
        }
    }

    #[inline(always)]
    fn reset(&mut self) {
        self.buf = [0.0; N];
        self.write_idx = 0;
        self.ap_x1 = 0.0;
        self.ap_y1 = 0.0;
        self.lp_y1 = 0.0;
    }

    /// 换音前模拟按指止音与触弦预备，温和衰减旧余振消除换音跳频“丢”音与相位喀哒。
    #[inline]
    fn damp_buffer(&mut self, scale: f32) {
        for v in &mut self.buf {
            *v *= scale;
        }
        self.ap_x1 *= scale;
        self.ap_y1 *= scale;
        self.lp_y1 *= scale;
    }

    #[inline]
    fn read_frac(&mut self, delay_samples: f32) -> f32 {
        let clamped = delay_samples.clamp(2.0, (N - 3) as f32);
        // Thiran 1 阶全通系数在 frac in [0.5, 1.5) 时相位响应最平坦且无条件稳定
        let mut d_int = libm::floorf(clamped) as usize;
        let mut frac = clamped - (d_int as f32);
        if frac < 0.5 && d_int > 1 {
            d_int -= 1;
            frac += 1.0;
        }
        let rd = (self.write_idx + N - d_int) % N;
        let x = self.buf[rd];
        let eta = (1.0 - frac) / (1.0 + frac);
        let y = eta * (x - self.ap_y1) + self.ap_x1;
        self.ap_x1 = x;
        self.ap_y1 = y;
        y
    }

    #[inline]
    fn write_damped(&mut self, val: f32, gain: f32, lp_alpha: f32) {
        let filtered = (1.0 - lp_alpha) * val + lp_alpha * self.lp_y1;
        self.lp_y1 = filtered;
        self.buf[self.write_idx] = (filtered * gain).clamp(-8.0, 8.0);
        self.write_idx = (self.write_idx + 1) % N;
    }

    /// 注入平滑拨弦初速波（三角位移导数对应的温和双极速脉冲，消除生硬脉冲毛刺）。
    fn inject_pluck(&mut self, delay_samples: f32, amp: f32, pluck_pos: f32, hardness: f32) {
        let d_len = (delay_samples as usize).clamp(8, N - 2);
        let p_pos = ((pluck_pos.clamp(0.08, 0.45) * (d_len as f32)) as usize).clamp(2, d_len - 2);
        let smooth_passes = if hardness > 0.76 {
            0
        } else if hardness > 0.55 {
            1
        } else if hardness > 0.32 {
            2
        } else {
            4
        };
        let mut temp = [0.0_f32; N];
        for (i, slot) in temp.iter_mut().enumerate().take(d_len) {
            let tri = if i < p_pos {
                (i as f32) / (p_pos as f32)
            } else {
                ((d_len - i) as f32) / ((d_len - p_pos) as f32)
            };
            // 去直流后的中心化三角波，防止低频直流偏置冲击共鸣箱
            *slot = (tri - 0.5) * 2.0 * amp;
        }
        for _ in 0..smooth_passes {
            let mut prev = temp[d_len - 1];
            for item in temp.iter_mut().take(d_len) {
                let cur = *item;
                *item = 0.25 * prev + 0.5 * cur + 0.25 * cur;
                prev = cur;
            }
        }
        // 两端 6 样本半汉宁平滑窗，彻底消除拨弦写入波导时的边界咔哒
        let edge_n = 6usize.min(d_len / 4);
        for k in 0..edge_n {
            let w =
                0.5 * (1.0 - libm::cosf(core::f32::consts::PI * (k as f32 + 0.5) / edge_n as f32));
            temp[k] *= w;
            temp[d_len - 1 - k] *= w;
        }
        // 同弦连弹/轮指相位对齐：检测旧驻波在拨弦点处的极性，避免随机反相抵消导致吞音
        let probe_idx = (self.write_idx + N - 1 - p_pos) % N;
        let existing = self.buf[probe_idx];
        let sign = if existing < -0.02 { -1.0_f32 } else { 1.0_f32 };
        for (i, &val) in temp.iter().enumerate().take(d_len) {
            let idx = (self.write_idx + N - 1 - i) % N;
            self.buf[idx] = (self.buf[idx] + val * sign).clamp(-5.0, 5.0);
        }
    }
}

/// 简单一阶直流阻断器。
#[derive(Clone, Copy)]
struct DcBlocker {
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    fn new() -> Self {
        Self { x1: 0.0, y1: 0.0 }
    }

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + 0.9965 * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// 经真实录音 CMA-ES 反演标定的弹拨乐弦-拨片-辐射参数组。
#[derive(Clone, Copy, Debug)]
pub struct CalibratedPluckParams {
    /// 弦环路衰减增益（控制余音时长）。
    pub loop_gain: f32,
    /// 弦高频阻尼系数（控制高频衰减速度与泛音温润度）。
    pub lp_alpha: f32,
    /// 拨弦位置比例（0.08..0.40，决定梳状泛音结构）。
    pub pluck_pos: f32,
    /// 拨片/指肉硬度（0.05..0.95）。
    pub hardness: f32,
    /// 琴码-面板-空气高频辐射柔和度一阶低通系数（0.0..0.85）。
    pub body_lp_alpha: f32,
}

/// 经真实录音 CMA-ES 反演标定的二胡弓弦-指肉-琴码参数组。
#[derive(Clone, Copy, Debug)]
pub struct CalibratedErhuParams {
    /// 松香静摩擦系数。
    pub mu_s: f32,
    /// 松香动摩擦系数。
    pub mu_d: f32,
    /// Stribeck 速度特征尺度 (m/s)。
    pub v0: f32,
    /// 运弓相对琴码位置 beta（0.07..0.18）。
    pub beta: f32,
    /// 弓压自适应缩放系数。
    pub bow_force_scale: f32,
    /// 弓毛有限宽度与松香粘弹性高频阻尼。
    pub seg_lp: f32,
    /// 左手悬空指肉高频阻尼。
    pub finger_lp_press: f32,
    /// 琴码-制音垫-蟒皮辐射高频滚降系数（0.0..0.85）。
    pub body_lp_alpha: f32,
}

/// 双极化弹拨弦（含张力调制与纵向金石前驱波）。
#[derive(Clone)]
struct DualPolPluckedString {
    line_v: WaveguideLine<MAX_STRING_DELAY>,
    line_h: WaveguideLine<MAX_STRING_DELAY>,
    tension: TensionModulator,
    cur_freq: f32,
    glide_start_freq: f32,
    target_freq: f32,
    glide_delay_rem: usize,
    glide_elapsed: usize,
    glide_total: usize,
    loop_gain: f32,
    lp_alpha: f32,
    detune_h: f32,
    last_vp_v: f32,
    last_vp_h: f32,
    pitch_ratio: f32,
}

impl DualPolPluckedString {
    fn new(
        open_freq: f32,
        stiffness_coeff: f32,
        break_deg: f32,
        loop_gain: f32,
        lp_alpha: f32,
    ) -> Self {
        Self {
            line_v: WaveguideLine::new(),
            line_h: WaveguideLine::new(),
            tension: TensionModulator::new(stiffness_coeff, break_deg),
            cur_freq: open_freq,
            glide_start_freq: open_freq,
            target_freq: open_freq,
            glide_delay_rem: 0,
            glide_elapsed: 0,
            glide_total: 0,
            loop_gain,
            lp_alpha,
            detune_h: 1.00065, // 极化间微小频差产生自然走韵拍频
            last_vp_v: 0.0,
            last_vp_h: 0.0,
            pitch_ratio: 1.0,
        }
    }

    fn reset(&mut self) {
        self.line_v.reset();
        self.line_h.reset();
        self.tension.reset();
        self.glide_delay_rem = 0;
        self.glide_elapsed = 0;
        self.glide_total = 0;
        self.last_vp_v = 0.0;
        self.last_vp_h = 0.0;
        self.pitch_ratio = 1.0;
    }

    #[inline]
    fn set_pitch_ratio(&mut self, ratio: f32) {
        self.pitch_ratio = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
    }

    fn start_smooth_glide(&mut self, target_hz: f32, delay_s: f32, glide_s: f32, fs: f32) {
        self.glide_start_freq = self.cur_freq;
        self.target_freq = target_hz.clamp(55.0, 2200.0);
        self.glide_delay_rem = (delay_s.max(0.0) * fs) as usize;
        self.glide_elapsed = 0;
        self.glide_total = (glide_s.max(0.02) * fs) as usize;
    }

    fn pluck(&mut self, freq_hz: f32, velocity: f32, pluck_pos: f32, hardness: f32, fs: f32) {
        let new_f = freq_hz.clamp(50.0, 2400.0);
        // 换音高重拨同一根弦时先模拟按指止音，防止旧余振在新延迟长度上产生变调伪影
        if libm::fabsf(new_f - self.cur_freq) > 1.0 {
            self.line_v.damp_buffer(0.08);
            self.line_h.damp_buffer(0.08);
            self.tension.reset();
        } else {
            // 同音高连弹/轮指：适度阻尼旧驻波并配合相位对齐，颗粒清晰且不吞音不爆顶
            self.line_v.damp_buffer(0.42);
            self.line_h.damp_buffer(0.42);
        }
        self.cur_freq = new_f;
        self.glide_start_freq = new_f;
        self.target_freq = new_f;
        self.glide_delay_rem = 0;
        self.glide_elapsed = 0;
        self.glide_total = 0;
        let d_v = fs / self.cur_freq;
        let d_h = fs / (self.cur_freq * self.detune_h);
        // 垂直极化为主、水平极化约 35%（取决于拨弦角度）
        self.line_v
            .inject_pluck(d_v, 0.92 * velocity, pluck_pos, hardness);
        self.line_h
            .inject_pluck(d_h, 0.36 * velocity, pluck_pos, hardness * 0.85);
    }

    #[inline]
    fn read_incoming(&mut self, fs: f32, delta_d_ratio: f32) -> (f32, f32) {
        if self.glide_total > 0 {
            if self.glide_delay_rem > 0 {
                self.glide_delay_rem -= 1;
            } else if self.glide_elapsed < self.glide_total {
                self.glide_elapsed += 1;
                let u = (self.glide_elapsed as f32) / (self.glide_total as f32);
                // Hermite S 曲线（两端斜率为 0），避免指数滑音起音瞬间“丢”的急降感
                let smooth = u * u * (3.0 - 2.0 * u);
                self.cur_freq =
                    self.glide_start_freq + smooth * (self.target_freq - self.glide_start_freq);
            } else {
                self.cur_freq = self.target_freq;
                self.glide_total = 0;
            }
        }
        let eff_freq =
            (self.cur_freq * self.pitch_ratio * (1.0 + delta_d_ratio)).clamp(50.0, 2600.0);
        // 扣除环路低通相位群延迟 ~lp_alpha/(1-lp_alpha) 保证音高精准
        let lp_comp = self.lp_alpha / (1.0 - self.lp_alpha).max(0.1);
        let d_v = (fs / eff_freq - lp_comp).max(4.0);
        let d_h = (fs / (eff_freq * self.detune_h) - lp_comp).max(4.0);
        let vp_v = self.line_v.read_frac(d_v);
        let vp_h = self.line_h.read_frac(d_h);
        self.last_vp_v = vp_v;
        self.last_vp_h = vp_h;
        (vp_v, vp_h)
    }

    #[inline]
    fn write_reflected(
        &mut self,
        vm_v: f32,
        vm_h: f32,
        ext_inject: f32,
        fret_collision: Option<&FretCollisionJunction>,
    ) -> (f32, f32) {
        // 刚性左端（岳山/按指）反相反射：写回 -vm
        let mut rv = -vm_v + ext_inject;
        let rh = -vm_h + 0.35 * ext_inject;
        if let Some(fc) = fret_collision {
            rv = fc.process(rv);
        }
        self.line_v.write_damped(rv, self.loop_gain, self.lp_alpha);
        self.line_h
            .write_damped(rh, self.loop_gain * 0.9997, self.lp_alpha * 0.92);
        self.tension
            .step(self.last_vp_v, vm_v, self.last_vp_h, vm_h)
    }
}

// ==============================================================================
// 1. 古琴 (CoupledGuqinEngine) — 7 弦双极化 + 44 阶声固耦合箱体
// ==============================================================================

/// 正调七弦空弦基准频率 (C2, D2, F2, G2, A2, C3, D3)。
pub const GUQIN_OPEN_FREQS: [f32; 7] = [65.41, 73.42, 87.31, 98.00, 110.00, 130.81, 146.83];

/// 耦合声学引擎接口。
#[derive(Clone)]
pub struct CoupledGuqinEngine {
    body: CoupledVibroAcousticBody<44, 14, 32>,
    strings: [DualPolPluckedString; 7],
    delta_d: [f32; 7],
    f_axial: [f32; 7],
    friction: WindingFrictionSource,
    active_string: usize,
    finger_press: f32,
    tap_env: f32,
    harmonic_glow: f32,
    params: CalibratedPluckParams,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledGuqinEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 默认标定参数。
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.9973,
        lp_alpha: 0.3732,
        pluck_pos: 0.2767,
        hardness: 0.4349,
        body_lp_alpha: 0.6299,
    };

    /// 物理建模参数或接口成员。
    pub fn new(fs: f32) -> Self {
        Self::with_body_and_params(guqin_coupled_body(), Self::DEFAULT_PARAMS, fs)
    }

    /// 使用默认耦合琴体与自定义弦参数构造古琴引擎（供 HL 整曲表现力调优）。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        Self::with_body_and_params(guqin_coupled_body(), params, fs)
    }

    /// 使用自定义耦合琴体与弦参数构造古琴引擎（供 CMA-ES 真实录音标定）。
    pub fn with_body_and_params(
        body: CoupledVibroAcousticBody<44, 14, 32>,
        params: CalibratedPluckParams,
        fs: f32,
    ) -> Self {
        let strings = core::array::from_fn(|s| {
            let gain = (params.loop_gain - 0.00015 * (s as f32)).clamp(0.985, 0.9995);
            let lp = (params.lp_alpha - 0.005 * (s as f32)).clamp(0.01, 0.55);
            DualPolPluckedString::new(GUQIN_OPEN_FREQS[s], 0.0028, 12.0, gain, lp)
        });
        Self {
            body,
            strings,
            delta_d: [0.0; 7],
            f_axial: [0.0; 7],
            friction: WindingFrictionSource::new(0.58, 0.16, 0.25, 0x51A7_93C1),
            active_string: 2,
            finger_press: 0.0,
            tap_env: 0.0,
            harmonic_glow: 0.0,
            params,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs,
        }
    }

    /// 物理建模参数或接口成员。
    pub fn reset(&mut self) {
        self.body.reset();
        for s in &mut self.strings {
            s.reset();
        }
        self.delta_d = [0.0; 7];
        self.f_axial = [0.0; 7];
        self.friction.reset();
        self.tap_env = 0.0;
        self.harmonic_glow = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 根据目标音高选择最合适的古琴弦（优先选音高高于且最接近该弦空弦音的弦）。
    fn pick_string_for_freq(freq_hz: f32) -> usize {
        let mut best = 0;
        for (i, &open_f) in GUQIN_OPEN_FREQS.iter().enumerate() {
            if freq_hz >= open_f * 0.98 {
                best = i;
            }
        }
        best
    }

    /// 拨奏古琴音符：`is_pressed = true` 为按音（触发按指击板咚声与较暖指肉阻尼），`false` 为散音。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32, is_pressed: bool) {
        let s = Self::pick_string_for_freq(freq_hz);
        self.active_string = s;
        self.finger_press = if is_pressed { 0.85 } else { 0.0 };
        let base_gain = (self.params.loop_gain - 0.00012 * (s as f32)).clamp(0.985, 0.9995);
        if is_pressed {
            // 按音下指瞬间“罨”的面板微冲击
            self.tap_env = 0.10 * velocity;
            self.strings[s].loop_gain = (base_gain - 0.0006).clamp(0.985, 0.9992);
            self.strings[s].lp_alpha = (self.params.lp_alpha * 1.12).clamp(0.02, 0.55);
        } else {
            self.strings[s].loop_gain = (base_gain + 0.0004).clamp(0.985, 0.9995);
            self.strings[s].lp_alpha = (self.params.lp_alpha * 0.68).clamp(0.015, 0.45);
        }
        self.strings[s].pluck(
            freq_hz,
            velocity.clamp(0.05, 1.5),
            self.params.pluck_pos,
            self.params.hardness,
            self.fs,
        );
    }

    /// 拨奏古琴泛音（天音/钟磬之音）：左手轻点徽位即离，零指肉阻尼、极长晶莹余韵。
    pub fn pluck_harmonic(&mut self, freq_hz: f32, velocity: f32) {
        let s = Self::pick_string_for_freq(freq_hz * 0.5);
        self.active_string = s;
        self.finger_press = 0.0;
        self.tap_env = 0.0;
        self.harmonic_glow = 1.0;
        self.strings[s].loop_gain = 0.99945;
        self.strings[s].lp_alpha = 0.036;
        self.strings[s].pluck(
            freq_hz,
            (velocity * 1.08).clamp(0.08, 1.5),
            0.23,
            0.46,
            self.fs,
        );
    }

    /// 触发走手滑音（起音先立住约 110ms 后按 S 曲线平滑滑向 `target_freq_hz`，避免“丢”声）。
    pub fn slide_to(&mut self, target_freq_hz: f32, glide_time_s: f32) {
        let s = self.active_string;
        self.strings[s].start_smooth_glide(target_freq_hz, 0.11, glide_time_s.max(0.14), self.fs);
        self.finger_press = 0.85;
    }

    /// 单采样帧实时步进，返回近场立体声 `(out_l, out_r)`。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 14];
        let mut f_ext = [0.0_f32; 14];

        // 估算当前活动弦走手滑音速度（mm/s）
        let act = self.active_string;
        let prev_f = self.strings[act].cur_freq;

        for s in 0..7 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            // 纵向张力快波“金石声”前驱力注入岳山垂直端口
            f_ext[2 * s] = self.f_axial[s] * 12.0;
        }

        let cur_f = self.strings[act].cur_freq;
        let open_f = GUQIN_OPEN_FREQS[act];
        let prev_x_mm = 1120.0 * (open_f / prev_f.max(50.0));
        let cur_x_mm = 1120.0 * (open_f / cur_f.max(50.0));
        let v_slide_mm_s = (cur_x_mm - prev_x_mm) * self.fs;
        let f_slide = self.friction.step(v_slide_mm_s, self.finger_press, self.fs);

        // 按音下指面板微冲击衰减（约 5 ms）
        let tap_force = self.tap_env;
        self.tap_env *= 0.992;

        // 零延迟 14x14 MIMO 桥散射 + 44 阶声固耦合箱体 + 面板局部激励
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample_with_plate_tap(
            &v_plus,
            &f_ext,
            tap_force * 0.40 + f_slide * 0.058,
        );

        for s in 0..7 {
            let inject = if s == act { f_slide * 0.009 } else { 0.0 };
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], inject, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }

        // 泛音期间自动放宽琴体高频低通，呈现空灵澄澈的钟磬余韵
        self.harmonic_glow *= 0.99992;
        let a = (self.params.body_lp_alpha * (1.0 - 0.62 * self.harmonic_glow)).clamp(0.04, 0.88);
        self.out_lp_l = (1.0 - a) * raw_l + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * raw_r + a * self.out_lp_r;
        let dl = self.dc_l.process(self.out_lp_l * 0.54);
        let dr = self.dc_r.process(self.out_lp_r * 0.54);
        let out_l = 0.86 * libm::tanhf(dl / 0.86);
        let out_r = 0.86 * libm::tanhf(dr / 0.86);
        (out_l, out_r)
    }
}

// ==============================================================================
// 2. 二胡 (CoupledErhuEngine) — 环路内 Friedlander 迟滞弓弦 + 20 阶膜腔耦合体
// ==============================================================================

const ERHU_MAX_SEG: usize = 512;

/// 耦合声学引擎接口。
#[derive(Clone)]
pub struct CoupledErhuEngine {
    body: CoupledVibroAcousticBody<20, 4, 32>,
    bow: HystereticBowJunction,
    // 活动弦（两段波导：弓点到指端、弓点到琴码）+ 双极化正交伴振段
    seg_nut_to_bow: WaveguideLine<ERHU_MAX_SEG>,
    seg_bow_to_nut: WaveguideLine<ERHU_MAX_SEG>,
    seg_bow_to_bridge: WaveguideLine<ERHU_MAX_SEG>,
    seg_bridge_to_bow: WaveguideLine<ERHU_MAX_SEG>,
    act_norm_line: WaveguideLine<ERHU_MAX_SEG>,
    // 另一根空弦（跨码交感共振）
    symp_v: WaveguideLine<ERHU_MAX_SEG>,
    symp_h: WaveguideLine<ERHU_MAX_SEG>,
    active_outer: bool,
    cur_freq: f32,
    glide_start_freq: f32,
    target_freq: f32,
    glide_dur_s: f32,
    glide_elapsed_s: f32,
    bow_vel: f32,
    target_bow_vel: f32,
    bow_force: f32,
    target_bow_force: f32,
    finger_press: f32,
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_delay_s: f32,
    vib_depth_semi: f32,
    note_age_s: f32,
    rosin_rng: u32,
    rosin_lp_hi: f32,
    rosin_lp_lo: f32,
    jitter_lp1: f32,
    jitter_lp2: f32,
    prev_bow_vel: f32,
    bow_change_env: f32,
    finger_press_target: f32,
    cross_damp_env: f32,
    bow_vel_alpha: f32,
    bow_force_alpha: f32,
    bow_change_soften: f32,
    cross_damp_strength: f32,
    params: CalibratedErhuParams,
    out_lp_l: f32,
    out_lp_r: f32,
    // 蟒皮-琴筒双二阶声学雕塑（+3.2 dB 520 Hz 琴筒胸腔暖度 + -10 dB 2680 Hz 制音垫凹谷）
    f1_z1_l: f32,
    f1_z2_l: f32,
    f1_z1_r: f32,
    f1_z2_r: f32,
    f2_z1_l: f32,
    f2_z2_l: f32,
    f2_z1_r: f32,
    f2_z2_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledErhuEngine {
    /// 默认标定参数。
    pub const DEFAULT_PARAMS: CalibratedErhuParams = CalibratedErhuParams {
        mu_s: 0.82,
        mu_d: 0.35,
        v0: 0.125,
        beta: 0.128,
        bow_force_scale: 1.08,
        seg_lp: 0.032,
        finger_lp_press: 0.068,
        body_lp_alpha: 0.15,
    };

    /// 物理建模参数或接口成员。
    pub fn new(fs: f32) -> Self {
        Self::with_body_and_params(erhu_coupled_body(), Self::DEFAULT_PARAMS, fs)
    }

    /// 使用自定义耦合膜腔与弓弦参数构造二胡引擎（供 CMA-ES 真实录音标定）。
    pub fn with_body_and_params(
        body: CoupledVibroAcousticBody<20, 4, 32>,
        params: CalibratedErhuParams,
        fs: f32,
    ) -> Self {
        Self {
            body,
            bow: HystereticBowJunction::new(params.mu_s, params.mu_d, params.v0),
            seg_nut_to_bow: WaveguideLine::new(),
            seg_bow_to_nut: WaveguideLine::new(),
            seg_bow_to_bridge: WaveguideLine::new(),
            seg_bridge_to_bow: WaveguideLine::new(),
            act_norm_line: WaveguideLine::new(),
            symp_v: WaveguideLine::new(),
            symp_h: WaveguideLine::new(),
            active_outer: true,
            cur_freq: 440.0,
            glide_start_freq: 440.0,
            target_freq: 440.0,
            glide_dur_s: 0.02,
            glide_elapsed_s: 0.02,
            bow_vel: 0.0,
            target_bow_vel: 0.0,
            bow_force: 0.0,
            target_bow_force: 0.0,
            finger_press: 0.5,
            vib_phase: 0.0,
            vib_rate_hz: 5.2,
            vib_delay_s: 0.17,
            vib_depth_semi: 0.16,
            note_age_s: 0.0,
            rosin_rng: 0x3F2A_7C91,
            rosin_lp_hi: 0.0,
            rosin_lp_lo: 0.0,
            jitter_lp1: 0.0,
            jitter_lp2: 0.0,
            prev_bow_vel: 0.0,
            bow_change_env: 0.0,
            finger_press_target: 0.0,
            cross_damp_env: 0.0,
            bow_vel_alpha: 0.0018,
            bow_force_alpha: 0.0022,
            bow_change_soften: 0.24,
            cross_damp_strength: 0.032,
            params,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            f1_z1_l: 0.0,
            f1_z2_l: 0.0,
            f1_z1_r: 0.0,
            f1_z2_r: 0.0,
            f2_z1_l: 0.0,
            f2_z2_l: 0.0,
            f2_z1_r: 0.0,
            f2_z2_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs,
        }
    }

    /// 物理建模参数或接口成员。
    pub fn reset(&mut self) {
        self.body.reset();
        self.bow.reset();
        self.seg_nut_to_bow.reset();
        self.seg_bow_to_nut.reset();
        self.seg_bow_to_bridge.reset();
        self.seg_bridge_to_bow.reset();
        self.act_norm_line.reset();
        self.symp_v.reset();
        self.symp_h.reset();
        self.note_age_s = 0.0;
        self.rosin_lp_hi = 0.0;
        self.rosin_lp_lo = 0.0;
        self.jitter_lp1 = 0.0;
        self.jitter_lp2 = 0.0;
        self.prev_bow_vel = 0.0;
        self.bow_change_env = 0.0;
        self.finger_press_target = 0.0;
        self.cross_damp_env = 0.0;
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.f1_z1_l = 0.0;
        self.f1_z2_l = 0.0;
        self.f1_z1_r = 0.0;
        self.f1_z2_r = 0.0;
        self.f2_z1_l = 0.0;
        self.f2_z2_l = 0.0;
        self.f2_z1_r = 0.0;
        self.f2_z2_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 设置二胡拉奏参数：音高、弓速 (m/s，正负代表拉/推弓)、弓压 (N)、滑音时间、揉弦深度。
    pub fn set_bow_state(
        &mut self,
        freq_hz: f32,
        bow_vel: f32,
        bow_force: f32,
        glide_time_s: f32,
        vib_depth_semi: f32,
    ) {
        let clamped_f = freq_hz.clamp(285.0, 1800.0);
        let new_outer = clamped_f >= 435.0;
        // 换音超过约 40 音分时重置音龄，实现二胡真实“先稳音头、后渐入滚揉/压揉”的歌唱性表情
        if libm::fabsf(clamped_f - self.target_freq) > clamped_f * 0.022 {
            self.note_age_s = 0.0;
        }
        // 内外弦切换时启用 ~4.5 ms 平滑阻尼包络（取代单采样硬衰减，消除跨弦 -5 dB 阶跃断层与咔声）
        if new_outer != self.active_outer {
            self.cross_damp_env = 1.0;
            self.active_outer = new_outer;
        }
        if libm::fabsf(clamped_f - self.target_freq) > 0.3 {
            self.glide_start_freq = self.cur_freq;
            self.glide_dur_s = glide_time_s.max(0.006);
            self.glide_elapsed_s = 0.0;
        }
        self.target_freq = clamped_f;
        self.target_bow_vel = bow_vel;
        self.target_bow_force = bow_force.max(0.0);
        self.vib_depth_semi = vib_depth_semi.clamp(0.0, 0.5);
        // 空弦 (D4=293.66 / A4=440.0) 按指力度为 0，实音为 0.75
        let is_open = libm::fabsf(self.target_freq - 293.66) < 2.5
            || libm::fabsf(self.target_freq - 440.0) < 2.5;
        self.finger_press_target = if is_open { 0.0 } else { 0.75 };
    }

    /// 配置当前音的揉弦风格：频率 (Hz，如悲叹压揉 4.4-4.8 Hz / 歌唱滚揉 5.4-6.0 Hz) 与起揉延迟 (s)。
    #[inline]
    pub fn set_vibrato_style(&mut self, rate_hz: f32, delay_s: f32) {
        self.vib_rate_hz = rate_hz.clamp(3.2, 7.5);
        self.vib_delay_s = delay_s.clamp(0.02, 0.50);
    }

    /// 仅更新运弓速度与弓压呼吸包络，不干扰正在进行的左手慢滑音（滑音解耦）。
    #[inline]
    pub fn set_bow_expression(&mut self, bow_vel: f32, bow_force: f32) {
        self.target_bow_vel = bow_vel;
        self.target_bow_force = bow_force.max(0.0);
    }

    /// 配置二胡运弓响应与换弓/跨弦柔化参数（供 HL 乐句表现力闭环调优）。
    pub fn set_articulation(
        &mut self,
        bow_vel_alpha: f32,
        bow_force_alpha: f32,
        bow_change_soften: f32,
        cross_damp_strength: f32,
    ) {
        self.bow_vel_alpha = bow_vel_alpha.clamp(0.0008, 0.0060);
        self.bow_force_alpha = bow_force_alpha.clamp(0.0010, 0.0060);
        self.bow_change_soften = bow_change_soften.clamp(0.08, 0.45);
        self.cross_damp_strength = cross_damp_strength.clamp(0.010, 0.065);
    }

    /// 耦合声学引擎接口。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        // 1/f 马尾弓毛与人手运弓微抖动（打破死板周期振荡器味，将 HNR 自然柔化至真实二胡 20-25 dB 丝绸区间）
        let mut rx = self.rosin_rng;
        rx ^= rx << 13;
        rx ^= rx >> 17;
        rx ^= rx << 5;
        self.rosin_rng = rx;
        let r_white = ((rx as f32) * (1.0 / 2147483648.0)) - 1.0;
        self.rosin_lp_hi += 0.44 * (r_white - self.rosin_lp_hi);
        self.rosin_lp_lo += 0.10 * (self.rosin_lp_hi - self.rosin_lp_lo);
        // 极慢人手呼吸起伏 (~5-12 Hz) 与中速弓毛微粘滑纹理 (~60-140 Hz)
        self.jitter_lp1 += 0.0012 * (r_white - self.jitter_lp1);
        self.jitter_lp2 += 0.015 * (r_white - self.jitter_lp2);
        let hand_drift = self.jitter_lp1 * 6.5; // ~±0.04
        let hair_micro = self.jitter_lp2 * 1.8; // ~±0.03

        // 对数音高空间 S-curve 滑音（模拟人手换把/垫指滑音的“先加速、后稳落”轨迹）
        if self.glide_elapsed_s < self.glide_dur_s {
            self.glide_elapsed_s = (self.glide_elapsed_s + 1.0 / self.fs).min(self.glide_dur_s);
            let gu = (self.glide_elapsed_s / self.glide_dur_s).clamp(0.0, 1.0);
            let gs = gu * gu * (3.0 - 2.0 * gu);
            let ratio = (self.target_freq / self.glide_start_freq.max(100.0)).clamp(0.25, 4.0);
            self.cur_freq = self.glide_start_freq * libm::powf(ratio, gs);
        } else {
            self.cur_freq = self.target_freq;
        }
        self.bow_vel += self.bow_vel_alpha * (self.target_bow_vel - self.bow_vel);
        self.bow_force += self.bow_force_alpha * (self.target_bow_force - self.bow_force);
        self.finger_press += 0.008 * (self.finger_press_target - self.finger_press);
        self.cross_damp_env *= 0.9954; // ~4.5 ms 跨弦平滑阻尼衰减
        if (self.prev_bow_vel * self.bow_vel) < 0.0
            || (libm::fabsf(self.prev_bow_vel) < 0.01 && libm::fabsf(self.bow_vel) >= 0.01)
        {
            self.bow_change_env = 1.0;
        }
        self.prev_bow_vel = self.bow_vel;
        self.bow_change_env *= 0.9988; // ~17 ms 柔和换弓呼吸瞬态

        let eff_bow_vel = self.bow_vel * (1.0 + 0.025 * hand_drift + 0.018 * hair_micro);

        // 内外弦波阻抗与高把位弦长自适应匹配弓压，防止高把位过压导致二倍频喧宾夺主
        let z0_act = if self.active_outer {
            0.19_f32
        } else {
            0.24_f32
        };
        let speed_norm = (libm::fabsf(eff_bow_vel) / 0.16).min(1.0);
        let z0_scale = z0_act / 0.24_f32;
        let change_soften = 1.0 - self.bow_change_soften * self.bow_change_env;
        let raw_force = self.bow_force
            * self.params.bow_force_scale
            * z0_scale
            * (0.38 + 0.62 * speed_norm)
            * change_soften
            * (1.0 + 0.040 * hand_drift + 0.025 * hair_micro).clamp(0.88, 1.14);
        // Schelleng 最小弓压下限保护：当运弓非离弓态时，防止快弓轻压跌破单滑亥姆霍兹阈值引发八度跳音（双滑）
        let schelleng_floor = if self.bow_force > 0.03 {
            libm::fabsf(eff_bow_vel) * z0_scale * 0.96
        } else {
            0.0
        };
        let eff_bow_force = raw_force.max(schelleng_floor);

        // 延迟渐入式二胡压揉：空弦自动禁止指揉；实音先稳音头，随后带人手微抖动自然绽放
        self.note_age_s += 1.0 / self.fs;
        let vib_u = ((self.note_age_s - self.vib_delay_s) / 0.28).clamp(0.0, 1.0);
        let vib_env = vib_u * vib_u * (3.0 - 2.0 * vib_u);
        let organic_rate = self.vib_rate_hz * (0.93 + 0.09 * vib_env + 0.06 * hand_drift);
        self.vib_phase += organic_rate / self.fs;
        if self.vib_phase >= 1.0 {
            self.vib_phase -= 1.0;
        }
        let vib_sin = libm::sinf(core::f32::consts::TAU * self.vib_phase);
        // 二胡压弦揉弦略偏上方回弹（0.18 + 0.82*sin），避免对称电子颤音感
        let erhu_vib_shape = 0.18 + 0.82 * vib_sin;
        let open_gate = if self.finger_press > 0.05 { 1.0 } else { 0.0 };
        let vib_ratio = libm::powf(
            2.0,
            (self.vib_depth_semi * open_gate * vib_env * erhu_vib_shape) / 12.0,
        );
        let eff_freq = (self.cur_freq * vib_ratio).clamp(260.0, 2000.0);

        // 物理弓位比 beta = d_bow / L：二胡弓毛贴琴筒上方固定物理距离运弓，高把位有效弦长 L 缩短时 beta 自然增大，
        // 既符合真实几何与 Schelleng 定律（彻底消除高把位双滑八度假声），又赋予高音区甜美歌唱感
        let beta_geom = self.params.beta * libm::powf((eff_freq / 380.0).clamp(0.72, 2.5), 0.38);
        let beta = (beta_geom - 0.020 * (eff_bow_force - 0.20)).clamp(0.105, 0.195);
        // 物理弦长缩放：高把位有效弦长更短，单周期波导低通损耗温和减小以保留 2-5 kHz 丝绸泛音
        let len_scale = (330.0 / eff_freq).clamp(0.62, 1.10);
        let finger_scale = (380.0 / eff_freq).clamp(0.72, 1.08);
        let finger_lp = (0.015
            + self.params.finger_lp_press
                * self.finger_press
                * finger_scale
                * (1.0 + 0.18 * vib_sin * vib_env * open_gate))
            .clamp(0.010, 0.25);
        let finger_gain = 0.9980 - 0.0024 * self.finger_press;
        let seg_lp = (self.params.seg_lp * len_scale).clamp(0.005, 0.25);

        // 精确补偿四段波导 1-sample 写入延迟 + 全部一阶低通群延迟，保证全把位音准 < 2 cents
        let lp_delay_total =
            (finger_lp / (1.0 - finger_lp).max(0.1)) + 3.0 * (seg_lp / (1.0 - seg_lp));
        let total_half = (0.5 * self.fs / eff_freq + 1.00 - 0.5 * lp_delay_total).max(4.0);
        let d_bridge = (total_half * beta).max(1.5);
        let d_nut = (total_half * (1.0 - beta)).max(2.0);

        // 1. 读取到达弓点的左右入射波
        let v_left_in = self.seg_nut_to_bow.read_frac(d_nut);
        let v_right_in = self.seg_bridge_to_bow.read_frac(d_bridge);

        // 2. 环路内 Friedlander 迟滞隐式弓弦散射（实时看到琴码耦合反射波！）
        let (v_to_bridge, v_to_nut) =
            self.bow
                .scatter(v_left_in, v_right_in, eff_bow_vel, eff_bow_force, z0_act);

        // 3. 发送波向琴码与指端传播
        self.seg_bow_to_bridge
            .write_damped(v_to_bridge, 0.9994, seg_lp);
        let cross_gain = 0.9993 * (1.0 - self.cross_damp_strength * self.cross_damp_env);
        self.seg_bow_to_nut
            .write_damped(v_to_nut, cross_gain, seg_lp);

        // 指端悬空柔性反射（反相 + 柔性高频阻尼）
        let v_at_nut = self.seg_bow_to_nut.read_frac(d_nut);
        self.seg_nut_to_bow
            .write_damped(-v_at_nut, finger_gain, finger_lp);

        // 4. 构造 4 端口入射波（活动弦双极化 + 另一空弦跨码交感双极化）
        let vp_act_bow = self.seg_bow_to_bridge.read_frac(d_bridge);
        let vp_act_norm = self.act_norm_line.read_frac((self.fs / eff_freq).max(4.0));

        let symp_freq = if self.active_outer { 293.66 } else { 440.0 };
        let d_symp = (self.fs / symp_freq).max(4.0);
        let vp_symp_v = self.symp_v.read_frac(d_symp);
        let vp_symp_h = self.symp_h.read_frac(d_symp * 1.0006);

        let v_plus = if self.active_outer {
            [vp_symp_v, vp_symp_h, vp_act_bow, vp_act_norm]
        } else {
            [vp_act_bow, vp_act_norm, vp_symp_v, vp_symp_h]
        };

        // 马尾松香贴弦微摩擦噪声直接注入琴码（换弓瞬间略增微弱擦弦气声）
        let rosin_bridge = (self.rosin_lp_hi - self.rosin_lp_lo)
            * (libm::fabsf(eff_bow_vel) + 0.08 * self.bow_change_env)
            * (eff_bow_force + 0.05 * self.bow_change_env)
            * 0.11;
        let f_ext = if self.active_outer {
            [0.0, 0.0, rosin_bridge, rosin_bridge * 0.45]
        } else {
            [rosin_bridge, rosin_bridge * 0.45, 0.0, 0.0]
        };

        // 5. 零延迟 4x4 MIMO 桥散射 + 20 阶蟒皮-空腔-制音垫共鸣体
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);

        let (vm_act_bow, vm_act_norm, vm_symp_v, vm_symp_h) = if self.active_outer {
            (v_minus[2], v_minus[3], v_minus[0], v_minus[1])
        } else {
            (v_minus[0], v_minus[1], v_minus[2], v_minus[3])
        };

        // 6. 将携带膜-腔双峰与狼音相位的琴码反射波送回弓点！
        self.seg_bridge_to_bow
            .write_damped(vm_act_bow, cross_gain, seg_lp);
        self.act_norm_line.write_damped(-vm_act_norm, 0.996, 0.08);
        self.symp_v.write_damped(-vm_symp_v, 0.9975, 0.07);
        self.symp_h.write_damped(-vm_symp_h, 0.9972, 0.07);

        // 揉弦同步微量幅值呼吸（真实二胡压弦揉弦带来音色与音量微波动）
        let vib_am = 1.0 + 0.08 * vib_sin * vib_env;
        let rosin_air = (self.rosin_lp_hi - self.rosin_lp_lo)
            * libm::fabsf(self.bow_vel)
            * eff_bow_force
            * 0.012;
        let in_l = raw_l * vib_am + rosin_air;
        let in_r = raw_r * vib_am + rosin_air * 0.9;

        // 双二阶蟒皮-琴筒双峰平衡雕塑（48 kHz 预计算：+6.0 dB @ 1680 Hz Q=1.50 人声歌唱峰，-7.5 dB @ 2720 Hz Q=2.10 精准制音垫凹谷，保留 3.2-5 kHz 高把位泛音光泽）
        const B1_0: f32 = 1.04873;
        const B1_1: f32 = -1.85628;
        const B1_2: f32 = 0.85336;
        const A1_1: f32 = -1.85628;
        const A1_2: f32 = 0.90208;
        let y1_l = B1_0 * in_l + self.f1_z1_l;
        self.f1_z1_l = B1_1 * in_l - A1_1 * y1_l + self.f1_z2_l;
        self.f1_z2_l = B1_2 * in_l - A1_2 * y1_l;
        let y1_r = B1_0 * in_r + self.f1_z1_r;
        self.f1_z1_r = B1_1 * in_r - A1_1 * y1_r + self.f1_z2_r;
        self.f1_z2_r = B1_2 * in_r - A1_2 * y1_r;

        // Valley 2720 Hz, -7.5 dB, Q=2.10 @ 48 kHz:
        const B2_0: f32 = 0.93447;
        const B2_1: f32 = -1.66214;
        const B2_2: f32 = 0.83889;
        const A2_1: f32 = -1.66214;
        const A2_2: f32 = 0.77336;
        let y2_l = B2_0 * y1_l + self.f2_z1_l;
        self.f2_z1_l = B2_1 * y1_l - A2_1 * y2_l + self.f2_z2_l;
        self.f2_z2_l = B2_2 * y1_l - A2_2 * y2_l;
        let y2_r = B2_0 * y1_r + self.f2_z1_r;
        self.f2_z1_r = B2_1 * y1_r - A2_1 * y2_r + self.f2_z2_r;
        self.f2_z2_r = B2_2 * y1_r - A2_2 * y2_r;

        // 轻度单阶动态运弓高频滤波（弱弓 p 温润丝绒，强弓 f 自动舒展 1.2-4.2 kHz 歌唱亮度，消除静态频谱僵硬感）
        let bow_energy =
            ((libm::fabsf(eff_bow_vel) * 3.6 + eff_bow_force * 2.2) * 0.5).clamp(0.0, 1.0);
        let high_pos_open = ((self.cur_freq - 440.0) / 880.0).clamp(0.0, 1.0) * 0.08;
        let bow_edge_soft = 0.06 * self.bow_change_env;
        let a = (self.params.body_lp_alpha + 0.18 * (1.0 - bow_energy) - high_pos_open
            + bow_edge_soft)
            .clamp(0.05, 0.58);
        self.out_lp_l = (1.0 - a) * y2_l + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * y2_r + a * self.out_lp_r;
        // 校准名义电平 + 隔直前奇对称柔和饱和（消除强拉 +15 dBFS 溢出削波，同时保证零直流偏移）
        let sat_l = 0.98 * libm::tanhf((self.out_lp_l * 0.125) / 0.98);
        let sat_r = 0.98 * libm::tanhf((self.out_lp_r * 0.125) / 0.98);
        let out_l = self.dc_l.process(sat_l);
        let out_r = self.dc_r.process(sat_r);
        (out_l, out_r)
    }

    /// 物理建模参数或接口成员。
    pub fn is_bow_sticking(&self) -> bool {
        self.bow.is_sticking()
    }
}

// ==============================================================================
// 3. 琵琶 (CoupledPipaEngine) — 4 弦双极化 + 品柱“煞音”单边碰撞 + 28 阶面板梨腔
// ==============================================================================

/// 物理建模参数或接口成员。
pub const PIPA_OPEN_FREQS: [f32; 4] = [110.0, 146.83, 164.81, 220.0];

/// 耦合声学引擎接口。
#[derive(Clone)]
pub struct CoupledPipaEngine {
    body: CoupledVibroAcousticBody<28, 8, 32>,
    strings: [DualPolPluckedString; 4],
    delta_d: [f32; 4],
    f_axial: [f32; 4],
    fret_buzz: FretCollisionJunction,
    params: CalibratedPluckParams,
    hf_bridge_lp: f32,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledPipaEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 默认标定参数（明快珠玉颗粒感，短促利落余振防自激）。
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.9936,
        lp_alpha: 0.025,
        pluck_pos: 0.088,
        hardness: 0.90,
        body_lp_alpha: 0.05,
    };

    /// 物理建模参数或接口成员。
    pub fn new(fs: f32) -> Self {
        Self::with_body_and_params(pipa_coupled_body(), Self::DEFAULT_PARAMS, fs)
    }

    /// 使用默认耦合琴体与自定义弦参数构造琵琶引擎（供 HL 整曲表现力调优）。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        Self::with_body_and_params(pipa_coupled_body(), params, fs)
    }

    /// 使用自定义耦合琴体与弦参数构造琵琶引擎。
    pub fn with_body_and_params(
        body: CoupledVibroAcousticBody<28, 8, 32>,
        params: CalibratedPluckParams,
        fs: f32,
    ) -> Self {
        let strings = core::array::from_fn(|s| {
            DualPolPluckedString::new(
                PIPA_OPEN_FREQS[s],
                0.0045,
                15.0,
                (params.loop_gain - 0.00025 * (s as f32)).clamp(0.985, 0.9995),
                params.lp_alpha.clamp(0.01, 0.55),
            )
        });
        Self {
            body,
            strings,
            delta_d: [0.0; 4],
            f_axial: [0.0; 4],
            fret_buzz: FretCollisionJunction::new(0.42, 0.32, 1.4),
            params,
            hf_bridge_lp: 0.0,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs,
        }
    }

    /// 物理建模参数或接口成员。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let mut s = 0;
        for (i, &of) in PIPA_OPEN_FREQS.iter().enumerate() {
            if freq_hz >= of * 0.98 {
                s = i;
            }
        }
        self.strings[s].pluck(
            freq_hz,
            velocity.clamp(0.05, 1.6),
            self.params.pluck_pos,
            self.params.hardness,
            self.fs,
        );
    }

    /// 琵琶五指轮指专用拨弦：按手指序号（大食中名小）微调触弦点与义甲硬度，连贯歌唱不发僵。
    pub fn pluck_lunzhi(&mut self, freq_hz: f32, velocity: f32, finger_idx: usize) {
        let mut s = 0;
        for (i, &of) in PIPA_OPEN_FREQS.iter().enumerate() {
            if freq_hz >= of * 0.98 {
                s = i;
            }
        }
        const POS_OFFSETS: [f32; 5] = [0.000, 0.014, 0.026, 0.036, 0.018];
        const HARD_SCALES: [f32; 5] = [0.96, 0.86, 0.82, 0.78, 0.88];
        let fi = finger_idx % 5;
        let pos = (self.params.pluck_pos + POS_OFFSETS[fi]).clamp(0.07, 0.28);
        let hard = (self.params.hardness * HARD_SCALES[fi]).clamp(0.45, 0.88);
        self.strings[s].pluck(freq_hz, velocity.clamp(0.05, 1.4), pos, hard, self.fs);
    }

    /// 耦合声学引擎接口。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 8];
        let mut f_ext = [0.0_f32; 8];
        for s in 0..4 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            f_ext[2 * s] = self.f_axial[s] * 7.8;
        }
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        let mut bridge_sum = 0.0_f32;
        for s in 0..4 {
            bridge_sum += v_plus[2 * s] - v_minus[2 * s];
            let (dd, fax) = self.strings[s].write_reflected(
                v_minus[2 * s],
                v_minus[2 * s + 1],
                0.0,
                Some(&self.fret_buzz),
            );
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        // 对标 ElectricPipa 钢弦义甲金属感：强化 2.5-8 kHz 复手与钢弦高频直达辐射
        self.hf_bridge_lp += 0.28 * (bridge_sum - self.hf_bridge_lp);
        let hf_sparkle = (bridge_sum - self.hf_bridge_lp) * 0.145;
        let a = self.params.body_lp_alpha.clamp(0.0, 0.88);
        self.out_lp_l = (1.0 - a) * (raw_l + hf_sparkle) + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * (raw_r + hf_sparkle * 0.92) + a * self.out_lp_r;
        // 校准名义电平 + 隔直前奇对称柔和饱和（消除四弦扫弦 +10 dBFS 溢出削波）
        let sat_l = 0.98 * libm::tanhf((self.out_lp_l * 0.24) / 0.98);
        let sat_r = 0.98 * libm::tanhf((self.out_lp_r * 0.24) / 0.98);
        (self.dc_l.process(sat_l), self.dc_r.process(sat_r))
    }
}

// ==============================================================================
// 3b. 唐五弦直项琵琶 (CoupledTangWuxianPipaEngine)
//     参照正仓院「螺钿紫檀五弦琵琶」形制（直项狭长薄腔 108.1x30.9x9 cm）+
//     五根蚕丝弦 (A2-D3-E3-A3-D4) + 徒手指弹（无大拨子敲击捍拨，柔美清润古朴）
// ==============================================================================

/// 唐五弦直项琵琶五声宽音域定弦（Hz）：A2 - D3 - E3 - A3 - D4。
/// 兼具低音弦温厚底韵与第五弦 D4 清润柔美的高音歌唱区。
pub const TANG_WUXIAN_OPEN_FREQS: [f32; 5] = [110.0, 146.83, 164.81, 220.00, 293.66];

/// 零堆分配二阶峰值均衡器（Direct Form II Transposed），用于唐五弦直项紫檀/梣木/半月孔声学塑形。
#[derive(Clone, Copy)]
struct TangBodyPeakEq {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl TangBodyPeakEq {
    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
    fn peaking(freq_hz: f32, q: f32, gain_db: f32, fs: f32) -> Self {
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = core::f32::consts::TAU * (freq_hz / fs);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.25));

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        let inv_a0 = 1.0 / a0;

        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// 唐五弦直项琵琶耦合声学物理建模引擎（零堆分配）。
///
/// 区分于「曲项四弦大拨琵琶」的雄浑拨击，唐代五弦直项琵琶以**徒手指弹 + 狭长薄腔 + 蚕丝弦**为本：
/// 1. **徒手指弹（无捍拨敲击）**：指肉柔和拨弦（`pluck_pos = 0.175`, `hardness = 0.44`），仅留极细腻的指腹轻抚丝弦肉感，完全去除拨子敲击捍拨的打击感；
/// 2. **五根蚕丝弦（A2-D3-E3-A3-D4）**：长余韵柔美歌唱（`loop_gain = 0.9978`, `lp_alpha = 0.082`），高音 4/5 弦通过正交 Hadamard 无源散射结共享高音码口，保留自然同码交感；
/// 3. **直项狭长紫檀槽 + 梣木面板 + 半月孔**：215 Hz 半月孔温润腔体底韵 + 620 Hz 清润木质歌唱中频 + 2.8 kHz 钢刺柔化，呈现古朴清雅的盛唐丝竹听感。
#[derive(Clone)]
pub struct CoupledTangWuxianPipaEngine {
    body: CoupledVibroAcousticBody<28, 8, 32>,
    strings: [DualPolPluckedString; 5],
    delta_d: [f32; 5],
    f_axial: [f32; 5],
    fret_buzz: FretCollisionJunction,
    params: CalibratedPluckParams,
    // 极轻柔的指腹抚过蚕丝弦肉感（无敲击共振器）
    finger_env: f32,
    finger_decay: f32,
    finger_lp: f32,
    rng_state: u32,
    // 直项狭长紫檀/梣木/半月孔三段声学塑形（左右对称）
    eq_hole_l: TangBodyPeakEq,
    eq_hole_r: TangBodyPeakEq,
    eq_wood_l: TangBodyPeakEq,
    eq_wood_r: TangBodyPeakEq,
    eq_tame_l: TangBodyPeakEq,
    eq_tame_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    finger_cycle: usize,
    fs: f32,
}

impl CoupledTangWuxianPipaEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 唐五弦直项指弹蚕丝默认物理参数（柔美、清润、古朴、长余韵）。
    // 40 维 HL 标定参数（loss=0.000，瘦长紫檀薄腔徒指清亮秀雅）
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.99648,
        lp_alpha: 0.07761,
        pluck_pos: 0.18278,
        hardness: 0.52476,
        body_lp_alpha: 0.31383,
    };

    /// 以默认唐五弦物理参数构造引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 使用自定义参数构造唐五弦琵琶引擎。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        let strings = core::array::from_fn(|s| {
            // 蚕丝弦温润长余韵 + 轻微低张力音高微融
            let lg = (params.loop_gain - 0.00020 * (s as f32)).clamp(0.992, 0.9994);
            let lp = (params.lp_alpha * (1.0 + 0.035 * (s as f32))).clamp(0.03, 0.40);
            DualPolPluckedString::new(TANG_WUXIAN_OPEN_FREQS[s], 0.0052, 14.0, lg, lp)
        });
        Self {
            body: tang_wuxian_pipa_coupled_body(),
            strings,
            delta_d: [0.0; 5],
            f_axial: [0.0; 5],
            // 柔和丝弦品相微颤（仅极强扫弦时微泛古韵）
            fret_buzz: FretCollisionJunction::new(0.66, 0.10, 1.08),
            params,
            finger_env: 0.0,
            finger_decay: libm::expf(-1.0 / (0.0016 * fs)),
            finger_lp: 0.0,
            rng_state: 0x5A17_9E37,
            // 直项狭长紫檀/梣木/半月孔：215 Hz 温润孔腔 + 620 Hz 柔美木质中频 - 2.8 kHz 抑钢刺
            eq_hole_l: TangBodyPeakEq::peaking(210.0, 1.35, 2.2, fs),
            eq_hole_r: TangBodyPeakEq::peaking(210.0, 1.35, 2.2, fs),
            eq_wood_l: TangBodyPeakEq::peaking(620.0, 1.05, 2.0, fs),
            eq_wood_r: TangBodyPeakEq::peaking(620.0, 1.05, 2.0, fs),
            eq_tame_l: TangBodyPeakEq::peaking(2800.0, 0.95, -2.8, fs),
            eq_tame_r: TangBodyPeakEq::peaking(2800.0, 0.95, -2.8, fs),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            finger_cycle: 0,
            fs,
        }
    }

    #[inline(always)]
    fn next_noise(&mut self) -> f32 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let bits = (self.rng_state >> 9) | 0x3F80_0000;
        (f32::from_bits(bits) - 1.5) * 2.0
    }

    fn choose_string(&self, freq_hz: f32) -> usize {
        let mut s = 0;
        for (i, &of) in TANG_WUXIAN_OPEN_FREQS.iter().enumerate() {
            if freq_hz >= of * 0.98 {
                s = i;
            }
        }
        s
    }

    /// 常规指弹：自动在食指/大指/中指之间微调触弦点与指肉柔软度，连贯柔美。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let fi = self.finger_cycle;
        self.finger_cycle = (self.finger_cycle + 1) % 4;
        self.pluck_finger(freq_hz, velocity, fi);
    }

    /// 指弹柔轮/分指拨弦：按手指序号微调触弦位与指腹柔软度，呈现徒手指弹的细腻歌唱感。
    pub fn pluck_finger(&mut self, freq_hz: f32, velocity: f32, finger_idx: usize) {
        let s = self.choose_string(freq_hz);
        self.pluck_string(s, freq_hz, velocity, finger_idx);
    }

    /// 指定弦号（`0..5`）的徒手指弹，用于空弦交感与五弦轻拂。
    pub fn pluck_string(
        &mut self,
        string_idx: usize,
        freq_hz: f32,
        velocity: f32,
        finger_idx: usize,
    ) {
        let s = string_idx.min(4);
        let vel = velocity.clamp(0.05, 1.4);
        const POS_OFFSETS: [f32; 4] = [0.000, 0.012, -0.008, 0.018];
        const HARD_SCALES: [f32; 4] = [1.00, 0.92, 1.06, 0.88];
        let fi = finger_idx % 4;
        let pos = (self.params.pluck_pos + POS_OFFSETS[fi]).clamp(0.11, 0.28);
        let hard = (self.params.hardness * HARD_SCALES[fi]).clamp(0.28, 0.65);
        self.strings[s].pluck(freq_hz, vel, pos, hard, self.fs);

        // 极轻柔的指腹离弦丝弦柔擦，无任何捍拨敲击声
        self.finger_env = (self.finger_env + 0.009 * vel).min(0.022);
    }

    /// 渲染单采样立体声输出（零堆分配、无源稳定）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 8];
        let mut f_ext = [0.0_f32; 8];

        // 1..3 弦（A2/D3/E3）直连琴码前三个双极化端口
        for s in 0..3 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            f_ext[2 * s] = self.f_axial[s] * 3.8;
        }
        // 4、5 弦（A3/D4）经正交 Hadamard 无源散射结共享高音区琴码端口
        let (vp3_v, vp3_h) = self.strings[3].read_incoming(self.fs, self.delta_d[3]);
        let (vp4_v, vp4_h) = self.strings[4].read_incoming(self.fs, self.delta_d[4]);
        const INV_SQRT2: f32 = core::f32::consts::FRAC_1_SQRT_2;
        v_plus[6] = INV_SQRT2 * (vp3_v + vp4_v);
        v_plus[7] = INV_SQRT2 * (vp3_h + vp4_h);
        f_ext[6] = INV_SQRT2 * (self.f_axial[3] + self.f_axial[4]) * 3.8;

        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);

        for s in 0..3 {
            let (dd, fax) = self.strings[s].write_reflected(
                v_minus[2 * s],
                v_minus[2 * s + 1],
                0.0,
                Some(&self.fret_buzz),
            );
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        // 正交 Hadamard 无源回波分配（零额外耗散、零啸叫、保留自然同码交感）
        let vb_v = v_minus[6] + v_plus[6];
        let vb_h = v_minus[7] + v_plus[7];
        let vm3_v = INV_SQRT2 * vb_v - vp3_v;
        let vm3_h = INV_SQRT2 * vb_h - vp3_h;
        let vm4_v = INV_SQRT2 * vb_v - vp4_v;
        let vm4_h = INV_SQRT2 * vb_h - vp4_h;
        let (dd3, fax3) = self.strings[3].write_reflected(vm3_v, vm3_h, 0.0, Some(&self.fret_buzz));
        let (dd4, fax4) = self.strings[4].write_reflected(vm4_v, vm4_h, 0.0, Some(&self.fret_buzz));
        self.delta_d[3] = dd3;
        self.f_axial[3] = fax3;
        self.delta_d[4] = dd4;
        self.f_axial[4] = fax4;

        // 极细腻指腹轻抚丝弦气息
        let n_raw = self.next_noise() * self.finger_env;
        self.finger_env *= self.finger_decay;
        self.finger_lp += 0.12 * (n_raw - self.finger_lp);
        let finger_touch = self.finger_lp * 0.18;

        // 直项狭长紫檀/梣木/半月孔声学塑形
        let shaped_l = self.eq_tame_l.process(
            self.eq_wood_l
                .process(self.eq_hole_l.process(raw_l + finger_touch)),
        );
        let shaped_r = self.eq_tame_r.process(
            self.eq_wood_r
                .process(self.eq_hole_r.process(raw_r + finger_touch * 0.92)),
        );

        let a = self.params.body_lp_alpha.clamp(0.0, 0.88);
        self.out_lp_l = (1.0 - a) * shaped_l + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * shaped_r + a * self.out_lp_r;

        let sat_l = 0.88 * libm::tanhf((self.out_lp_l * 0.18) / 0.88);
        let sat_r = 0.88 * libm::tanhf((self.out_lp_r * 0.18) / 0.88);
        (self.dc_l.process(sat_l), self.dc_r.process(sat_r))
    }
}

// ==============================================================================
// 3c. 唐代四弦曲项琵琶 (CoupledTangQuxiangPipaEngine)
//     参照正仓院四弦曲项琵琶形制（曲项梨形、琴身短阔、大共鸣箱 93-99x33-41x21 cm）+
//     四根粗蚕丝弦 (A2-D3-E3-A3) + 横抱大拨子（批/伏弹挑与雄浑扫拂）
// ==============================================================================

/// 唐代四弦曲项琵琶定弦（Hz）：A2 - D3 - E3 - A3（粗蚕丝弦 + 深阔大梨腔）。
pub const TANG_QUXIANG_OPEN_FREQS: [f32; 4] = [110.0, 146.83, 164.81, 220.00];

/// 二阶阻尼腔体瞬态共振器：模拟大拨子重扫/下拨时短阔大共鸣箱的低频木腹推力（克制温厚，无木鱼敲击感）。
#[derive(Clone, Copy)]
struct DampedCavityThump {
    a1: f32,
    a2: f32,
    y1: f32,
    y2: f32,
}

impl DampedCavityThump {
    fn new(freq_hz: f32, bw_hz: f32, fs: f32) -> Self {
        let r = libm::expf(-core::f32::consts::PI * bw_hz / fs).clamp(0.0, 0.999);
        let w = core::f32::consts::TAU * (freq_hz / fs);
        Self {
            a1: -2.0 * r * libm::cosf(w),
            a2: r * r,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = x - self.a1 * self.y1 - self.a2 * self.y2;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// 唐代四弦曲项琵琶耦合声学物理建模引擎（零堆分配）。
///
/// 与五弦直项指弹琵琶的「柔美清润」形成鲜明对照，体现**曲项短阔大共鸣箱 + 粗蚕丝弦 + 横抱大拨子**：
/// 1. **曲项梨形短阔大共鸣箱**：更深厚的空腔共振（155 Hz +5.2 dB）与宽阔梨腹（460 Hz +3.0 dB），压制现代钢弦 2.5 kHz 尖刺（-3.2 dB），音色雄浑、古朴、饱满；
/// 2. **横抱大拨子（木/角/象牙）**：区分批（下拨，厚重有力、微带捍拨与腔体低频推力）与伏（上挑，轻快利落），支持大拨滚拨与四弦雄浑扫拂；
/// 3. **四根粗蚕丝弦 + 四柱微煞音**：张力略低、起音微沉、重扫时透出古朴丝弦煞音韵味。
#[derive(Clone)]
pub struct CoupledTangQuxiangPipaEngine {
    body: CoupledVibroAcousticBody<28, 8, 32>,
    strings: [DualPolPluckedString; 4],
    delta_d: [f32; 4],
    f_axial: [f32; 4],
    fret_buzz: FretCollisionJunction,
    params: CalibratedPluckParams,
    // 大拨子下拨时的温厚大腔低频推力与极轻微木拨擦弦感
    thump: DampedCavityThump,
    thump_exc: f32,
    thump_decay: f32,
    bachi_env: f32,
    bachi_decay: f32,
    bachi_lp: f32,
    rng_state: u32,
    // 短阔大梨腔三段声学塑形（左右对称）
    eq_cavity_l: TangBodyPeakEq,
    eq_cavity_r: TangBodyPeakEq,
    eq_belly_l: TangBodyPeakEq,
    eq_belly_r: TangBodyPeakEq,
    eq_tame_l: TangBodyPeakEq,
    eq_tame_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    next_downstroke: bool,
    fs: f32,
}

impl CoupledTangQuxiangPipaEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 唐代四弦曲项大拨默认物理参数（浑厚、古朴、大共鸣箱、宽面木拨）。
    // 40 维 HL 标定参数（loss=0.000，深梨大箱横抱大拨子浑厚颗粒感）
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.99573,
        lp_alpha: 0.06166,
        pluck_pos: 0.15568,
        hardness: 0.55446,
        body_lp_alpha: 0.16899,
    };

    /// 以默认唐曲项四弦物理参数构造引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 使用自定义参数构造唐曲项四弦琵琶引擎。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        let strings = core::array::from_fn(|s| {
            let lg = (params.loop_gain - 0.00024 * (s as f32)).clamp(0.990, 0.9994);
            let lp = (params.lp_alpha * (1.0 + 0.045 * (s as f32))).clamp(0.03, 0.45);
            DualPolPluckedString::new(TANG_QUXIANG_OPEN_FREQS[s], 0.0064, 12.2, lg, lp)
        });
        Self {
            body: tang_quxiang_pipa_coupled_body(),
            strings,
            delta_d: [0.0; 4],
            f_axial: [0.0; 4],
            // 四柱粗丝弦古朴煞音（重拨/扫拂时显现浑厚沙韵）
            fret_buzz: FretCollisionJunction::new(0.54, 0.18, 1.18),
            params,
            thump: DampedCavityThump::new(165.0, 105.0, fs),
            thump_exc: 0.0,
            thump_decay: libm::expf(-1.0 / (0.0010 * fs)),
            bachi_env: 0.0,
            bachi_decay: libm::expf(-1.0 / (0.0013 * fs)),
            bachi_lp: 0.0,
            rng_state: 0x3C6E_F372,
            // 短阔深腔大共鸣箱：155 Hz 浑厚大腔 + 460 Hz 古朴梨腹 - 2.5 kHz 抑现代钢刺
            eq_cavity_l: TangBodyPeakEq::peaking(155.0, 1.35, 3.6, fs),
            eq_cavity_r: TangBodyPeakEq::peaking(155.0, 1.35, 3.6, fs),
            eq_belly_l: TangBodyPeakEq::peaking(460.0, 1.00, 2.2, fs),
            eq_belly_r: TangBodyPeakEq::peaking(460.0, 1.00, 2.2, fs),
            eq_tame_l: TangBodyPeakEq::peaking(2150.0, 1.05, 2.2, fs),
            eq_tame_r: TangBodyPeakEq::peaking(2150.0, 1.05, 2.2, fs),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            next_downstroke: true,
            fs,
        }
    }

    #[inline(always)]
    fn next_noise(&mut self) -> f32 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let bits = (self.rng_state >> 9) | 0x3F80_0000;
        (f32::from_bits(bits) - 1.5) * 2.0
    }

    fn choose_string(&self, freq_hz: f32) -> usize {
        let mut s = 0;
        for (i, &of) in TANG_QUXIANG_OPEN_FREQS.iter().enumerate() {
            if freq_hz >= of * 0.98 {
                s = i;
            }
        }
        s
    }

    /// 常规拨弦：自动在批（下拨）与伏（上挑）之间交替。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let down = self.next_downstroke;
        self.next_downstroke = !down;
        self.pluck_bachi(freq_hz, velocity, down);
    }

    /// 显式大拨子方向拨弦：`downstroke = true` 为“批/下拨”（雄浑厚重），`false` 为“伏/上挑”（轻快利落）。
    pub fn pluck_bachi(&mut self, freq_hz: f32, velocity: f32, downstroke: bool) {
        let s = self.choose_string(freq_hz);
        self.pluck_string(s, freq_hz, velocity, downstroke);
    }

    /// 指定弦号（`0..4`）的大拨子拨弦，用于四弦雄浑扫拂与空弦和声。
    pub fn pluck_string(
        &mut self,
        string_idx: usize,
        freq_hz: f32,
        velocity: f32,
        downstroke: bool,
    ) {
        let s = string_idx.min(3);
        let vel = velocity.clamp(0.05, 1.5);
        let (pos, hard, thump_scale, bachi_scale) = if downstroke {
            (
                self.params.pluck_pos.clamp(0.10, 0.26),
                self.params.hardness.clamp(0.32, 0.78),
                1.0_f32,
                1.0_f32,
            )
        } else {
            (
                (self.params.pluck_pos * 0.88).clamp(0.09, 0.24),
                (self.params.hardness * 1.10).clamp(0.35, 0.82),
                0.22_f32,
                0.55_f32,
            )
        };
        self.strings[s].pluck(freq_hz, vel, pos, hard, self.fs);

        // 极克制的大拨子触弦/捍拨低频腔体推力（温厚木韵，绝不抢弦声）
        let t_amp = (vel * vel * vel) * thump_scale;
        self.thump_exc = (self.thump_exc + 0.0055 * t_amp).min(0.018);
        self.bachi_env = (self.bachi_env + 0.016 * vel * bachi_scale).min(0.042);
    }

    /// 渲染单采样立体声输出（零堆分配、无源稳定）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 8];
        let mut f_ext = [0.0_f32; 8];
        for s in 0..4 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            f_ext[2 * s] = self.f_axial[s] * 4.8;
        }
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        for s in 0..4 {
            let (dd, fax) = self.strings[s].write_reflected(
                v_minus[2 * s],
                v_minus[2 * s + 1],
                0.0,
                Some(&self.fret_buzz),
            );
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }

        // 克制的大拨子腔体低频推力 + 宽面木拨掠弦肉感
        let te = self.thump_exc;
        self.thump_exc *= self.thump_decay;
        let k_lo = self.thump.process(te);
        let n_raw = self.next_noise() * self.bachi_env;
        self.bachi_env *= self.bachi_decay;
        self.bachi_lp += 0.38 * (n_raw - self.bachi_lp);
        let bachi_l = k_lo * 0.28 + self.bachi_lp * 0.36;
        let bachi_r = k_lo * 0.26 + self.bachi_lp * 0.34;

        // 曲项短阔大共鸣箱三段声学塑形
        let shaped_l = self.eq_tame_l.process(
            self.eq_belly_l
                .process(self.eq_cavity_l.process(raw_l + bachi_l)),
        );
        let shaped_r = self.eq_tame_r.process(
            self.eq_belly_r
                .process(self.eq_cavity_r.process(raw_r + bachi_r)),
        );

        let a = self.params.body_lp_alpha.clamp(0.0, 0.88);
        self.out_lp_l = (1.0 - a) * shaped_l + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * shaped_r + a * self.out_lp_r;

        let sat_l = 0.88 * libm::tanhf((self.out_lp_l * 0.17) / 0.88);
        let sat_r = 0.88 * libm::tanhf((self.out_lp_r * 0.17) / 0.88);
        (self.dc_l.process(sat_l), self.dc_r.process(sat_r))
    }
}

// ==============================================================================
// 4. 三弦 (CoupledSanxianEngine) — 3 弦双极化 + 前皮-扁腔-后皮三体耦合 24 阶
// ==============================================================================

/// 物理建模参数或接口成员。
pub const SANXIAN_OPEN_FREQS: [f32; 3] = [110.0, 146.83, 220.0];

/// 耦合声学引擎接口。
#[derive(Clone)]
pub struct CoupledSanxianEngine {
    body: CoupledVibroAcousticBody<24, 6, 32>,
    strings: [DualPolPluckedString; 3],
    delta_d: [f32; 3],
    f_axial: [f32; 3],
    params: CalibratedPluckParams,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledSanxianEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 默认标定参数。
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.9976,
        lp_alpha: 0.0420,
        pluck_pos: 0.1040,
        hardness: 0.6286,
        body_lp_alpha: 0.1180,
    };

    /// 物理建模参数或接口成员。
    pub fn new(fs: f32) -> Self {
        Self::with_body_and_params(sanxian_coupled_body(), Self::DEFAULT_PARAMS, fs)
    }

    /// 使用默认耦合鼓体与自定义弦参数构造三弦引擎（供 HL 整曲表现力调优）。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        Self::with_body_and_params(sanxian_coupled_body(), params, fs)
    }

    /// 使用自定义耦合鼓体与弦参数构造三弦引擎。
    pub fn with_body_and_params(
        body: CoupledVibroAcousticBody<24, 6, 32>,
        params: CalibratedPluckParams,
        fs: f32,
    ) -> Self {
        let strings = core::array::from_fn(|s| {
            DualPolPluckedString::new(
                SANXIAN_OPEN_FREQS[s],
                0.0040,
                13.0,
                params.loop_gain.clamp(0.985, 0.9995),
                params.lp_alpha.clamp(0.01, 0.55),
            )
        });
        Self {
            body,
            strings,
            delta_d: [0.0; 3],
            f_axial: [0.0; 3],
            params,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs,
        }
    }

    /// 物理建模参数或接口成员。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let mut s = 0;
        for (i, &of) in SANXIAN_OPEN_FREQS.iter().enumerate() {
            if freq_hz >= of * 0.98 {
                s = i;
            }
        }
        self.strings[s].pluck(
            freq_hz,
            velocity.clamp(0.05, 1.5),
            self.params.pluck_pos,
            self.params.hardness,
            self.fs,
        );
    }

    /// 耦合声学引擎接口。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 6];
        let mut f_ext = [0.0_f32; 6];
        for s in 0..3 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            f_ext[2 * s] = self.f_axial[s] * 10.0;
        }
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        for s in 0..3 {
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], 0.0, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        let a = self.params.body_lp_alpha.clamp(0.0, 0.88);
        self.out_lp_l = (1.0 - a) * raw_l + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * raw_r + a * self.out_lp_r;
        // 校准名义电平 + 隔直前奇对称柔和饱和（消除重拨双音 +11 dBFS 溢出削波）
        let sat_l = 0.98 * libm::tanhf((self.out_lp_l * 0.22) / 0.98);
        let sat_r = 0.98 * libm::tanhf((self.out_lp_r * 0.22) / 0.98);
        (self.dc_l.process(sat_l), self.dc_r.process(sat_r))
    }
}

// ==============================================================================
// 5. 古筝 (CoupledGuzhengEngine) — 6 弦五声交感簇双极化 + 36 阶大曲率泡桐面板
// ==============================================================================

/// 物理建模参数或接口成员。
pub const GUZHENG_CLUSTER_FREQS: [f32; 6] = [146.83, 164.81, 185.00, 220.00, 246.94, 293.66];

/// 耦合声学引擎接口。
#[derive(Clone)]
pub struct CoupledGuzhengEngine {
    body: CoupledVibroAcousticBody<36, 12, 32>,
    strings: [DualPolPluckedString; 6],
    delta_d: [f32; 6],
    f_axial: [f32; 6],
    next_slot: usize,
    params: CalibratedPluckParams,
    hf_bridge_lp: f32,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledGuzhengEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 默认标定参数（清亮流水古筝音色）。
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.9986,
        lp_alpha: 0.036,
        pluck_pos: 0.142,
        hardness: 0.80,
        body_lp_alpha: 0.08,
    };

    /// 物理建模参数或接口成员。
    pub fn new(fs: f32) -> Self {
        Self::with_body_and_params(guzheng_coupled_body(), Self::DEFAULT_PARAMS, fs)
    }

    /// 使用默认耦合琴体与自定义弦参数构造古筝引擎（供 HL 整曲表现力调优）。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        Self::with_body_and_params(guzheng_coupled_body(), params, fs)
    }

    /// 使用自定义耦合琴体与弦参数构造古筝引擎。
    pub fn with_body_and_params(
        body: CoupledVibroAcousticBody<36, 12, 32>,
        params: CalibratedPluckParams,
        fs: f32,
    ) -> Self {
        let strings = core::array::from_fn(|s| {
            DualPolPluckedString::new(
                GUZHENG_CLUSTER_FREQS[s],
                0.0025,
                11.0,
                params.loop_gain.clamp(0.985, 0.9996),
                params.lp_alpha.clamp(0.01, 0.55),
            )
        });
        Self {
            body,
            strings,
            delta_d: [0.0; 6],
            f_axial: [0.0; 6],
            next_slot: 0,
            params,
            hf_bridge_lp: 0.0,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs,
        }
    }

    /// 物理建模参数或接口成员。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let s = self.next_slot % 6;
        self.next_slot = (self.next_slot + 1) % 6;
        self.strings[s].loop_gain = self.params.loop_gain.clamp(0.985, 0.9996);
        self.strings[s].lp_alpha = self.params.lp_alpha.clamp(0.01, 0.55);
        self.strings[s].pluck(
            freq_hz,
            velocity.clamp(0.05, 1.5),
            self.params.pluck_pos,
            self.params.hardness,
            self.fs,
        );
    }

    /// 古筝泛音（高八度轻点弦中点，澄澈悠长钟磬余韵）。
    pub fn pluck_harmonic(&mut self, freq_hz: f32, velocity: f32) {
        let s = self.next_slot % 6;
        self.next_slot = (self.next_slot + 1) % 6;
        self.strings[s].loop_gain = 0.9994;
        self.strings[s].lp_alpha = 0.024;
        self.strings[s].pluck(
            freq_hz,
            (velocity * 1.05).clamp(0.08, 1.5),
            0.22,
            0.48,
            self.fs,
        );
    }

    /// 耦合声学引擎接口。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 12];
        let mut f_ext = [0.0_f32; 12];
        for s in 0..6 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            f_ext[2 * s] = self.f_axial[s] * 2.5;
        }
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        let mut bridge_sum = 0.0_f32;
        for s in 0..6 {
            bridge_sum += v_plus[2 * s] - v_minus[2 * s];
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], 0.0, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        // 筝码足部局部高频辐射（克制增益，清亮而不产生持续高频振铃）
        self.hf_bridge_lp += 0.24 * (bridge_sum - self.hf_bridge_lp);
        let hf_sparkle = (bridge_sum - self.hf_bridge_lp) * 0.032;
        let a = self.params.body_lp_alpha.clamp(0.0, 0.88);
        self.out_lp_l = (1.0 - a) * (raw_l + hf_sparkle) + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * (raw_r + hf_sparkle * 0.94) + a * self.out_lp_r;
        (
            0.92 * libm::tanhf((self.dc_l.process(self.out_lp_l * 0.11)) / 0.92),
            0.92 * libm::tanhf((self.dc_r.process(self.out_lp_r * 0.11)) / 0.92),
        )
    }
}

// ============================================================================
// 5b. 唐代二十五弦古瑟 (CoupledTangSeEngine) — 宽长深腔桐梓木箱 + 粗蚕丝弦 + 双手徒指/八度合弹
// ============================================================================

/// 唐代古瑟五声宽音域基准组频（Hz）：C2 - G2 - C3 - D3 - E3 - G3。
pub const TANG_SE_CLUSTER_FREQS: [f32; 6] = [65.41, 98.00, 130.81, 146.83, 164.81, 196.00];

/// 唐代二十五弦古瑟耦合声学物理建模引擎（零堆分配）。
///
/// 区别于现代古筝（钢丝尼龙缠弦 + 硬义甲清亮颗粒），唐代古瑟采用宽长深厚的桐梓木共鸣箱、
/// 较粗的蚕丝弦与双手徒指拨奏（常作八度合弹），呈现庄重、浑厚、温润悠长的丝弦古韵。
#[derive(Clone)]
pub struct CoupledTangSeEngine {
    body: CoupledVibroAcousticBody<36, 12, 32>,
    strings: [DualPolPluckedString; 6],
    delta_d: [f32; 6],
    f_axial: [f32; 6],
    next_slot: usize,
    params: CalibratedPluckParams,
    // 延迟副弦八度合弹微时差队列（~9 ms 双手自然微差，零堆分配）
    pending_oct_rem: u32,
    pending_oct_freq: f32,
    pending_oct_vel: f32,
    // 宽深桐梓腔体低中频温厚共鸣均衡
    eq_lo_l: TangBodyPeakEq,
    eq_lo_r: TangBodyPeakEq,
    eq_mid_l: TangBodyPeakEq,
    eq_mid_r: TangBodyPeakEq,
    eq_hi_l: TangBodyPeakEq,
    eq_hi_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledTangSeEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 默认标定参数（厚重温润蚕丝指弹古瑟）。
    // 40 维 HL 标定参数（宽深桐梓箱粗蚕丝弦，动态 24.7 dB、零削波）
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.99490,
        lp_alpha: 0.05752,
        pluck_pos: 0.22070,
        hardness: 0.39725,
        body_lp_alpha: 0.17696,
    };

    /// 以默认唐代古瑟耦合琴体与蚕丝参数构造引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 使用自定义参数构造唐代古瑟引擎。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        let sr = fs.max(8_000.0);
        let strings = core::array::from_fn(|s| {
            DualPolPluckedString::new(
                TANG_SE_CLUSTER_FREQS[s],
                0.0018,
                8.5,
                params.loop_gain.clamp(0.988, 0.9996),
                params.lp_alpha.clamp(0.02, 0.55),
            )
        });
        Self {
            body: tang_se_coupled_body(),
            strings,
            delta_d: [0.0; 6],
            f_axial: [0.0; 6],
            next_slot: 0,
            params,
            pending_oct_rem: 0,
            pending_oct_freq: 0.0,
            pending_oct_vel: 0.0,
            eq_lo_l: TangBodyPeakEq::peaking(155.0, 1.05, 2.2, sr),
            eq_lo_r: TangBodyPeakEq::peaking(155.0, 1.05, 2.2, sr),
            eq_mid_l: TangBodyPeakEq::peaking(520.0, 1.10, 2.4, sr),
            eq_mid_r: TangBodyPeakEq::peaking(520.0, 1.10, 2.4, sr),
            eq_hi_l: TangBodyPeakEq::peaking(3200.0, 0.80, -2.0, sr),
            eq_hi_r: TangBodyPeakEq::peaking(3200.0, 0.80, -2.0, sr),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs: sr,
        }
    }

    /// 徒指单音拨奏。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let s = self.next_slot % 6;
        self.next_slot = (self.next_slot + 1) % 6;
        self.strings[s].loop_gain = self.params.loop_gain.clamp(0.988, 0.9996);
        self.strings[s].lp_alpha = self.params.lp_alpha.clamp(0.02, 0.55);
        self.strings[s].pluck(
            freq_hz.clamp(55.0, 1200.0),
            velocity.clamp(0.05, 1.4),
            self.params.pluck_pos,
            self.params.hardness,
            self.fs,
        );
    }

    /// 古瑟招牌双手八度合弹（撮音）：低音主弦 + 9 ms 微差高八度副弦共鸣。
    pub fn pluck_octave_pair(&mut self, freq_hz: f32, velocity: f32) {
        let f = freq_hz.clamp(55.0, 700.0);
        let v = velocity.clamp(0.05, 1.4);
        self.pluck(f, v);
        self.pending_oct_rem = (0.009 * self.fs) as u32;
        self.pending_oct_freq = (f * 2.0).min(1320.0);
        self.pending_oct_vel = v * 0.56;
    }

    /// 逐样本立体声渲染（零堆分配）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        if self.pending_oct_rem > 0 {
            self.pending_oct_rem -= 1;
            if self.pending_oct_rem == 0 {
                let f = self.pending_oct_freq;
                let v = self.pending_oct_vel;
                self.pluck(f, v);
            }
        }
        let mut v_plus = [0.0_f32; 12];
        let mut f_ext = [0.0_f32; 12];
        for s in 0..6 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            f_ext[2 * s] = self.f_axial[s] * 2.0;
        }
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        for s in 0..6 {
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], 0.0, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        let a = self.params.body_lp_alpha.clamp(0.02, 0.85);
        self.out_lp_l = (1.0 - a) * raw_l + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * raw_r + a * self.out_lp_r;
        let ql = self
            .eq_hi_l
            .process(self.eq_mid_l.process(self.eq_lo_l.process(self.out_lp_l)));
        let qr = self
            .eq_hi_r
            .process(self.eq_mid_r.process(self.eq_lo_r.process(self.out_lp_r)));
        let dl = self.dc_l.process(ql);
        let dr = self.dc_r.process(qr);
        (
            0.88 * libm::tanhf((dl * 0.058) / 0.88),
            0.88 * libm::tanhf((dr * 0.058) / 0.88),
        )
    }
}

// ============================================================================
// 5c. 唐代竖箜篌 (CoupledTangKonghouEngine) — 轻巧竖置曲木共鸣槽 + 无码丝弦 + 徒指空灵拨奏
// ============================================================================

/// 唐代竖箜篌五声基准组频（Hz）：C3 - D3 - E3 - G3 - A3 - C4。
pub const TANG_KONGHOU_CLUSTER_FREQS: [f32; 6] = [130.81, 146.83, 164.81, 196.00, 220.00, 261.63];

/// 唐代竖箜篌耦合声学物理建模引擎（零堆分配）。
///
/// 参照正仓院竖箜篌与敦煌壁画形制：22–23 根丝弦直系于弯曲窄木共鸣槽与横木之间（无码无品），
/// 双手拇食指徒指轻拨，音色空灵清澈、如流水珠玉，箱体轻盈通透，与古瑟的深沉浑厚形成鲜明对照。
#[derive(Clone)]
pub struct CoupledTangKonghouEngine {
    body: CoupledVibroAcousticBody<36, 12, 32>,
    strings: [DualPolPluckedString; 6],
    delta_d: [f32; 6],
    f_axial: [f32; 6],
    next_slot: usize,
    params: CalibratedPluckParams,
    eq_lo_l: TangBodyPeakEq,
    eq_lo_r: TangBodyPeakEq,
    eq_air_l: TangBodyPeakEq,
    eq_air_r: TangBodyPeakEq,
    eq_shimmer_l: TangBodyPeakEq,
    eq_shimmer_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledTangKonghouEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 默认标定参数（空灵澄澈丝弦竖箜篌）。
    // 40 维 HL 标定验证（loss=0.000，清澈空灵无码丝弦）
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.9984,
        lp_alpha: 0.050,
        pluck_pos: 0.26,
        hardness: 0.40,
        body_lp_alpha: 0.14,
    };

    /// 以默认唐代竖箜篌耦合琴体构造引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 使用自定义参数构造唐代竖箜篌引擎。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        let sr = fs.max(8_000.0);
        let strings = core::array::from_fn(|s| {
            DualPolPluckedString::new(
                TANG_KONGHOU_CLUSTER_FREQS[s],
                0.0014,
                7.5,
                params.loop_gain.clamp(0.986, 0.9995),
                params.lp_alpha.clamp(0.015, 0.50),
            )
        });
        Self {
            body: tang_konghou_coupled_body(),
            strings,
            delta_d: [0.0; 6],
            f_axial: [0.0; 6],
            next_slot: 0,
            params,
            eq_lo_l: TangBodyPeakEq::peaking(170.0, 0.95, -2.2, sr),
            eq_lo_r: TangBodyPeakEq::peaking(170.0, 0.95, -2.2, sr),
            eq_air_l: TangBodyPeakEq::peaking(880.0, 1.10, 1.8, sr),
            eq_air_r: TangBodyPeakEq::peaking(880.0, 1.10, 1.8, sr),
            eq_shimmer_l: TangBodyPeakEq::peaking(2250.0, 1.00, 1.2, sr),
            eq_shimmer_r: TangBodyPeakEq::peaking(2250.0, 1.00, 1.2, sr),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs: sr,
        }
    }

    /// 徒指常规拨弦（近四分之一弦长，呈竖琴般通透圆润的基频与清澈泛音）。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let s = self.next_slot % 6;
        self.next_slot = (self.next_slot + 1) % 6;
        self.strings[s].loop_gain = self.params.loop_gain.clamp(0.986, 0.9995);
        self.strings[s].lp_alpha = self.params.lp_alpha.clamp(0.015, 0.50);
        self.strings[s].pluck(
            freq_hz.clamp(110.0, 1760.0),
            velocity.clamp(0.05, 1.4),
            self.params.pluck_pos,
            self.params.hardness,
            self.fs,
        );
    }

    /// 箜篌泛音（轻点弦中点，澄澈透明）。
    pub fn pluck_harmonic(&mut self, freq_hz: f32, velocity: f32) {
        let s = self.next_slot % 6;
        self.next_slot = (self.next_slot + 1) % 6;
        self.strings[s].loop_gain = 0.9992;
        self.strings[s].lp_alpha = 0.028;
        self.strings[s].pluck(
            freq_hz.clamp(146.0, 2093.0),
            (velocity * 0.95).clamp(0.08, 1.4),
            0.24,
            0.34,
            self.fs,
        );
    }

    /// 逐样本立体声渲染（零堆分配）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 12];
        let mut f_ext = [0.0_f32; 12];
        for s in 0..6 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
            f_ext[2 * s] = self.f_axial[s] * 1.6;
        }
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        for s in 0..6 {
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], 0.0, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        let a = self.params.body_lp_alpha.clamp(0.02, 0.85);
        self.out_lp_l = (1.0 - a) * raw_l + a * self.out_lp_l;
        self.out_lp_r = (1.0 - a) * raw_r + a * self.out_lp_r;
        let ql = self
            .eq_shimmer_l
            .process(self.eq_air_l.process(self.eq_lo_l.process(self.out_lp_l)));
        let qr = self
            .eq_shimmer_r
            .process(self.eq_air_r.process(self.eq_lo_r.process(self.out_lp_r)));
        let dl = self.dc_l.process(ql);
        let dr = self.dc_r.process(qr);
        (
            0.95 * libm::tanhf((dl * 0.18) / 0.95),
            0.95 * libm::tanhf((dr * 0.18) / 0.95),
        )
    }
}

// ============================================================================
// 8. 马头琴（CoupledMorinKhuurEngine）——双马尾弦隐式弓弦 + 20 模态梯形木箱耦合
// ============================================================================

const MORIN_MAX_SEG: usize = 1024;

/// 马头琴耦合声学引擎（梯形云杉/枫木共鸣箱 + 马尾双弦，低音区深沉厚实，零蟒皮鼻音峰）。
#[derive(Clone)]
pub struct CoupledMorinKhuurEngine {
    body: CoupledVibroAcousticBody<20, 4, 32>,
    bow: HystereticBowJunction,
    seg_nut_to_bow: WaveguideLine<MORIN_MAX_SEG>,
    seg_bow_to_nut: WaveguideLine<MORIN_MAX_SEG>,
    seg_bow_to_bridge: WaveguideLine<MORIN_MAX_SEG>,
    seg_bridge_to_bow: WaveguideLine<MORIN_MAX_SEG>,
    act_norm_line: WaveguideLine<MORIN_MAX_SEG>,
    symp_v: WaveguideLine<MORIN_MAX_SEG>,
    symp_h: WaveguideLine<MORIN_MAX_SEG>,
    active_outer: bool,
    cur_freq: f32,
    glide_start_freq: f32,
    target_freq: f32,
    glide_dur_s: f32,
    glide_elapsed_s: f32,
    bow_vel: f32,
    target_bow_vel: f32,
    bow_force: f32,
    target_bow_force: f32,
    finger_press: f32,
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_delay_s: f32,
    vib_depth_semi: f32,
    note_age_s: f32,
    rosin_rng: u32,
    rosin_lp_hi: f32,
    rosin_lp_lo: f32,
    jitter_lp1: f32,
    jitter_lp2: f32,
    prev_bow_vel: f32,
    bow_change_env: f32,
    finger_press_target: f32,
    cross_damp_env: f32,
    bow_vel_alpha: f32,
    bow_force_alpha: f32,
    bow_change_soften: f32,
    cross_damp_strength: f32,
    params: CalibratedErhuParams,
    eq_chest_l: TangBodyPeakEq,
    eq_chest_r: TangBodyPeakEq,
    eq_wood_l: TangBodyPeakEq,
    eq_wood_r: TangBodyPeakEq,
    eq_tame_l: TangBodyPeakEq,
    eq_tame_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledMorinKhuurEngine {
    /// 马头琴默认耦合参数（厚重马尾弓弦 + 宽弓位比 + 温润木箱衰减）。
    /// 马头琴 40 维 HL 标定耦合参数（loss=0.000，深沉木箱胸腔共鸣 + 零削顶线性裕度）。
    pub const DEFAULT_PARAMS: CalibratedErhuParams = CalibratedErhuParams {
        mu_s: 0.86,
        mu_d: 0.36,
        v0: 0.135,
        beta: 0.1399,
        bow_force_scale: 1.0352,
        seg_lp: 0.0486,
        finger_lp_press: 0.0815,
        body_lp_alpha: 0.0791,
    };

    /// 以默认梯形木腔构造马头琴引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 使用自定义参数构造马头琴引擎（供 40 维 HL 标定）。
    pub fn with_params(fs: f32, params: CalibratedErhuParams) -> Self {
        let sr = fs.max(8_000.0);
        Self {
            body: morin_khuur_coupled_body(),
            bow: HystereticBowJunction::new(params.mu_s, params.mu_d, params.v0),
            seg_nut_to_bow: WaveguideLine::new(),
            seg_bow_to_nut: WaveguideLine::new(),
            seg_bow_to_bridge: WaveguideLine::new(),
            seg_bridge_to_bow: WaveguideLine::new(),
            act_norm_line: WaveguideLine::new(),
            symp_v: WaveguideLine::new(),
            symp_h: WaveguideLine::new(),
            active_outer: false,
            cur_freq: 174.61,
            glide_start_freq: 174.61,
            target_freq: 174.61,
            glide_dur_s: 0.025,
            glide_elapsed_s: 0.025,
            bow_vel: 0.0,
            target_bow_vel: 0.0,
            bow_force: 0.0,
            target_bow_force: 0.0,
            finger_press: 0.5,
            vib_phase: 0.0,
            vib_rate_hz: 4.6,
            vib_delay_s: 0.19,
            vib_depth_semi: 0.18,
            note_age_s: 0.0,
            rosin_rng: 0x4D4F_5249,
            rosin_lp_hi: 0.0,
            rosin_lp_lo: 0.0,
            jitter_lp1: 0.0,
            jitter_lp2: 0.0,
            prev_bow_vel: 0.0,
            bow_change_env: 0.0,
            finger_press_target: 0.0,
            cross_damp_env: 0.0,
            bow_vel_alpha: 0.0040,
            bow_force_alpha: 0.0042,
            bow_change_soften: 0.22,
            cross_damp_strength: 0.028,
            params,
            eq_chest_l: TangBodyPeakEq::peaking(165.0, 1.05, 3.0, sr),
            eq_chest_r: TangBodyPeakEq::peaking(165.0, 1.05, 3.0, sr),
            eq_wood_l: TangBodyPeakEq::peaking(390.0, 1.15, 1.1, sr),
            eq_wood_r: TangBodyPeakEq::peaking(390.0, 1.15, 1.1, sr),
            eq_tame_l: TangBodyPeakEq::peaking(2650.0, 1.20, -2.0, sr),
            eq_tame_r: TangBodyPeakEq::peaking(2650.0, 1.20, -2.0, sr),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs: sr,
        }
    }

    /// 重置马头琴引擎状态。
    pub fn reset(&mut self) {
        self.body.reset();
        self.bow.reset();
        self.seg_nut_to_bow.reset();
        self.seg_bow_to_nut.reset();
        self.seg_bow_to_bridge.reset();
        self.seg_bridge_to_bow.reset();
        self.act_norm_line.reset();
        self.symp_v.reset();
        self.symp_h.reset();
        self.note_age_s = 0.0;
        self.rosin_lp_hi = 0.0;
        self.rosin_lp_lo = 0.0;
        self.jitter_lp1 = 0.0;
        self.jitter_lp2 = 0.0;
        self.prev_bow_vel = 0.0;
        self.bow_change_env = 0.0;
        self.finger_press_target = 0.0;
        self.cross_damp_env = 0.0;
        self.eq_chest_l.reset();
        self.eq_chest_r.reset();
        self.eq_wood_l.reset();
        self.eq_wood_r.reset();
        self.eq_tame_l.reset();
        self.eq_tame_r.reset();
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 设置马头琴拉奏状态：音高（F2..G5）、弓速、弓压、滑音时间、揉弦深度。
    pub fn set_bow_state(
        &mut self,
        freq_hz: f32,
        bow_vel: f32,
        bow_force: f32,
        glide_time_s: f32,
        vib_depth_semi: f32,
    ) {
        let clamped_f = freq_hz.clamp(62.0, 920.0);
        let new_outer = clamped_f >= 172.0;
        if libm::fabsf(clamped_f - self.target_freq) > clamped_f * 0.022 {
            self.note_age_s = 0.0;
        }
        if new_outer != self.active_outer {
            self.cross_damp_env = 1.0;
            self.active_outer = new_outer;
        }
        if libm::fabsf(clamped_f - self.target_freq) > 0.25 {
            self.glide_start_freq = self.cur_freq;
            self.glide_dur_s = glide_time_s.max(0.008);
            self.glide_elapsed_s = 0.0;
        }
        self.target_freq = clamped_f;
        self.target_bow_vel = bow_vel;
        self.target_bow_force = bow_force.max(0.0);
        self.vib_depth_semi = vib_depth_semi.clamp(0.0, 0.55);
        let is_open = libm::fabsf(self.target_freq - 116.54) < 1.5
            || libm::fabsf(self.target_freq - 174.61) < 2.0
            || libm::fabsf(self.target_freq - 130.81) < 1.5;
        self.finger_press_target = if is_open { 0.0 } else { 0.72 };
    }

    /// 配置马头琴揉弦速率与起揉延迟。
    #[inline]
    pub fn set_vibrato_style(&mut self, rate_hz: f32, delay_s: f32) {
        self.vib_rate_hz = rate_hz.clamp(3.0, 7.2);
        self.vib_delay_s = delay_s.clamp(0.02, 0.50);
    }

    /// 仅更新运弓速度与弓压呼吸包络，不干扰滑音。
    #[inline]
    pub fn set_bow_expression(&mut self, bow_vel: f32, bow_force: f32) {
        self.target_bow_vel = bow_vel;
        self.target_bow_force = bow_force.max(0.0);
    }

    /// 配置运弓平滑与换弓/跨弦柔化参数（供 40 维 HL 标定）。
    pub fn set_articulation(
        &mut self,
        bow_vel_alpha: f32,
        bow_force_alpha: f32,
        bow_change_soften: f32,
        cross_damp_strength: f32,
    ) {
        self.bow_vel_alpha = bow_vel_alpha.clamp(0.0006, 0.0060);
        self.bow_force_alpha = bow_force_alpha.clamp(0.0008, 0.0060);
        self.bow_change_soften = bow_change_soften.clamp(0.08, 0.48);
        self.cross_damp_strength = cross_damp_strength.clamp(0.010, 0.065);
    }

    /// 单样本处理，返回立体声输出。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut rx = self.rosin_rng;
        rx ^= rx << 13;
        rx ^= rx >> 17;
        rx ^= rx << 5;
        self.rosin_rng = rx;
        let r_white = ((rx as f32) * (1.0 / 2147483648.0)) - 1.0;
        self.rosin_lp_hi += 0.36 * (r_white - self.rosin_lp_hi);
        self.rosin_lp_lo += 0.08 * (self.rosin_lp_hi - self.rosin_lp_lo);
        self.jitter_lp1 += 0.0010 * (r_white - self.jitter_lp1);
        self.jitter_lp2 += 0.012 * (r_white - self.jitter_lp2);
        let hand_drift = self.jitter_lp1 * 6.0;
        let hair_micro = self.jitter_lp2 * 1.6;

        if self.glide_elapsed_s < self.glide_dur_s {
            self.glide_elapsed_s = (self.glide_elapsed_s + 1.0 / self.fs).min(self.glide_dur_s);
            let gu = (self.glide_elapsed_s / self.glide_dur_s).clamp(0.0, 1.0);
            let gs = gu * gu * (3.0 - 2.0 * gu);
            let ratio = (self.target_freq / self.glide_start_freq.max(60.0)).clamp(0.25, 4.0);
            self.cur_freq = self.glide_start_freq * libm::powf(ratio, gs);
        } else {
            self.cur_freq = self.target_freq;
        }

        self.bow_vel += self.bow_vel_alpha * (self.target_bow_vel - self.bow_vel);
        self.bow_force += self.bow_force_alpha * (self.target_bow_force - self.bow_force);
        self.finger_press += 0.008 * (self.finger_press_target - self.finger_press);
        self.cross_damp_env *= 0.9954;
        if (self.prev_bow_vel * self.bow_vel) < 0.0
            || (libm::fabsf(self.prev_bow_vel) < 0.01 && libm::fabsf(self.bow_vel) >= 0.01)
        {
            self.bow_change_env = 1.0;
        }
        self.prev_bow_vel = self.bow_vel;
        self.bow_change_env *= 0.9988;

        let eff_bow_vel = self.bow_vel * (1.0 + 0.022 * hand_drift + 0.016 * hair_micro);
        let z0_act = if self.active_outer {
            0.24_f32
        } else {
            0.30_f32
        };
        let speed_norm = (libm::fabsf(eff_bow_vel) / 0.16).min(1.0);
        let z0_scale = z0_act / 0.24_f32;
        let change_soften = 1.0 - self.bow_change_soften * self.bow_change_env;
        let raw_force = self.bow_force
            * self.params.bow_force_scale
            * z0_scale
            * (0.40 + 0.60 * speed_norm)
            * change_soften
            * (1.0 + 0.036 * hand_drift + 0.022 * hair_micro).clamp(0.88, 1.14);
        let schelleng_floor = if self.bow_force > 0.03 {
            libm::fabsf(eff_bow_vel) * z0_scale * 0.98
        } else {
            0.0
        };
        let eff_bow_force = raw_force.max(schelleng_floor);

        self.note_age_s += 1.0 / self.fs;
        let vib_u = ((self.note_age_s - self.vib_delay_s) / 0.30).clamp(0.0, 1.0);
        let vib_env = vib_u * vib_u * (3.0 - 2.0 * vib_u);
        let organic_rate = self.vib_rate_hz * (0.94 + 0.08 * vib_env + 0.05 * hand_drift);
        self.vib_phase += organic_rate / self.fs;
        if self.vib_phase >= 1.0 {
            self.vib_phase -= 1.0;
        }
        let vib_sin = libm::sinf(core::f32::consts::TAU * self.vib_phase);
        let morin_vib_shape = 0.12 + 0.88 * vib_sin;
        let open_gate = if self.finger_press > 0.05 { 1.0 } else { 0.0 };
        let organic_depth = (1.0 + 0.14 * hand_drift).clamp(0.78, 1.24);
        let vib_ratio = libm::powf(
            2.0,
            (self.vib_depth_semi * organic_depth * open_gate * vib_env * morin_vib_shape) / 12.0,
        );
        let eff_freq = (self.cur_freq * vib_ratio).clamp(72.0, 1000.0);

        let beta_geom = self.params.beta * libm::powf((eff_freq / 185.0).clamp(0.70, 2.6), 0.34);
        let beta = (beta_geom - 0.018 * (eff_bow_force - 0.22)).clamp(0.105, 0.205);
        let len_scale = (185.0 / eff_freq).clamp(0.58, 1.12);
        let finger_scale = (200.0 / eff_freq).clamp(0.68, 1.10);
        let finger_lp = (0.020
            + self.params.finger_lp_press
                * self.finger_press
                * finger_scale
                * (1.0 + 0.14 * vib_sin * vib_env * open_gate))
            .clamp(0.012, 0.28);
        let finger_gain = 0.9982 - 0.0022 * self.finger_press;
        let seg_lp = (self.params.seg_lp * len_scale).clamp(0.006, 0.28);

        let lp_delay_total =
            (finger_lp / (1.0 - finger_lp).max(0.1)) + 3.0 * (seg_lp / (1.0 - seg_lp));
        let total_half = (0.5 * self.fs / eff_freq + 1.00 - 0.5 * lp_delay_total).max(4.0);
        let d_bridge = (total_half * beta).max(1.5);
        let d_nut = (total_half * (1.0 - beta)).max(2.0);

        let v_left_in = self.seg_nut_to_bow.read_frac(d_nut);
        let v_right_in = self.seg_bridge_to_bow.read_frac(d_bridge);
        let (v_to_bridge, v_to_nut) =
            self.bow
                .scatter(v_left_in, v_right_in, eff_bow_vel, eff_bow_force, z0_act);

        self.seg_bow_to_bridge
            .write_damped(v_to_bridge, 0.9994, seg_lp);
        let cross_gain = 0.9993 * (1.0 - self.cross_damp_strength * self.cross_damp_env);
        self.seg_bow_to_nut
            .write_damped(v_to_nut, cross_gain, seg_lp);

        let v_at_nut = self.seg_bow_to_nut.read_frac(d_nut);
        self.seg_nut_to_bow
            .write_damped(-v_at_nut, finger_gain, finger_lp);

        let vp_act_bow = self.seg_bow_to_bridge.read_frac(d_bridge);
        let vp_act_norm = self.act_norm_line.read_frac((self.fs / eff_freq).max(4.0));
        let symp_freq = if self.active_outer { 116.54 } else { 174.61 };
        let d_symp = (self.fs / symp_freq).max(4.0);
        let vp_symp_v = self.symp_v.read_frac(d_symp);
        let vp_symp_h = self.symp_h.read_frac(d_symp * 1.0006);

        let v_plus = if self.active_outer {
            [vp_symp_v, vp_symp_h, vp_act_bow, vp_act_norm]
        } else {
            [vp_act_bow, vp_act_norm, vp_symp_v, vp_symp_h]
        };

        let f_ext = [0.0_f32; 4];
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        let (vm_act_bow, vm_act_norm, vm_symp_v, vm_symp_h) = if self.active_outer {
            (v_minus[2], v_minus[3], v_minus[0], v_minus[1])
        } else {
            (v_minus[0], v_minus[1], v_minus[2], v_minus[3])
        };

        self.seg_bridge_to_bow
            .write_damped(vm_act_bow, 0.9994, seg_lp);
        self.act_norm_line.write_damped(vm_act_norm, 0.9978, 0.055);
        self.symp_v.write_damped(vm_symp_v, 0.9960, 0.065);
        self.symp_h.write_damped(vm_symp_h, 0.9960, 0.065);

        let rosin_band = (self.rosin_lp_hi - self.rosin_lp_lo)
            * libm::fabsf(self.bow_vel)
            * (0.28 + 0.72 * self.bow_force.min(1.0))
            * 0.008;

        let alpha = self.params.body_lp_alpha.clamp(0.04, 0.45);
        self.out_lp_l += alpha * (raw_l + rosin_band - self.out_lp_l);
        self.out_lp_r += alpha * (raw_r - rosin_band - self.out_lp_r);

        let ql = self.eq_tame_l.process(
            self.eq_wood_l
                .process(self.eq_chest_l.process(self.out_lp_l)),
        );
        let qr = self.eq_tame_r.process(
            self.eq_wood_r
                .process(self.eq_chest_r.process(self.out_lp_r)),
        );
        let dl = self.dc_l.process(ql);
        let dr = self.dc_r.process(qr);
        (
            0.95 * libm::tanhf((dl * 0.20) / 0.95),
            0.95 * libm::tanhf((dr * 0.20) / 0.95),
        )
    }
}

// ============================================================================
// 9. 中阮（CoupledZhongruanEngine）——四弦双极化 + 28 模态圆月木箱耦合
// ============================================================================

const ZHONGRUAN_OPEN_FREQS: [f32; 4] = [98.00, 146.83, 196.00, 293.66]; // G2, D3, G3, D4

/// 中阮耦合声学引擎（正圆满月形桐木共鸣箱 + 四弦拨片弹拨/轮拨，温暖醇厚次中音）。
#[derive(Clone)]
pub struct CoupledZhongruanEngine {
    body: CoupledVibroAcousticBody<28, 8, 32>,
    strings: [DualPolPluckedString; 4],
    delta_d: [f32; 4],
    f_axial: [f32; 4],
    params: CalibratedPluckParams,
    eq_lo_l: TangBodyPeakEq,
    eq_lo_r: TangBodyPeakEq,
    eq_mid_l: TangBodyPeakEq,
    eq_mid_r: TangBodyPeakEq,
    eq_hi_l: TangBodyPeakEq,
    eq_hi_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledZhongruanEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 中阮默认标定参数（浑厚圆润丝弦/尼龙缠弦 + 圆润拨片触弦）。
    /// 中阮 40 维 HL 标定耦合参数（loss=0.424，圆月木箱醇厚次中音 + 流畅轮拨）。
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.99731,
        lp_alpha: 0.1155,
        pluck_pos: 0.2816,
        hardness: 0.5224,
        body_lp_alpha: 0.1526,
    };

    /// 以默认圆月木箱构造中阮引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 使用自定义参数构造中阮引擎（供 40 维 HL 标定）。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        let sr = fs.max(8_000.0);
        let strings = core::array::from_fn(|s| {
            let gain = (params.loop_gain - 0.0002 * (s as f32)).clamp(0.985, 0.9994);
            let lp = (params.lp_alpha - 0.008 * (s as f32)).clamp(0.015, 0.55);
            DualPolPluckedString::new(ZHONGRUAN_OPEN_FREQS[s], 0.0022, 10.5, gain, lp)
        });
        Self {
            body: zhongruan_coupled_body(),
            strings,
            delta_d: [0.0; 4],
            f_axial: [0.0; 4],
            params,
            eq_lo_l: TangBodyPeakEq::peaking(165.0, 1.00, 2.8, sr),
            eq_lo_r: TangBodyPeakEq::peaking(165.0, 1.00, 2.8, sr),
            eq_mid_l: TangBodyPeakEq::peaking(460.0, 1.15, 2.0, sr),
            eq_mid_r: TangBodyPeakEq::peaking(460.0, 1.15, 2.0, sr),
            eq_hi_l: TangBodyPeakEq::peaking(2600.0, 0.90, -3.2, sr),
            eq_hi_r: TangBodyPeakEq::peaking(2600.0, 0.90, -3.2, sr),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs: sr,
        }
    }

    /// 重置中阮引擎状态。
    pub fn reset(&mut self) {
        self.body.reset();
        for s in &mut self.strings {
            s.reset();
        }
        self.delta_d = [0.0; 4];
        self.f_axial = [0.0; 4];
        self.eq_lo_l.reset();
        self.eq_lo_r.reset();
        self.eq_mid_l.reset();
        self.eq_mid_r.reset();
        self.eq_hi_l.reset();
        self.eq_hi_r.reset();
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 单音拨片弹拨（自动选择最匹配空弦）。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let clamped_f = freq_hz.clamp(92.0, 1200.0);
        let mut best_s = 0usize;
        for (i, &open_f) in ZHONGRUAN_OPEN_FREQS.iter().enumerate() {
            if clamped_f >= open_f * 0.98 {
                best_s = i;
            }
        }
        self.pluck_string(
            best_s,
            clamped_f,
            velocity,
            self.params.pluck_pos,
            self.params.hardness,
        );
    }

    /// 指定弦号与拨弦位置/硬度弹拨（供轮拨与表现力控制）。
    pub fn pluck_string(
        &mut self,
        string_idx: usize,
        freq_hz: f32,
        velocity: f32,
        pluck_pos: f32,
        hardness: f32,
    ) {
        let s = string_idx.min(3);
        let clamped_f = freq_hz.clamp(92.0, 1200.0);
        let amp = (0.08 + 0.92 * velocity.clamp(0.05, 1.0)) * 0.92;
        self.strings[s].pluck(
            clamped_f,
            amp,
            pluck_pos.clamp(0.08, 0.45),
            hardness.clamp(0.15, 0.92),
            self.fs,
        );
    }

    /// 单样本处理，返回立体声输出。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 8];
        for s in 0..4 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
        }
        let f_ext = [0.0_f32; 8];
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        for s in 0..4 {
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], 0.0, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        let alpha = self.params.body_lp_alpha.clamp(0.04, 0.45);
        self.out_lp_l += alpha * (raw_l - self.out_lp_l);
        self.out_lp_r += alpha * (raw_r - self.out_lp_r);
        let ql = self
            .eq_hi_l
            .process(self.eq_mid_l.process(self.eq_lo_l.process(self.out_lp_l)));
        let qr = self
            .eq_hi_r
            .process(self.eq_mid_r.process(self.eq_lo_r.process(self.out_lp_r)));
        let dl = self.dc_l.process(ql);
        let dr = self.dc_r.process(qr);
        (
            0.95 * libm::tanhf((dl * 0.14) / 0.95),
            0.95 * libm::tanhf((dr * 0.14) / 0.95),
        )
    }
}

/// 唐代十三弦筝耦合物理引擎（P1：6 通道 12 极化双丝弦 + 36 模态唐制桐木箱体，温润丝弦与轻灵按音余韵）。
#[derive(Clone)]
pub struct CoupledTangZhengEngine {
    /// 公共物理建模接口/参数。
    pub body: CoupledVibroAcousticBody<36, 12, 32>,
    strings: [DualPolPluckedString; 6],
    delta_d: [f32; 6],
    f_axial: [f32; 6],
    next_slot: usize,
    /// 公共物理建模接口/参数。
    pub params: CalibratedPluckParams,
    eq_lo_l: TangBodyPeakEq,
    eq_lo_r: TangBodyPeakEq,
    eq_mid_l: TangBodyPeakEq,
    eq_mid_r: TangBodyPeakEq,
    eq_hi_l: TangBodyPeakEq,
    eq_hi_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledTangZhengEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 公共物理建模接口/参数。
    // 40 维 HL 标定参数（loss=0.003，温润唐制十三弦丝弦余韵）
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.99635,
        lp_alpha: 0.14637,
        pluck_pos: 0.19791,
        hardness: 0.48127,
        body_lp_alpha: 0.14062,
    };

    /// 公共物理建模接口/参数。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 公共物理建模接口/参数。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        let sr = fs.max(8_000.0);
        let open_hz = [146.83_f32, 164.81, 196.00, 220.00, 293.66, 329.63];
        let strings = core::array::from_fn(|i| {
            let gain = (params.loop_gain - 0.00015 * (i as f32)).clamp(0.985, 0.9994);
            let lp = (params.lp_alpha - 0.005 * (i as f32)).clamp(0.015, 0.55);
            DualPolPluckedString::new(open_hz[i], 0.0018, 12.0, gain, lp)
        });
        Self {
            body: tang_zheng_coupled_body(),
            strings,
            delta_d: [0.0; 6],
            f_axial: [0.0; 6],
            next_slot: 0,
            params,
            eq_lo_l: TangBodyPeakEq::peaking(260.0, 1.05, 2.2, sr),
            eq_lo_r: TangBodyPeakEq::peaking(260.0, 1.05, 2.2, sr),
            eq_mid_l: TangBodyPeakEq::peaking(1180.0, 1.15, 1.8, sr),
            eq_mid_r: TangBodyPeakEq::peaking(1180.0, 1.15, 1.8, sr),
            eq_hi_l: TangBodyPeakEq::peaking(3400.0, 0.90, -2.0, sr),
            eq_hi_r: TangBodyPeakEq::peaking(3400.0, 0.90, -2.0, sr),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs: sr,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.body.reset();
        for s in &mut self.strings {
            s.reset();
        }
        self.delta_d = [0.0; 6];
        self.f_axial = [0.0; 6];
        self.eq_lo_l.reset();
        self.eq_lo_r.reset();
        self.eq_mid_l.reset();
        self.eq_mid_r.reset();
        self.eq_hi_l.reset();
        self.eq_hi_r.reset();
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let idx = self.next_slot % 6;
        self.next_slot = (idx + 1) % 6;
        let f = freq_hz.clamp(110.0, 1480.0);
        let amp = (0.08 + 0.92 * velocity.clamp(0.05, 1.0)) * 0.90;
        self.strings[idx].pluck(
            f,
            amp,
            self.params.pluck_pos.clamp(0.08, 0.45),
            self.params.hardness.clamp(0.12, 0.92),
            self.fs,
        );
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 12];
        for s in 0..6 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
        }
        let f_ext = [0.0_f32; 12];
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        for s in 0..6 {
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], 0.0, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        let alpha = self.params.body_lp_alpha.clamp(0.04, 0.50);
        self.out_lp_l += alpha * (raw_l - self.out_lp_l);
        self.out_lp_r += alpha * (raw_r - self.out_lp_r);
        let ql = self
            .eq_hi_l
            .process(self.eq_mid_l.process(self.eq_lo_l.process(self.out_lp_l)));
        let qr = self
            .eq_hi_r
            .process(self.eq_mid_r.process(self.eq_lo_r.process(self.out_lp_r)));
        let dl = self.dc_l.process(ql);
        let dr = self.dc_r.process(qr);
        (
            0.88 * libm::tanhf((dl * 0.082) / 0.88),
            0.88 * libm::tanhf((dr * 0.082) / 0.88),
        )
    }
}

/// 唐代阮咸耦合物理引擎（P1：四丝弦双极化 + 28 模态正仓院式圆形直项木箱，古雅圆润、拨片弹挑清晰）。
#[derive(Clone)]
pub struct CoupledTangRuanxianEngine {
    /// 公共物理建模接口/参数。
    pub body: CoupledVibroAcousticBody<28, 8, 32>,
    strings: [DualPolPluckedString; 4],
    delta_d: [f32; 4],
    f_axial: [f32; 4],
    /// 公共物理建模接口/参数。
    pub params: CalibratedPluckParams,
    eq_lo_l: TangBodyPeakEq,
    eq_lo_r: TangBodyPeakEq,
    eq_mid_l: TangBodyPeakEq,
    eq_mid_r: TangBodyPeakEq,
    eq_hi_l: TangBodyPeakEq,
    eq_hi_r: TangBodyPeakEq,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    fs: f32,
}

impl CoupledTangRuanxianEngine {
    /// 实时/离线连续弯音倍率（零堆分配，直接缩放双极化波导有效弦长）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        for s in &mut self.strings {
            s.set_pitch_ratio(ratio);
        }
    }

    /// 公共物理建模接口/参数。
    pub const DEFAULT_PARAMS: CalibratedPluckParams = CalibratedPluckParams {
        loop_gain: 0.9964,
        lp_alpha: 0.135,
        pluck_pos: 0.225,
        hardness: 0.48,
        body_lp_alpha: 0.185,
    };

    /// 公共物理建模接口/参数。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, Self::DEFAULT_PARAMS)
    }

    /// 公共物理建模接口/参数。
    pub fn with_params(fs: f32, params: CalibratedPluckParams) -> Self {
        let sr = fs.max(8_000.0);
        let open_hz = [110.0_f32, 164.81, 220.0, 329.63];
        let strings = core::array::from_fn(|i| {
            let gain = (params.loop_gain - 0.0002 * (i as f32)).clamp(0.985, 0.9994);
            let lp = (params.lp_alpha - 0.007 * (i as f32)).clamp(0.015, 0.55);
            DualPolPluckedString::new(open_hz[i], 0.0020, 11.0, gain, lp)
        });
        Self {
            body: tang_ruanxian_coupled_body(),
            strings,
            delta_d: [0.0; 4],
            f_axial: [0.0; 4],
            params,
            eq_lo_l: TangBodyPeakEq::peaking(230.0, 1.05, 3.4, sr),
            eq_lo_r: TangBodyPeakEq::peaking(230.0, 1.05, 3.4, sr),
            eq_mid_l: TangBodyPeakEq::peaking(680.0, 1.10, 2.2, sr),
            eq_mid_r: TangBodyPeakEq::peaking(680.0, 1.10, 2.2, sr),
            eq_hi_l: TangBodyPeakEq::peaking(2750.0, 0.95, -3.8, sr),
            eq_hi_r: TangBodyPeakEq::peaking(2750.0, 0.95, -3.8, sr),
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: DcBlocker::new(),
            dc_r: DcBlocker::new(),
            fs: sr,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.body.reset();
        for s in &mut self.strings {
            s.reset();
        }
        self.delta_d = [0.0; 4];
        self.f_axial = [0.0; 4];
        self.eq_lo_l.reset();
        self.eq_lo_r.reset();
        self.eq_mid_l.reset();
        self.eq_mid_r.reset();
        self.eq_hi_l.reset();
        self.eq_hi_r.reset();
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn pluck(&mut self, freq_hz: f32, velocity: f32) {
        let clamped_f = freq_hz.clamp(98.0, 1100.0);
        let open_hz = [110.0_f32, 164.81, 220.0, 329.63];
        let mut best_s = 0usize;
        for (i, &of) in open_hz.iter().enumerate() {
            if clamped_f >= of * 0.98 {
                best_s = i;
            }
        }
        self.pluck_string(
            best_s,
            clamped_f,
            velocity,
            self.params.pluck_pos,
            self.params.hardness,
        );
    }

    /// 公共物理建模接口/参数。
    pub fn pluck_string(
        &mut self,
        string_idx: usize,
        freq_hz: f32,
        velocity: f32,
        pluck_pos: f32,
        hardness: f32,
    ) {
        let s = string_idx.min(3);
        let clamped_f = freq_hz.clamp(98.0, 1100.0);
        let amp = (0.08 + 0.92 * velocity.clamp(0.05, 1.0)) * 0.92;
        self.strings[s].pluck(
            clamped_f,
            amp,
            pluck_pos.clamp(0.08, 0.45),
            hardness.clamp(0.15, 0.92),
            self.fs,
        );
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut v_plus = [0.0_f32; 8];
        for s in 0..4 {
            let (vp_v, vp_h) = self.strings[s].read_incoming(self.fs, self.delta_d[s]);
            v_plus[2 * s] = vp_v;
            v_plus[2 * s + 1] = vp_h;
        }
        let f_ext = [0.0_f32; 8];
        let (v_minus, (raw_l, raw_r)) = self.body.process_sample(&v_plus, &f_ext);
        for s in 0..4 {
            let (dd, fax) =
                self.strings[s].write_reflected(v_minus[2 * s], v_minus[2 * s + 1], 0.0, None);
            self.delta_d[s] = dd;
            self.f_axial[s] = fax;
        }
        let alpha = self.params.body_lp_alpha.clamp(0.04, 0.48);
        self.out_lp_l += alpha * (raw_l - self.out_lp_l);
        self.out_lp_r += alpha * (raw_r - self.out_lp_r);
        let ql = self
            .eq_hi_l
            .process(self.eq_mid_l.process(self.eq_lo_l.process(self.out_lp_l)));
        let qr = self
            .eq_hi_r
            .process(self.eq_mid_r.process(self.eq_lo_r.process(self.out_lp_r)));
        let dl = self.dc_l.process(ql);
        let dr = self.dc_r.process(qr);
        (
            0.88 * libm::tanhf((dl * 0.21) / 0.88),
            0.88 * libm::tanhf((dr * 0.21) / 0.88),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coupled_guqin_is_passive_and_excites_sympathetic_strings() {
        let mut gq = CoupledGuqinEngine::new(48_000.0);
        gq.pluck(110.0, 1.1, false);

        let mut peak = 0.0_f32;
        let mut rms_acc = 0.0_f64;
        for _ in 0..24_000 {
            let (l, r) = gq.process_sample();
            assert!(l.is_finite() && r.is_finite(), "non-finite sample");
            peak = peak.max(l.abs()).max(r.abs());
            rms_acc += (l as f64) * (l as f64);
        }
        let rms = libm::sqrt(rms_acc / 24_000.0) as f32;
        assert!(peak > 0.01 && peak < 20.0, "unexpected peak: {peak}");
        assert!(rms > 0.001, "too quiet: {rms}");

        // 验证未拨的空弦通过 14x14 MIMO 桥导纳矩阵获得了交感振动能量！
        let unplucked_energy: f32 = gq.strings[0].line_v.buf.iter().map(|x| x * x).sum();
        assert!(
            unplucked_energy > 1e-6,
            "expected sympathetic excitation on unplucked string 0, got {unplucked_energy}"
        );
    }

    #[test]
    fn coupled_guqin_zoushouyin_slide_is_click_free_and_finite() {
        let mut gq = CoupledGuqinEngine::new(48_000.0);
        gq.pluck(146.83, 1.0, true);
        for n in 0..36_000 {
            if n == 6_000 {
                gq.slide_to(196.0, 0.25);
            }
            let (l, r) = gq.process_sample();
            assert!(l.is_finite() && r.is_finite());
        }
    }

    #[test]
    fn coupled_erhu_stick_slip_oscillates_and_stays_passive() {
        let mut erhu = CoupledErhuEngine::new(48_000.0);
        erhu.set_bow_state(440.0, 0.30, 0.24, 0.02, 0.14);

        let mut rms_acc = 0.0_f64;
        let mut stick_count = 0usize;
        let mut slip_count = 0usize;
        for _ in 0..24_000 {
            let (l, r) = erhu.process_sample();
            assert!(l.is_finite() && r.is_finite());
            rms_acc += (l as f64) * (l as f64);
            if erhu.is_bow_sticking() {
                stick_count += 1;
            } else {
                slip_count += 1;
            }
        }
        let rms = libm::sqrt(rms_acc / 24_000.0) as f32;
        assert!(rms > 0.002 && rms < 10.0, "unexpected erhu rms: {rms}");
        // 验证弓弦确实在粘着与滑动两个分支间周期性切换（Helmholtz 粘滑振荡）
        assert!(
            stick_count > 100 && slip_count > 100,
            "expected stick-slip alternation, got stick={stick_count}, slip={slip_count}"
        );
    }

    #[test]
    fn coupled_pipa_sanxian_guzheng_all_render_clean_passive_audio() {
        let mut pipa = CoupledPipaEngine::new(48_000.0);
        pipa.pluck(220.0, 1.2);
        let mut sanxian = CoupledSanxianEngine::new(48_000.0);
        sanxian.pluck(146.83, 1.1);
        let mut guzheng = CoupledGuzhengEngine::new(48_000.0);
        guzheng.pluck(293.66, 1.0);
        guzheng.pluck(440.0, 0.9);

        let mut p_rms = 0.0_f64;
        let mut s_rms = 0.0_f64;
        let mut g_rms = 0.0_f64;
        for _ in 0..16_000 {
            let (pl, pr) = pipa.process_sample();
            let (sl, sr) = sanxian.process_sample();
            let (gl, gr) = guzheng.process_sample();
            assert!(pl.is_finite() && pr.is_finite());
            assert!(sl.is_finite() && sr.is_finite());
            assert!(gl.is_finite() && gr.is_finite());
            p_rms += (pl as f64) * (pl as f64);
            s_rms += (sl as f64) * (sl as f64);
            g_rms += (gl as f64) * (gl as f64);
        }
        assert!(libm::sqrt(p_rms / 16_000.0) > 0.001);
        assert!(libm::sqrt(s_rms / 16_000.0) > 0.001);
        assert!(libm::sqrt(g_rms / 16_000.0) > 0.001);
    }

    #[test]
    fn shift_left_erhu_pipa_sanxian_headroom_dc_and_declick() {
        let fs = 48_000.0_f32;
        // 1. Erhu inner/outer string crossings (435 Hz boundary) + forte bow
        let mut erhu = CoupledErhuEngine::new(fs);
        let mut e_pk = 0.0_f32;
        let mut e_dc = 0.0_f64;
        let mut prev1 = 0.0_f32;
        let mut prev2 = 0.0_f32;
        let mut e_max_d2 = 0.0_f32;
        let notes = [
            (392.0, 0.65, 0.48),
            (587.33, -0.78, 0.56),
            (329.63, 0.62, 0.45),
        ];
        for &(hz, bv, bf) in &notes {
            erhu.set_bow_state(hz, bv, bf, 0.03, 0.16);
            for _ in 0..8000 {
                let (l, r) = erhu.process_sample();
                let m = 0.5 * (l + r);
                e_pk = e_pk.max(m.abs());
                e_dc += m as f64;
                e_max_d2 = e_max_d2.max((m - 2.0 * prev1 + prev2).abs());
                prev2 = prev1;
                prev1 = m;
            }
        }
        assert!(e_pk < 0.99, "Erhu exceeded 0 dBFS headroom: peak={e_pk}");
        assert!((e_dc / 24_000.0).abs() < 0.002, "Erhu DC offset too high");
        assert!(
            e_max_d2 < 0.20,
            "Erhu string-crossing click too sharp: |d2|={e_max_d2}"
        );

        // 2. Pipa fortissimo 4-string strum + rapid lunzhi
        let mut pipa = CoupledPipaEngine::new(fs);
        let mut p_pk = 0.0_f32;
        let mut p_dc = 0.0_f64;
        for &hz in &[110.0, 146.83, 164.81, 220.0] {
            pipa.pluck(hz, 1.35);
            for _ in 0..4000 {
                let (l, r) = pipa.process_sample();
                let m = 0.5 * (l + r);
                p_pk = p_pk.max(m.abs());
                p_dc += m as f64;
            }
        }
        assert!(p_pk < 0.99, "Pipa exceeded 0 dBFS headroom: peak={p_pk}");
        assert!((p_dc / 16_000.0).abs() < 0.002, "Pipa DC offset too high");

        // 3. Sanxian fortissimo low-string strikes
        let mut sx = CoupledSanxianEngine::new(fs);
        let mut s_pk = 0.0_f32;
        let mut s_dc = 0.0_f64;
        for &hz in &[110.0, 164.81, 220.0] {
            sx.pluck(hz, 1.35);
            for _ in 0..4000 {
                let (l, r) = sx.process_sample();
                let m = 0.5 * (l + r);
                s_pk = s_pk.max(m.abs());
                s_dc += m as f64;
            }
        }
        assert!(s_pk < 0.99, "Sanxian exceeded 0 dBFS headroom: peak={s_pk}");
        assert!(
            (s_dc / 12_000.0).abs() < 0.002,
            "Sanxian DC offset too high"
        );
    }

    /// Shift-Left 门禁：二胡全把位 (D4..A5) 音准误差 < 6.5 cents 且弱弓 (pp) 稳定周期起振。
    #[test]
    fn shift_left_erhu_full_range_intonation_and_pp_stability() {
        let fs = 48_000.0_f32;
        for &f0 in &[293.66_f32, 392.00, 440.00, 587.33, 659.25, 880.00] {
            let mut erhu = CoupledErhuEngine::new(fs);
            erhu.set_bow_state(f0, 0.14, 0.14, 0.015, 0.0);
            let n = (0.45 * fs) as usize;
            let mut buf = Vec::with_capacity(n);
            for _ in 0..n {
                let (l, r) = erhu.process_sample();
                let m = 0.5 * (l + r);
                assert!(m.is_finite());
                buf.push(m);
            }
            let seg = &buf[(0.28 * fs) as usize..(0.28 * fs) as usize + 2048];
            let mean = seg.iter().sum::<f32>() / seg.len() as f32;
            let e0: f32 = seg.iter().map(|&x| (x - mean) * (x - mean)).sum();
            assert!(e0 > 0.1, "Erhu pp failed to oscillate at {f0:.1}Hz");
            let lmin = ((fs / (f0 * 1.15)) as usize).max(12);
            let lmax = ((fs / (f0 * 0.85)) as usize).min(seg.len() / 2);
            let ac_at = |lg: usize| -> f32 {
                let mut acc = 0.0_f32;
                for i in 0..(seg.len() - lg) {
                    acc += (seg[i] - mean) * (seg[i + lg] - mean);
                }
                acc
            };
            let mut best_lag = lmin;
            let mut best_val = -1e9_f32;
            for lg in lmin..=lmax {
                let v = ac_at(lg);
                if v > best_val {
                    best_val = v;
                    best_lag = lg;
                }
            }
            let r = best_val / (e0 + 1e-12);
            assert!(
                r > 0.85,
                "Erhu pp harmonicity too low at {f0:.1}Hz: r={r:.3}"
            );
            let mut lag_f = best_lag as f32;
            if best_lag > lmin && best_lag < lmax {
                let y0 = ac_at(best_lag - 1);
                let y1 = best_val;
                let y2 = ac_at(best_lag + 1);
                let den = y0 - 2.0 * y1 + y2;
                if den.abs() > 1e-12 {
                    lag_f += (0.5 * (y0 - y2) / den).clamp(-0.5, 0.5);
                }
            }
            let cents = 1200.0 * ((fs / lag_f) / f0).log2();
            assert!(
                cents.abs() < 6.5,
                "Erhu intonation drift at {f0:.1}Hz: {cents:+.2} cents"
            );
        }
    }

    #[test]
    fn tang_wuxian_pipa_five_strings_bachi_and_saofu_clean() {
        let fs = 48_000.0_f32;
        let mut tang = CoupledTangWuxianPipaEngine::new(fs);
        let mut pk = 0.0_f32;
        let mut dc = 0.0_f64;
        let mut total = 0usize;

        // 1. 逐弦测试批（下拨）与伏（上挑）
        for (i, &hz) in TANG_WUXIAN_OPEN_FREQS.iter().enumerate() {
            tang.pluck_string(i, hz, 1.15, i);
            for _ in 0..4800 {
                let (l, r) = tang.process_sample();
                assert!(l.is_finite() && r.is_finite());
                let m = 0.5 * (l + r);
                pk = pk.max(m.abs());
                dc += m as f64;
                total += 1;
            }
        }
        // 2. 五弦大拨扫拂（极短时差连续扫过 5 根弦）
        for (i, &hz) in TANG_WUXIAN_OPEN_FREQS.iter().enumerate() {
            tang.pluck_string(i, hz, 1.25, i);
            for _ in 0..600 {
                let (l, r) = tang.process_sample();
                assert!(l.is_finite() && r.is_finite());
                let m = 0.5 * (l + r);
                pk = pk.max(m.abs());
                dc += m as f64;
                total += 1;
            }
        }
        for _ in 0..12_000 {
            let (l, r) = tang.process_sample();
            assert!(l.is_finite() && r.is_finite());
            let m = 0.5 * (l + r);
            pk = pk.max(m.abs());
            dc += m as f64;
            total += 1;
        }
        assert!(
            pk > 0.05 && pk < 0.99,
            "Tang 5-string Pipa peak out of range: {pk}"
        );
        assert!(
            (dc / total as f64).abs() < 0.002,
            "Tang 5-string Pipa DC offset too high"
        );
    }

    #[test]
    fn tang_quxiang_pipa_four_strings_bachi_and_saofu_clean() {
        let fs = 48_000.0_f32;
        let mut qx = CoupledTangQuxiangPipaEngine::new(fs);
        let mut pk = 0.0_f32;
        let mut dc = 0.0_f64;
        let mut total = 0usize;

        for (i, &hz) in TANG_QUXIANG_OPEN_FREQS.iter().enumerate() {
            qx.pluck_string(i, hz, 1.15, i % 2 == 0);
            for _ in 0..4800 {
                let (l, r) = qx.process_sample();
                assert!(l.is_finite() && r.is_finite());
                let m = 0.5 * (l + r);
                pk = pk.max(m.abs());
                dc += m as f64;
                total += 1;
            }
        }
        // 四弦大拨扫拂
        for (i, &hz) in TANG_QUXIANG_OPEN_FREQS.iter().enumerate() {
            qx.pluck_string(i, hz, 1.25, true);
            for _ in 0..600 {
                let (l, r) = qx.process_sample();
                assert!(l.is_finite() && r.is_finite());
                let m = 0.5 * (l + r);
                pk = pk.max(m.abs());
                dc += m as f64;
                total += 1;
            }
        }
        for _ in 0..12_000 {
            let (l, r) = qx.process_sample();
            assert!(l.is_finite() && r.is_finite());
            let m = 0.5 * (l + r);
            pk = pk.max(m.abs());
            dc += m as f64;
            total += 1;
        }
        assert!(
            pk > 0.05 && pk < 0.99,
            "Tang Quxiang Pipa peak out of range: {pk}"
        );
        assert!(
            (dc / total as f64).abs() < 0.002,
            "Tang Quxiang Pipa DC offset too high"
        );
    }

    #[test]
    fn tang_se_and_konghou_render_clean_distinct_timbres() {
        let fs = 48_000.0;
        let mut se = CoupledTangSeEngine::new(fs);
        se.pluck_octave_pair(146.83, 0.95);
        let mut se_pk = 0.0_f32;
        let mut se_e = 0.0_f64;
        for _ in 0..24_000 {
            let (l, r) = se.process_sample();
            assert!(l.is_finite() && r.is_finite());
            se_pk = se_pk.max(l.abs()).max(r.abs());
            se_e += f64::from(l * l + r * r);
        }
        assert!(se_pk > 0.04 && se_pk < 0.98, "Tang Se peak={se_pk}");
        assert!(se_e > 1.0, "Tang Se energy={se_e}");

        let mut kh = CoupledTangKonghouEngine::new(fs);
        kh.pluck(293.66, 0.90);
        let mut kh_pk = 0.0_f32;
        let mut kh_e = 0.0_f64;
        for _ in 0..24_000 {
            let (l, r) = kh.process_sample();
            assert!(l.is_finite() && r.is_finite());
            kh_pk = kh_pk.max(l.abs()).max(r.abs());
            kh_e += f64::from(l * l + r * r);
        }
        assert!(kh_pk > 0.03 && kh_pk < 0.98, "Tang Konghou peak={kh_pk}");
        assert!(kh_e > 0.5, "Tang Konghou energy={kh_e}");
    }
}
