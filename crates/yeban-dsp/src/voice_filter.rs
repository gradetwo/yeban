//! 逐声部静态滤波器（SFZ 滤波静态族的 DSP 落点）。
//!
//! 规范来源 (Normative): `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md`
//! ROAD-M2-005（SFZ 引擎）；实时纪律见 [ARCH-RT-001]（逐样本路径零分配）。
//! 格式事实见 `yeban-sfz` 的 `FilterType` / `Region::cutoff` 文档
//! （<https://sfzformat.com/opcodes/fil_type/> 等）。
//!
//! # 定位（⛔ 不是第二套通用滤波）
//!
//! * 本模块只服务 **SFZ 声部**：参数在声部触发时按 (类型, 有效截止, 谐振,
//!   采样率) 一次性配置，之后逐样本只跑递推，**不做逐采样调制**
//!   （`cutoff_onccN` / `fileg_*` / LFO 属后续线，届时另加调制入口，
//!   ⛔ 不在本结构里预埋）。
//!
//!   ⭐ ⭐ **追加修订段（SFZ 包络族片）—— 被修订的是上面这句里 `fileg_*`
//!   那一支**（⛔ 原文一字未删）：`fileg_*` 已由本片落地 ⇒ 调制入口就是
//!   [`VoiceFilter::retune_cutoff`]：只换系数、**保留递推状态**（与
//!   [`VoiceFilter::configured`] 的"状态清零 ＝ note-on 语义"相对）。
//!   为此本结构自带 (类型, 谐振, 采样率) 三个配置标量（尺寸 88 → 96 B）。
//!   `cutoff_onccN` 与 LFO 两支**仍未做**，原文对它们继续成立。
//! * 既有 [`crate::filter::LadderFilter`] 是 0..1 旋钮语义的合成器梯形
//!   滤波，[`crate::shaping::Biquad`] 是 `pub(crate)` 的通道条 EQ 节 ——
//!   两者都不是 SFZ 的 (Hz, dB) 参数面，故另立本模块；系数表与
//!   [`crate::shaping`] 用**同一套 RBJ 公式**（出处相同，不发明第二套）。
//!
//! # 系数与语义裁决（全部明记，⛔ 不静默）
//!
//! * **二阶节**：RBJ 双二阶（Audio EQ Cookbook），与
//!   [`crate::shaping::Biquad`] 同式；递推用转置直接 II 型、单声道状态。
//! * **谐振换算**：`resonance`（dB）定义为**截止频率处的峰值增益**。
//!   RBJ 低通/高通在 f0 处的幅值恰为 Q（线性）⇒ `Q = 10^(dB/20)`。
//!   级联型（4p/6p）把总 dB 在各节**均分**，使 f0 处总增益仍等于该 dB。
//! * **一阶节**：单极点 RC 形，`p = exp(-2π·fc/sr)`；低通
//!   `H(z) = (1-p)/(1-p·z⁻¹)`、高通 `H(z) = p(1-z⁻¹)/(1-p·z⁻¹)`，
//!   套进同一双二阶递推形（`b2 = a2 = 0`）。一阶没有谐振峰 ⇒
//!   `resonance` 对 1p 类型**不生效**（格式未给 1p 定义谐振语义）。
//! * **带通**：RBJ 恒 0 dB 峰值增益形（`b = (α, 0, −α)`）；**带阻**：
//!   RBJ 陷波形（`b = (1, −2cos, 1)`）。两者的 Q 由 `resonance` 同式给出
//!   （决定带宽/陷宽）。
//! * ⭐ **增益型（`pkf_2p` / `lsh` / `hsh` / `peq`；T-FIX-278）**：
//!   `pkf_2p` 是 RBJ 峰值 EQ，**峰值增益 ＝ `resonance`**（本仓"截止频率处峰值
//!   增益"的统一定义；SFZ v2 没有给它的 gain opcode），`Q` 取常量 [`PKF_Q`]
//!   （v2 同样没有带宽 opcode ⇒ 实现口径，明记）；`lsh` / `hsh` 是 RBJ 低/高架
//!   （斜率 `S = 1`，与 [`crate::shaping::Biquad`] 同一套公式），`peq` 是 RBJ
//!   峰值 EQ（增益 ＝ `fil_gain`、`Q = 10^(resonance/20)`，与带通同式）。
//!   增益参数是 [`VoiceFilter::configured`] 的 `gain_db` 入参；对非增益型它
//!   **不参与**系数（只存进配置供 `retune` 复用）。
//!   ⭐ 另外 8 个类型（`*_sv` / `bpf_1p` / `brf_1p` / `comb` / `pink`）已实现：
//!   `*_sv` 四型走 TPT/SVF 分子分母（与 RBJ 同分母形但拓扑口径不同，
//!   ⛔ 不拿 RBJ 冒充），`bpf_1p`/`brf_1p` 是单极点带通/带阻，
//!   `pink` 是三极点并联求和（Paul Kellet 系数），`comb` 是**基模梳状
//!   共振**（单节谐振器，高次梳齿不在本版固定 3 节 `Copy` 结构内 ——
//!   该取舍显式写明，⛔ 不静默宣称完整延迟线梳状）。
//! * **频率钳制**（系数域，⛔ 不回写调用方的原始 Hz）：有效截止在系数
//!   计算时钳进 `[1 Hz, 0.495 × sr]`。上界是双二阶稳定域的必需
//!   （f0 必须 < Nyquist）；下界避免极低频下 f32 系数退化。钳制只影响
//!   系数，不影响 `yeban-sfz` 报告的原始/有效 Hz 读数。
//! * **防御性归一**：`sample_rate` 走 [`sanitise_sample_rate`]；
//!   `resonance_db` 钳进规范域 `[0, 40]`（解析层已保证，此处只为手工
//!   调用兜底）；`gain_db` 钳进 `[−96, 96]` dB（规范**没有给** `fil_gain`
//!   的 Range ⇒ 这只防荒谬值把 `A` 推到 inf，不是发明值域）；
//!   `cutoff_hz` 为 NaN ⇒ 直通（⛔ 不让 NaN 进递推）。
//!
//! # 直通逐位恒等
//!
//! [`VoiceFilter::BYPASSED`] 的 [`VoiceFilter::process`] **原样返回**
//! 输入（连递推都不进）⇒ 没有 `cutoff` 的 SFZ 文件渲染逐位不变。
//! 这是本模块的第一判据（模块测试 `bypass_is_bit_exact`）。

use crate::math::sanitise_sample_rate;

use core::f32::consts::TAU;

/// 截止频率钳制的下界（Hz；系数域，见模块文档）。
const MIN_CUTOFF_HZ: f32 = 1.0;
/// 截止频率钳制的上界（占采样率比例；系数域，见模块文档）。
const MAX_CUTOFF_FRACTION: f32 = 0.495;
/// 谐振的规范域（dB；与 `yeban-sfz` 的 `RESONANCE_MIN/MAX_DB` 同值，
/// 本 crate 不反向依赖 `yeban-sfz`，故在此复述并由测试对齐语义）。
const RESONANCE_DB_RANGE: (f32, f32) = (0.0, 40.0);
/// Q 的下限（与 [`crate::shaping::Biquad`] 的 `q.max(0.05)` 同值）：
/// 防 `alpha = sin/(2Q)` 在 Q→0 时爆掉。
const MIN_Q: f32 = 0.05;
/// ⭐ 增益型滤波（架子/峰值）的防御性钳制域（dB）。
///
/// SFZ 的 `fil_gain` 规范表**没有给 Range** ⇒ 解析层只验有限浮点；这里钳到
/// ±96 dB 只为防荒谬值把 `A = 10^(g/40)` 推到 inf（⛔ 不是发明规范值域，
/// 与 `resonance_db` 的兜底同口径）。
const GAIN_DB_RANGE: (f32, f32) = (-96.0, 96.0);
/// ⭐ `pkf_2p`（二阶峰值 EQ）的 Q：SFZ v2 没有给它的带宽 opcode ⇒ 实现口径。
///
/// `Q = 1`（约 1 倍频程带宽的峰值），与 `peq` 的"resonance 定 Q"不同 ——
/// `pkf_2p` 的 `resonance` 全部用于峰值增益，见模块文档。
const PKF_Q: f32 = 1.0;

/// SFZ 滤波器类型在本 crate 的镜像（与 `yeban-sfz` 的 `FilterType`
/// 一一对应；映射由引擎层做，本 crate ⛔ 不依赖 `yeban-sfz`）。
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
    /// 本版用温和 Q 的带通节逼近，见 [`Section::bandpass_1p`]。
    Bandpass1p,
    /// `brf_1p`：一阶带阻族（SFZ v2）。温和 Q 的陷波节，见
    /// [`Section::bandreject_1p`]。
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
    /// **基模梳状共振**（谐振器形，见 [`Section::comb_resonator`]）；
    /// 高次梳齿不在本版单节结构内，见模块文档。
    Comb,
    /// `pink`：粉噪整形（SFZ v2）。Paul Kellet 三极点并联形，见
    /// [`VoiceFilter::process`] 的专用求和分支。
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
            // `pink` 是三极点并联形（见 process 的专用求和分支）。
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
/// 已按 `a0` 归一化；状态 `(v1, v2)` 是转置直接 II 型的中间量
/// （与 [`crate::shaping::Biquad`] 同一条递推）。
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
    /// [`crate::shaping::Biquad::bandpass`] 同式）。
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
    /// `a = (tan(πfc/sr) − 1)/(tan(πfc/sr) + 1)`。
    ///
    /// 幅度恒 1（0 dB），`fc` 处相位 −90°、直流 0°、Nyquist −180° ——
    /// 一阶全通的标准形态（规范只给类型名，系数设计属实现口径，明记于此）。
    /// 极点 `−a` 恒在单位圆内（`|a| < 1`，`tan(πfc/sr) > 0` 时 `a ∈ (−1,1)`），
    /// 与二阶节共用同一条转置直接 II 递推。
    fn allpass_1p(&mut self, sample_rate: f32, freq: f32) {
        let t = libm::tanf(core::f32::consts::PI * freq / sample_rate);
        let a = (t - 1.0) / (t + 1.0);
        self.set(a, 1.0, 0.0, 1.0, a, 0.0);
    }

    /// ⭐ RBJ 峰值均衡（`peq` / `pkf_2p`）：中心 `freq`、带宽 `q`、
    /// 峰值增益 `gain_db`（与 [`crate::shaping::Biquad::peaking`] 同式）。
    ///
    /// `A = 10^(gain_db/40)`；`gain_db == 0` ⇒ `A = 1` ⇒ 分子分母相同
    /// （响应恰 0 dB，与不写该类型时的直通读数一致）。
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
    /// [`crate::shaping::Biquad::low_shelf`] 同式，⛔ 不另立一套）。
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
    /// [`crate::shaping::Biquad::high_shelf`] 同式）。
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
    /// 本版用 Q = `1/√2` 的 RBJ 带通节给出缓坡（⛔ 明记的拓扑取舍，
    /// 不是完整的一极点 SV 带通）；中心放行、两端衰减 ⇒ 非直通。
    fn bandpass_1p(&mut self, sample_rate: f32, freq: f32) {
        // SFZ 的 bpf_1p 属"一阶带通族"：单极点无法同时给出 DC 与高频滚降，
        // 本落点用温和 Q（0.707）的 RBJ 带通节逼近其缓坡（⛔ 不静默近似，
        // 此处明记拓扑取舍）。谐振不参与 1p（与 1p 低通/高通同口径）。
        self.bandpass(sample_rate, freq, core::f32::consts::FRAC_1_SQRT_2);
    }

    /// `brf_1p`：SFZ 一阶带阻族，同 [`Self::bandpass_1p`] 的取舍，
    /// 用 Q = `1/√2` 的 RBJ 陷波节 ⇒ DC/Nyquist 近单位增益、中段陷波。
    fn bandreject_1p(&mut self, sample_rate: f32, freq: f32) {
        // 同上：温和 Q 的 RBJ 陷波节逼近 SFZ 一阶带阻族（明记取舍）。
        self.bandreject(sample_rate, freq, core::f32::consts::FRAC_1_SQRT_2);
    }

    /// 二阶状态变量（TPT/SVF）滤波器族：`g = tan(π·fc/sr)` 预扭曲，
    /// `k = 1/Q` 阻尼。四种输出共用同一分母
    /// `d = (1 + k·g + g²) + 2(g²−1)·z⁻¹ + (1 − k·g + g²)·z⁻²`，
    /// 分子分别为 LP/HP/BP/Notch 的标准 SVF 形（⛔ 不拿 RBJ 冒充 SV 拓扑）。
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
    /// 落点实现 —— 谐振器在 `fc` 处形成梳齿主峰（能量判据可测），
    /// 高次梳齿需要延迟线（不在 `VoiceFilter` 固定 3 节 `Copy` 结构内）。
    /// 此取舍在模块文档与引擎文档的"类型支持"段落显式写明（⛔ 不静默近似）。
    /// `resonance` 提高 Q ⇒ 峰更尖（与梳状反馈增强同向）。
    fn comb_resonator(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(MIN_Q));
        // RBJ 恒 0 dB 带通形：中心 0 dB、带外衰减，峰在 fc（梳状基模）。
        self.set(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// `pink`：Paul Kellet 三极点并联粉噪整形的一节（一阶低通形）。
    /// 三个不同时间常数的节在 [`VoiceFilter::process`] 里并联求和，
    /// 得 −3 dB/oct 斜率（与 `crate::noise::NoiseColour::Pink` 同系数口径）。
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
            // 清零 IEEE-754 次正规数（< 1.175e-38，低于 -758 dBFS），避免衰减尾触发 x86 次正规微码陷阱。
            self.v1 = if v1.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                v1
            };
            self.v2 = if v2.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                v2
            };
        } else {
            self.v1 = 0.0;
            self.v2 = 0.0;
        }
        y
    }
}

/// 一只声部的静态滤波器：至多 3 节级联，单声道，`Copy`。
///
/// 尺寸 **100 B**（3 节 × 28 B ＋ 节数标记 ＋ 自带配置四标量；SFZ 包络族片
/// 为 [`VoiceFilter::retune_cutoff`] 加的 (类型码, 谐振, 采样率)，T-FIX-278
/// 再加增益型的 `gain_db` —— 滤波静态族时是 88 B），可整数组放进声部池侧
/// （引擎 `SfzVoicePool`），⛔ 不进逐声部结构体本身。
/// 构造只有两条路：[`VoiceFilter::BYPASSED`]（直通）与
/// [`VoiceFilter::configured`]（按参数算系数、状态清零 ＝ note-on 语义）；
/// 配置之后改截止走 [`VoiceFilter::retune_cutoff`]（保状态）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceFilter {
    sections: [Section; 3],
    active: u8,
    /// ⭐ 配置类型码（[`VoiceFilterKind::code`]；`0` ＝ 直通）。
    kind_code: u8,
    /// ⭐ 配置时的谐振（dB，已钳进规范域；retune 时原样复用）。
    resonance_db: f32,
    /// ⭐ 配置时的 `fil_gain`（dB，已钳进防御域；retune 时原样复用）。
    /// 只有 `lsh` / `hsh` / `peq` 消费它（`pkf_2p` 用谐振当峰值增益）。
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
        resonance_db: 0.0,
        gain_db: 0.0,
        sample_rate: 0.0,
    };

    /// 按 (类型, 有效截止 Hz, 谐振 dB, 增益 dB, 采样率) 配置一只新滤波器
    /// （递推状态清零）。参数的防御性归一见模块文档。
    ///
    /// `cutoff_hz` 是**已折算**的有效截止（键位/力度跟踪由调用方经
    /// `yeban-sfz` 的 `filter_cutoff_hz` 折好），本函数只做系数域钳制。
    ///
    /// ⭐ `gain_db` 是 SFZ 的 `fil_gain`（ARIA）：只有 `lsh` / `hsh` / `peq`
    /// 消费；`pkf_2p` 的峰值增益取 `resonance_db`（见模块文档）；对其余类型
    /// 只存进配置、⛔ 不进系数。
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
        // 级联均分：每节 dB = 总 dB / 节数 ⇒ f0 处总增益（各节 Q 之积）
        // 恰为 10^(总 dB/20)，与单节口径一致。
        let q = libm::powf(10.0, db / f32::from(sections as u8) / 20.0);
        let mut filter = VoiceFilter::BYPASSED;
        filter.active = sections as u8;
        // ⭐ 自带配置（retune 复用同一份 (类型, 谐振, 采样率)；存的是
        // **归一后**的值 ⇒ retune 重跑 `configured` 幂等、系数逐位相同）。
        filter.kind_code = kind.code();
        filter.resonance_db = db;
        filter.gain_db = gain;
        filter.sample_rate = sample_rate;
        for (section_index, section) in filter.sections.iter_mut().take(sections).enumerate() {
            match kind {
                VoiceFilterKind::Lowpass1p => section.lowpass_1p(sample_rate, freq),
                VoiceFilterKind::Highpass1p => section.highpass_1p(sample_rate, freq),
                VoiceFilterKind::Lowpass2p
                | VoiceFilterKind::Lowpass4p
                | VoiceFilterKind::Lowpass6p => section.lowpass(sample_rate, freq, q),
                VoiceFilterKind::Highpass2p
                | VoiceFilterKind::Highpass4p
                | VoiceFilterKind::Highpass6p => section.highpass(sample_rate, freq, q),
                VoiceFilterKind::Bandpass2p => section.bandpass(sample_rate, freq, q),
                VoiceFilterKind::Bandreject2p => section.bandreject(sample_rate, freq, q),
                // ⭐ `apf_1p`：一阶全通不吃 `resonance`（没有峰），与 1p 低通/高通同口径。
                VoiceFilterKind::Allpass1p => section.allpass_1p(sample_rate, freq),
                // ⭐ 增益型（T-FIX-278）：`pkf_2p` 的峰值增益取谐振（v2 无
                // gain opcode、Q 取常量）；三只 ARIA 类型取 `fil_gain`，
                // `peq` 的谐振转成带宽（Q，与带通同式）。
                VoiceFilterKind::Peak2p => section.peaking(sample_rate, freq, PKF_Q, db),
                VoiceFilterKind::LowShelf => section.low_shelf(sample_rate, freq, gain),
                VoiceFilterKind::HighShelf => section.high_shelf(sample_rate, freq, gain),
                VoiceFilterKind::Peaking => section.peaking(sample_rate, freq, q, gain),
                VoiceFilterKind::Bandpass1p => section.bandpass_1p(sample_rate, freq),
                VoiceFilterKind::Bandreject1p => section.bandreject_1p(sample_rate, freq),
                VoiceFilterKind::Lowpass2pSv => section.sv_coeffs(sample_rate, freq, q, 0),
                VoiceFilterKind::Highpass2pSv => section.sv_coeffs(sample_rate, freq, q, 1),
                VoiceFilterKind::Bandpass2pSv => section.sv_coeffs(sample_rate, freq, q, 2),
                VoiceFilterKind::Bandreject2pSv => section.sv_coeffs(sample_rate, freq, q, 3),
                VoiceFilterKind::Comb => section.comb_resonator(sample_rate, freq, q * 4.0),
                VoiceFilterKind::Pink => {
                    // Paul Kellet 三极点（与 crate::noise 的 Pink 同系数）；
                    // 截止不参与这组固定时间常数（粉噪整形的斜率是类型固有）。
                    let poles = [
                        (0.997_65_f32, 0.099_046_f32),
                        (0.963, 0.296_516),
                        (0.57, 1.052_691),
                    ];
                    let (pa, pb) = poles[section_index.min(2)];
                    section.pink_pole(pa, pb);
                }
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
    ///
    /// 用自带的 (类型, 谐振, 采样率) 按新截止重算系数（与 [`Self::configured`]
    /// **同一份**系数代码与钳制），然后把三节的递推状态 `(v1, v2)` 原样装回
    /// ⇒ 包络扫频时没有系数重置的爆音/断层。直通（`active == 0`）或新截止
    /// 非有限 ⇒ 什么都不做（⛔ 不让 NaN 进递推，与 `configured` 的口径一致）。
    ///
    /// ⚠ 调用方的节流义务：系数重算含 `sin_cos`/`powf`，只应在目标截止
    /// **真的变了**时调用（引擎在电平变化时才调，恒定段零重算）。
    pub fn retune_cutoff(&mut self, cutoff_hz: f32) {
        self.retune(cutoff_hz, self.resonance_db);
    }

    /// ⭐ **调制入口（截止＋谐振版）**（SFZ LFO 片，`lfoN_resonance` 的落点）：
    /// 与 [`Self::retune_cutoff`] 同一条纪律（保状态、同一份系数代码），
    /// 只是谐振也换成 `resonance_db`（由 [`Self::configured`] 钳进规范域）。
    /// `retune_cutoff(hz)` ≡ `retune(hz, 自带谐振)` ⇒ 既有调用逐位不变。
    pub fn retune(&mut self, cutoff_hz: f32, resonance_db: f32) {
        if self.active == 0 || !cutoff_hz.is_finite() {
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
        if self.active == 0 {
            return x;
        }
        // 中毒状态（任一在用节的递推状态非有限）⇒ 整只滤波器返回 0 并清零
        // 全部在用节的状态。只在节级守卫会在级联里漏出下游节的残留状态：
        // 毒节返回 0，下游节仍按旧状态出声（T-CI-FIX-1 回归点：毒 sections[0]
        // 后 `process(0.5)` 实测 0.0004886901 而非 0.0）。
        if self
            .sections
            .iter()
            .take(usize::from(self.active))
            .any(|section| !section.v1.is_finite() || !section.v2.is_finite())
        {
            for section in self.sections.iter_mut().take(usize::from(self.active)) {
                section.v1 = 0.0;
                section.v2 = 0.0;
            }
            return 0.0;
        }
        if self.is_pink() {
            // 三极点并联求和（Paul Kellet 粉噪整形），不是级联。
            let mut sum = 0.0f32;
            for section in self.sections.iter_mut().take(usize::from(self.active)) {
                sum += section.process(x);
            }
            let y = (sum + 0.184_8_f32 * x) * 0.28_f32;
            return if y.is_finite() { y } else { 0.0 };
        }
        let mut y = x;
        for section in self.sections.iter_mut().take(usize::from(self.active)) {
            y = section.process(y);
        }
        y
    }

    /// 本滤波器在 `freq`（Hz）处的幅频响应（dB），供测试与诊断
    /// （逐节查表式计算，⛔ 不进逐样本路径）。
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
            // 并联形：Σ b0ᵢ/(1 + a1ᵢ z⁻¹) + 0.1848，再乘 0.28。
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
///
/// 三段都是 RBJ 二阶拓扑（ARIA `eqN_type` 的 `peak` / `lshelf` / `hshelf`），
/// 参数面是 `(中心 Hz, 带宽八度, 增益 dB)`；峰值带宽 → Q 用 RBJ 的
/// `Q = sqrt(2^bw) / (2^bw − 1)`，架子斜率固定 `S = 1`。**单声道**、`Copy`，
/// 与 [`VoiceFilter`] 同一条转置直接 II 递推；直通（`active == 0`）的
/// [`Self::process`] 原样返回输入（未写 EQ 的语料逐位不变）。
///
/// 尺寸是 **92 B**（3 节 × 28 B ＋ `active`/`configured` 各 1 B ＋ 对齐）：
/// 左右声道各一只 × 16 槽 ≈ 2.9 KiB / 池，仍在实时对象余量内。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreeBandEq {
    sections: [Section; 3],
    active: u8,
    configured: bool,
}

impl ThreeBandEq {
    /// 直通 EQ：`process` 原样返回输入，一个递推都不跑。
    pub const BYPASSED: ThreeBandEq = ThreeBandEq {
        sections: [Section::IDENTITY; 3],
        active: 0,
        configured: false,
    };

    /// 按三段生效读数配置/更新系数。**第一次**配置状态清零（note-on 语义）；
    /// 之后的更新保留递推状态（CC/力度逐块变化时不爆音）。
    ///
    /// `active == false` 的段写成恒等节；三段都恒等时 `active = 0` ⇒ 直通。
    /// `q` 由调用方从带宽八度换算（`yeban-sfz` 的 `EqBand::reading` 只给
    /// 八度，不越界依赖本 crate）。
    pub fn configure(&mut self, bands: [ThreeBandEqBand; 3], sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let states = [
            (self.sections[0].v1, self.sections[0].v2),
            (self.sections[1].v1, self.sections[1].v2),
            (self.sections[2].v1, self.sections[2].v2),
        ];
        let mut active = 0u8;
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
                active += 1;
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
        self.active = active;
        self.configured = true;
    }

    /// 复位为直通（新声部触发 / 槽退休时调用）。
    pub fn reset(&mut self) {
        *self = ThreeBandEq::BYPASSED;
    }

    /// 三段 EQ 是否处于完全直通状态（`active == 0`）。
    #[inline]
    #[must_use]
    pub const fn is_bypassed(&self) -> bool {
        self.active == 0
    }

    /// 逐样本处理单声道输入；直通时**原样返回**。
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if self.active == 0 {
            return x;
        }
        if self
            .sections
            .iter()
            .take(usize::from(self.active))
            .any(|section| !section.v1.is_finite() || !section.v2.is_finite())
        {
            for section in self.sections.iter_mut().take(usize::from(self.active)) {
                section.v1 = 0.0;
                section.v2 = 0.0;
            }
            return 0.0;
        }
        let mut y = x;
        for section in self.sections.iter_mut().take(usize::from(self.active)) {
            y = section.process(y);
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
/// `[0.05, 1000]` 防退化。
#[must_use]
fn bandwidth_q(bw_octaves: f32) -> f32 {
    let bw = bw_octaves.clamp(0.001, 4.0);
    let two_pow = libm::exp2f(bw);
    (libm::sqrtf(two_pow) / (two_pow - 1.0)).clamp(MIN_Q, 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    /// 尺寸钉：3 节 × 28 B ＋ `active`/`kind_code` 各 1 B ＋ 对齐 2 B ＋
    /// 配置四标量 × 4 B = **100 B**（滤波静态族时 88 B；包络族片加谐振/采样率
    /// 到 96 B，T-FIX-278 再加增益型的 `gain_db` 到 100 B）。
    #[test]
    fn voice_filter_size_is_pinned() {
        assert_eq!(std::mem::size_of::<VoiceFilter>(), 100);
    }

    /// 第一判据：直通逐位恒等（含符号位与 NaN 之外的任意位型）。
    #[test]
    fn bypass_is_bit_exact() {
        let mut filter = VoiceFilter::BYPASSED;
        assert!(filter.is_bypassed());
        for x in [0.0, -0.0, 1.0, -1.0, 0.1, -123.456, f32::MIN_POSITIVE] {
            assert_eq!(filter.process(x).to_bits(), x.to_bits());
        }
        // 直通的响应恒 0 dB。
        assert_eq!(filter.response_db(1_000.0, SR), 0.0);
    }

    /// 低通压高频、放行低频；高通反之（2p，resonance 0）。
    #[test]
    fn lowpass_and_highpass_shape_the_spectrum() {
        let lp = VoiceFilter::configured(VoiceFilterKind::Lowpass2p, 1_000.0, 0.0, 0.0, SR);
        assert!(lp.response_db(100.0, SR) > -1.0, "低频应近乎无损");
        assert!(lp.response_db(8_000.0, SR) < -30.0, "高频应被压下");
        let hp = VoiceFilter::configured(VoiceFilterKind::Highpass2p, 1_000.0, 0.0, 0.0, SR);
        assert!(hp.response_db(8_000.0, SR) > -1.0);
        assert!(hp.response_db(100.0, SR) < -30.0);
    }

    /// ⭐ T-FIX-278：峰值/架子三种增益型真的按 dB 改变频响。
    #[test]
    fn gain_filters_shape_the_spectrum() {
        // `pkf_2p`：峰值增益 ＝ `resonance`（+12 dB @ 1 kHz，Q ＝ PKF_Q）。
        let pkf = VoiceFilter::configured(VoiceFilterKind::Peak2p, 1_000.0, 12.0, 0.0, SR);
        let at = pkf.response_db(1_000.0, SR);
        assert!((at - 12.0).abs() < 0.5, "pkf_2p 峰值应 ≈ +12 dB，实测 {at}");
        assert!(
            pkf.response_db(100.0, SR).abs() < 1.5,
            "远离中心应接近 0 dB"
        );
        assert!(
            pkf.response_db(10_000.0, SR).abs() < 1.5,
            "远离中心应接近 0 dB"
        );

        // `peq`：`gain_db` 定峰值、`resonance` 定带宽（Q ≈ 2）⇒ 中心 +9 dB。
        let peq = VoiceFilter::configured(VoiceFilterKind::Peaking, 1_000.0, 6.0, 9.0, SR);
        let at = peq.response_db(1_000.0, SR);
        assert!((at - 9.0).abs() < 0.6, "peq 峰值应 ≈ +9 dB，实测 {at}");

        // `lsh`：低架 +12 dB 抬低频、不碰高频。
        let lsh = VoiceFilter::configured(VoiceFilterKind::LowShelf, 1_000.0, 0.0, 12.0, SR);
        assert!(
            lsh.response_db(50.0, SR) > 10.0,
            "低架在 50 Hz 应接近 +12 dB，实测 {}",
            lsh.response_db(50.0, SR)
        );
        assert!(
            lsh.response_db(12_000.0, SR).abs() < 1.0,
            "低架在高频应 ≈ 0 dB，实测 {}",
            lsh.response_db(12_000.0, SR)
        );

        // `hsh`：高架 −12 dB 压高频、不碰低频。
        let hsh = VoiceFilter::configured(VoiceFilterKind::HighShelf, 1_000.0, 0.0, -12.0, SR);
        assert!(
            hsh.response_db(12_000.0, SR) < -10.0,
            "高架在 12 kHz 应接近 −12 dB，实测 {}",
            hsh.response_db(12_000.0, SR)
        );
        assert!(
            hsh.response_db(50.0, SR).abs() < 1.0,
            "高架在低频应 ≈ 0 dB，实测 {}",
            hsh.response_db(50.0, SR)
        );

        // 0 dB 增益 ⇒ 恒等（响应 0 dB）：只识别类型、不把增益接进系数的
        // 反例在这里会红（改 `peq` 的增益入参会立刻偏离）。
        for kind in [
            VoiceFilterKind::Peak2p,
            VoiceFilterKind::LowShelf,
            VoiceFilterKind::HighShelf,
            VoiceFilterKind::Peaking,
        ] {
            let flat = VoiceFilter::configured(kind, 1_000.0, 0.0, 0.0, SR);
            for freq in [50.0, 1_000.0, 12_000.0] {
                assert!(
                    flat.response_db(freq, SR).abs() < 0.05,
                    "{kind:?} 在 0 dB 增益下 @{freq} 必须 ≈ 0 dB"
                );
            }
        }
    }

    /// ⭐ T-FIX-278：`retune` 保留增益（改截止不能把架子/峰值增益弄丢）。
    #[test]
    fn retune_cutoff_keeps_the_gain() {
        let mut filter = VoiceFilter::configured(VoiceFilterKind::Peaking, 1_000.0, 0.0, 12.0, SR);
        filter.retune_cutoff(2_000.0);
        let at = filter.response_db(2_000.0, SR);
        assert!(
            (at - 12.0).abs() < 0.6,
            "retune 后峰值仍应 ≈ +12 dB，实测 {at}"
        );
    }

    /// 谐振语义：截止频率处的增益 ≈ resonance dB（单节与级联同口径）。
    #[test]
    fn resonance_is_the_gain_at_cutoff() {
        for kind in [
            VoiceFilterKind::Lowpass2p,
            VoiceFilterKind::Lowpass4p,
            VoiceFilterKind::Lowpass6p,
        ] {
            let filter = VoiceFilter::configured(kind, 1_000.0, 12.0, 0.0, SR);
            let at_cutoff = filter.response_db(1_000.0, SR);
            assert!(
                (at_cutoff - 12.0).abs() < 0.5,
                "{kind:?} 在截止处应约 +12 dB，实测 {at_cutoff}"
            );
        }
    }

    /// 级联更陡：6p 在阻带比 2p 压得更深。
    #[test]
    fn cascades_are_steeper() {
        let lp2 = VoiceFilter::configured(VoiceFilterKind::Lowpass2p, 1_000.0, 0.0, 0.0, SR);
        let lp6 = VoiceFilter::configured(VoiceFilterKind::Lowpass6p, 1_000.0, 0.0, 0.0, SR);
        assert!(lp6.response_db(4_000.0, SR) < lp2.response_db(4_000.0, SR) - 20.0);
    }

    /// 带通只放行中心附近；带阻只压中心。
    #[test]
    fn bandpass_and_bandreject() {
        let bp = VoiceFilter::configured(VoiceFilterKind::Bandpass2p, 1_000.0, 0.0, 0.0, SR);
        assert!(bp.response_db(1_000.0, SR) > -3.0);
        assert!(bp.response_db(100.0, SR) < -15.0);
        assert!(bp.response_db(10_000.0, SR) < -15.0);
        let br = VoiceFilter::configured(VoiceFilterKind::Bandreject2p, 1_000.0, 0.0, 0.0, SR);
        assert!(br.response_db(1_000.0, SR) < -30.0);
        assert!(br.response_db(100.0, SR) > -3.0);
    }

    /// 一阶低通：直流增益 1、高频渐衰（斜率比二阶缓）。
    #[test]
    fn one_pole_lowpass() {
        let mut filter = VoiceFilter::configured(VoiceFilterKind::Lowpass1p, 1_000.0, 0.0, 0.0, SR);
        // 阶跃响应单调趋近 1（直流增益 1）。
        let mut y = 0.0;
        for _ in 0..48_000 {
            y = filter.process(1.0);
        }
        assert!((y - 1.0).abs() < 1e-3, "阶跃终值应趋近 1，实测 {y}");
        assert!(filter.response_db(8_000.0, SR) < -15.0);
        assert!(
            filter.response_db(8_000.0, SR) > -25.0,
            "一阶在 8 kHz 应只压约 18 dB"
        );
    }

    /// ⭐ `apf_1p`：幅度**平坦**（全频段 ≈ 0 dB），只改相位。
    #[test]
    fn allpass_is_flat_in_magnitude() {
        let filter = VoiceFilter::configured(VoiceFilterKind::Allpass1p, 1_000.0, 12.0, 0.0, SR);
        assert!(!filter.is_bypassed());
        for f in [50.0, 200.0, 1_000.0, 5_000.0, 12_000.0] {
            let db = filter.response_db(f, SR);
            assert!(db.abs() < 0.2, "{f} Hz 处应平坦（≈0 dB），实测 {db}");
        }
        // 相位确实被改（幅度不变 ⇒ 与直通在逐样本上不同，但能量有界）。
        let mut ap = VoiceFilter::configured(VoiceFilterKind::Allpass1p, 1_000.0, 0.0, 0.0, SR);
        let mut peak = 0.0f32;
        for i in 0..4_800usize {
            let x = (TAU * 1_000.0 * i as f32 / SR).sin();
            let y = ap.process(x);
            assert!(y.is_finite(), "第 {i} 帧非有限：{y}");
            peak = peak.max(y.abs());
        }
        // 正弦稳态下全通的输出幅度与输入同量级（≈1），不会放大。
        assert!(
            (peak - 1.0).abs() < 0.05,
            "全通不应改变幅度，峰值实测 {peak}"
        );
        // 与直通不是同一条路：脉冲输入的首样本输出 = `a ≠ 0`（直通则恒等 1）。
        let mut fresh = VoiceFilter::configured(VoiceFilterKind::Allpass1p, 1_000.0, 0.0, 0.0, SR);
        let y0 = fresh.process(1.0);
        assert!(
            y0.is_finite() && y0 != 0.0,
            "全通脉冲首样本应为 a，实测 {y0}"
        );
    }

    /// 逐样本稳定性：极端谐振（40 dB）＋脉冲输入，输出有界、无 NaN。
    #[test]
    fn impulse_response_decays_without_nan() {
        let mut filter =
            VoiceFilter::configured(VoiceFilterKind::Lowpass2p, 5_000.0, 40.0, 0.0, SR);
        let mut peak_tail = 0.0f32;
        for i in 0..48_000 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = filter.process(x);
            assert!(y.is_finite(), "第 {i} 帧输出非有限：{y}");
            if i > 24_000 {
                peak_tail = peak_tail.max(y.abs());
            }
        }
        assert!(peak_tail < 0.5, "后半程峰值应衰减，实测 {peak_tail}");
    }

    /// 截止越过 Nyquist 时钳到 0.495×sr：低通近乎全通（但不是直通位型）。
    #[test]
    fn cutoff_above_nyquist_is_clamped_not_bypassed() {
        let filter = VoiceFilter::configured(VoiceFilterKind::Lowpass2p, 96_000.0, 0.0, 0.0, SR);
        assert!(!filter.is_bypassed());
        assert!(filter.response_db(1_000.0, SR) > -1.0);
    }

    /// NaN 截止 ⇒ 直通（防御性归一，模块文档明记）。
    /// ⭐ T-FIX-2006225：8 个新 `fil_type` 都有可测的频响/能量差异（⛔ 非直通）。
    #[test]
    fn eight_new_types_shape_the_spectrum() {
        // bpf_1p：DC/Nyquist 归零、中心放行。
        let bp1 = VoiceFilter::configured(VoiceFilterKind::Bandpass1p, 1_000.0, 0.0, 0.0, SR);
        assert!(!bp1.is_bypassed());
        assert!(bp1.response_db(1_000.0, SR) > bp1.response_db(50.0, SR) + 6.0);
        assert!(bp1.response_db(1_000.0, SR) > bp1.response_db(18_000.0, SR) + 6.0);
        // brf_1p：中心陷波、两端近 0 dB。
        let br1 = VoiceFilter::configured(VoiceFilterKind::Bandreject1p, 1_000.0, 0.0, 0.0, SR);
        assert!(br1.response_db(1_000.0, SR) < br1.response_db(50.0, SR) - 3.0);
        // SV 四型：低通/高通/带通/带阻各自成形。
        let lp = VoiceFilter::configured(VoiceFilterKind::Lowpass2pSv, 1_000.0, 0.0, 0.0, SR);
        assert!(lp.response_db(100.0, SR) > -2.0 && lp.response_db(8_000.0, SR) < -20.0);
        let hp = VoiceFilter::configured(VoiceFilterKind::Highpass2pSv, 1_000.0, 0.0, 0.0, SR);
        assert!(hp.response_db(8_000.0, SR) > -2.0 && hp.response_db(100.0, SR) < -20.0);
        let bp = VoiceFilter::configured(VoiceFilterKind::Bandpass2pSv, 1_000.0, 0.0, 0.0, SR);
        assert!(bp.response_db(1_000.0, SR) > bp.response_db(100.0, SR) + 10.0);
        let br = VoiceFilter::configured(VoiceFilterKind::Bandreject2pSv, 1_000.0, 0.0, 0.0, SR);
        assert!(br.response_db(1_000.0, SR) < br.response_db(100.0, SR) - 10.0);
        // comb：fc 处梳状基模共振峰（谐振 Q 高于普通带通）。
        let comb = VoiceFilter::configured(VoiceFilterKind::Comb, 1_000.0, 20.0, 0.0, SR);
        assert!(comb.response_db(1_000.0, SR) > comb.response_db(200.0, SR) + 6.0);
        // pink：低频能量高于高频（约 −3 dB/oct 整形）。
        let pink = VoiceFilter::configured(VoiceFilterKind::Pink, 1_000.0, 0.0, 0.0, SR);
        assert!(!pink.is_bypassed());
        assert!(pink.response_db(100.0, SR) > pink.response_db(10_000.0, SR) + 6.0);
    }

    /// ⭐ 新类型逐个非直通（逐样本能量判据，不用频响公式）。
    #[test]
    fn eight_new_types_process_non_bypass_samples() {
        for kind in [
            VoiceFilterKind::Bandpass1p,
            VoiceFilterKind::Bandreject1p,
            VoiceFilterKind::Lowpass2pSv,
            VoiceFilterKind::Highpass2pSv,
            VoiceFilterKind::Bandpass2pSv,
            VoiceFilterKind::Bandreject2pSv,
            VoiceFilterKind::Comb,
            VoiceFilterKind::Pink,
        ] {
            let mut f = VoiceFilter::configured(kind, 1_000.0, 6.0, 0.0, SR);
            assert!(!f.is_bypassed(), "{kind:?} 不得直通");
            // 1 kHz 正弦跑 256 样本，累积输出能量必须非零且不同于输入。
            let mut energy = 0.0f32;
            for n in 0..256 {
                let x = libm::sinf(TAU * 1_000.0 * n as f32 / SR);
                let y = f.process(x);
                energy += y * y;
            }
            assert!(energy > 1.0, "{kind:?} 输出能量过低 ({energy})");
        }
    }

    #[test]
    fn nan_cutoff_falls_back_to_bypass() {
        let filter = VoiceFilter::configured(VoiceFilterKind::Lowpass2p, f32::NAN, 0.0, 0.0, SR);
        assert!(filter.is_bypassed());
    }

    #[test]
    fn tdf2_matches_transfer_function_and_retunes_without_spike() {
        // 验证 TDF-II 首样本输出等于 b0 * x，且 24 dB 谐振下 retune_cutoff 不出现剧烈瞬态过冲。
        let mut filter = VoiceFilter::configured(VoiceFilterKind::Lowpass2p, 500.0, 24.0, 0.0, SR);
        let y0 = filter.process(1.0);
        assert!((y0 - filter.sections[0].b0).abs() < 1e-7);

        // 跑稳 500 Hz 正弦后再把截止骤调到 2000 Hz
        let mut max_after_retune = 0.0f32;
        for i in 1..2_000 {
            let x = libm::sinf(TAU * 500.0 * i as f32 / SR);
            if i == 1_000 {
                filter.retune_cutoff(2_000.0);
            }
            let y = filter.process(x);
            assert!(y.is_finite());
            if i >= 1_000 {
                max_after_retune = max_after_retune.max(y.abs());
            }
        }
        // TDF-II 在 500->2000 Hz retune 时保持有界（24 dB = 15.8x 增益以内，不出现 DF-II 状态放大爆炸）
        assert!(
            max_after_retune < 20.0,
            "retune 后峰值异常过高: {max_after_retune}"
        );
    }

    #[test]
    fn non_finite_input_and_poisoned_state_recover_cleanly() {
        let mut f_bad = VoiceFilter::configured(VoiceFilterKind::Lowpass4p, 1_000.0, 6.0, 0.0, SR);
        let mut f_zero = VoiceFilter::configured(VoiceFilterKind::Lowpass4p, 1_000.0, 6.0, 0.0, SR);
        let bad_seq = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.5,
            -0.25,
            0.125,
        ];
        let zero_seq = [0.0, 0.0, 0.0, 0.5, -0.25, 0.125];
        for (&xb, &xz) in bad_seq.iter().zip(zero_seq.iter()) {
            let yb = f_bad.process(xb);
            let yz = f_zero.process(xz);
            assert!(yb.is_finite());
            assert_eq!(yb.to_bits(), yz.to_bits());
        }

        // 直接注入非有限内部状态：下一次 process 应返回 0 并重置状态，后续样本保持有限。
        f_bad.sections[0].v1 = f32::NAN;
        f_bad.sections[0].v2 = f32::INFINITY;
        assert_eq!(f_bad.process(0.5), 0.0);
        assert_eq!(f_bad.sections[0].v1, 0.0);
        assert_eq!(f_bad.sections[0].v2, 0.0);
        for _ in 0..64 {
            assert!(f_bad.process(0.25).is_finite());
        }

        // 直通模式依然逐位透传（含 -0.0 与 NaN）。
        let mut bypassed = VoiceFilter::BYPASSED;
        assert_eq!(bypassed.process(-0.0f32).to_bits(), (-0.0f32).to_bits());
        assert!(bypassed.process(f32::NAN).is_nan());
    }

    #[test]
    fn poisoned_middle_section_recovers_cleanly() {
        // 回归钉（T-CI-FIX-1）：毒状态不在链头时，整只滤波器仍须返回 0 并清零
        // 全部在用节。节级守卫只清本节，毒 sections[1] 时下游节的残留状态
        // 同样会漏出声——与链头中毒是同一根因的不同落点。
        let mut filter = VoiceFilter::configured(VoiceFilterKind::Lowpass6p, 1_000.0, 6.0, 0.0, SR);
        for _ in 0..16 {
            assert!(filter.process(0.25).is_finite());
        }
        filter.sections[1].v1 = f32::INFINITY;
        filter.sections[1].v2 = f32::NAN;
        assert_eq!(filter.process(0.5), 0.0);
        for section in filter.sections.iter().take(3) {
            assert_eq!(section.v1, 0.0);
            assert_eq!(section.v2, 0.0);
        }
        for _ in 0..64 {
            assert!(filter.process(0.25).is_finite());
        }
    }
}

#[cfg(test)]
mod eq_tests {
    use super::{ThreeBandEq, ThreeBandEqBand, ThreeBandEqKind};

    fn rms_after_settle(eq: &mut ThreeBandEq, freq: f32) -> f32 {
        let sample_rate = 48_000.0;
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for frame in 0..4800 {
            let phase = core::f32::consts::TAU * freq * frame as f32 / sample_rate;
            let input = 0.25 * libm::sinf(phase);
            let output = eq.process(input);
            if frame >= 600 {
                sum += f64::from(output) * f64::from(output);
                count += 1;
            }
        }
        (sum / count as f64).sqrt() as f32
    }

    #[test]
    fn a_peaking_band_changes_the_frequency_response() {
        let bands = [ThreeBandEqBand {
            kind: ThreeBandEqKind::Peak,
            freq_hz: 440.0,
            bw_octaves: 1.0,
            gain_db: 6.0,
            active: true,
        }; 3];
        let mut eq = ThreeBandEq::BYPASSED;
        eq.configure(bands, 48_000.0);
        let boosted = rms_after_settle(&mut eq, 440.0);

        let mut bypass = ThreeBandEq::BYPASSED;
        let flat = rms_after_settle(&mut bypass, 440.0);
        assert!(
            boosted > flat * 1.7,
            "eq1_gain=+6 dB 必须让 440 Hz 的频响变高: boosted={boosted}, flat={flat}"
        );
    }

    #[test]
    fn low_and_high_shelf_kinds_change_the_expected_side_of_the_spectrum() {
        let shelf = |kind| {
            let mut eq = ThreeBandEq::BYPASSED;
            eq.configure(
                [ThreeBandEqBand {
                    kind,
                    freq_hz: 440.0,
                    bw_octaves: 1.0,
                    gain_db: 12.0,
                    active: true,
                }; 3],
                48_000.0,
            );
            eq
        };
        let mut lsh = shelf(ThreeBandEqKind::LowShelf);
        let mut flat_low = ThreeBandEq::BYPASSED;
        let low = rms_after_settle(&mut lsh, 110.0);
        let flat = rms_after_settle(&mut flat_low, 110.0);
        assert!(
            low > flat * 1.5,
            "lshelf +12 dB 必须抬高 110 Hz: shelf={low}, flat={flat}"
        );
        let mut hsh = shelf(ThreeBandEqKind::HighShelf);
        let mut flat_high = ThreeBandEq::BYPASSED;
        let high = rms_after_settle(&mut hsh, 1000.0);
        let flat = rms_after_settle(&mut flat_high, 1000.0);
        assert!(
            high > flat * 1.5,
            "hshelf +12 dB 必须抬高 1000 Hz: shelf={high}, flat={flat}"
        );
    }

    #[test]
    fn bypass_is_bit_identical() {
        let mut eq = ThreeBandEq::BYPASSED;
        for value in [0.0, 0.25, -0.5, 1.0] {
            assert_eq!(eq.process(value).to_bits(), value.to_bits());
        }
    }
}
