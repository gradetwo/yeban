//! 立体声混响：Freeverb 拓扑 + 合成器音色需要的控制量。[ARCH-RT-001]

use crate::math::finite_or_zero;
use crate::smoothing::ParamSmoother;

/// 梳状调音，单位样本 @44.1 kHz（Freeverb 的原始数字）。
const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];

/// 全通调音，单位样本 @44.1 kHz。
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];

/// 右声道偏移量，用来展宽立体声像。
const STEREO_SPREAD: usize = 23;

/// 192 kHz 缩放与调制余量之后最长的梳状延迟。
const COMB_MAX: usize = 8192;

/// 全通延迟上限（覆盖至 192 kHz）。
const ALLPASS_MAX: usize = 3072;

/// 预延迟的上界（秒）：参数契约 `0…0.1`，在任何采样率下都须真正实现
/// （T-FIX-2017036 / 裁决 4293：旧实现把缓冲钉死在 9_600 帧，192 kHz 下
/// 写 0.1 s 只得到约 50 ms 且无任何提示）。
pub const REVERB_MAX_PREDELAY_S: f32 = 0.1;

/// 预延迟缓冲容量（帧）＝ `ceil(0.1 s × sample_rate)`，至少 1 帧。
/// Freeverb 与卷积混响共用同一套定容逻辑（见 `convolution_reverb`）：
/// 容量只随采样率走，192 kHz → 19_201 帧（`0.1_f32` 略大于 0.1，向上取整
/// 保证装得下 [`predelay_frames`] 算出的 19_200 帧），96 kHz → 9_601，
/// 48 kHz → 4_801。只在 prepare/init（`set_sample_rate`）时据此分配，
/// 音频热路径零分配。`sample_rate` 须已过 `sanitise_sample_rate`。
pub(crate) fn predelay_capacity_frames(sample_rate: f32) -> usize {
    ((REVERB_MAX_PREDELAY_S * sample_rate).ceil() as usize).max(1)
}

/// 预延迟秒数 → 实际延迟帧数：钳到 `0…REVERB_MAX_PREDELAY_S` 后向下取整，
/// 且不超过 [`predelay_capacity_frames`]。非有限秒数 → 0。
/// 192 kHz 下 0.1 s → 19_200 帧（旧 9_600 帧静默上限已移除）。
pub(crate) fn predelay_frames(seconds: f32, sample_rate: f32) -> usize {
    if !seconds.is_finite() {
        return 0;
    }
    let frames = (seconds.clamp(0.0, REVERB_MAX_PREDELAY_S) * sample_rate) as usize;
    frames.min(predelay_capacity_frames(sample_rate))
}

/// 混响时间 [`ReverbParams::decay_s`] 的上界（秒，T60 口径）。
pub const REVERB_MAX_DECAY_S: f32 = 10.0;

/// −60 dB 的自然对数（`ln(1000)`）：T60 标定把「每往返衰减」换算成反馈系数用。
const T60_LN: f32 = 6.907_755_3;

/// T60 标定的实测修正系数（无量纲）。纯公式 `exp(−ln1000 · D/(sr·T60))` 只算
const T60_CALIBRATION: f32 = 0.89;

/// 本器件引入的**处理延迟**（帧）。`0` = 不参与 [ARCH-PDC-001] 的补偿量。
pub const REVERB_LATENCY: usize = 0;

/// 湿路径的输出微调。梳状组加四级全通扩散器有很高的谐振增益
const WET_GAIN: f32 = 0.4;

/// 从 44.1 kHz 调到最高支持采样率（192 kHz）的缩放系数上限。
const SR_SCALE_MAX: f32 = 192_000.0 / 44_100.0;

/// 湿声入口一阶高通截止频率（Hz）：清理底鼓/贝斯进入 8 路梳状线堆积的低频浑浊（Abbey Road 底层保护）。
const WET_HPF_HZ: f32 = 100.0;

/// 全通扩散器微调制深度（秒，±0.28 ms）：打散经典 Freeverb 的静态金属周期振铃，同时不造成可闻音高晃动。
const ALLPASS_MOD_DEPTH_S: f32 = 0.000_28;

/// 前两级全通扩散器的正交调制频率（Hz，非公倍数防周期重拍）。
const ALLPASS_MOD_RATE_HZ: [f32; 2] = [0.41, 0.59];

/// 单条梳状线（内部类型，不对外暴露）。
struct Comb {
    /// 在 [`Reverb::set_sample_rate`] 里分配一次，渲染循环内不再触碰。
    buf: Vec<f32>,
    len: usize,
    index: usize,
    store: f32,
    damp: f32,
    feedback: f32,
}

impl Comb {
    const fn new() -> Self {
        Self {
            buf: Vec::new(),
            len: 1,
            index: 0,
            store: 0.0,
            damp: 0.2,
            feedback: 0.84,
        }
    }

    fn setup(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32, alloc_len: usize) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(64, COMB_MAX - 8);
        if self.buf.len() < alloc_len {
            self.buf = vec![0.0; alloc_len];
        } else {
            self.buf.fill(0.0);
        }
        self.index = 0;
        self.store = 0.0;
    }

    /// 类型切换时的**重排**：只改逻辑长度并清历史，⛔ 不触碰缓冲容量
    fn relayout(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(64, COMB_MAX - 8);
        self.buf.fill(0.0);
        self.index = 0;
        self.store = 0.0;
    }

    /// 清空这条延迟线的**历史**（缓冲内容 ＋ 一极点阻尼状态 ＋ 读写头）。
    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.index = 0;
        self.store = 0.0;
    }

    /// 并行推进 4 条梳状滤波器并累加到 `out`，利用 4 路 ILP/SIMD 掩盖一极点阻尼的串行延迟，
    #[inline]
    fn process_quad_add(combs: &mut [Comb; 4], input: &[f32], out: &mut [f32]) {
        let [c0, c1, c2, c3] = combs;
        let (l0, l1, l2, l3) = (c0.len, c1.len, c2.len, c3.len);
        let (d0, d1, d2, d3) = (c0.damp, c1.damp, c2.damp, c3.damp);
        let (od0, od1, od2, od3) = (1.0 - d0, 1.0 - d1, 1.0 - d2, 1.0 - d3);
        let (f0, f1, f2, f3) = (c0.feedback, c1.feedback, c2.feedback, c3.feedback);
        let (mut s0, mut s1, mut s2, mut s3) = (c0.store, c1.store, c2.store, c3.store);
        let (mut i0, mut i1, mut i2, mut i3) = (c0.index, c1.index, c2.index, c3.index);
        let total = input.len().min(out.len());
        let mut offset = 0;
        while offset < total {
            let seg = (total - offset)
                .min(l0 - i0)
                .min(l1 - i1)
                .min(l2 - i2)
                .min(l3 - i3);
            let b0 = &mut c0.buf[i0..i0 + seg];
            let b1 = &mut c1.buf[i1..i1 + seg];
            let b2 = &mut c2.buf[i2..i2 + seg];
            let b3 = &mut c3.buf[i3..i3 + seg];
            let inp = &input[offset..offset + seg];
            let dst = &mut out[offset..offset + seg];
            for k in 0..seg {
                let x = inp[k];
                let y0 = b0[k];
                let y1 = b1[k];
                let y2 = b2[k];
                let y3 = b3[k];
                s0 = y0 * od0 + s0 * d0;
                s1 = y1 * od1 + s1 * d1;
                s2 = y2 * od2 + s2 * d2;
                s3 = y3 * od3 + s3 * d3;
                b0[k] = x + s0 * f0;
                b1[k] = x + s1 * f1;
                b2[k] = x + s2 * f2;
                b3[k] = x + s3 * f3;
                dst[k] = (((dst[k] + y0) + y1) + y2) + y3;
            }
            i0 += seg;
            if i0 >= l0 {
                i0 = 0;
            }
            i1 += seg;
            if i1 >= l1 {
                i1 = 0;
            }
            i2 += seg;
            if i2 >= l2 {
                i2 = 0;
            }
            i3 += seg;
            if i3 >= l3 {
                i3 = 0;
            }
            offset += seg;
        }
        c0.store = s0;
        c1.store = s1;
        c2.store = s2;
        c3.store = s3;
        c0.index = i0;
        c1.index = i1;
        c2.index = i2;
        c3.index = i3;
    }
}

/// 单个全通扩散器（内部类型）。
struct Allpass {
    buf: Vec<f32>,
    len: usize,
    index: usize,
    /// 反馈系数（扩散/色散强度）：Freeverb 原值 `0.5`，由混响类型决定
    feedback: f32,
    /// 轻微尾音调制相位（`0.0..1.0` 周期）。
    mod_phase: f32,
    /// 初始相位（`reset` 时恢复以保证确定性）。
    mod_init_phase: f32,
    /// 每样本相位增量（`rate_hz / sample_rate`）。
    mod_inc: f32,
    /// 调制半幅（样本数，`<= 0.0` 时走高速静态路径）。
    mod_depth_samples: f32,
}

impl Allpass {
    const fn new() -> Self {
        Self {
            buf: Vec::new(),
            len: 1,
            index: 0,
            feedback: 0.5,
            mod_phase: 0.0,
            mod_init_phase: 0.0,
            mod_inc: 0.0,
            mod_depth_samples: 0.0,
        }
    }

    fn setup(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32, alloc_len: usize) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(32, ALLPASS_MAX - 1);
        if self.buf.len() < alloc_len {
            self.buf = vec![0.0; alloc_len];
        } else {
            self.buf.fill(0.0);
        }
        self.index = 0;
        self.mod_phase = self.mod_init_phase;
    }

    fn configure_modulation(
        &mut self,
        sample_rate: f32,
        rate_hz: f32,
        init_phase: f32,
        depth_s: f32,
    ) {
        self.mod_init_phase = init_phase.rem_euclid(1.0);
        self.mod_phase = self.mod_init_phase;
        self.mod_inc = if rate_hz > 0.0 && sample_rate > 0.0 {
            rate_hz / sample_rate
        } else {
            0.0
        };
        let max_depth = ((self.len.saturating_sub(8)) as f32 * 0.25).max(0.0);
        self.mod_depth_samples = (depth_s * sample_rate).clamp(0.0, max_depth);
    }

    /// 类型切换时的**重排**：与 [`Comb::relayout`] 同口径（只改逻辑长度、
    fn relayout(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(32, ALLPASS_MAX - 1);
        self.buf.fill(0.0);
        self.index = 0;
        self.mod_phase = self.mod_init_phase;
        let max_depth = ((self.len.saturating_sub(8)) as f32 * 0.25).max(0.0);
        self.mod_depth_samples = self.mod_depth_samples.min(max_depth);
    }

    /// 清空这条扩散器的**历史**（缓冲内容与读写头）。长度不动。
    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.index = 0;
        self.mod_phase = self.mod_init_phase;
    }

    #[inline]
    fn process_block(&mut self, io: &mut [f32]) {
        let len = self.len;
        if self.mod_depth_samples > 0.0 && self.mod_inc > 0.0 && len > 8 {
            let feedback = self.feedback;
            let mut idx = self.index;
            let mut phase = self.mod_phase;
            let inc = self.mod_inc;
            let depth = self.mod_depth_samples;
            // 基准延迟留出 2*depth 余量，使调制后的有效延迟严格落在 [2, len - 1]
            let center_delay = (len as f32 - 1.5 - depth).max(2.0);
            let len_f = len as f32;
            // f64 正交振荡器替代逐样本 `libm::sinf`，单块内相位精度 < 1e-7
            let tau = core::f64::consts::TAU;
            let (mut sin_p, mut cos_p) = libm::sincos(f64::from(phase) * tau);
            let (sin_inc, cos_inc) = libm::sincos(f64::from(inc) * tau);
            for x in io.iter_mut() {
                let lfo = sin_p as f32;
                let next_sin = sin_p * cos_inc + cos_p * sin_inc;
                let next_cos = cos_p * cos_inc - sin_p * sin_inc;
                sin_p = next_sin;
                cos_p = next_cos;
                phase += inc;
                if phase >= 1.0 {
                    phase -= 1.0;
                }
                let delay = (center_delay + depth * lfo).clamp(1.0, len_f - 1.001);
                let mut read_pos = idx as f32 - delay;
                if read_pos < 0.0 {
                    read_pos += len_f;
                }
                let i0 = read_pos as usize;
                let frac = read_pos - i0 as f32;
                let i1 = if i0 + 1 < len { i0 + 1 } else { 0 };
                let buffered = self.buf[i0] + frac * (self.buf[i1] - self.buf[i0]);
                let input = *x;
                let w = input + buffered * feedback;
                self.buf[idx] = if w.abs() < 1.0e-20 { 0.0 } else { w };
                *x = -input + buffered;
                idx += 1;
                if idx >= len {
                    idx = 0;
                }
            }
            self.index = idx;
            self.mod_phase = phase;
            return;
        }
        let feedback = self.feedback;
        let mut idx = self.index;
        let mut offset = 0;
        let total = io.len();
        while offset < total {
            let seg = (len - idx).min(total - offset);
            let ring = &mut self.buf[idx..idx + seg];
            let samples = &mut io[offset..offset + seg];
            let (b_chunks, b_rem) = ring.as_chunks_mut::<4>();
            let (x_chunks, x_rem) = samples.as_chunks_mut::<4>();
            for (bc, xc) in b_chunks.iter_mut().zip(x_chunks.iter_mut()) {
                let (b0, b1, b2, b3) = (bc[0], bc[1], bc[2], bc[3]);
                let (x0, x1, x2, x3) = (xc[0], xc[1], xc[2], xc[3]);
                bc[0] = x0 + b0 * feedback;
                xc[0] = -x0 + b0;
                bc[1] = x1 + b1 * feedback;
                xc[1] = -x1 + b1;
                bc[2] = x2 + b2 * feedback;
                xc[2] = -x2 + b2;
                bc[3] = x3 + b3 * feedback;
                xc[3] = -x3 + b3;
            }
            for (b, x) in b_rem.iter_mut().zip(x_rem.iter_mut()) {
                let buffered = *b;
                let input = *x;
                *b = input + buffered * feedback;
                *x = -input + buffered;
            }
            idx += seg;
            if idx >= len {
                idx = 0;
            }
            offset += seg;
        }
        self.index = idx;
    }
}

/// 混响**类型**（空间选择）：Room/Plate/Hall/Spring 是同一 Freeverb 拓扑上的四组调音，
/// Fdn/Shimmer 走 8×8 Hadamard FDN 拓扑（不是 Freeverb 调音组）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReverbKind {
    /// 房间（旧调音，缺省）。
    #[default]
    Room,
    /// 板式。
    Plate,
    /// 大厅。
    Hall,
    /// 弹簧（参数组近似）。
    Spring,
    /// 现代 8×8 Hadamard FDN 高密度丝滑混响（无金属感，空气包裹感强）。
    Fdn,
    /// 现代 8×8 FDN + 八度泛音 Shimmer 氛围混响。
    Shimmer,
}

impl ReverbKind {
    /// 全部类型（器件参数值的顺序即本顺序）。
    pub const ALL: &'static [Self] = &[
        Self::Room,
        Self::Plate,
        Self::Hall,
        Self::Spring,
        Self::Fdn,
        Self::Shimmer,
    ];

    /// 长度缩放的最大值（缓冲预留按它算，见 `Reverb::set_sample_rate`）。
    const MAX_LENGTH_SCALE: f32 = 1.30;

    /// 器件参数面上的数值（`reverb_kind`）：`Room = 0`、`Plate = 1`、`Hall = 2`、`Spring = 3`、`Fdn = 4`、`Shimmer = 5`。
    #[must_use]
    pub const fn index(self) -> f32 {
        match self {
            Self::Room => 0.0,
            Self::Plate => 1.0,
            Self::Hall => 2.0,
            Self::Spring => 3.0,
            Self::Fdn => 4.0,
            Self::Shimmer => 5.0,
        }
    }

    /// 器件参数数值 → 类型：有限值四舍五入后钳到 `0..=5`；非有限值回落
    #[must_use]
    pub fn from_f32(value: f32) -> Self {
        if !value.is_finite() {
            return Self::Room;
        }
        match value.round().clamp(0.0, 5.0) as u32 {
            0 => Self::Room,
            1 => Self::Plate,
            2 => Self::Hall,
            3 => Self::Spring,
            4 => Self::Fdn,
            _ => Self::Shimmer,
        }
    }

    /// 延迟线长度缩放（梳状与全通共用）：空间越「大」线越长、早期反射
    #[must_use]
    pub const fn length_scale(self) -> f32 {
        match self {
            Self::Room => 1.0,
            Self::Plate => 0.82,
            Self::Hall => 1.30,
            Self::Spring => 0.64,
            Self::Fdn => 1.18,
            Self::Shimmer => 1.28,
        }
    }

    /// 阻尼偏移（加在 `0.05 + damp × 0.72` 的映射结果上）：负 = 更亮。
    #[must_use]
    pub const fn damp_offset(self) -> f32 {
        match self {
            Self::Room => 0.0,
            Self::Plate => -0.12,
            Self::Hall => 0.08,
            Self::Spring => 0.04,
            Self::Fdn => 0.015,
            Self::Shimmer => 0.025,
        }
    }

    /// 全通反馈（扩散/色散强度）：Freeverb 原值 `0.5`。
    #[must_use]
    pub const fn allpass_feedback(self) -> f32 {
        match self {
            Self::Room => 0.5,
            Self::Plate => 0.58,
            Self::Hall => 0.44,
            Self::Spring => 0.72,
            Self::Fdn => 0.56,
            Self::Shimmer => 0.60,
        }
    }
}

/// 混响参数：除 `predelay` / `decay_s`（秒）外全部归一化到 0..1。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReverbParams {
    /// 衰减长度（旧归一化旋钮）：映射到梳状反馈 0.70…0.94。
    pub size: f32,
    /// 尾巴里的高频阻尼。
    pub damp: f32,
    /// 湿/干平衡。
    pub mix: f32,
    /// 湿信号的立体声宽度。
    pub width: f32,
    /// 预延迟（秒，0…0.1）。
    pub predelay: f32,
    /// 空间类型（见 [`ReverbKind`]）。
    pub kind: ReverbKind,
    /// 混响时间（秒，T60）：`0` = 未设（反馈由 [`Self::size`] 决定）；
    pub decay_s: f32,
    /// 瞬态/底鼓自闪避量（0..=1，0 = 关闭）：主输入峰值越大湿声衰减越深。
    pub duck: f32,
    /// 门限混响保持时间（秒，0 = 关闭，0.04..=2.0 = 80s Gated Reverb 干声触发开门并陡断湿尾）。
    pub gate_s: f32,
    /// Shimmer 八度泛音反馈强度（0..=1，在 `Fdn`/`Shimmer` 模式下将 +12 半音移调尾音注入 FDN 回路）。
    pub shimmer: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            size: 0.45,
            damp: 0.35,
            mix: 0.25,
            width: 0.8,
            predelay: 0.012,
            kind: ReverbKind::Room,
            decay_s: 0.0,
            duck: 0.0,
            gate_s: 0.0,
            shimmer: 0.0,
        }
    }
}

/// Freeverb 拓扑的立体声混响。
pub struct Reverb {
    combs: [[Comb; 8]; 2],
    allpass: [[Allpass; 4]; 2],
    pre: [Vec<f32>; 2],
    pre_len: usize,
    pre_index: usize,
    /// 预延迟当前生效抽头长度（帧），平滑过渡期间与目标 `pre_len` 区分。
    active_pre_len: usize,
    /// 预延迟上一次生效抽头长度（帧），用于实时调制时无爆音交叉淡化。
    prev_pre_len: usize,
    /// 预延迟交叉淡化当前步进（帧）。
    pre_xfade_pos: usize,
    /// 预延迟交叉淡化总长（0 表示未处于过渡态）。
    pre_xfade_len: usize,
    /// 按采样率标定的预延迟交叉淡化时长（~2.5 ms）。
    pre_xfade_total: usize,
    sample_rate: f32,
    sr_scale: f32,
    params: ReverbParams,
    /// 当前延迟线长度布局对应的类型。`params.kind` 与它不同 ⇒ 下一次
    layout_kind: ReverbKind,
    configured: bool,
    duck_env: f32,
    alpha_duck_att: f32,
    alpha_duck_rel: f32,
    gate_env: f32,
    gate_hold_samples: u32,
    alpha_gate_att: f32,
    alpha_gate_rel: f32,
    /// 湿声入口一阶高通系数与状态（清理次低频堆积）。
    wet_hpf_coeff: f32,
    wet_hpf_x1: f32,
    wet_hpf_y1: f32,
    /// Shimmer 八度移调循环缓冲（在 `set_sample_rate` 预分配，热路径零分配）。
    shimmer_buf: Vec<f32>,
    shimmer_write: usize,
    shimmer_phase: f32,
    /// Shimmer 返回回路一阶低通系数与状态（6.5 kHz 丝滑高频滚降，防止多级倍频混叠堆积）。
    shimmer_lp_alpha: f32,
    shimmer_lp_state: f32,
    /// 全缓冲处于精确零态（尚未收到非零音频或刚 reset）：全零块可直接跳过 24 路滤波器。
    idle_silent: bool,
    /// `dry` / `mix` / `width` 的 τ ≈ 5 ms 实时平滑器。
    dry_smooth: ParamSmoother,
    mix_smooth: ParamSmoother,
    width_smooth: ParamSmoother,
}

impl Reverb {
    /// 构造一个**未配置**的实例（直通）。缓冲区在 [`Self::set_sample_rate`] 里分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            combs: [
                [
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                ],
                [
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                ],
            ],
            allpass: [
                [
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                ],
                [
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                ],
            ],
            pre: [Vec::new(), Vec::new()],
            pre_len: 1,
            pre_index: 0,
            active_pre_len: 1,
            prev_pre_len: 1,
            pre_xfade_pos: 0,
            pre_xfade_len: 0,
            pre_xfade_total: 120,
            sample_rate: crate::DEFAULT_SAMPLE_RATE_F32,
            sr_scale: 1.0,
            params: ReverbParams {
                size: 0.45,
                damp: 0.35,
                mix: 0.25,
                width: 0.8,
                predelay: 0.012,
                kind: ReverbKind::Room,
                decay_s: 0.0,
                duck: 0.0,
                gate_s: 0.0,
                shimmer: 0.0,
            },
            layout_kind: ReverbKind::Room,
            configured: false,
            duck_env: 0.0,
            alpha_duck_att: 0.010362,
            alpha_duck_rel: 0.0001302,
            gate_env: 0.0,
            gate_hold_samples: 0,
            alpha_gate_att: 0.0138,
            alpha_gate_rel: 0.00074,
            wet_hpf_coeff: 0.986_996,
            wet_hpf_x1: 0.0,
            wet_hpf_y1: 0.0,
            shimmer_buf: Vec::new(),
            shimmer_write: 0,
            shimmer_phase: 0.0,
            shimmer_lp_alpha: 0.5,
            shimmer_lp_state: 0.0,
            idle_silent: true,
            dry_smooth: ParamSmoother::const_with_value(0.75),
            mix_smooth: ParamSmoother::const_with_value(0.25),
            width_smooth: ParamSmoother::const_with_value(0.8),
        }
    }

    /// 按 `sample_rate` 分配全部延迟线 [ARCH-RT-001]。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        self.sample_rate = sample_rate;
        self.sr_scale = (sample_rate / 44_100.0).clamp(0.5, SR_SCALE_MAX);
        self.alpha_duck_att = 1.0 - libm::expf(-1.0 / (0.002 * sample_rate));
        self.alpha_duck_rel = 1.0 - libm::expf(-1.0 / (0.160 * sample_rate));
        self.alpha_gate_att = 1.0 - libm::expf(-1.0 / (0.0015 * sample_rate));
        self.alpha_gate_rel = 1.0 - libm::expf(-1.0 / (0.028 * sample_rate));
        self.wet_hpf_coeff = libm::expf(-core::f32::consts::TAU * WET_HPF_HZ / sample_rate);
        self.wet_hpf_x1 = 0.0;
        self.wet_hpf_y1 = 0.0;
        let predelay_capacity = predelay_capacity_frames(sample_rate);
        self.pre_len =
            predelay_frames(self.params.predelay, sample_rate).clamp(1, predelay_capacity);
        self.active_pre_len = self.pre_len;
        self.prev_pre_len = self.pre_len;
        self.pre_xfade_pos = 0;
        self.pre_xfade_len = 0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            self.pre_xfade_total = ((0.0025 * sample_rate).round() as usize).clamp(16, 1024);
        }
        if self.pre[0].len() != predelay_capacity {
            self.pre = [vec![0.0; predelay_capacity], vec![0.0; predelay_capacity]];
        } else {
            self.pre[0].fill(0.0);
            self.pre[1].fill(0.0);
        }
        self.pre_index = 0;
        let kind_scale = self.params.kind.length_scale();
        let comb_alloc = (((COMB_TUNING[7] + STEREO_SPREAD) as f32
            * self.sr_scale
            * ReverbKind::MAX_LENGTH_SCALE) as usize
            + 8)
        .min(COMB_MAX);
        let allpass_alloc = (((ALLPASS_TUNING[0] + STEREO_SPREAD) as f32
            * self.sr_scale
            * ReverbKind::MAX_LENGTH_SCALE) as usize
            + 8)
        .min(ALLPASS_MAX);
        for (channel, combs) in self.combs.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, comb) in combs.iter_mut().enumerate() {
                comb.setup(
                    COMB_TUNING[index] + spread,
                    self.sr_scale,
                    kind_scale,
                    comb_alloc,
                );
            }
        }
        for (channel, allpasses) in self.allpass.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, allpass) in allpasses.iter_mut().enumerate() {
                allpass.setup(
                    ALLPASS_TUNING[index] + spread,
                    self.sr_scale,
                    kind_scale,
                    allpass_alloc,
                );
                if index < ALLPASS_MOD_RATE_HZ.len() {
                    let init_phase = if channel == 0 {
                        index as f32 * 0.25
                    } else {
                        0.5 + index as f32 * 0.25
                    };
                    allpass.configure_modulation(
                        sample_rate,
                        ALLPASS_MOD_RATE_HZ[index],
                        init_phase,
                        ALLPASS_MOD_DEPTH_S,
                    );
                } else {
                    allpass.configure_modulation(sample_rate, 0.0, 0.0, 0.0);
                }
            }
        }
        self.layout_kind = self.params.kind;
        if self.shimmer_buf.len() < 2048 {
            self.shimmer_buf = vec![0.0; 2048];
        } else {
            self.shimmer_buf.fill(0.0);
        }
        self.shimmer_write = 0;
        self.shimmer_phase = 0.0;
        self.shimmer_lp_alpha =
            (1.0 - libm::expf(-core::f32::consts::TAU * 6_500.0 / sample_rate)).clamp(0.01, 1.0);
        self.shimmer_lp_state = 0.0;
        self.dry_smooth.set_sample_rate(sample_rate);
        self.mix_smooth.set_sample_rate(sample_rate);
        self.width_smooth.set_sample_rate(sample_rate);
        let init_mix = self.params.mix.clamp(0.0, 1.0);
        self.dry_smooth.snap_to(1.0 - init_mix);
        self.mix_smooth.snap_to(init_mix);
        self.width_smooth.snap_to(self.params.width.clamp(0.0, 1.0));
        self.configured = true;
        self.idle_silent = true;
        if self.params.decay_s > 0.0 {
            self.apply_gain_model();
        }
    }

    /// 是否已经过 [`Self::set_sample_rate`]。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.configured
    }

    /// 设置参数（分配零次；可以逐块调用）。
    pub fn set_params(&mut self, params: ReverbParams) {
        /// 非有限值一律回落到这个默认参数集。
        const FALLBACK: ReverbParams = ReverbParams {
            size: 0.45,
            damp: 0.35,
            mix: 0.25,
            width: 0.8,
            predelay: 0.012,
            kind: ReverbKind::Room,
            decay_s: 0.0,
            duck: 0.0,
            gate_s: 0.0,
            shimmer: 0.0,
        };
        let sanitise = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        let params = ReverbParams {
            size: sanitise(params.size, FALLBACK.size).clamp(0.0, 1.0),
            damp: sanitise(params.damp, FALLBACK.damp).clamp(0.0, 1.0),
            mix: sanitise(params.mix, FALLBACK.mix).clamp(0.0, 1.0),
            width: sanitise(params.width, FALLBACK.width).clamp(0.0, 1.0),
            predelay: sanitise(params.predelay, 0.0).clamp(0.0, REVERB_MAX_PREDELAY_S),
            kind: params.kind,
            decay_s: sanitise(params.decay_s, FALLBACK.decay_s).clamp(0.0, REVERB_MAX_DECAY_S),
            duck: sanitise(params.duck, 0.0).clamp(0.0, 1.0),
            gate_s: sanitise(params.gate_s, 0.0).clamp(0.0, 2.0),
            shimmer: if params.shimmer.is_finite() {
                params.shimmer.clamp(0.0, 1.0)
            } else {
                FALLBACK.shimmer
            },
        };
        let prev = self.params;
        if params == prev && self.configured {
            return;
        }
        self.params = params;
        if !self.configured || self.idle_silent {
            self.dry_smooth.snap_to(1.0 - params.mix);
            self.mix_smooth.snap_to(params.mix);
            self.width_smooth.snap_to(params.width);
        } else {
            self.dry_smooth.set_target(1.0 - params.mix);
            self.mix_smooth.set_target(params.mix);
            self.width_smooth.set_target(params.width);
        }
        let relayout = self.configured && params.kind != self.layout_kind;
        if relayout {
            self.relayout_kind(params.kind);
        }
        if !self.configured
            || relayout
            || params.kind != prev.kind
            || params.decay_s != prev.decay_s
            || params.size != prev.size
            || params.damp != prev.damp
        {
            self.apply_gain_model();
        }
        if self.configured {
            // 缓冲已在 set_sample_rate 按当前采样率定容为连续环形写缓冲，此处仅更新目标抽头长度，不清空历史且零分配。
            let wanted = predelay_frames(params.predelay, self.sample_rate)
                .clamp(1, predelay_capacity_frames(self.sample_rate));
            if wanted != self.pre_len {
                self.pre_len = wanted;
                if self.idle_silent {
                    self.active_pre_len = wanted;
                    self.prev_pre_len = wanted;
                    self.pre_xfade_pos = 0;
                    self.pre_xfade_len = 0;
                }
            }
        }
    }

    /// 把当前参数的**增益模型**写进梳状组与全通组：反馈、阻尼、全通
    fn apply_gain_model(&mut self) {
        let kind = self.params.kind;
        let damp = (0.05 + self.params.damp * 0.72 + kind.damp_offset()).clamp(0.02, 0.95);
        let decay_s = self.params.decay_s;
        let decay_factor = if decay_s > 0.0 {
            Some(-T60_LN * T60_CALIBRATION / (self.sample_rate * decay_s))
        } else {
            None
        };
        let fallback_fb = 0.70 + self.params.size * 0.24;
        for combs in self.combs.iter_mut() {
            for comb in combs.iter_mut() {
                comb.damp = damp;
                comb.feedback = match decay_factor {
                    Some(k) => libm::expf(k * comb.len as f32).clamp(0.05, 0.995),
                    None => fallback_fb,
                };
            }
        }
        for allpasses in self.allpass.iter_mut() {
            for allpass in allpasses.iter_mut() {
                allpass.feedback = kind.allpass_feedback();
            }
        }
    }

    /// 按新类型**重排**全部延迟线的逻辑长度并清历史（零分配：容量已
    fn relayout_kind(&mut self, kind: ReverbKind) {
        let scale = kind.length_scale();
        for (channel, combs) in self.combs.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, comb) in combs.iter_mut().enumerate() {
                comb.relayout(COMB_TUNING[index] + spread, self.sr_scale, scale);
            }
        }
        for (channel, allpasses) in self.allpass.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, allpass) in allpasses.iter_mut().enumerate() {
                allpass.relayout(ALLPASS_TUNING[index] + spread, self.sr_scale, scale);
            }
        }
        self.layout_kind = kind;
    }

    /// 当前参数。
    #[must_use]
    pub const fn params(&self) -> ReverbParams {
        self.params
    }

    /// 湿信号是否可闻（`mix > 1e-4`）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.mix > 1e-4
    }

    /// 本器件引入的**处理延迟**（帧），恒为 [`REVERB_LATENCY`] = `0`
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        REVERB_LATENCY
    }

    /// 清空全部延迟线的**历史**：16 条梳状、8 条全通、两条预延迟。
    pub fn reset(&mut self) {
        for combs in self.combs.iter_mut() {
            for comb in combs.iter_mut() {
                comb.reset();
            }
        }
        for allpasses in self.allpass.iter_mut() {
            for allpass in allpasses.iter_mut() {
                allpass.reset();
            }
        }
        for line in &mut self.pre {
            line.fill(0.0);
        }
        self.pre_index = 0;
        self.active_pre_len = self.pre_len;
        self.prev_pre_len = self.pre_len;
        self.pre_xfade_pos = 0;
        self.pre_xfade_len = 0;
        self.duck_env = 0.0;
        self.gate_env = 0.0;
        self.gate_hold_samples = 0;
        self.wet_hpf_x1 = 0.0;
        self.wet_hpf_y1 = 0.0;
        self.shimmer_buf.fill(0.0);
        self.shimmer_write = 0;
        self.shimmer_phase = 0.0;
        self.shimmer_lp_state = 0.0;
        self.idle_silent = true;
        let init_mix = self.params.mix.clamp(0.0, 1.0);
        self.dry_smooth.snap_to(1.0 - init_mix);
        self.mix_smooth.snap_to(init_mix);
        self.width_smooth.snap_to(self.params.width.clamp(0.0, 1.0));
    }

    /// 立体声块的原地湿/干混合。
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mix = if self.params.mix.is_finite() {
            self.params.mix.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if !self.configured
            || self.pre[0].is_empty()
            || (mix <= 1e-4 && self.mix_smooth.value() <= 1e-4)
        {
            return;
        }
        let dry = 1.0 - mix;
        let width = if self.params.width.is_finite() {
            self.params.width.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if self.idle_silent {
            let mut all_zero = true;
            for (&l, &r) in left.iter().zip(right.iter()) {
                if finite_or_zero(l) != 0.0 || finite_or_zero(r) != 0.0 {
                    all_zero = false;
                    break;
                }
            }
            if all_zero {
                let n = left.len().min(right.len());
                left[..n].fill(0.0);
                right[..n].fill(0.0);
                self.dry_smooth.snap_to(dry);
                self.mix_smooth.snap_to(mix);
                self.width_smooth.snap_to(width);
                return;
            }
            self.idle_silent = false;
        }
        self.dry_smooth.set_target(dry);
        self.mix_smooth.set_target(mix);
        self.width_smooth.set_target(width);
        const CHUNK: usize = 128;
        let total = left.len().min(right.len());
        let duck = if self.params.duck.is_finite() {
            self.params.duck.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let gate_s = if self.params.gate_s.is_finite() {
            self.params.gate_s.clamp(0.0, 2.0)
        } else {
            0.0
        };
        let gate_hold_total = if gate_s > 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let frames = (gate_s * self.sample_rate).round() as u32;
            frames.max(1)
        } else {
            0
        };
        let mut mono_in = [0.0f32; CHUNK];
        let mut wet_l = [0.0f32; CHUNK];
        let mut wet_r = [0.0f32; CHUNK];
        let mut duck_gains = [1.0f32; CHUNK];
        let mut pos = 0;
        while pos < total {
            let n = (total - pos).min(CHUNK);
            let l_chunk = &mut left[pos..pos + n];
            let r_chunk = &mut right[pos..pos + n];
            if duck > 0.0 || gate_s > 0.0 {
                let a_att = self.alpha_duck_att;
                let a_rel = self.alpha_duck_rel;
                let g_att = self.alpha_gate_att;
                let g_rel = self.alpha_gate_rel;
                let mut env = self.duck_env;
                let mut g_env = self.gate_env;
                let mut g_hold = self.gate_hold_samples;
                for i in 0..n {
                    let peak = finite_or_zero(l_chunk[i])
                        .abs()
                        .max(finite_or_zero(r_chunk[i]).abs());
                    let mut gain = 1.0f32;
                    if duck > 0.0 {
                        let alpha = if peak > env { a_att } else { a_rel };
                        env += alpha * (peak - env);
                        if !env.is_finite() || env < f32::MIN_POSITIVE {
                            env = 0.0;
                        }
                        gain *= 1.0 - (env * 2.8 * duck).min(0.88);
                    }
                    if gate_s > 0.0 {
                        if peak > 0.055 {
                            g_hold = gate_hold_total;
                        }
                        if g_hold > 0 {
                            g_hold -= 1;
                            g_env += g_att * (1.0 - g_env);
                        } else {
                            g_env += g_rel * (0.0 - g_env);
                            if !g_env.is_finite() || g_env < f32::MIN_POSITIVE {
                                g_env = 0.0;
                            }
                        }
                        gain *= g_env;
                    }
                    duck_gains[i] = gain;
                }
                self.duck_env = env;
                self.gate_env = g_env;
                self.gate_hold_samples = g_hold;
            }

            let cap = self.pre[0].len();
            let target_pre = self.pre_len.clamp(1, cap);
            let mut pre_idx = self.pre_index % cap;
            let mut active_pre = self.active_pre_len.clamp(1, cap);
            let mut prev_pre = self.prev_pre_len.clamp(1, cap);
            let mut xfade_pos = self.pre_xfade_pos;
            let mut xfade_len = self.pre_xfade_len;
            let xfade_total = self.pre_xfade_total.max(1);
            let hpf_c = self.wet_hpf_coeff;
            let mut hpf_x1 = self.wet_hpf_x1;
            let mut hpf_y1 = self.wet_hpf_y1;
            let (pre_l_all, pre_r_all) = self.pre.split_at_mut(1);
            let pre_l = &mut pre_l_all[0];
            let pre_r = &mut pre_r_all[0];
            if xfade_len == 0 && active_pre == target_pre {
                let mut read_idx = if pre_idx >= active_pre {
                    pre_idx - active_pre
                } else {
                    pre_idx + cap - active_pre
                };
                for i in 0..n {
                    let l = finite_or_zero(l_chunk[i]);
                    let r = finite_or_zero(r_chunk[i]);
                    l_chunk[i] = l;
                    r_chunk[i] = r;
                    let dl = pre_l[read_idx];
                    let dr = pre_r[read_idx];
                    pre_l[pre_idx] = l;
                    pre_r[pre_idx] = r;
                    pre_idx += 1;
                    if pre_idx == cap {
                        pre_idx = 0;
                    }
                    read_idx += 1;
                    if read_idx == cap {
                        read_idx = 0;
                    }
                    let raw = (dl + dr) * 0.5 * 0.015;
                    let hp = hpf_c * (hpf_y1 + raw - hpf_x1);
                    hpf_x1 = raw;
                    hpf_y1 = if hp.abs() < 1.0e-20 { 0.0 } else { hp };
                    mono_in[i] = hpf_y1;
                }
            } else {
                for i in 0..n {
                    if xfade_len == 0 && active_pre != target_pre {
                        prev_pre = active_pre;
                        active_pre = target_pre;
                        xfade_pos = 0;
                        xfade_len = xfade_total;
                    }
                    let l = finite_or_zero(l_chunk[i]);
                    let r = finite_or_zero(r_chunk[i]);
                    l_chunk[i] = l;
                    r_chunk[i] = r;
                    let r_new = if pre_idx >= active_pre {
                        pre_idx - active_pre
                    } else {
                        pre_idx + cap - active_pre
                    };
                    let (dl, dr) = if xfade_len > 0 {
                        let r_old = if pre_idx >= prev_pre {
                            pre_idx - prev_pre
                        } else {
                            pre_idx + cap - prev_pre
                        };
                        xfade_pos += 1;
                        let u = xfade_pos as f32 / xfade_len as f32;
                        let w = u * u * (3.0 - 2.0 * u);
                        let inv_w = 1.0 - w;
                        let out_l = pre_l[r_old] * inv_w + pre_l[r_new] * w;
                        let out_r = pre_r[r_old] * inv_w + pre_r[r_new] * w;
                        if xfade_pos >= xfade_len {
                            xfade_len = 0;
                            xfade_pos = 0;
                            prev_pre = active_pre;
                        }
                        (out_l, out_r)
                    } else {
                        (pre_l[r_new], pre_r[r_new])
                    };
                    pre_l[pre_idx] = l;
                    pre_r[pre_idx] = r;
                    pre_idx += 1;
                    if pre_idx == cap {
                        pre_idx = 0;
                    }
                    let raw = (dl + dr) * 0.5 * 0.015;
                    let hp = hpf_c * (hpf_y1 + raw - hpf_x1);
                    hpf_x1 = raw;
                    hpf_y1 = if hp.abs() < 1.0e-20 { 0.0 } else { hp };
                    mono_in[i] = hpf_y1;
                }
            }
            self.pre_index = pre_idx;
            self.active_pre_len = active_pre;
            self.prev_pre_len = prev_pre;
            self.pre_xfade_pos = xfade_pos;
            self.pre_xfade_len = xfade_len;
            self.wet_hpf_x1 = hpf_x1;
            self.wet_hpf_y1 = hpf_y1;

            wet_l[..n].fill(0.0);
            wet_r[..n].fill(0.0);
            if matches!(self.params.kind, ReverbKind::Fdn | ReverbKind::Shimmer) {
                let shim_amt = if self.params.kind == ReverbKind::Shimmer {
                    self.params.shimmer.max(0.35)
                } else {
                    self.params.shimmer
                };
                self.process_fdn_block(&mono_in[..n], &mut wet_l[..n], &mut wet_r[..n], shim_amt);
            } else {
                {
                    let (first, second) = self.combs[0].split_at_mut(4);
                    Comb::process_quad_add(
                        first
                            .try_into()
                            .expect("combs 每声道 8 个，split_at_mut(4) 前半恒为 4 个"),
                        &mono_in[..n],
                        &mut wet_l[..n],
                    );
                    Comb::process_quad_add(
                        second
                            .try_into()
                            .expect("combs 每声道 8 个，split_at_mut(4) 后半恒为 4 个"),
                        &mono_in[..n],
                        &mut wet_l[..n],
                    );
                }
                {
                    let (first, second) = self.combs[1].split_at_mut(4);
                    Comb::process_quad_add(
                        first
                            .try_into()
                            .expect("combs 每声道 8 个，split_at_mut(4) 前半恒为 4 个"),
                        &mono_in[..n],
                        &mut wet_r[..n],
                    );
                    Comb::process_quad_add(
                        second
                            .try_into()
                            .expect("combs 每声道 8 个，split_at_mut(4) 后半恒为 4 个"),
                        &mono_in[..n],
                        &mut wet_r[..n],
                    );
                }
            }
            for allpass in &mut self.allpass[0] {
                allpass.process_block(&mut wet_l[..n]);
            }
            for allpass in &mut self.allpass[1] {
                allpass.process_block(&mut wet_r[..n]);
            }

            let mix_settled = self.dry_smooth.is_settled()
                && self.mix_smooth.is_settled()
                && self.width_smooth.is_settled();
            if !mix_settled {
                let use_duck = duck > 0.0 || gate_s > 0.0;
                for i in 0..n {
                    let cur_dry = self.dry_smooth.process();
                    let cur_mix = self.mix_smooth.process();
                    let cur_width = self.width_smooth.process();
                    let wl = wet_l[i];
                    let wr = wet_r[i];
                    let mid = (wl + wr) * 0.5 * WET_GAIN;
                    let side = (wl - wr) * 0.5 * cur_width * WET_GAIN;
                    let w_mix = if use_duck {
                        cur_mix * duck_gains[i]
                    } else {
                        cur_mix
                    };
                    l_chunk[i] = l_chunk[i] * cur_dry + (mid + side) * w_mix;
                    r_chunk[i] = r_chunk[i] * cur_dry + (mid - side) * w_mix;
                }
            } else if duck > 0.0 || gate_s > 0.0 {
                for i in 0..n {
                    let wl = wet_l[i];
                    let wr = wet_r[i];
                    let mid = (wl + wr) * 0.5 * WET_GAIN;
                    let side = (wl - wr) * 0.5 * width * WET_GAIN;
                    let w_mix = mix * duck_gains[i];
                    l_chunk[i] = l_chunk[i] * dry + (mid + side) * w_mix;
                    r_chunk[i] = r_chunk[i] * dry + (mid - side) * w_mix;
                }
            } else {
                let (l_c, l_rem) = l_chunk.as_chunks_mut::<4>();
                let (r_c, r_rem) = r_chunk.as_chunks_mut::<4>();
                let (wl_c, wl_rem) = wet_l[..n].as_chunks::<4>();
                let (wr_c, wr_rem) = wet_r[..n].as_chunks::<4>();
                for (((lc, rc), wlc), wrc) in l_c
                    .iter_mut()
                    .zip(r_c.iter_mut())
                    .zip(wl_c.iter())
                    .zip(wr_c.iter())
                {
                    for k in 0..4 {
                        let wl = wlc[k];
                        let wr = wrc[k];
                        let mid = (wl + wr) * 0.5 * WET_GAIN;
                        let side = (wl - wr) * 0.5 * width * WET_GAIN;
                        lc[k] = lc[k] * dry + (mid + side) * mix;
                        rc[k] = rc[k] * dry + (mid - side) * mix;
                    }
                }
                for (((l, r), &wl), &wr) in l_rem
                    .iter_mut()
                    .zip(r_rem.iter_mut())
                    .zip(wl_rem.iter())
                    .zip(wr_rem.iter())
                {
                    let mid = (wl + wr) * 0.5 * WET_GAIN;
                    let side = (wl - wr) * 0.5 * width * WET_GAIN;
                    *l = *l * dry + (mid + side) * mix;
                    *r = *r * dry + (mid - side) * mix;
                }
            }
            pos += n;
        }
    }
    /// 现代 8×8 正交 Hadamard FDN + 可选八度 Shimmer 移调反馈块处理（零分配）。
    fn process_fdn_block(
        &mut self,
        mono_in: &[f32],
        wet_l: &mut [f32],
        wet_r: &mut [f32],
        shimmer_amt: f32,
    ) {
        let lines = &mut self.combs[0];
        let use_shimmer = shimmer_amt > 1e-4 && self.shimmer_buf.len() >= 2048;
        let shim_mask = 2047usize;
        let win = 1024.0_f32;
        let phase_inc = 1.0_f32 / win; // +12 半音（2× 速度）：读头每样本向写头靠近 1 样本
        const INV_SQRT8: f32 = 0.353_553_38_f32;
        let shim_blend = if use_shimmer {
            (shimmer_amt * 0.55).clamp(0.0, 0.55)
        } else {
            0.0
        };
        let dry_fb = 1.0 - shim_blend;
        let lp_alpha = self.shimmer_lp_alpha;
        let mut s_write = self.shimmer_write;
        let mut s_phase = self.shimmer_phase;
        let mut s_lp = self.shimmer_lp_state;
        // Shimmer 激活时用 f64 正交递推替代逐样本 `libm::cosf(TAU * p1)`
        let (mut s_sin, mut s_cos, s_sin_inc, s_cos_inc) = if use_shimmer {
            let tau = core::f64::consts::TAU;
            let (s0, c0) = libm::sincos(f64::from(s_phase) * tau);
            let (si, ci) = libm::sincos(-f64::from(phase_inc) * tau);
            (s0, c0, si, ci)
        } else {
            (0.0, 1.0, 0.0, 1.0)
        };

        for i in 0..mono_in.len() {
            let mut y = [0.0_f32; 8];
            let mut d_out = [0.0_f32; 8];
            for k in 0..8 {
                let c = &mut lines[k];
                let raw = c.buf[c.index];
                c.store = raw * (1.0 - c.damp) + c.store * c.damp;
                if c.store.abs() < 1.0e-20 {
                    c.store = 0.0;
                }
                y[k] = raw;
                d_out[k] = c.store;
            }
            // 正交 8×8 Walsh-Hadamard 矩阵混合（‖H‖₂ = 1，能量守恒）
            let mut h = d_out;
            hadamard8(&mut h);

            // 无源 Shimmer 八度泛音支路：
            // 单位范数投影 uᵀ·d_out → 2-tap 互补 Hann 移调（增益 ≤ 1）→ 6.5 kHz 无源一阶低通 → u·shim_out，
            // 与 Hadamard 反馈做凸组合 (1 − α)H + α(u·P·uᵀ)，算子 2-范数严格 ≤ 1，
            // 再统一乘以 c.feedback (≤ 0.995)，数学保证任意高衰减/高 Shimmer 下绝不自激。
            let mut shim_out = 0.0_f32;
            if use_shimmer {
                let tap_sum = (d_out[0] - d_out[1] + d_out[2] - d_out[3] + d_out[4] - d_out[5]
                    + d_out[6]
                    - d_out[7])
                    * INV_SQRT8;
                self.shimmer_buf[s_write] = tap_sum;
                let p1 = s_phase;
                let p2 = if s_phase >= 0.5 {
                    s_phase - 0.5
                } else {
                    s_phase + 0.5
                };
                let w1 = 0.5 - 0.5 * s_cos as f32;
                let w2 = 1.0 - w1;
                let next_s_sin = s_sin * s_cos_inc + s_cos * s_sin_inc;
                let next_s_cos = s_cos * s_cos_inc - s_sin * s_sin_inc;
                s_sin = next_s_sin;
                s_cos = next_s_cos;
                let d1 = (p1 * win) as usize;
                let d2 = (p2 * win) as usize;
                let v1 = self.shimmer_buf[s_write.wrapping_sub(d1) & shim_mask];
                let v2 = self.shimmer_buf[s_write.wrapping_sub(d2) & shim_mask];
                let raw_shim = v1 * w1 + v2 * w2;
                s_lp += lp_alpha * (raw_shim - s_lp);
                if s_lp.abs() < 1.0e-20 {
                    s_lp = 0.0;
                }
                shim_out = s_lp;
                s_write = (s_write + 1) & shim_mask;
                s_phase -= phase_inc;
                if s_phase < 0.0 {
                    s_phase += 1.0;
                }
            }

            let inp = mono_in[i] * 2.4;
            let shim_scaled = shim_out * INV_SQRT8 * shim_blend;
            for k in 0..8 {
                let c = &mut lines[k];
                let sign = if (k & 1) == 0 { 1.0 } else { -1.0 };
                let fb_sig = h[k] * dry_fb + shim_scaled * sign;
                let w = inp * sign + fb_sig * c.feedback;
                c.buf[c.index] = if w.abs() < 1.0e-20 { 0.0 } else { w };
                c.index += 1;
                if c.index >= c.len {
                    c.index = 0;
                }
            }

            wet_l[i] = (y[0] - y[1] + y[2] - y[3] + y[4] - y[5] + y[6] - y[7]) * 0.72;
            wet_r[i] = (y[0] + y[1] - y[2] - y[3] + y[4] + y[5] - y[6] - y[7]) * 0.72;
        }
        self.shimmer_write = s_write;
        self.shimmer_phase = s_phase;
        self.shimmer_lp_state = s_lp;
    }
}

/// 归一化 8×8 正交 Fast Walsh-Hadamard 变换（24 次加减 + `1/sqrt(8)` 缩放）。
#[inline(always)]
fn hadamard8(v: &mut [f32; 8]) {
    let mut i = 0;
    while i < 8 {
        let a = v[i];
        let b = v[i + 1];
        v[i] = a + b;
        v[i + 1] = a - b;
        i += 2;
    }
    let mut j = 0;
    while j < 8 {
        let a0 = v[j];
        let b0 = v[j + 2];
        v[j] = a0 + b0;
        v[j + 2] = a0 - b0;
        let a1 = v[j + 1];
        let b1 = v[j + 3];
        v[j + 1] = a1 + b1;
        v[j + 3] = a1 - b1;
        j += 4;
    }
    for k in 0..4 {
        let a = v[k];
        let b = v[k + 4];
        v[k] = (a + b) * 0.353_553_38;
        v[k + 4] = (a - b) * 0.353_553_38;
    }
}

impl Default for Reverb {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T-FIX-2017036 (ruling 4293): predelay = 0.1 s must realise the full
    /// 0.1 s at every sample rate, including 192 kHz (19_200 frames), not
    /// silently cap at the old 9_600-frame buffer. `pre_len` is the exact
    /// ring length `process` reads before writing, i.e. the actual delay.
    #[test]
    fn predelay_full_tenth_second_at_192k_96k_48k() {
        for (sample_rate, expected_frames) in [
            (192_000.0_f32, 19_200_usize),
            (96_000.0, 9_600),
            (48_000.0, 4_800),
        ] {
            let mut reverb = Reverb::new();
            reverb.set_sample_rate(sample_rate);
            reverb.set_params(ReverbParams {
                predelay: REVERB_MAX_PREDELAY_S,
                ..ReverbParams::default()
            });
            assert_eq!(
                reverb.pre_len, expected_frames,
                "predelay frames at {sample_rate} Hz"
            );
            assert!(
                reverb.pre[0].len() >= expected_frames && reverb.pre[1].len() >= expected_frames,
                "predelay buffer too small at {sample_rate} Hz: {}",
                reverb.pre[0].len()
            );
        }
    }

    /// Raising the sample rate after params are set (prepare path) must grow
    /// the buffer so 0.1 s still fits; lowering it must shrink back.
    #[test]
    fn predelay_buffer_resizes_with_sample_rate() {
        let mut reverb = Reverb::new();
        reverb.set_params(ReverbParams {
            predelay: REVERB_MAX_PREDELAY_S,
            ..ReverbParams::default()
        });
        reverb.set_sample_rate(48_000.0);
        assert_eq!(reverb.pre_len, 4_800);
        reverb.set_sample_rate(192_000.0);
        assert_eq!(reverb.pre_len, 19_200);
        reverb.set_sample_rate(96_000.0);
        assert_eq!(reverb.pre_len, 9_600);
    }

    /// 实时连续调制 predelay 时，不得清空预延迟缓冲造成湿声能量塌陷或爆音。
    #[test]
    fn live_predelay_sweep_preserves_wet_energy_without_dropout() {
        let sr = 48_000.0_f32;
        let mut rev = Reverb::new();
        rev.set_sample_rate(sr);
        let mut params = ReverbParams {
            kind: ReverbKind::Hall,
            decay_s: 1.5,
            damp: 0.35,
            mix: 1.0,
            width: 0.9,
            predelay: 0.010,
            ..ReverbParams::default()
        };
        rev.set_params(params);

        let block = 128usize;
        let mut l = vec![0.0_f32; block];
        let mut r = vec![0.0_f32; block];
        let freqs = [220.0_f32, 277.18, 329.63, 440.0, 587.33];
        let mut phases = [0.0_f32; 5];
        let incs = freqs.map(|f| core::f32::consts::TAU * f / sr);
        let mut next_sample = || -> f32 {
            let mut sum = 0.0_f32;
            for k in 0..5 {
                sum += libm::sinf(phases[k]);
                phases[k] += incs[k];
            }
            sum * 0.08
        };

        // 预热 0.5 s 稳态混响尾
        let mut steady_sq = 0.0_f64;
        let mut steady_n = 0usize;
        for b in 0..188 {
            for i in 0..block {
                let s = next_sample();
                l[i] = s;
                r[i] = s;
            }
            rev.process(&mut l, &mut r);
            if b >= 94 {
                for &v in &l {
                    steady_sq += f64::from(v) * f64::from(v);
                }
                steady_n += block;
            }
        }
        let steady_rms = (steady_sq / steady_n as f64).sqrt();

        // 连续 0.5 s 每块扫频 predelay (0.005s -> 0.060s)
        let mut sweep_sq = 0.0_f64;
        let mut sweep_n = 0usize;
        for b in 0..188 {
            let t = b as f32 / 187.0;
            params.predelay = 0.005 + 0.055 * t;
            rev.set_params(params);
            for i in 0..block {
                let s = next_sample();
                l[i] = s;
                r[i] = s;
            }
            rev.process(&mut l, &mut r);
            for &v in l.iter().chain(r.iter()) {
                assert!(v.is_finite(), "live predelay sweep emitted non-finite");
            }
            for &v in &l {
                sweep_sq += f64::from(v) * f64::from(v);
            }
            sweep_n += block;
        }
        let sweep_rms = (sweep_sq / sweep_n as f64).sqrt();
        let drop_db = 20.0 * (sweep_rms / steady_rms.max(1e-12)).log10();
        assert!(
            drop_db > -2.5,
            "live predelay sweep wet RMS dropped too much: steady={steady_rms:.5} sweep={sweep_rms:.5} drop={drop_db:.2} dB"
        );
    }

    #[test]
    fn gated_reverb_holds_wet_tail_then_cuts_steeply() {
        let sr = 48_000.0f32;
        let mut rev = Reverb::new();
        rev.set_params(ReverbParams {
            kind: ReverbKind::Plate,
            decay_s: 2.5,
            damp: 0.2,
            mix: 1.0,
            width: 1.0,
            predelay: 0.01,
            gate_s: 0.15,
            ..ReverbParams::default()
        });
        rev.set_sample_rate(sr);
        let total = 24_000; // 0.5s
        let mut l = vec![0.0f32; total];
        let mut r = vec![0.0f32; total];
        // 5 ms snare impulse burst at start
        for i in 0..240 {
            let v = 0.9 * (1.0 - i as f32 / 240.0);
            l[i] = v;
            r[i] = v;
        }
        rev.process(&mut l, &mut r);
        // Energy during hold window (50ms..120ms) should be substantial
        let hold_rms = (l[2400..5760].iter().map(|x| x * x).sum::<f32>() / 3360.0).sqrt();
        // Energy well after gate closes (350ms..480ms) should be steeply attenuated
        let cut_rms = (l[16800..23040].iter().map(|x| x * x).sum::<f32>() / 6240.0).sqrt();
        assert!(
            hold_rms > 0.01,
            "expected audible wet bloom during hold, got {hold_rms}"
        );
        assert!(
            cut_rms < hold_rms * 0.05,
            "expected steep gate cut after hold: hold={hold_rms}, cut={cut_rms}"
        );
    }

    #[test]
    fn wet_hpf_attenuates_sub_bass_mud_relative_to_midrange() {
        let sr = 48_000.0;
        let run = |freq_hz: f32| -> f32 {
            let mut rev = Reverb::new();
            rev.set_sample_rate(sr);
            rev.set_params(ReverbParams {
                size: 0.75,
                damp: 0.25,
                mix: 1.0,
                width: 0.8,
                predelay: 0.0,
                kind: ReverbKind::Hall,
                decay_s: 2.0,
                duck: 0.0,
                gate_s: 0.0,
                shimmer: 0.0,
            });
            let n = (sr * 1.0) as usize;
            let mut l = vec![0.0f32; n];
            let mut r = vec![0.0f32; n];
            for i in 0..(n / 2) {
                let s = 0.5 * libm::sinf(core::f32::consts::TAU * freq_hz * i as f32 / sr);
                l[i] = s;
                r[i] = s;
            }
            rev.process(&mut l, &mut r);
            let tail = &l[n / 2..];
            (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt()
        };
        let sub_rms = run(35.0);
        let mid_rms = run(600.0);
        assert!(
            sub_rms < mid_rms * 0.55,
            "expected 100 Hz wet HPF to attenuate 35 Hz tail vs 600 Hz: sub={sub_rms:.5}, mid={mid_rms:.5}"
        );
    }

    #[test]
    fn modulated_allpass_is_deterministic_across_reset() {
        let sr = 48_000.0;
        let mut rev = Reverb::new();
        rev.set_sample_rate(sr);
        rev.set_params(ReverbParams {
            size: 0.7,
            damp: 0.3,
            mix: 1.0,
            width: 1.0,
            predelay: 0.01,
            kind: ReverbKind::Plate,
            decay_s: 1.8,
            duck: 0.0,
            gate_s: 0.0,
            shimmer: 0.0,
        });
        let mut l1 = vec![0.0f32; 8192];
        let mut r1 = vec![0.0f32; 8192];
        l1[0] = 0.9;
        r1[0] = 0.9;
        rev.process(&mut l1, &mut r1);

        rev.reset();
        let mut l2 = vec![0.0f32; 8192];
        let mut r2 = vec![0.0f32; 8192];
        l2[0] = 0.9;
        r2[0] = 0.9;
        rev.process(&mut l2, &mut r2);

        assert_eq!(l1, l2);
        assert_eq!(r1, r2);
        assert!(l1.iter().all(|v| v.is_finite()));
        assert!(r1.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn fdn_and_shimmer_reverb_produce_dense_bounded_stereo_tails() {
        let sr = 48_000.0_f32;
        for kind in [ReverbKind::Fdn, ReverbKind::Shimmer] {
            let mut rev = Reverb::new();
            rev.set_sample_rate(sr);
            rev.set_params(ReverbParams {
                kind,
                mix: 1.0,
                size: 0.75,
                damp: 0.25,
                shimmer: if kind == ReverbKind::Shimmer {
                    0.5
                } else {
                    0.0
                },
                ..ReverbParams::default()
            });
            let n = 8192;
            let mut l = vec![0.0f32; n];
            let mut r = vec![0.0f32; n];
            for i in 0..64 {
                let s = 0.6 * libm::sinf(core::f32::consts::TAU * 440.0 * i as f32 / sr);
                l[i] = s;
                r[i] = s;
            }
            rev.process(&mut l, &mut r);
            assert!(l.iter().all(|v| v.is_finite() && v.abs() < 4.0));
            assert!(r.iter().all(|v| v.is_finite() && v.abs() < 4.0));
            let tail_rms = (l[2048..6144].iter().map(|x| x * x).sum::<f32>() / 4096.0).sqrt();
            assert!(
                tail_rms > 1e-4,
                "{kind:?} 必须产生清晰混响尾音，实际 tail_rms={tail_rms}"
            );
        }
    }

    /// 回归测试：`reverb_kind = Shimmer (5.0)` 在高衰减（`decay_s = 12.0` / `20.0`）与满额
    /// `shimmer = 1.0`、`damp = 0.0` 极端工况下必须严格无源稳定：绝不自激发散，
    /// 且停止激励后的远端尾音能量必须单调低于近端尾音。
    #[test]
    fn shimmer_fdn_never_self_oscillates_under_max_decay_and_shimmer() {
        let sr = 48_000.0_f32;
        for &(decay_s, shimmer) in &[(8.0_f32, 0.85_f32), (12.0, 1.0), (20.0, 1.0)] {
            let mut rev = Reverb::new();
            rev.set_sample_rate(sr);
            rev.set_params(ReverbParams {
                kind: ReverbKind::Shimmer,
                mix: 1.0,
                size: 1.0,
                damp: 0.0,
                decay_s,
                shimmer,
                ..ReverbParams::default()
            });

            // 100 ms 激励，随后 6 秒纯静音观察尾音衰减
            let block = 4096usize;
            let mut peak = 0.0_f32;
            let mut early_rms = 0.0_f32;
            let mut late_rms = 0.0_f32;
            let total_blocks = 72usize; // ~6.14 s @ 48 kHz
            for b in 0..total_blocks {
                let mut l = vec![0.0_f32; block];
                let mut r = vec![0.0_f32; block];
                if b == 0 {
                    for i in 0..block {
                        let s = 0.5 * libm::sinf(core::f32::consts::TAU * 440.0 * i as f32 / sr);
                        l[i] = s;
                        r[i] = s;
                    }
                }
                rev.process(&mut l, &mut r);
                for (&sl, &sr_v) in l.iter().zip(&r) {
                    assert!(
                        sl.is_finite() && sr_v.is_finite(),
                        "Shimmer FDN 出现非有限值 (decay_s={decay_s}, shimmer={shimmer}, block={b})"
                    );
                    peak = peak.max(sl.abs()).max(sr_v.abs());
                }
                let rms = libm::sqrtf(
                    l.iter()
                        .zip(&r)
                        .map(|(&a, &b)| 0.5 * (a * a + b * b))
                        .sum::<f32>()
                        / block as f32,
                );
                if b == 6 {
                    // ~0.5 s 后近端尾音
                    early_rms = rms;
                } else if b == total_blocks - 1 {
                    // ~6.1 s 后远端尾音
                    late_rms = rms;
                }
            }
            assert!(
                peak < 4.0,
                "Shimmer FDN 自激过冲：peak={peak:.3} (decay_s={decay_s}, shimmer={shimmer})"
            );
            assert!(
                early_rms > 1e-4,
                "Shimmer FDN 近端尾音过弱：early_rms={early_rms:.3e}"
            );
            assert!(
                late_rms < early_rms,
                "Shimmer FDN 尾音未衰减反升（自激）：early_rms={early_rms:.4}, late_rms={late_rms:.4} (decay_s={decay_s}, shimmer={shimmer})"
            );
        }
    }

    #[test]
    fn live_mix_and_width_step_smooths_click_free() {
        let sr = 48_000.0;
        let mut rev = Reverb::new();
        rev.set_sample_rate(sr);
        let mut p = ReverbParams {
            size: 0.6,
            damp: 0.3,
            mix: 0.5,
            width: 1.0,
            predelay: 0.01,
            kind: ReverbKind::Hall,
            decay_s: 1.5,
            duck: 0.0,
            gate_s: 0.0,
            shimmer: 0.0,
        };
        rev.set_params(p);
        let mut l = vec![0.3f32; 512];
        let mut r = vec![0.3f32; 512];
        rev.process(&mut l, &mut r);

        // 实时跳变 mix=0.5 -> 0.0、width=1.0 -> 0.0
        let last_l = l[511];
        p.mix = 0.0;
        p.width = 0.0;
        rev.set_params(p);
        let mut l2 = vec![0.3f32; 1024];
        let mut r2 = vec![0.3f32; 1024];
        rev.process(&mut l2, &mut r2);
        let boundary_jump = (l2[0] - last_l).abs();
        assert!(
            boundary_jump < 0.02,
            "boundary click on mix=0 step: {boundary_jump}"
        );
        assert!(
            (l2[1023] - 0.3).abs() < 1e-2,
            "did not settle to dry=1.0: {}",
            l2[1023]
        );
    }
}
