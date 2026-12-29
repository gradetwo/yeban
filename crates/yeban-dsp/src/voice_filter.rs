//! 逐声部静态滤波器（SFZ 滤波静态族的 DSP 落点）。

use crate::math::flush_denormal;
use crate::math::sanitise_sample_rate;

use core::f32::consts::TAU;

/// 截止频率钳制的下界（Hz；系数域，见模块文档）。
const MIN_CUTOFF_HZ: f32 = 1.0;
/// 截止频率钳制的上界（占采样率比例；系数域，见模块文档）。
const MAX_CUTOFF_FRACTION: f32 = 0.495;
/// 谐振的规范域（dB；与 `yeban-sfz` 的 `RESONANCE_MIN/MAX_DB` 同值，
const RESONANCE_DB_RANGE: (f32, f32) = (0.0, 40.0);
/// Q 的下限（与 [`crate::shaping::Biquad`] 的 `q.max(0.05)` 同值）：
const MIN_Q: f32 = 0.05;
/// ⭐ 增益型滤波（架子/峰值）的防御性钳制域（dB）。
const GAIN_DB_RANGE: (f32, f32) = (-96.0, 96.0);
/// ⭐ `pkf_2p`（二阶峰值 EQ）的 Q：SFZ v2 没有给它的带宽 opcode ⇒ 实现口径。
const PKF_Q: f32 = 1.0;

/// SFZ 滤波器类型在本 crate 的镜像（与 `yeban-sfz` 的 `FilterType`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceFilterKind {
    /// `lpf_1p`：一阶低通。
    Lowpass1p,
    /// `hpf_1p`：一阶高通。
    Highpass1p,
    /// `lpf_2p`：二阶低通。
    Lowpass2p,
    /// `hpf_2p`：二阶高通。
    Highpass2p,
    /// `bpf_2p`：二阶带通（恒 0 dB 峰值）。
    Bandpass2p,
    /// `brf_2p`：二阶带阻（陷波）。
    Bandreject2p,
    /// `lpf_4p`：四阶低通（两节级联）。
    Lowpass4p,
    /// `hpf_4p`：四阶高通（两节级联）。
    Highpass4p,
    /// `lpf_6p`：六阶低通（三节级联）。
    Lowpass6p,
    /// `hpf_6p`：六阶高通（三节级联）。
    Highpass6p,
    /// ⭐ `apf_1p`：一阶全通（SFZ v2 选项）。幅度恒 0 dB，只改相位。
    Allpass1p,
    /// ⭐ `pkf_2p`：二阶峰值 EQ（峰值增益 ＝ `resonance`，Q ＝ [`PKF_Q`]）。
    Peak2p,
    /// ⭐ `lsh`：低架 EQ（ARIA；架子增益 ＝ `gain_db`，斜率 S = 1）。
    LowShelf,
    /// ⭐ `hsh`：高架 EQ（ARIA；架子增益 ＝ `gain_db`，斜率 S = 1）。
    HighShelf,
    /// ⭐ `peq`：参数均衡（ARIA；峰值增益 ＝ `gain_db`，Q 由 `resonance` 给）。
    Peaking,
    /// `bpf_1p`：一阶带通族（SFZ v2）。单极点无法同时给出两端滚降，
    Bandpass1p,
    /// `brf_1p`：一阶带阻族（SFZ v2）。温和 Q 的陷波节，见
    Bandreject1p,
    /// `lpf_2p_sv`：二阶低通，状态变量（TPT/SVF）拓扑。
    Lowpass2pSv,
    /// `hpf_2p_sv`：二阶高通，状态变量拓扑。
    Highpass2pSv,
    /// `bpf_2p_sv`：二阶带通，状态变量拓扑。
    Bandpass2pSv,
    /// `brf_2p_sv`：二阶带阻，状态变量拓扑。
    Bandreject2pSv,
    /// `comb`：梳状滤波（SFZ v2，延迟 ＝ 1/cutoff）。本落点为
    Comb,
    /// `pink`：粉噪整形（SFZ v2）。Paul Kellet 三极点并联形，见
    Pink,
}

impl VoiceFilterKind {
    /// 级联节数：一阶/二阶 = 1 节，4p = 2 节，6p = 3 节。
    #[must_use]
    pub fn sections(self) -> usize {
        match self {
            VoiceFilterKind::Lowpass1p
            | VoiceFilterKind::Highpass1p
            | VoiceFilterKind::Allpass1p
            | VoiceFilterKind::Lowpass2p
            | VoiceFilterKind::Highpass2p
            | VoiceFilterKind::Bandpass2p
            | VoiceFilterKind::Bandreject2p
            | VoiceFilterKind::Peak2p
            | VoiceFilterKind::LowShelf
            | VoiceFilterKind::HighShelf
            | VoiceFilterKind::Peaking
            | VoiceFilterKind::Bandpass1p
            | VoiceFilterKind::Bandreject1p
            | VoiceFilterKind::Lowpass2pSv
            | VoiceFilterKind::Highpass2pSv
            | VoiceFilterKind::Bandpass2pSv
            | VoiceFilterKind::Bandreject2pSv
            | VoiceFilterKind::Comb => 1,
            VoiceFilterKind::Pink => 3,
            VoiceFilterKind::Lowpass4p | VoiceFilterKind::Highpass4p => 2,
            VoiceFilterKind::Lowpass6p | VoiceFilterKind::Highpass6p => 3,
        }
    }

    /// ⭐ 紧凑编码（[`VoiceFilter`] 自带配置用；`0` ＝ 无类型/直通）。
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            VoiceFilterKind::Lowpass1p => 1,
            VoiceFilterKind::Highpass1p => 2,
            VoiceFilterKind::Lowpass2p => 3,
            VoiceFilterKind::Highpass2p => 4,
            VoiceFilterKind::Bandpass2p => 5,
            VoiceFilterKind::Bandreject2p => 6,
            VoiceFilterKind::Lowpass4p => 7,
            VoiceFilterKind::Highpass4p => 8,
            VoiceFilterKind::Lowpass6p => 9,
            VoiceFilterKind::Highpass6p => 10,
            VoiceFilterKind::Allpass1p => 11,
            VoiceFilterKind::Peak2p => 12,
            VoiceFilterKind::LowShelf => 13,
            VoiceFilterKind::HighShelf => 14,
            VoiceFilterKind::Peaking => 15,
            VoiceFilterKind::Bandpass1p => 16,
            VoiceFilterKind::Bandreject1p => 17,
            VoiceFilterKind::Lowpass2pSv => 18,
            VoiceFilterKind::Highpass2pSv => 19,
            VoiceFilterKind::Bandpass2pSv => 20,
            VoiceFilterKind::Bandreject2pSv => 21,
            VoiceFilterKind::Comb => 22,
            VoiceFilterKind::Pink => 23,
        }
    }

    /// [`Self::code`] 的逆（认不出 ⇒ `None`）。
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(VoiceFilterKind::Lowpass1p),
            2 => Some(VoiceFilterKind::Highpass1p),
            3 => Some(VoiceFilterKind::Lowpass2p),
            4 => Some(VoiceFilterKind::Highpass2p),
            5 => Some(VoiceFilterKind::Bandpass2p),
            6 => Some(VoiceFilterKind::Bandreject2p),
            7 => Some(VoiceFilterKind::Lowpass4p),
            8 => Some(VoiceFilterKind::Highpass4p),
            9 => Some(VoiceFilterKind::Lowpass6p),
            10 => Some(VoiceFilterKind::Highpass6p),
            11 => Some(VoiceFilterKind::Allpass1p),
            12 => Some(VoiceFilterKind::Peak2p),
            13 => Some(VoiceFilterKind::LowShelf),
            14 => Some(VoiceFilterKind::HighShelf),
            15 => Some(VoiceFilterKind::Peaking),
            16 => Some(VoiceFilterKind::Bandpass1p),
            17 => Some(VoiceFilterKind::Bandreject1p),
            18 => Some(VoiceFilterKind::Lowpass2pSv),
            19 => Some(VoiceFilterKind::Highpass2pSv),
            20 => Some(VoiceFilterKind::Bandpass2pSv),
            21 => Some(VoiceFilterKind::Bandreject2pSv),
            22 => Some(VoiceFilterKind::Comb),
            23 => Some(VoiceFilterKind::Pink),
            _ => None,
        }
    }
}

/// 一节滤波（双二阶形，含一阶的退化形）：系数 `(b0, b1, b2, a1, a2)`
#[derive(Debug, Clone, Copy, PartialEq)]
struct Section {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    v1: f32,
    v2: f32,
}

impl Section {
    const IDENTITY: Section = Section {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
        v1: 0.0,
        v2: 0.0,
    };

    fn set(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv = 1.0 / a0;
        self.b0 = b0 * inv;
        self.b1 = b1 * inv;
        self.b2 = b2 * inv;
        self.a1 = a1 * inv;
        self.a2 = a2 * inv;
        self.v1 = 0.0;
        self.v2 = 0.0;
    }

    /// RBJ 二阶低通（与 [`crate::shaping::Biquad::lowpass`] 同式）。
    fn lowpass(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(MIN_Q));
        self.set(
            (1.0 - cos) * 0.5,
            1.0 - cos,
            (1.0 - cos) * 0.5,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        );
    }

    /// RBJ 二阶高通（与 [`crate::shaping::Biquad::highpass`] 同式）。
    fn highpass(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(MIN_Q));
        self.set(
            (1.0 + cos) * 0.5,
            -(1.0 + cos),
            (1.0 + cos) * 0.5,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        );
    }

    /// RBJ 二阶带通，恒 0 dB 峰值增益形（与
    fn bandpass(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(MIN_Q));
        self.set(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// RBJ 二阶带阻（陷波）。
    fn bandreject(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(MIN_Q));
        self.set(1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// 一阶低通（单极点 RC 形，套双二阶递推：`b2 = a2 = 0`）。
    fn lowpass_1p(&mut self, sample_rate: f32, freq: f32) {
        let p = libm::expf(-TAU * freq / sample_rate);
        self.set(1.0 - p, 0.0, 0.0, 1.0, -p, 0.0);
    }

    /// 一阶高通（单极点 RC 形，套双二阶递推：`b2 = a2 = 0`）。
    fn highpass_1p(&mut self, sample_rate: f32, freq: f32) {
        let p = libm::expf(-TAU * freq / sample_rate);
        self.set(p, -p, 0.0, 1.0, -p, 0.0);
    }

    /// ⭐ 一阶全通（`apf_1p`）：`H(z) = (a + z⁻¹)/(1 + a z⁻¹)`，
    fn allpass_1p(&mut self, sample_rate: f32, freq: f32) {
        let t = libm::tanf(core::f32::consts::PI * freq / sample_rate);
        let a = (t - 1.0) / (t + 1.0);
        self.set(a, 1.0, 0.0, 1.0, a, 0.0);
    }

    /// ⭐ RBJ 峰值均衡（`peq` / `pkf_2p`）：中心 `freq`、带宽 `q`、
    fn peaking(&mut self, sample_rate: f32, freq: f32, q: f32, gain_db: f32) {
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(MIN_Q));
        self.set(
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        );
    }

    /// ⭐ RBJ 低架（`lsh`），斜率 `S = 1`（与
    fn low_shelf(&mut self, sample_rate: f32, freq: f32, gain_db: f32) {
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * 0.5 * core::f32::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        self.set(
            a * ((a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha),
            (a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha,
        );
    }

    /// ⭐ RBJ 高架（`hsh`），斜率 `S = 1`（与
    fn high_shelf(&mut self, sample_rate: f32, freq: f32, gain_db: f32) {
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * 0.5 * core::f32::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        self.set(
            a * ((a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha),
            (a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha,
        );
    }

    /// `bpf_1p`：SFZ 一阶带通族。单极点无法同时给出 DC 与高频滚降，
    fn bandpass_1p(&mut self, sample_rate: f32, freq: f32) {
        self.bandpass(sample_rate, freq, core::f32::consts::FRAC_1_SQRT_2);
    }

    /// `brf_1p`：SFZ 一阶带阻族，同 [`Self::bandpass_1p`] 的取舍，
    fn bandreject_1p(&mut self, sample_rate: f32, freq: f32) {
        self.bandreject(sample_rate, freq, core::f32::consts::FRAC_1_SQRT_2);
    }

    /// 二阶状态变量（TPT/SVF）滤波器族：`g = tan(π·fc/sr)` 预扭曲，
    fn sv_coeffs(&mut self, sample_rate: f32, freq: f32, q: f32, kind: u8) {
        let g = libm::tanf(core::f32::consts::PI * freq / sample_rate);
        let k = 1.0 / q.max(MIN_Q);
        let d0 = 1.0 + k * g + g * g;
        let d1 = 2.0 * (g * g - 1.0);
        let d2 = 1.0 - k * g + g * g;
        let (b0, b1, b2) = match kind {
            0 => (g * g, 2.0 * g * g, g * g),    // LP
            1 => (1.0, -2.0, 1.0),               // HP
            2 => (g, 0.0, -g),                   // BP
            _ => (1.0 + g * g, d1, 1.0 + g * g), // Notch (BR)
        };
        self.set(b0, b1, b2, d0, d1, d2);
    }

    /// `comb`：SFZ 的 comb（延迟 = 1/cutoff）在本版以**基模梳状共振**
    fn comb_resonator(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(MIN_Q));
        self.set(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// `pink`：Paul Kellet 三极点并联粉噪整形的一节（一阶低通形）。
    fn pink_pole(&mut self, a: f32, b: f32) {
        self.set(b, 0.0, 0.0, 1.0, -a, 0.0);
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let y = self.b0 * x + self.v1;
        if !y.is_finite() {
            self.v1 = 0.0;
            self.v2 = 0.0;
            return 0.0;
        }
        let v1 = self.b1 * x - self.a1 * y + self.v2;
        let v2 = self.b2 * x - self.a2 * y;
        if v1.is_finite() && v2.is_finite() {
            self.v1 = flush_denormal(v1);
            self.v2 = flush_denormal(v2);
        } else {
            self.v1 = 0.0;
            self.v2 = 0.0;
        }
        y
    }
}

/// 一只声部的静态滤波器：至多 3 节级联，单声道，`Copy`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceFilter {
    sections: [Section; 3],
    active: u8,
    /// ⭐ 配置类型码（[`VoiceFilterKind::code`]；`0` ＝ 直通）。
    kind_code: u8,
    /// ⭐ 配置时的截止频率（Hz，已钳进合法域；`retune` 命中同值时跳过重算）。
    cutoff_hz: f32,
    /// ⭐ 配置时的谐振（dB，已钳进规范域；retune 时原样复用）。
    resonance_db: f32,
    /// ⭐ 配置时的 `fil_gain`（dB，已钳进防御域；retune 时原样复用）。
    gain_db: f32,
    /// ⭐ 配置时的采样率（已 [`sanitise_sample_rate`]；retune 时原样复用）。
    sample_rate: f32,
}

impl VoiceFilter {
    /// 直通滤波器：[`VoiceFilter::process`] 原样返回输入（逐位恒等）。
    pub const BYPASSED: VoiceFilter = VoiceFilter {
        sections: [Section::IDENTITY; 3],
        active: 0,
        kind_code: 0,
        cutoff_hz: 0.0,
        resonance_db: 0.0,
        gain_db: 0.0,
        sample_rate: 0.0,
    };

    /// 按 (类型, 有效截止 Hz, 谐振 dB, 增益 dB, 采样率) 配置一只新滤波器
    #[must_use]
    pub fn configured(
        kind: VoiceFilterKind,
        cutoff_hz: f32,
        resonance_db: f32,
        gain_db: f32,
        sample_rate: f32,
    ) -> VoiceFilter {
        if cutoff_hz.is_nan() {
            return VoiceFilter::BYPASSED;
        }
        let sample_rate = sanitise_sample_rate(sample_rate);
        let freq = cutoff_hz.clamp(MIN_CUTOFF_HZ, sample_rate * MAX_CUTOFF_FRACTION);
        let db = if resonance_db.is_finite() {
            resonance_db.clamp(RESONANCE_DB_RANGE.0, RESONANCE_DB_RANGE.1)
        } else {
            0.0
        };
        let gain = if gain_db.is_finite() {
            gain_db.clamp(GAIN_DB_RANGE.0, GAIN_DB_RANGE.1)
        } else {
            0.0
        };
        let sections = kind.sections();
        let q = if db == 0.0 {
            1.0
        } else {
            libm::powf(10.0, db / f32::from(sections as u8) / 20.0)
        };
        let mut filter = VoiceFilter::BYPASSED;
        filter.active = sections as u8;
        filter.kind_code = kind.code();
        filter.cutoff_hz = freq;
        filter.resonance_db = db;
        filter.gain_db = gain;
        filter.sample_rate = sample_rate;
        if matches!(kind, VoiceFilterKind::Pink) {
            let poles = [
                (0.997_65_f32, 0.099_046_f32),
                (0.963, 0.296_516),
                (0.57, 1.052_691),
            ];
            for (section, &(pa, pb)) in filter.sections.iter_mut().zip(&poles) {
                section.pink_pole(pa, pb);
            }
        } else if sections > 0 {
            let first = &mut filter.sections[0];
            match kind {
                VoiceFilterKind::Lowpass1p => first.lowpass_1p(sample_rate, freq),
                VoiceFilterKind::Highpass1p => first.highpass_1p(sample_rate, freq),
                VoiceFilterKind::Lowpass2p
                | VoiceFilterKind::Lowpass4p
                | VoiceFilterKind::Lowpass6p => first.lowpass(sample_rate, freq, q),
                VoiceFilterKind::Highpass2p
                | VoiceFilterKind::Highpass4p
                | VoiceFilterKind::Highpass6p => first.highpass(sample_rate, freq, q),
                VoiceFilterKind::Bandpass2p => first.bandpass(sample_rate, freq, q),
                VoiceFilterKind::Bandreject2p => first.bandreject(sample_rate, freq, q),
                VoiceFilterKind::Allpass1p => first.allpass_1p(sample_rate, freq),
                VoiceFilterKind::Peak2p => first.peaking(sample_rate, freq, PKF_Q, db),
                VoiceFilterKind::LowShelf => first.low_shelf(sample_rate, freq, gain),
                VoiceFilterKind::HighShelf => first.high_shelf(sample_rate, freq, gain),
                VoiceFilterKind::Peaking => first.peaking(sample_rate, freq, q, gain),
                VoiceFilterKind::Bandpass1p => first.bandpass_1p(sample_rate, freq),
                VoiceFilterKind::Bandreject1p => first.bandreject_1p(sample_rate, freq),
                VoiceFilterKind::Lowpass2pSv => first.sv_coeffs(sample_rate, freq, q, 0),
                VoiceFilterKind::Highpass2pSv => first.sv_coeffs(sample_rate, freq, q, 1),
                VoiceFilterKind::Bandpass2pSv => first.sv_coeffs(sample_rate, freq, q, 2),
                VoiceFilterKind::Bandreject2pSv => first.sv_coeffs(sample_rate, freq, q, 3),
                VoiceFilterKind::Comb => first.comb_resonator(sample_rate, freq, q * 4.0),
                VoiceFilterKind::Pink => unreachable!("Pink 已走上方粉红噪声专用分支"),
            }
            let template = filter.sections[0];
            for section in filter.sections.iter_mut().take(sections).skip(1) {
                *section = template;
            }
        }
        filter
    }

    /// `pink` 的专用标记（并联求和，不走级联）。
    #[must_use]
    const fn is_pink(&self) -> bool {
        self.kind_code == VoiceFilterKind::Pink.code()
    }

    /// 是否直通（没有有效节）。
    #[must_use]
    pub fn is_bypassed(&self) -> bool {
        self.active == 0
    }

    /// ⭐ **调制入口**（SFZ 包络族片，`fileg_*` 的落点）：换截止、**保状态**。
    pub fn retune_cutoff(&mut self, cutoff_hz: f32) {
        self.retune(cutoff_hz, self.resonance_db);
    }

    /// ⭐ **调制入口（截止＋谐振版）**（SFZ LFO 片，`lfoN_resonance` 的落点）：
    pub fn retune(&mut self, cutoff_hz: f32, resonance_db: f32) {
        if self.active == 0 || !cutoff_hz.is_finite() {
            return;
        }
        let freq = cutoff_hz.clamp(MIN_CUTOFF_HZ, self.sample_rate * MAX_CUTOFF_FRACTION);
        let db = if resonance_db.is_finite() {
            resonance_db.clamp(RESONANCE_DB_RANGE.0, RESONANCE_DB_RANGE.1)
        } else {
            0.0
        };
        if freq == self.cutoff_hz && db == self.resonance_db {
            return;
        }
        let Some(kind) = VoiceFilterKind::from_code(self.kind_code) else {
            return;
        };
        let states = [
            (self.sections[0].v1, self.sections[0].v2),
            (self.sections[1].v1, self.sections[1].v2),
            (self.sections[2].v1, self.sections[2].v2),
        ];
        *self = VoiceFilter::configured(
            kind,
            cutoff_hz,
            resonance_db,
            self.gain_db,
            self.sample_rate,
        );
        for (section, (v1, v2)) in self.sections.iter_mut().zip(states) {
            section.v1 = if v1.is_finite() { v1 } else { 0.0 };
            section.v2 = if v2.is_finite() { v2 } else { 0.0 };
        }
    }

    /// 复位为直通（退休一个声部槽时调用；与重新 `configured` 等价于换新）。
    pub fn reset(&mut self) {
        *self = VoiceFilter::BYPASSED;
    }

    /// 逐样本处理一个单声道样本。直通时**原样返回**（逐位恒等）。
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        match self.active {
            0 => x,
            1 => self.sections[0].process(x),
            2 => {
                let y = self.sections[0].process(x);
                self.sections[1].process(y)
            }
            _ => {
                if self.is_pink() {
                    let s0 = self.sections[0].process(x);
                    let s1 = self.sections[1].process(x);
                    let s2 = self.sections[2].process(x);
                    let y = (s0 + s1 + s2 + 0.184_8_f32 * x) * 0.28_f32;
                    return if y.is_finite() { y } else { 0.0 };
                }
                let y = self.sections[0].process(x);
                let y = self.sections[1].process(y);
                self.sections[2].process(y)
            }
        }
    }

    /// 本滤波器在 `freq`（Hz）处的幅频响应（dB），供测试与诊断
    #[must_use]
    pub fn response_db(&self, freq: f32, sample_rate: f32) -> f32 {
        if self.active == 0 {
            return 0.0;
        }
        let sr = sanitise_sample_rate(sample_rate);
        let f = freq.clamp(1.0, sr * 0.499);
        let w = TAU * (f / sr);
        let (sin_w, cos_w) = libm::sincosf(w);
        if self.is_pink() {
            let mut re = 0.184_8_f32;
            let mut im = 0.0f32;
            for section in self.sections.iter().take(usize::from(self.active)) {
                let den_re = 1.0 + section.a1 * cos_w;
                let den_im = -section.a1 * sin_w;
                let den_sq = den_re * den_re + den_im * den_im;
                if den_sq > 1e-12 {
                    re += section.b0 * den_re / den_sq;
                    im -= section.b0 * den_im / den_sq;
                }
            }
            let mag_sq = (re * re + im * im) * 0.28_f32 * 0.28_f32;
            return if mag_sq > 1e-12 {
                10.0 * libm::log10f(mag_sq)
            } else {
                -120.0
            };
        }
        let (sin_2w, cos_2w) = libm::sincosf(2.0 * w);
        let mut total_db = 0.0f32;
        for section in self.sections.iter().take(usize::from(self.active)) {
            let num_re = section.b0 + section.b1 * cos_w + section.b2 * cos_2w;
            let num_im = -section.b1 * sin_w - section.b2 * sin_2w;
            let den_re = 1.0 + section.a1 * cos_w + section.a2 * cos_2w;
            let den_im = -section.a1 * sin_w - section.a2 * sin_2w;
            let num_sq = num_re * num_re + num_im * num_im;
            let den_sq = den_re * den_re + den_im * den_im;
            if den_sq <= 1e-12 {
                continue;
            }
            let mag_sq = num_sq / den_sq;
            if mag_sq > 1e-12 {
                total_db += 10.0 * libm::log10f(mag_sq);
            } else {
                total_db += -120.0;
            }
        }
        total_db
    }
}

/// ⭐ **ARIA 三段参数 EQ**（`eq1_*` / `eq2_*` / `eq3_*` 的 DSP 落点）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreeBandEq {
    sections: [Section; 3],
    /// 三位激活掩码：`bit 0` = Band 1、`bit 1` = Band 2、`bit 2` = Band 3。
    active_mask: u8,
    configured: bool,
}

impl ThreeBandEq {
    /// 直通 EQ：`process` 原样返回输入，一个递推都不跑。
    pub const BYPASSED: ThreeBandEq = ThreeBandEq {
        sections: [Section::IDENTITY; 3],
        active_mask: 0,
        configured: false,
    };

    /// 按三段生效读数配置/更新系数。**第一次**配置状态清零（note-on 语义）；
    pub fn configure(&mut self, bands: [ThreeBandEqBand; 3], sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let states = [
            (self.sections[0].v1, self.sections[0].v2),
            (self.sections[1].v1, self.sections[1].v2),
            (self.sections[2].v1, self.sections[2].v2),
        ];
        let mut active_mask = 0u8;
        for (index, band) in bands.into_iter().enumerate() {
            let section = &mut self.sections[index];
            if band.active && band.gain_db != 0.0 && band.freq_hz.is_finite() {
                let freq = band
                    .freq_hz
                    .clamp(MIN_CUTOFF_HZ, sample_rate * MAX_CUTOFF_FRACTION);
                match band.kind {
                    ThreeBandEqKind::Peak => {
                        let q = bandwidth_q(band.bw_octaves);
                        section.peaking(sample_rate, freq, q, band.gain_db);
                    }
                    ThreeBandEqKind::LowShelf => {
                        section.low_shelf(sample_rate, freq, band.gain_db);
                    }
                    ThreeBandEqKind::HighShelf => {
                        section.high_shelf(sample_rate, freq, band.gain_db);
                    }
                }
                active_mask |= 1u8 << index;
            } else {
                *section = Section::IDENTITY;
            }
            if self.configured {
                section.v1 = if states[index].0.is_finite() {
                    states[index].0
                } else {
                    0.0
                };
                section.v2 = if states[index].1.is_finite() {
                    states[index].1
                } else {
                    0.0
                };
            }
        }
        self.active_mask = active_mask;
        self.configured = true;
    }

    /// 复位为直通（新声部触发 / 槽退休时调用）。
    pub fn reset(&mut self) {
        *self = ThreeBandEq::BYPASSED;
    }

    /// 三段 EQ 是否处于完全直通状态（`active_mask == 0`）。
    #[inline]
    #[must_use]
    pub const fn is_bypassed(&self) -> bool {
        self.active_mask == 0
    }

    /// 逐样本处理单声道输入；直通时**原样返回**。
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if self.active_mask == 0 {
            return x;
        }
        let mut y = x;
        if (self.active_mask & 1) != 0 {
            y = self.sections[0].process(y);
        }
        if (self.active_mask & 2) != 0 {
            y = self.sections[1].process(y);
        }
        if (self.active_mask & 4) != 0 {
            y = self.sections[2].process(y);
        }
        y
    }
}

/// 一段 EQ 的滤波器拓扑（与 SFZ 的 `eqN_type` 一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreeBandEqKind {
    /// `peak`：RBJ 参数峰值。
    Peak,
    /// `lshelf`：RBJ 低频架（斜率 `S = 1`）。
    LowShelf,
    /// `hshelf`：RBJ 高频架（斜率 `S = 1`）。
    HighShelf,
}

/// 一段 EQ 的 DSP 入参（`q` 已由带宽八度换算好）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreeBandEqBand {
    /// 滤波器拓扑。
    pub kind: ThreeBandEqKind,
    /// 中心频率（Hz）。
    pub freq_hz: f32,
    /// 带宽（八度）。
    pub bw_octaves: f32,
    /// 峰值增益（dB）。
    pub gain_db: f32,
    /// 该段是否进 DSP（`false` ⇒ 恒等节）。
    pub active: bool,
}

/// RBJ 的"带宽八度 → Q"换算（`Q = sqrt(2^bw) / (2^bw − 1)`），钳进
#[must_use]
fn bandwidth_q(bw_octaves: f32) -> f32 {
    let bw = bw_octaves.clamp(0.001, 4.0);
    let two_pow = libm::exp2f(bw);
    (libm::sqrtf(two_pow) / (two_pow - 1.0)).clamp(MIN_Q, 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure_sine_gain_db(eq: &mut ThreeBandEq, freq_hz: f32, sr: f32) -> f32 {
        let n = 4096usize;
        let mut dry_sq = 0.0f64;
        let mut wet_sq = 0.0f64;
        for i in 0..n {
            let x = libm::sinf(TAU * freq_hz * (i as f32) / sr) * 0.25;
            let y = eq.process(x);
            if i >= n / 2 {
                dry_sq += f64::from(x) * f64::from(x);
                wet_sq += f64::from(y) * f64::from(y);
            }
        }
        (10.0 * libm::log10(wet_sq / dry_sq.max(1e-18))) as f32
    }

    /// Regression test: enabling Band 2 or Band 3 while Band 1 is inactive must
    /// still run the enabled section(s) rather than skipping them by active count.
    #[test]
    fn three_band_eq_sparse_active_bands_process_correctly() {
        let sr = 48_000.0;
        let off = ThreeBandEqBand {
            kind: ThreeBandEqKind::Peak,
            freq_hz: 1000.0,
            bw_octaves: 1.0,
            gain_db: 0.0,
            active: false,
        };
        let band2_peak = ThreeBandEqBand {
            kind: ThreeBandEqKind::Peak,
            freq_hz: 1000.0,
            bw_octaves: 1.0,
            gain_db: 6.0,
            active: true,
        };
        let band3_shelf = ThreeBandEqBand {
            kind: ThreeBandEqKind::HighShelf,
            freq_hz: 3000.0,
            bw_octaves: 1.0,
            gain_db: 9.0,
            active: true,
        };

        // Band 3 only
        let mut eq3 = ThreeBandEq::BYPASSED;
        eq3.configure([off, off, band3_shelf], sr);
        assert!(!eq3.is_bypassed());
        let g3 = measure_sine_gain_db(&mut eq3, 8000.0, sr);
        assert!(
            g3 > 7.5 && g3 < 10.0,
            "Band 3 only (+9 dB high shelf @ 3 kHz) should boost 8 kHz by ~9 dB, got {g3:.2} dB"
        );

        // Band 2 only
        let mut eq2 = ThreeBandEq::BYPASSED;
        eq2.configure([off, band2_peak, off], sr);
        let g2 = measure_sine_gain_db(&mut eq2, 1000.0, sr);
        assert!(
            g2 > 5.0 && g2 < 7.0,
            "Band 2 only (+6 dB peak @ 1 kHz) should boost 1 kHz by ~6 dB, got {g2:.2} dB"
        );

        // Band 1 + Band 3 (Band 2 inactive)
        let band1_low = ThreeBandEqBand {
            kind: ThreeBandEqKind::LowShelf,
            freq_hz: 200.0,
            bw_octaves: 1.0,
            gain_db: -6.0,
            active: true,
        };
        let mut eq13 = ThreeBandEq::BYPASSED;
        eq13.configure([band1_low, off, band3_shelf], sr);
        let g_low = measure_sine_gain_db(&mut eq13, 80.0, sr);
        eq13.reset();
        eq13.configure([band1_low, off, band3_shelf], sr);
        let g_high = measure_sine_gain_db(&mut eq13, 8000.0, sr);
        assert!(
            g_low < -4.0,
            "Band 1 low shelf cut should attenuate 80 Hz, got {g_low:.2} dB"
        );
        assert!(
            g_high > 7.5,
            "Band 3 high shelf boost should still apply when Band 2 is off, got {g_high:.2} dB"
        );
    }
}
