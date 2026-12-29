//! **吉他/贝斯电子管箱头 + 经典箱体 IR 模拟（Amp + Cab IR）** [ARCH-DSP-001, ARCH-RT-001, ARCH-DET-001]。
//!
//! - 多级非对称 12AX7 电子管前级削波（两级串联 + 级间直流阻断高通 + 2× 过采样抗混叠）+
//!   经典三段被动语调音色堆栈（Bass / Mid / Treble + Presence）+ 功放压降（Power Sag）。
//! - 内置 **5 款物理建模经典箱体 128 抽头零延迟 FIR IR**：
//!   - `0` = Bypass（纯箱头直出）
//!   - `1` = `4x12 British V30`（经典英伦摇滚中高频咬合与 110 Hz 箱体低频共振）
//!   - `2` = `4x12 Modern Recto`（紧实低频 + 略凹中频 + 4.5 kHz 撕裂穿透）
//!   - `3` = `2x12 Fender Twin`（清亮玻璃感高音 + 温暖开放背板共振）
//!   - `4` = `2x12 Vox AC30`（标志性 1.2 kHz 钟鸣中频与平滑滚降）
//!   - `5` = `8x10 Fuzz Bass`（扎实 85 Hz 冲程 + 650 Hz 拨片颗粒 + 3.5 kHz 柔和滚降）
//! - 纯 `libm` 数学、零堆分配、0 帧额外延迟、实时安全。

use crate::math::flush_denormal;
use crate::smoothing::ParamSmoother;

/// 内置箱体 FIR 抽头数（128 抽头 ≈ 2.67 ms @ 48 kHz，足以精确刻画箱体谐振与纸盆滚降且零额外延迟）。
pub const CAB_IR_TAPS: usize = 128;

/// 内置箱体型号枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CabModel {
    /// 旁通箱体（仅箱头）。
    Bypass = 0,
    /// 经典英伦 4×12 V30 摇滚箱体。
    British4x12 = 1,
    /// 现代美式 4×12 Recto 高增益墙体箱体。
    Recto4x12 = 2,
    /// 经典 2×12 Fender Twin 清音/微过载箱体。
    Twin2x12 = 3,
    /// 经典 2×12 Vox AC30 钟鸣中频箱体。
    Ac302x12 = 4,
    /// 经典 8×10 贝斯/法兹贝斯箱体。
    Bass8x10 = 5,
}

impl CabModel {
    /// 从浮点参数值映射到箱体型号（0..=5）。
    #[must_use]
    pub fn from_f32(v: f32) -> Self {
        match v.round().clamp(0.0, 5.0) as u8 {
            1 => Self::British4x12,
            2 => Self::Recto4x12,
            3 => Self::Twin2x12,
            4 => Self::Ac302x12,
            5 => Self::Bass8x10,
            _ => Self::Bypass,
        }
    }
}

/// 吉他/贝斯箱头 + 箱体参数（`Copy`，离线与实时共享）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmpCabParams {
    /// 前级过载驱动量（0.0..=1.0，默认 0.0 = 旁通）。
    pub drive: f32,
    /// 音色堆栈低频（-12..=12 dB，默认 0）。
    pub bass_db: f32,
    /// 音色堆栈中频（-12..=12 dB，默认 0）。
    pub mid_db: f32,
    /// 音色堆栈高频（-12..=12 dB，默认 0）。
    pub treble_db: f32,
    /// 功放临场度（-12..=12 dB，默认 0）。
    pub presence_db: f32,
    /// 功放动态压降（0.0..=1.0，默认 0.25）。
    pub sag: f32,
    /// 箱体型号（0=Bypass, 1=4x12 British, 2=4x12 Recto, 3=2x12 Twin, 4=2x12 AC30, 5=8x10 Bass）。
    pub cab_model: CabModel,
    /// 输出电平补偿（-24..=12 dB，默认 0）。
    pub output_db: f32,
    /// 干湿比（0.0..=1.0，默认 1.0）。
    pub mix: f32,
    /// 输出硬上限（dBFS，−24..=0，默认 0）：干湿相加后按 ±ceiling 限幅。
    pub ceiling_db: f32,
}

impl AmpCabParams {
    /// 默认参数（`drive = 0.0` 且 `cab_model = Bypass`，透明旁通）。
    pub const DEFAULT: Self = Self {
        drive: 0.0,
        bass_db: 0.0,
        mid_db: 0.0,
        treble_db: 0.0,
        presence_db: 0.0,
        sag: 0.25,
        cab_model: CabModel::Bypass,
        output_db: 0.0,
        mix: 1.0,
        ceiling_db: 0.0,
    };

    /// 钳制到合法范围。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            drive: clamp_finite(self.drive, 0.0, 1.0, 0.0),
            bass_db: clamp_finite(self.bass_db, -12.0, 12.0, 0.0),
            mid_db: clamp_finite(self.mid_db, -12.0, 12.0, 0.0),
            treble_db: clamp_finite(self.treble_db, -12.0, 12.0, 0.0),
            presence_db: clamp_finite(self.presence_db, -12.0, 12.0, 0.0),
            sag: clamp_finite(self.sag, 0.0, 1.0, 0.25),
            cab_model: self.cab_model,
            output_db: clamp_finite(self.output_db, -24.0, 12.0, 0.0),
            mix: clamp_finite(self.mix, 0.0, 1.0, 1.0),
            ceiling_db: clamp_finite(self.ceiling_db, -24.0, 0.0, 0.0),
        }
    }

    /// 是否生效。
    #[must_use]
    pub fn is_active(self) -> bool {
        let s = self.sanitised();
        s.mix > 0.0
            && (s.drive > 0.0
                || s.cab_model != CabModel::Bypass
                || s.bass_db != 0.0
                || s.mid_db != 0.0
                || s.treble_db != 0.0
                || s.presence_db != 0.0
                || s.output_db != 0.0
                || s.ceiling_db != 0.0)
    }
}

impl Default for AmpCabParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Copy, Debug)]
struct ToneBq {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl ToneBq {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    fn peaking(&mut self, sr: f32, freq: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 1e-4 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.3));
        let cos_w0 = libm::cosf(w0);
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = self.b1;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    fn lowpass(&mut self, sr: f32, freq: f32, q: f32) {
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.3));
        let a0 = 1.0 + alpha;
        self.b0 = (0.5 * (1.0 - cos_w0)) / a0;
        self.b1 = (1.0 - cos_w0) / a0;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn highpass(&mut self, sr: f32, freq: f32, q: f32) {
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.3));
        let a0 = 1.0 + alpha;
        self.b0 = (0.5 * (1.0 + cos_w0)) / a0;
        self.b1 = -(1.0 + cos_w0) / a0;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline(always)]
    fn tick_mono(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1_l;
        self.z1_l = flush_denormal(self.b1 * x - self.a1 * y + self.z2_l);
        self.z2_l = flush_denormal(self.b2 * x - self.a2 * y);
        y
    }

    #[inline(always)]
    fn tick_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let yl = self.b0 * l + self.z1_l;
        self.z1_l = flush_denormal(self.b1 * l - self.a1 * yl + self.z2_l);
        self.z2_l = flush_denormal(self.b2 * l - self.a2 * yl);
        let yr = self.b0 * r + self.z1_r;
        self.z1_r = flush_denormal(self.b1 * r - self.a1 * yr + self.z2_r);
        self.z2_r = flush_denormal(self.b2 * r - self.a2 * yr);
        (yl, yr)
    }
}

/// 通过物理扬声器声学传递函数（箱体低频谐振 + 纸盆中频共振 + 轴向高频滚降 + 音箱腔体早反射）
/// 预烘焙 128 抽头最小相位箱体 FIR 冲激响应。
fn bake_cab_ir(model: CabModel, sr: f32) -> [f32; CAB_IR_TAPS] {
    let mut ir = [0.0f32; CAB_IR_TAPS];
    if model == CabModel::Bypass {
        ir[0] = 1.0;
        return ir;
    }
    let mut hp = ToneBq::identity();
    let mut res_lo = ToneBq::identity();
    let mut res_mid1 = ToneBq::identity();
    let mut res_mid2 = ToneBq::identity();
    let mut lp1 = ToneBq::identity();
    let mut lp2 = ToneBq::identity();

    // (hpf_hz, lo_res_hz, lo_res_db, mid1_hz, mid1_q, mid1_db, mid2_hz, mid2_q, mid2_db, lp_hz, refl_tap, refl_gain)
    let (hp_hz, lr_hz, lr_db, m1_hz, m1_q, m1_db, m2_hz, m2_q, m2_db, lp_hz, refl_tap, refl_g) =
        match model {
            CabModel::British4x12 => (
                75.0, 115.0, 4.5, 950.0, 1.4, 3.2, 2650.0, 2.2, 4.0, 5200.0, 23, -0.18,
            ),
            CabModel::Recto4x12 => (
                68.0, 102.0, 5.5, 580.0, 1.2, -3.5, 3400.0, 2.0, 4.5, 5800.0, 29, -0.15,
            ),
            CabModel::Twin2x12 => (
                82.0, 125.0, 2.5, 420.0, 1.0, -2.5, 3900.0, 1.4, 3.0, 6800.0, 35, 0.14,
            ),
            CabModel::Ac302x12 => (
                88.0, 135.0, 3.0, 1250.0, 1.6, 4.2, 2900.0, 1.8, 2.5, 5400.0, 27, 0.16,
            ),
            CabModel::Bass8x10 => (
                42.0, 82.0, 5.0, 620.0, 1.3, 2.8, 1900.0, 1.5, -2.0, 3600.0, 31, -0.12,
            ),
            CabModel::Bypass => unreachable!(),
        };

    hp.highpass(sr, hp_hz, 0.85);
    res_lo.peaking(sr, lr_hz, 1.8, lr_db);
    res_mid1.peaking(sr, m1_hz, m1_q, m1_db);
    res_mid2.peaking(sr, m2_hz, m2_q, m2_db);
    lp1.lowpass(sr, lp_hz, 0.9);
    lp2.lowpass(sr, lp_hz * 1.15, 0.707);

    let mut wins = [1.0f32; CAB_IR_TAPS];
    let mut sum_ir = 0.0f32;
    let mut sum_win = 0.0f32;
    for (i, slot) in ir.iter_mut().enumerate() {
        let mut x = if i == 0 { 1.0 } else { 0.0 };
        if i == refl_tap {
            x += refl_g;
        }
        x = hp.tick_mono(x);
        x = res_lo.tick_mono(x);
        x = res_mid1.tick_mono(x);
        x = res_mid2.tick_mono(x);
        x = lp1.tick_mono(x);
        x = lp2.tick_mono(x);
        // 末尾 16 抽头平滑余弦窗，确保零截断毛刺
        let win = if i >= CAB_IR_TAPS - 16 {
            let t = (i - (CAB_IR_TAPS - 16)) as f32 / 16.0;
            0.5 * (1.0 + libm::cosf(core::f32::consts::PI * t))
        } else {
            1.0
        };
        wins[i] = win;
        let y = x * win;
        *slot = y;
        sum_ir += y;
        sum_win += win;
    }
    // 窗口加权去直流，确保 128 抽头截断后箱体 IR 具有精确 0 DC 增益且尾部平滑归零
    if sum_win > 1e-6 {
        let dc_corr = sum_ir / sum_win;
        for i in 0..CAB_IR_TAPS {
            ir[i] -= dc_corr * wins[i];
        }
    }
    // 按通带参考频点 RMS 幅频响应归一化至 0 dB，避免宽带 Parseval 归一化把窄带箱体
    // （如 3.6 kHz 滚降的 8x10 Bass）通带异常抬升 +12..+16 dB 顶格削波。
    let probe_hz: [f32; 6] = if model == CabModel::Bass8x10 {
        [80.0, 160.0, 320.0, 640.0, 1200.0, 2000.0]
    } else {
        [140.0, 280.0, 560.0, 1100.0, 2200.0, 3400.0]
    };
    let mut mag_sq_sum = 0.0f32;
    for &freq in &probe_hz {
        let w = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        for (i, &h) in ir.iter().enumerate() {
            let phase = w * i as f32;
            let (s, c) = libm::sincosf(phase);
            re += h * c;
            im -= h * s;
        }
        mag_sq_sum += re * re + im * im;
    }
    let passband_rms = libm::sqrtf(mag_sq_sum / probe_hz.len() as f32);
    let norm = if passband_rms > 1e-6 {
        0.9 / passband_rms
    } else {
        1.0
    };
    for slot in &mut ir {
        *slot *= norm;
    }
    ir
}

/// 非对称 12AX7 电子管单级软削波（正半周较柔和，负半周较硬，产生偶次+奇次温暖谐波）。
/// 调用方预先传入 `bias_offset = libm::tanhf(bias * 1.05)`，避免每采样 8 次常量 `tanhf`。
#[inline(always)]
fn tube_stage(x: f32, bias: f32, bias_offset: f32) -> f32 {
    let shifted = x + bias;
    let shaped = if shifted >= 0.0 {
        crate::math::fast_tanh_pade76(shifted * 1.05)
    } else {
        crate::math::fast_tanh_pade76(shifted * 1.35) * 0.92
    };
    shaped - bias_offset
}

/// 吉他/贝斯箱头 + 箱体 IR 运行态（零堆分配）。
#[derive(Clone, Copy, Debug)]
pub struct AmpCab {
    sample_rate: f32,
    params: AmpCabParams,
    bass_bq: ToneBq,
    mid_bq: ToneBq,
    treble_bq: ToneBq,
    presence_bq: ToneBq,
    last_tone_key: [u32; 4],
    cab_ir: [f32; CAB_IR_TAPS],
    custom_ir: bool,
    last_cab: CabModel,
    hist_l: [f32; 2 * CAB_IR_TAPS],
    hist_r: [f32; 2 * CAB_IR_TAPS],
    hist_pos: usize,
    dc_l: f32,
    dc_r: f32,
    prev_l: f32,
    prev_r: f32,
    sag_env: f32,
    out_gain: f32,
    mix_smooth: ParamSmoother,
    out_gain_smooth: ParamSmoother,
    params_primed: bool,
    ceiling_gain: f32,
    sag_rel: f32,
    dc_a: f32,
    bias_offset_1: f32,
    bias_offset_2: f32,
}

impl AmpCab {
    /// 构造默认旁通的 AmpCab 实例。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sr = sanitise_sr(sample_rate);
        let default_out_gain = libm::powf(10.0, AmpCabParams::DEFAULT.output_db / 20.0);
        let mut mix_smooth = ParamSmoother::const_with_value(AmpCabParams::DEFAULT.mix);
        mix_smooth.set_sample_rate(sr);
        let mut out_gain_smooth = ParamSmoother::const_with_value(default_out_gain);
        out_gain_smooth.set_sample_rate(sr);
        Self {
            sample_rate: sr,
            params: AmpCabParams::DEFAULT,
            bass_bq: ToneBq::identity(),
            mid_bq: ToneBq::identity(),
            treble_bq: ToneBq::identity(),
            presence_bq: ToneBq::identity(),
            last_tone_key: [0; 4],
            cab_ir: bake_cab_ir(CabModel::Bypass, sr),
            custom_ir: false,
            last_cab: CabModel::Bypass,
            hist_l: [0.0; 2 * CAB_IR_TAPS],
            hist_r: [0.0; 2 * CAB_IR_TAPS],
            hist_pos: 0,
            dc_l: 0.0,
            dc_r: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            sag_env: 0.0,
            out_gain: default_out_gain,
            mix_smooth,
            out_gain_smooth,
            params_primed: false,
            ceiling_gain: libm::powf(10.0, AmpCabParams::DEFAULT.ceiling_db / 20.0),
            sag_rel: libm::expf(-1.0 / (0.065 * sr).max(1.0)),
            dc_a: libm::expf(-core::f32::consts::TAU * 35.0 / sr),
            bias_offset_1: crate::math::fast_tanh_pade76(0.12 * 1.05),
            bias_offset_2: crate::math::fast_tanh_pade76(-0.08 * 1.35) * 0.92,
        }
    }

    /// 更改采样率（零分配）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sanitise_sr(sample_rate);
        if sr.to_bits() != self.sample_rate.to_bits() {
            self.sample_rate = sr;
            self.mix_smooth.set_sample_rate(sr);
            self.out_gain_smooth.set_sample_rate(sr);
            self.sag_rel = libm::expf(-1.0 / (0.065 * sr).max(1.0));
            self.dc_a = libm::expf(-core::f32::consts::TAU * 35.0 / sr);
            self.last_tone_key = [u32::MAX; 4];
            if !self.custom_ir {
                self.cab_ir = bake_cab_ir(self.params.cab_model, sr);
                self.last_cab = self.params.cab_model;
            }
            self.update_tone();
        }
    }

    /// 更新参数（零分配）。
    pub fn set_params(&mut self, params: AmpCabParams) {
        self.params = params.sanitised();
        self.out_gain = libm::powf(10.0, self.params.output_db / 20.0);
        if self.params_primed {
            self.mix_smooth.set_target(self.params.mix);
            self.out_gain_smooth.set_target(self.out_gain);
        } else {
            self.mix_smooth.snap_to(self.params.mix);
            self.out_gain_smooth.snap_to(self.out_gain);
        }
        self.ceiling_gain = libm::powf(10.0, self.params.ceiling_db / 20.0);
        if !self.custom_ir && self.params.cab_model != self.last_cab {
            self.cab_ir = bake_cab_ir(self.params.cab_model, self.sample_rate);
            self.last_cab = self.params.cab_model;
        }
        self.update_tone();
    }

    /// 装载外部真实箱体 IR 抽头（最多 `CAB_IR_TAPS` 个样本，零堆分配）。
    ///
    /// 传入空切片或全非有限/全零样本时返回 `0` 且不覆盖当前 IR；成功时返回装载抽头数并
    /// 覆盖内置 `cab_model` 响应（即便 `cab_model == Bypass` 仍会卷积该自定义箱体 IR）。
    pub fn set_custom_cab_ir(&mut self, ir: &[f32]) -> usize {
        let n = ir.len().min(CAB_IR_TAPS);
        if n == 0 {
            return 0;
        }
        let mut buf = [0.0_f32; CAB_IR_TAPS];
        let mut energy = 0.0_f32;
        for (dst, &s) in buf[..n].iter_mut().zip(&ir[..n]) {
            let v = if s.is_finite() { s } else { 0.0 };
            *dst = v;
            energy += v * v;
        }
        if energy <= 1e-12 {
            return 0;
        }
        self.cab_ir = buf;
        self.custom_ir = true;
        n
    }

    /// 清除自定义箱体 IR，恢复当前 `cab_model` 内置箱体响应。
    pub fn clear_custom_cab_ir(&mut self) {
        if self.custom_ir {
            self.custom_ir = false;
            self.cab_ir = bake_cab_ir(self.params.cab_model, self.sample_rate);
            self.last_cab = self.params.cab_model;
        }
    }

    /// 当前是否装载了自定义箱体 IR。
    #[must_use]
    pub const fn has_custom_cab_ir(&self) -> bool {
        self.custom_ir
    }

    /// 最小相位箱体 FIR 零额外延迟（恒为 0 帧，供统一 PDC 口径查询）。
    #[must_use]
    pub const fn latency_frames(&self) -> usize {
        0
    }

    /// 读取当前参数。
    #[must_use]
    pub const fn params(&self) -> AmpCabParams {
        self.params
    }

    /// 清空全部内部状态。
    pub fn reset(&mut self) {
        self.bass_bq.reset();
        self.mid_bq.reset();
        self.treble_bq.reset();
        self.presence_bq.reset();
        self.hist_l = [0.0; 2 * CAB_IR_TAPS];
        self.hist_r = [0.0; 2 * CAB_IR_TAPS];
        self.hist_pos = 0;
        self.dc_l = 0.0;
        self.dc_r = 0.0;
        self.prev_l = 0.0;
        self.prev_r = 0.0;
        self.sag_env = 0.0;
        self.params_primed = false;
        self.mix_smooth.snap_to(self.params.mix);
        self.out_gain_smooth.snap_to(self.out_gain);
    }

    fn update_tone(&mut self) {
        let key = [
            self.params.bass_db.to_bits(),
            self.params.mid_db.to_bits(),
            self.params.treble_db.to_bits(),
            self.params.presence_db.to_bits(),
        ];
        if key != self.last_tone_key {
            let sr = self.sample_rate;
            self.bass_bq.peaking(sr, 120.0, 0.8, self.params.bass_db);
            self.mid_bq.peaking(sr, 750.0, 1.0, self.params.mid_db);
            self.treble_bq
                .peaking(sr, 2800.0, 0.9, self.params.treble_db);
            self.presence_bq
                .peaking(sr, 4800.0, 1.2, self.params.presence_db);
            self.last_tone_key = key;
        }
    }

    /// 原地处理立体声块。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        self.params_primed = true;
        let smoothers_active = !self.mix_smooth.is_settled() || !self.out_gain_smooth.is_settled();
        if !self.params.is_active()
            && !(self.custom_ir && self.params.mix > 0.0)
            && !smoothers_active
        {
            return;
        }
        let drive = self.params.drive;
        let pre_gain = 1.0 + drive * drive * 28.0; // 最高约 +29 dB 前级推力
        let stage2_gain = 1.0 + drive * 2.5;
        let half_post_norm = 0.5 / (1.0 + drive * 2.2);
        let mix = self.params.mix;
        let dry = 1.0 - mix;
        let wet_gain = self.out_gain * mix;
        let ceiling = self.ceiling_gain;
        let sag_scale = self.params.sag * 1.4;
        let sag_rel = self.sag_rel;
        let one_minus_sag_rel = 1.0 - sag_rel;
        let dc_a = self.dc_a;
        let one_minus_dc_a = 1.0 - dc_a;
        let bias_offset_1 = self.bias_offset_1;
        let bias_offset_2 = self.bias_offset_2;
        let run_cab = self.custom_ir || self.params.cab_model != CabModel::Bypass;

        let mut sag_env = self.sag_env;
        let mut prev_l = self.prev_l;
        let mut prev_r = self.prev_r;
        let mut dc_l = self.dc_l;
        let mut dc_r = self.dc_r;
        let mut hist_pos = self.hist_pos;
        const MASK: usize = CAB_IR_TAPS - 1;

        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let in_l = if l_slot.is_finite() { *l_slot } else { 0.0 };
            let in_r = if r_slot.is_finite() { *r_slot } else { 0.0 };

            // 1) 2× 线性插值过采样 + 两级非对称电子管前级削波 + 功放压降
            let mut wl = in_l;
            let mut wr = in_r;
            if drive > 0.0 {
                let pre_sag = if sag_scale > 0.0 {
                    let peak = in_l.abs().max(in_r.abs());
                    sag_env = flush_denormal(sag_rel * sag_env + one_minus_sag_rel * peak);
                    pre_gain / (1.0 + sag_scale * sag_env)
                } else {
                    pre_gain
                };
                let mid_l = 0.5 * (prev_l + in_l);
                let mid_r = 0.5 * (prev_r + in_r);
                prev_l = in_l;
                prev_r = in_r;

                let s1_l0 = tube_stage(mid_l * pre_sag, 0.12, bias_offset_1);
                let s2_l0 = tube_stage(s1_l0 * stage2_gain, -0.08, bias_offset_2);
                let s1_l1 = tube_stage(in_l * pre_sag, 0.12, bias_offset_1);
                let s2_l1 = tube_stage(s1_l1 * stage2_gain, -0.08, bias_offset_2);
                wl = (s2_l0 + s2_l1) * half_post_norm;

                let s1_r0 = tube_stage(mid_r * pre_sag, 0.12, bias_offset_1);
                let s2_r0 = tube_stage(s1_r0 * stage2_gain, -0.08, bias_offset_2);
                let s1_r1 = tube_stage(in_r * pre_sag, 0.12, bias_offset_1);
                let s2_r1 = tube_stage(s1_r1 * stage2_gain, -0.08, bias_offset_2);
                wr = (s2_r0 + s2_r1) * half_post_norm;

                // 级间直流阻断高通
                dc_l = flush_denormal(dc_a * dc_l + one_minus_dc_a * wl);
                dc_r = flush_denormal(dc_a * dc_r + one_minus_dc_a * wr);
                wl -= dc_l;
                wr -= dc_r;
            }

            // 2) 四段音色堆栈（Bass / Mid / Treble / Presence）
            let (tl, tr) = self.bass_bq.tick_stereo(wl, wr);
            let (tl, tr) = self.mid_bq.tick_stereo(tl, tr);
            let (tl, tr) = self.treble_bq.tick_stereo(tl, tr);
            let (mut tl, mut tr) = self.presence_bq.tick_stereo(tl, tr);

            // 3) 128 抽头经典箱体 IR 卷积（镜像双写环形缓冲，连续切片 4 路展开）
            if run_cab {
                let pos = hist_pos;
                self.hist_l[pos] = tl;
                self.hist_l[pos + CAB_IR_TAPS] = tl;
                self.hist_r[pos] = tr;
                self.hist_r[pos + CAB_IR_TAPS] = tr;
                let hl = &self.hist_l[pos..pos + CAB_IR_TAPS];
                let hr = &self.hist_r[pos..pos + CAB_IR_TAPS];
                let ir = &self.cab_ir;
                let mut acc_l = 0.0_f32;
                let mut acc_r = 0.0_f32;
                let mut k = 0usize;
                while k < CAB_IR_TAPS {
                    let c0 = ir[k];
                    let c1 = ir[k + 1];
                    let c2 = ir[k + 2];
                    let c3 = ir[k + 3];
                    acc_l += hl[k] * c0 + hl[k + 1] * c1 + hl[k + 2] * c2 + hl[k + 3] * c3;
                    acc_r += hr[k] * c0 + hr[k + 1] * c1 + hr[k + 2] * c2 + hr[k + 3] * c3;
                    k += 4;
                }
                hist_pos = pos.wrapping_sub(1) & MASK;
                tl = acc_l;
                tr = acc_r;
            }

            let (cur_dry, cur_wet) = if smoothers_active {
                let m = self.mix_smooth.process();
                let og = self.out_gain_smooth.process();
                (1.0 - m, og * m)
            } else {
                (dry, wet_gain)
            };
            *l_slot = (in_l * cur_dry + tl * cur_wet).clamp(-ceiling, ceiling);
            *r_slot = (in_r * cur_dry + tr * cur_wet).clamp(-ceiling, ceiling);
        }

        self.sag_env = sag_env;
        self.prev_l = prev_l;
        self.prev_r = prev_r;
        self.dc_l = dc_l;
        self.dc_r = dc_r;
        self.hist_pos = hist_pos;
    }

    /// 原地处理单声道块。
    pub fn process_mono(&mut self, mono: &mut [f32]) {
        if mono.is_empty() {
            return;
        }
        self.params_primed = true;
        let smoothers_active = !self.mix_smooth.is_settled() || !self.out_gain_smooth.is_settled();
        if !self.params.is_active()
            && !(self.custom_ir && self.params.mix > 0.0)
            && !smoothers_active
        {
            return;
        }
        let mut scratch = [0.0f32; 256];
        let mut off = 0;
        while off < mono.len() {
            let n = scratch.len().min(mono.len() - off);
            scratch[..n].copy_from_slice(&mono[off..off + n]);
            self.process_stereo(&mut mono[off..off + n], &mut scratch[..n]);
            off += n;
        }
    }
}

#[inline]
fn clamp_finite(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

#[inline]
fn sanitise_sr(sr: f32) -> f32 {
    if sr.is_finite() && sr >= 8000.0 {
        sr.min(384_000.0)
    } else {
        crate::DEFAULT_SAMPLE_RATE_F32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amp_cab_tube_drive_generates_harmonics_and_cab_rolls_off_fizz() {
        let sr = 48_000.0_f32;
        let mut amp_raw = AmpCab::new(sr);
        amp_raw.set_params(AmpCabParams {
            drive: 0.75,
            cab_model: CabModel::Bypass,
            ..AmpCabParams::DEFAULT
        });
        let mut amp_cab = AmpCab::new(sr);
        amp_cab.set_params(AmpCabParams {
            drive: 0.75,
            cab_model: CabModel::British4x12,
            ..AmpCabParams::DEFAULT
        });

        let n = 2048;
        // 12 kHz 高频刺耳毛刺：经过 4x12 箱体 IR 后必须被明显滚降
        let fizz: Vec<f32> = (0..n)
            .map(|i| 0.4 * libm::sinf(core::f32::consts::TAU * 12_000.0 * i as f32 / sr))
            .collect();
        let mut l_raw = fizz.clone();
        let mut r_raw = fizz.clone();
        amp_raw.process_stereo(&mut l_raw, &mut r_raw);

        let mut l_cab = fizz.clone();
        let mut r_cab = fizz.clone();
        amp_cab.process_stereo(&mut l_cab, &mut r_cab);

        let rms_raw = (l_raw[512..].iter().map(|x| x * x).sum::<f32>() / (n - 512) as f32).sqrt();
        let rms_cab = (l_cab[512..].iter().map(|x| x * x).sum::<f32>() / (n - 512) as f32).sqrt();
        assert!(
            rms_cab < rms_raw * 0.45,
            "4x12 箱体 IR 必须有效滚降 12 kHz 刺耳毛刺: raw={rms_raw}, cab={rms_cab}"
        );
        assert!(l_cab.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn custom_cab_ir_overrides_builtin_and_convolves_accurately() {
        let mut amp = AmpCab::new(48_000.0);
        // 3-tap known impulse response: [0.5, 0.25, -0.125]
        let ir = [0.5_f32, 0.25, -0.125];
        assert_eq!(amp.set_custom_cab_ir(&ir), 3);
        assert!(amp.has_custom_cab_ir());
        assert_eq!(amp.latency_frames(), 0);

        let mut l = [0.0_f32; 8];
        let mut r = [0.0_f32; 8];
        l[0] = 1.0;
        r[0] = 1.0;
        amp.process_stereo(&mut l, &mut r);

        assert!((l[0] - 0.5).abs() < 1e-6);
        assert!((l[1] - 0.25).abs() < 1e-6);
        assert!((l[2] - (-0.125)).abs() < 1e-6);
        assert!(l[3].abs() < 1e-6);

        // Clearing restores Bypass (identity)
        amp.clear_custom_cab_ir();
        assert!(!amp.has_custom_cab_ir());
        amp.reset();
        let mut l2 = [0.0_f32; 4];
        let mut r2 = [0.0_f32; 4];
        l2[0] = 1.0;
        r2[0] = 1.0;
        amp.process_stereo(&mut l2, &mut r2);
        assert!((l2[0] - 1.0).abs() < 1e-6);
        assert!(l2[1].abs() < 1e-6);
    }
    #[test]
    fn amp_ceiling_bounds_high_drive_and_mix_zero_is_dry() {
        let sr = 48_000.0_f32;
        let input: Vec<f32> = (0..2048)
            .map(|i| libm::sinf(core::f32::consts::TAU * 440.0 * i as f32 / sr) * 0.8)
            .collect();
        let mut amp = AmpCab::new(sr);
        amp.set_params(AmpCabParams {
            drive: 1.0,
            output_db: 12.0,
            ceiling_db: -6.0,
            cab_model: CabModel::British4x12,
            ..AmpCabParams::DEFAULT
        });
        let mut l = input.clone();
        let mut r = input.clone();
        amp.process_stereo(&mut l, &mut r);
        let ceil = 10f32.powf(-6.0 / 20.0);
        assert!(l.iter().chain(r.iter()).all(|v| v.abs() <= ceil + 1e-5));
        let mut amp2 = AmpCab::new(sr);
        amp2.set_params(AmpCabParams {
            drive: 1.0,
            output_db: 12.0,
            mix: 0.0,
            ..AmpCabParams::DEFAULT
        });
        let mut l2 = input.clone();
        let mut r2 = input.clone();
        amp2.process_stereo(&mut l2, &mut r2);
        assert!(l2.iter().zip(&input).all(|(a, b)| (*a - *b).abs() < 1e-5));
    }

    #[test]
    fn builtin_cab_irs_have_zero_dc_and_bounded_passband_gain() {
        let sr = 48_000.0_f32;
        for (model, probe_hz) in [
            (CabModel::British4x12, 800.0_f32),
            (CabModel::Recto4x12, 800.0),
            (CabModel::Twin2x12, 800.0),
            (CabModel::Ac302x12, 800.0),
            (CabModel::Bass8x10, 320.0),
        ] {
            let ir = bake_cab_ir(model, sr);
            let dc_sum: f32 = ir.iter().sum();
            assert!(
                dc_sum.abs() < 1e-4,
                "{model:?} IR should have ~0 DC gain, got {dc_sum:.6}"
            );
            let mut amp = AmpCab::new(sr);
            amp.set_params(AmpCabParams {
                drive: 0.0,
                cab_model: model,
                ..AmpCabParams::DEFAULT
            });
            let n = 2048;
            let mut l: Vec<f32> = (0..n)
                .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * probe_hz * i as f32 / sr))
                .collect();
            let mut r = l.clone();
            amp.process_stereo(&mut l, &mut r);
            let peak = l[256..].iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
            assert!(
                (0.15..=0.85).contains(&peak),
                "{model:?} passband peak on -6 dBFS sine should stay near unity, got {peak:.3}"
            );
        }
    }

    #[test]
    fn live_mix_and_output_step_is_smoothed() {
        let sr = 48_000.0;
        let mut amp = AmpCab::new(sr);
        let mut p = AmpCabParams {
            drive: 0.4,
            cab_model: CabModel::Bypass,
            mix: 0.2,
            output_db: -6.0,
            ..AmpCabParams::DEFAULT
        };
        amp.set_params(p);
        let mut l1 = vec![0.4_f32; 512];
        let mut r1 = l1.clone();
        amp.process_stereo(&mut l1, &mut r1);
        let last_before = l1[511];

        p.mix = 1.0;
        p.output_db = 6.0;
        amp.set_params(p);
        let mut l2 = vec![0.4_f32; 512];
        let mut r2 = l2.clone();
        amp.process_stereo(&mut l2, &mut r2);
        let boundary_jump = (l2[0] - last_before).abs();
        assert!(
            boundary_jump < 0.05,
            "live mix/output_db step should be smoothed without click: jump={boundary_jump:.5}"
        );
    }
}
