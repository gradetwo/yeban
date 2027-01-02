//! 插入链投影的**唯一实现**（`T-FIX-1546`）。

#![forbid(unsafe_code)]

use yeban_model::{DeviceDefinition, DeviceKind};

pub use yeban_dsp::amp_cab::AmpCabParams;
use yeban_dsp::channel_strip::ChannelStripParams;
pub use yeban_dsp::clipper::ClipperParams;
use yeban_dsp::comb::CombParams;
pub use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
use yeban_dsp::deesser::DeEsserParams;
pub use yeban_dsp::delay::DelayParams;
use yeban_dsp::device_param::{
    AmpCabField, DeEsserField, ExciterField, MultibandCompField, VocalRiderField, VocalShifterField,
};
use yeban_dsp::exciter::ExciterParams;
use yeban_dsp::gate::NoiseGateParams;
pub use yeban_dsp::limiter::LimiterParams;
pub use yeban_dsp::modulation::{ModulationKind, ModulationParams};
use yeban_dsp::multiband_comp::MultibandCompParams;
pub use yeban_dsp::noise_source::NoiseParams;
pub use yeban_dsp::reverb::ReverbParams;
pub use yeban_dsp::sample_delay::SampleDelayParams;
pub use yeban_dsp::shaping::{CrushParams, TransientParams};
pub use yeban_dsp::tape::TapeParams;
use yeban_dsp::vocal_rider::VocalRiderParams;
use yeban_dsp::vocal_shifter::VocalShifterParams;

use yeban_dsp::device_param::{DelayStageParams, ModulationField, delay_params_from_stage};

/// 参数名拼写表的**唯一事实源**（dsp `device_param`）再导出。
pub use yeban_dsp::device_param::{
    ClipperField, ConvolutionField, CrusherField, DelayField, GateField, LimiterField, NoiseField,
    ReverbField, SampleDelayField, StripField, TapeField, TransientField,
};
use yeban_dsp::noise::Rng;

mod ir_file;
pub use ir_file::{
    BakedImpulseResponse, IrImportError, bake_cab_ir_bytes, bake_impulse_response,
    bake_impulse_response_bytes, resolve_builtin_ir_bytes, resolve_external_ir_bytes,
};

const CONV_IR_SAMPLE_RATE_DIVISOR: usize = 10;
const CONV_IR_DEFAULT_DECAY_S: f32 = 0.35;
const CONV_IR_MIN_DECAY_S: f32 = 0.005;
const CONV_IR_MAX_DECAY_S: f32 = 5.0;
const CONV_IR_DEFAULT_SEED: f32 = 1.0;
const CONV_IR_STEREO_SEED_OFFSET: u32 = 0x9E37_79B9;

/// 默认卷积 IR 帧数 = `采样率 ÷ 10`（至少 1 帧），整数除法 ⇒ 逐位确定。
///
/// 这是「未指定 `conv_ir_len_s`」设备的帧数，也是实时引擎池的**基准容量**。
#[must_use]
pub const fn convolution_ir_frames(sample_rate: u32) -> usize {
    let frames = sample_rate as usize / CONV_IR_SAMPLE_RATE_DIVISOR;
    if frames == 0 { 1 } else { frames }
}

/// 卷积 IR 的**最大容量帧数**（秒 → 帧，向上取整到 0.1 s 网格）。
///
/// 实时引擎按此预分配卷积池；「真实 IR 配方」（`conv_ir_len_s`）不得超过它。
/// 取 2.0 s：覆盖 mix3 人声那条 0.85 s 的尾音，并留出余量。
const CONV_IR_MAX_LEN_S: f32 = 2.0;

/// 实时卷积池的容量帧数 = `CONV_IR_MAX_LEN_S × 采样率`（向上取整，至少 1 帧）。
/// arm 校验从「必须等于默认帧数」放宽为「不得超过容量」，让长 IR 能进池。
#[must_use]
pub fn convolution_ir_capacity_frames(sample_rate: u32) -> usize {
    let frames = (f64::from(CONV_IR_MAX_LEN_S) * f64::from(sample_rate)).ceil() as usize;
    if frames == 0 { 1 } else { frames }
}

/// 秒 → IR 帧数（构造期）。非有限 / 非正回落到默认值；钳到 `[1, 容量]`。
#[must_use]
pub fn convolution_ir_frames_for(len_s: f32, sample_rate: u32) -> usize {
    let capacity = convolution_ir_capacity_frames(sample_rate);
    if !len_s.is_finite() || len_s <= 0.0 {
        return convolution_ir_frames(sample_rate).min(capacity);
    }
    let frames = (f64::from(len_s) * f64::from(sample_rate)).round() as usize;
    frames.clamp(1, capacity)
}

/// 单条电台式 RBJ 双二阶滤波器（构造期离线使用，不在音频回调）。
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Biquad {
    /// Q = 1/√2 的二阶低通 / 高通（Butterworth 幅度），与 scipy `butter(2)` 对齐。
    fn lowpass(sample_rate: f32, cutoff_hz: f32) -> Self {
        let w0 = core::f32::consts::TAU * (cutoff_hz / sample_rate);
        let (sin_w, cos_w) = libm::sincosf(w0);
        let alpha = sin_w * core::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (0.5 * (1.0 - cos_w)) / a0,
            b1: (1.0 - cos_w) / a0,
            b2: (0.5 * (1.0 - cos_w)) / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn highpass(sample_rate: f32, cutoff_hz: f32) -> Self {
        let w0 = core::f32::consts::TAU * (cutoff_hz / sample_rate);
        let (sin_w, cos_w) = libm::sincosf(w0);
        let alpha = sin_w * core::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (0.5 * (1.0 + cos_w)) / a0,
            b1: (-(1.0 + cos_w)) / a0,
            b2: (0.5 * (1.0 + cos_w)) / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn apply(&self, buf: &mut [f32]) {
        let mut x1 = 0.0f32;
        let mut x2 = 0.0f32;
        let mut y1 = 0.0f32;
        let mut y2 = 0.0f32;
        for value in buf.iter_mut() {
            let x0 = *value;
            let y0 = self.b0 * x0 + self.b1 * x1 + self.b2 * x2 - self.a1 * y1 - self.a2 * y2;
            *value = y0;
            x2 = x1;
            x1 = x0;
            y2 = y1;
            y1 = y0;
        }
    }
}

/// 合成脉冲响应进程级有界缓存（按精确位模式作键，命中时 O(1) 复用且逐位等价）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SynthIrKey {
    is_mix3: bool,
    frames: usize,
    decay_bits: u32,
    sample_rate: u32,
    seed: u32,
    lowpass_bits: u32,
    highpass_bits: u32,
    predelay_bits: u32,
}

const MAX_SYNTH_IR_CACHE_ENTRIES: usize = 64;

type CachedSynthIr = (std::sync::Arc<[f32]>, u64);
type CachedStereoIr = (std::sync::Arc<[f32]>, std::sync::Arc<[f32]>, u64);

fn synth_ir_cache()
-> &'static std::sync::Mutex<std::collections::BTreeMap<SynthIrKey, CachedSynthIr>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<SynthIrKey, CachedSynthIr>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

fn cached_silence(frames: usize) -> std::sync::Arc<[f32]> {
    const MAX_SILENCE_CACHE_ENTRIES: usize = 64;
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<usize, std::sync::Arc<[f32]>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&frames)
    {
        return std::sync::Arc::clone(hit);
    }
    let arc: std::sync::Arc<[f32]> = std::sync::Arc::from(vec![0.0f32; frames]);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_SILENCE_CACHE_ENTRIES && !guard.contains_key(&frames) {
            guard.clear();
        }
        guard.insert(frames, std::sync::Arc::clone(&arc));
    }
    arc
}

fn cached_synth_ir_arc(key: SynthIrKey, compute: impl FnOnce() -> Vec<f32>) -> CachedSynthIr {
    if let Ok(guard) = synth_ir_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return (std::sync::Arc::clone(&hit.0), hit.1);
    }
    let computed = compute();
    let hash = ir_fingerprint(&computed);
    let arc: std::sync::Arc<[f32]> = std::sync::Arc::from(computed);
    if let Ok(mut guard) = synth_ir_cache().lock() {
        if guard.len() >= MAX_SYNTH_IR_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, (std::sync::Arc::clone(&arc), hash));
    }
    (arc, hash)
}

fn cached_space_ir_preset(preset: u8, sample_rate: u32) -> CachedStereoIr {
    const MAX_SPACE_PRESET_CACHE_ENTRIES: usize = 64;
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<(u8, u32), CachedStereoIr>>,
    > = std::sync::OnceLock::new();
    let key = (preset, sample_rate);
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return (
            std::sync::Arc::clone(&hit.0),
            std::sync::Arc::clone(&hit.1),
            hit.2,
        );
    }
    let (l, r) = synthesise_space_ir_preset(preset, sample_rate);
    let hash = ir_fingerprint_two(&l, &r);
    let arc_l: std::sync::Arc<[f32]> = std::sync::Arc::from(l);
    let arc_r: std::sync::Arc<[f32]> = std::sync::Arc::from(r);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_SPACE_PRESET_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(
            key,
            (
                std::sync::Arc::clone(&arc_l),
                std::sync::Arc::clone(&arc_r),
                hash,
            ),
        );
    }
    (arc_l, arc_r, hash)
}

fn synthesise_impulse_response_arc(
    frames: usize,
    decay_s: f32,
    sample_rate: u32,
    seed: u32,
) -> CachedSynthIr {
    let key = SynthIrKey {
        is_mix3: false,
        frames,
        decay_bits: decay_s.to_bits(),
        sample_rate,
        seed,
        lowpass_bits: 0,
        highpass_bits: 0,
        predelay_bits: 0,
    };
    cached_synth_ir_arc(key, || {
        let decay_frames = (decay_s * sample_rate as f32).max(1.0);
        let mut rng = Rng::new(seed);
        let mut ir = Vec::with_capacity(frames);
        for index in 0..frames {
            let envelope = libm::expf(-(index as f32) / decay_frames);
            ir.push(rng.next_bipolar() * envelope);
        }
        let peak = ir.iter().fold(0.0f32, |acc, value| acc.max(value.abs()));
        if peak > 0.0 && peak.is_finite() {
            for value in &mut ir {
                *value /= peak;
            }
        }
        ir
    })
}

fn synthesise_impulse_response_mix3_arc(
    frames: usize,
    decay_s: f32,
    sample_rate: u32,
    seed: u32,
    lowpass_hz: f32,
    highpass_hz: f32,
    predelay_s: f32,
) -> CachedSynthIr {
    let key = SynthIrKey {
        is_mix3: true,
        frames,
        decay_bits: decay_s.to_bits(),
        sample_rate,
        seed,
        lowpass_bits: lowpass_hz.to_bits(),
        highpass_bits: highpass_hz.to_bits(),
        predelay_bits: predelay_s.to_bits(),
    };
    cached_synth_ir_arc(key, || {
        let nyquist = sample_rate as f32 * 0.5;
        // 指数包络 + 双极白噪（与旧版同一 RNG，逐位确定）。
        let decay_frames = (decay_s * sample_rate as f32).max(1.0);
        let mut rng = Rng::new(seed);
        let mut ir = Vec::with_capacity(frames);
        for index in 0..frames {
            let envelope = libm::expf(-(index as f32) / decay_frames);
            ir.push(rng.next_bipolar() * envelope);
        }
        // 两端 butter(2)：先低通（亮度）后高通（去低频隆隆）。
        if lowpass_hz > 0.0 && lowpass_hz.is_finite() {
            Biquad::lowpass(sample_rate as f32, lowpass_hz.clamp(10.0, nyquist * 0.98))
                .apply(&mut ir);
        }
        if highpass_hz > 0.0 && highpass_hz.is_finite() {
            Biquad::highpass(sample_rate as f32, highpass_hz.clamp(10.0, nyquist * 0.98))
                .apply(&mut ir);
        }
        // 前置静音（预延迟）：把尾部挤掉同等帧数，保持总长 frames 不变。
        let pre = if predelay_s > 0.0 && predelay_s.is_finite() {
            ((predelay_s * sample_rate as f32).round() as usize).min(frames.saturating_sub(1))
        } else {
            0
        };
        if pre > 0 {
            ir.rotate_right(pre);
            // rotate 只是把尾部回卷到头部；头部 pre 帧必须置零才是真静音
            // （审计 552 I1），否则短 len / 长 decay 时主起音前漏尾巴噪声。
            ir[..pre].fill(0.0);
        }
        // L2 能量归一化（Σ ir² = 1）；全零时原样返回（静音 IR，卷积系数会拒绝）。
        let energy: f64 = ir.iter().fold(0.0f64, |acc, value| {
            acc + f64::from(*value) * f64::from(*value)
        });
        if energy > 0.0 && energy.is_finite() {
            let inv = (1.0 / energy.sqrt()) as f32;
            for value in &mut ir {
                *value *= inv;
            }
        }
        ir
    })
}

/// 构造期合成**旧版**单声道 IR：白噪声 × 指数衰减包络，再峰值归一化。
/// 保持历史行为不变（无 `conv_ir_*` 配方参数的设备仍走这条）。
#[doc(hidden)]
pub fn synthesise_impulse_response(
    frames: usize,
    decay_s: f32,
    sample_rate: u32,
    seed: u32,
) -> Vec<f32> {
    synthesise_impulse_response_arc(frames, decay_s, sample_rate, seed)
        .0
        .to_vec()
}

/// mix3 人声空间配方：噪声 × 指数包络 → 低通 → 高通 → 前置静音 → **能量归一化**。
///
/// 与 `雨窗/scripts/mix3.py::make_ir` 逐环节对齐：
/// - `decay_s` 是指数衰减时间常数（IR 包络 `exp(-t / decay_s)`）；
///   mix3 里 `exp(-i / (SR*dur/4.5))` ⇒ `decay_s = dur / 4.5`。
/// - `lowpass_hz = 800 + 6000 * bright`（mix3 的亮度口径）。
/// - `highpass_hz = 200`（mix3 的房间低频切除）。
/// - `predelay_s` 作为前置静音写进 IR（mix3 在 IR 头部拼零）。
/// - 归一化用 **L2 能量**（`ir / sqrt(Σ ir²)`），而非峰值——这是 mix3 修掉
///   「湿声比干声还响」bug 的关键。
#[doc(hidden)]
pub fn synthesise_impulse_response_mix3(
    frames: usize,
    decay_s: f32,
    sample_rate: u32,
    seed: u32,
    lowpass_hz: f32,
    highpass_hz: f32,
    predelay_s: f32,
) -> Vec<f32> {
    synthesise_impulse_response_mix3_arc(
        frames,
        decay_s,
        sample_rate,
        seed,
        lowpass_hz,
        highpass_hz,
        predelay_s,
    )
    .0
    .to_vec()
}

/// FNV-1a 64：对一串 `f32` 的位模式求内容标识。
fn ir_fingerprint(samples: &[f32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for sample in samples {
        for byte in sample.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// 两条 IR 的联合标识（先左后右喂同一条 FNV-1a 流）。
fn ir_fingerprint_two(first: &[f32], second: &[f32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for sample in first.iter().chain(second.iter()) {
        for byte in sample.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// 一条轨的卷积混响计划：四个标量参数 ＋ 一份已就绪的 IR ＋ 运行态辅助字段。
#[derive(Clone, Debug, PartialEq)]
pub struct ConvolutionPlan {
    params: ConvolutionReverbParams,
    ir: std::sync::Arc<[f32]>,
    ir_r: Option<std::sync::Arc<[f32]>>,
    silence: std::sync::Arc<[f32]>,
    ir_hash: u64,
}

impl ConvolutionPlan {
    /// 卷积混响的标量参数（mix/decay 等，构造时已定版）。
    #[must_use]
    pub const fn params(&self) -> ConvolutionReverbParams {
        self.params
    }
    /// 左声道冲激响应（`ir_r` 为 `None` 时即单声道 IR），长度 = [`Self::ir_frames`]。
    #[must_use]
    pub fn ir(&self) -> &[f32] {
        &self.ir
    }
    /// 右声道冲激响应：仅立体声计划有，长度与左声道同为 [`Self::ir_frames`]。
    #[must_use]
    pub fn ir_r(&self) -> Option<&[f32]> {
        self.ir_r.as_deref()
    }
    /// 与 IR 同长的全零缓冲，供执行器喂入冲刷卷积尾音，免运行期分配。
    #[must_use]
    pub fn silence(&self) -> &[f32] {
        &self.silence
    }
    /// IR 内容指纹（立体声含右声道），供执行器判断计划是否需重装。
    #[must_use]
    pub const fn ir_hash(&self) -> u64 {
        self.ir_hash
    }
    /// IR 帧数：左声道长度，右声道与 `silence` 与之等长。
    #[must_use]
    pub fn ir_frames(&self) -> usize {
        self.ir.len()
    }
}

/// 一条设备链投影出的全部器件参数（构造期、纯数据）。
/// 插入链执行阶段枚举：用于把设备链的声明顺序透传给离线 (`yeban-render`) 与实时 (`yeban-engine`) 执行器。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertStage {
    /// 采样延迟（对齐）阶段。
    SampleDelay,
    /// 噪声发生阶段。
    Noise,
    /// 噪声门阶段。
    Gate,
    /// 通道条（EQ/增益/声相）阶段。
    Strip,
    /// 调制阶段。
    Modulation,
    /// 瞬态整形阶段。
    Transient,
    /// 电子管箱头 + 经典箱体 IR 阶段。
    AmpCab,
    /// 前瞻式自动人声电平骑乘（Vocal Rider）阶段。
    VocalRider,
    /// 专属人声齿音消除（De-Esser）阶段。
    DeEsser,
    /// 实时共振峰移调 / 人声质地塑形（Vocal Shifter）阶段。
    VocalShifter,
    /// 三段多段压缩阶段。
    MultibandComp,
    /// 磁带饱和阶段。
    Tape,
    /// 独立带通谐波激励阶段。
    Exciter,
    /// 位深/采样率压碎阶段。
    Crusher,
    /// 梳状滤波阶段。
    Comb,
    /// 削波阶段。
    Clipper,
    /// 算法混响阶段。
    Reverb,
    /// 卷积混响阶段。
    Convolution,
    /// 延迟阶段。
    Delay,
    /// 限制器阶段（链尾）。
    Limiter,
}

/// 默认规范插入链顺序（与未自定义顺序的历史工程逐位一致）。
pub const CANONICAL_INSERT_STAGES: [InsertStage; 20] = [
    InsertStage::SampleDelay,
    InsertStage::Noise,
    InsertStage::Gate,
    InsertStage::AmpCab,
    InsertStage::VocalRider,
    InsertStage::DeEsser,
    InsertStage::VocalShifter,
    InsertStage::Strip,
    InsertStage::MultibandComp,
    InsertStage::Modulation,
    InsertStage::Transient,
    InsertStage::Tape,
    InsertStage::Exciter,
    InsertStage::Crusher,
    InsertStage::Comb,
    InsertStage::Clipper,
    InsertStage::Reverb,
    InsertStage::Convolution,
    InsertStage::Delay,
    InsertStage::Limiter,
];

fn push_stage_unique(order: &mut [InsertStage; 20], len: &mut usize, stage: InsertStage) {
    if !order[..*len].contains(&stage) && *len < order.len() {
        order[*len] = stage;
        *len += 1;
    }
}

fn finalize_stage_order(mut order: [InsertStage; 20], mut len: usize) -> [InsertStage; 20] {
    for stage in CANONICAL_INSERT_STAGES {
        push_stage_unique(&mut order, &mut len, stage);
    }
    order
}

/// 一条设备链投影出的全部器件参数（构造期、纯数据）：每类器件一列，
/// 执行顺序见 `stage_order`。
#[derive(Clone, Debug, PartialEq)]
pub struct InsertProjection {
    /// 通道条（EQ/增益/声相）参数列。
    pub strip: Vec<ChannelStripParams>,
    /// 磁带饱和参数列。
    pub saturation: Vec<TapeParams>,
    /// 算法混响参数列。
    pub reverb: Vec<ReverbParams>,
    /// 卷积混响计划列（含已就绪 IR）。
    pub convolution: Vec<ConvolutionPlan>,
    /// 延迟参数列。
    pub delay: Vec<DelayParams>,
    /// 与 `delay` 一一对应的延迟阶段参数（保留 sync 开关，供 tempo map 变化时重算）。
    pub delay_stages: Vec<DelayStageParams>,
    /// 采样延迟（对齐）参数列。
    pub sample_delay: Vec<SampleDelayParams>,
    /// 限制器参数列。
    pub limiter: Vec<LimiterParams>,
    /// 削波器参数列。
    pub clipper: Vec<ClipperParams>,
    /// 噪声门参数列。
    pub gate: Vec<NoiseGateParams>,
    /// 瞬态整形参数列。
    pub transient: Vec<TransientParams>,
    /// 位深/采样率压碎参数列。
    pub crusher: Vec<CrushParams>,
    /// 梳状滤波参数列。
    pub comb: Vec<CombParams>,
    /// 噪声发生参数列。
    pub noise: Vec<NoiseParams>,
    /// 调制（合唱/镶边/微移调加厚等）参数列。
    pub modulation: Vec<ModulationParams>,
    /// 电子管箱头 + 箱体 IR 参数列。
    pub amp_cab: Vec<AmpCabParams>,
    /// 与 `amp_cab` 一一对应的自定义真实箱体 FIR IR（`None` = 使用内置 `cab_model`）。
    pub amp_cab_ir: Vec<Option<[f32; yeban_dsp::amp_cab::CAB_IR_TAPS]>>,
    /// 三段多段压缩器参数列。
    pub multiband_comp: Vec<MultibandCompParams>,
    /// 专属齿音消除器参数列。
    pub deesser: Vec<DeEsserParams>,
    /// 前瞻式自动人声电平骑乘器参数列。
    pub vocal_rider: Vec<VocalRiderParams>,
    /// 实时共振峰移调器参数列。
    pub vocal_shifter: Vec<VocalShifterParams>,
    /// 独立带通谐波激励器参数列表。
    pub exciter: Vec<ExciterParams>,
    /// 设备链实际执行顺序（按设备声明首次出现顺序排列，其余阶段按规范顺序补齐）。
    pub stage_order: [InsertStage; 20],
}

impl Default for InsertProjection {
    fn default() -> Self {
        Self {
            strip: Vec::new(),
            saturation: Vec::new(),
            reverb: Vec::new(),
            convolution: Vec::new(),
            delay: Vec::new(),
            delay_stages: Vec::new(),
            sample_delay: Vec::new(),
            limiter: Vec::new(),
            clipper: Vec::new(),
            gate: Vec::new(),
            transient: Vec::new(),
            crusher: Vec::new(),
            comb: Vec::new(),
            noise: Vec::new(),
            modulation: Vec::new(),
            amp_cab: Vec::new(),
            amp_cab_ir: Vec::new(),
            multiband_comp: Vec::new(),
            deesser: Vec::new(),
            vocal_rider: Vec::new(),
            vocal_shifter: Vec::new(),
            exciter: Vec::new(),
            stage_order: CANONICAL_INSERT_STAGES,
        }
    }
}

const FAM_STRIP: u32 = 1 << 0;
const FAM_TAPE: u32 = 1 << 1;
const FAM_REVERB: u32 = 1 << 2;
const FAM_CONVOLUTION: u32 = 1 << 3;
const FAM_DELAY: u32 = 1 << 4;
const FAM_SAMPLE_DELAY: u32 = 1 << 5;
const FAM_LIMITER: u32 = 1 << 6;
const FAM_CLIPPER: u32 = 1 << 7;
const FAM_GATE: u32 = 1 << 8;
const FAM_TRANSIENT: u32 = 1 << 9;
const FAM_CRUSHER: u32 = 1 << 10;
const FAM_COMB: u32 = 1 << 11;
const FAM_NOISE: u32 = 1 << 12;
const FAM_MODULATION: u32 = 1 << 13;
const FAM_AMP_CAB: u32 = 1 << 14;
const FAM_MULTIBAND_COMP: u32 = 1 << 15;
const FAM_DEESSER: u32 = 1 << 16;
const FAM_VOCAL_RIDER: u32 = 1 << 17;
const FAM_VOCAL_SHIFTER: u32 = 1 << 18;
const FAM_EXCITER: u32 = 1 << 19;

struct FamilyMaskIndex {
    buckets: Box<[Option<(&'static str, u32)>]>,
    mask: usize,
}

impl FamilyMaskIndex {
    #[inline]
    fn hash_ascii_ci(name: &str) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &b in name.as_bytes() {
            h ^= u64::from(b.to_ascii_lowercase());
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
        h
    }

    fn insert(
        buckets: &mut [Option<(&'static str, u32)>],
        mask: usize,
        spelling: &'static str,
        bit: u32,
    ) {
        let mut slot = (Self::hash_ascii_ci(spelling) as usize) & mask;
        loop {
            match buckets[slot] {
                None => {
                    buckets[slot] = Some((spelling, bit));
                    return;
                }
                Some((existing, prev_bits)) if existing.eq_ignore_ascii_case(spelling) => {
                    buckets[slot] = Some((existing, prev_bits | bit));
                    return;
                }
                Some(_) => {
                    slot = (slot + 1) & mask;
                }
            }
        }
    }

    fn build() -> Self {
        let cap = 1024usize;
        let mask = cap - 1;
        let mut buckets: Vec<Option<(&'static str, u32)>> = vec![None; cap];
        for &(s, _) in StripField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_STRIP);
        }
        for &(s, _) in TapeField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_TAPE);
        }
        for &(s, _) in ReverbField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_REVERB);
        }
        for &(s, _) in ConvolutionField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_CONVOLUTION);
        }
        Self::insert(&mut buckets, mask, "conv_ir_preset", FAM_CONVOLUTION);
        for &(s, _) in DelayField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_DELAY);
        }
        for &(s, _) in SampleDelayField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_SAMPLE_DELAY);
        }
        for &(s, _) in LimiterField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_LIMITER);
        }
        for &(s, _) in ClipperField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_CLIPPER);
        }
        for &(s, _) in GateField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_GATE);
        }
        for &(s, _) in TransientField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_TRANSIENT);
        }
        for &(s, _) in CrusherField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_CRUSHER);
        }
        for &(s, _) in NoiseField::SPELLINGS {
            Self::insert(&mut buckets, mask, s, FAM_NOISE);
        }
        for s in [
            "comb_freq_hz",
            "comb_freq",
            "comb_resonance",
            "comb_feedback",
            "comb_mix",
            "mix",
        ] {
            Self::insert(&mut buckets, mask, s, FAM_COMB);
        }
        for prefix in [
            "chorus_",
            "flanger_",
            "vibrato_",
            "micropitch_",
            "micro_pitch_",
        ] {
            let _ = prefix;
        }
        for s in [
            "amp_drive",
            "amp_gain",
            "amp_bass_db",
            "amp_bass",
            "amp_mid_db",
            "amp_mid",
            "amp_treble_db",
            "amp_treble",
            "amp_presence_db",
            "amp_presence",
            "amp_sag",
            "amp_cab_model",
            "cab_model",
            "amp_output_db",
            "amp_output",
            "amp_mix",
            "amp_ceiling_db",
            "cab_ceiling_db",
            "amp_limit_db",
        ] {
            Self::insert(&mut buckets, mask, s, FAM_AMP_CAB);
        }
        for s in [
            "mb_low_hz",
            "mb_low_xover_hz",
            "mb_low_crossover_hz",
            "mb_high_hz",
            "mb_high_xover_hz",
            "mb_high_crossover_hz",
            "mb_low_thresh_db",
            "mb_low_threshold_db",
            "mb_low_ratio",
            "mb_low_gain_db",
            "mb_low_makeup_db",
            "mb_mid_thresh_db",
            "mb_mid_threshold_db",
            "mb_mid_ratio",
            "mb_mid_gain_db",
            "mb_mid_makeup_db",
            "mb_high_thresh_db",
            "mb_high_threshold_db",
            "mb_high_ratio",
            "mb_high_gain_db",
            "mb_high_makeup_db",
            "mb_attack_ms",
            "mb_release_ms",
            "mb_mix",
            "mb_solo_band",
            "mb_sc_low_only",
            "mb_sidechain_low_only",
        ] {
            Self::insert(&mut buckets, mask, s, FAM_MULTIBAND_COMP);
        }
        for s in [
            "deesser_freq_hz",
            "deesser_freq",
            "deesser_threshold_db",
            "deesser_thresh_db",
            "deesser_range_db",
            "deesser_depth_db",
            "deesser_ratio",
            "deesser_split_band",
            "deesser_split",
            "deesser_listen",
            "deesser_q",
            "deesser_attack_ms",
            "deesser_attack",
            "deesser_release_ms",
            "deesser_release",
        ] {
            Self::insert(&mut buckets, mask, s, FAM_DEESSER);
        }
        for s in [
            "vocal_rider_enabled",
            "rider_enabled",
            "vocal_rider_target_db",
            "rider_target_db",
            "vocal_rider_max_boost_db",
            "rider_max_boost_db",
            "vocal_rider_max_cut_db",
            "rider_max_cut_db",
            "vocal_rider_gate_db",
            "rider_gate_db",
            "vocal_rider_speed_ms",
            "rider_speed_ms",
            "vocal_rider_lookahead_ms",
            "rider_lookahead_ms",
            "vocal_rider_output_db",
            "rider_output_db",
            "vocal_rider_mix",
            "rider_mix",
            "vocal_rider_ceiling_db",
            "rider_ceiling_db",
        ] {
            Self::insert(&mut buckets, mask, s, FAM_VOCAL_RIDER);
        }
        for s in [
            "vocal_shifter_pitch_st",
            "shifter_pitch_st",
            "vocal_shifter_detune_cents",
            "shifter_detune_cents",
            "vocal_shifter_formant_st",
            "shifter_formant_st",
            "vocal_shifter_formant_link",
            "shifter_formant_link",
            "vocal_shifter_drive",
            "shifter_drive",
            "vocal_shifter_output_db",
            "shifter_output_db",
            "vocal_shifter_mix",
            "shifter_mix",
            "vocal_shifter_ceiling_db",
            "shifter_ceiling_db",
            "vocal_shifter_limit_db",
        ] {
            Self::insert(&mut buckets, mask, s, FAM_VOCAL_SHIFTER);
        }
        for s in [
            "exc_lo_hz",
            "exciter_lo_hz",
            "exc_hi_hz",
            "exciter_hi_hz",
            "exc_drive_db",
            "exciter_drive_db",
            "exc_asym",
            "exciter_asym",
            "exc_oversample",
            "exciter_oversample",
            "exc_out_lo_hz",
            "exciter_out_lo_hz",
            "exc_out_hi_hz",
            "exciter_out_hi_hz",
            "exc_mix",
            "exciter_mix",
            "exc_trim_db",
            "exciter_trim_db",
            "exc_r_delay_ms",
            "exciter_r_delay_ms",
            "exc_ceiling_db",
            "exciter_ceiling_db",
        ] {
            Self::insert(&mut buckets, mask, s, FAM_EXCITER);
        }
        Self {
            buckets: buckets.into_boxed_slice(),
            mask,
        }
    }

    #[inline]
    fn lookup(&self, name: &str) -> u32 {
        let mut slot = (Self::hash_ascii_ci(name) as usize) & self.mask;
        loop {
            match self.buckets[slot] {
                None => return 0,
                Some((spelling, bits)) if spelling.eq_ignore_ascii_case(name) => return bits,
                Some(_) => slot = (slot + 1) & self.mask,
            }
        }
    }
}

/// 单遍扫描 `device.params` 计算该设备实际命中的效果族位图，避免 20 族全量重复扫描。
#[inline]
fn device_family_mask(device: &DeviceDefinition) -> u32 {
    static INDEX: std::sync::OnceLock<FamilyMaskIndex> = std::sync::OnceLock::new();
    let index = INDEX.get_or_init(FamilyMaskIndex::build);
    let mut bits = if device.ir_asset.is_some() {
        FAM_CONVOLUTION
    } else {
        0
    };
    for param in &device.params {
        let hit = index.lookup(&param.name);
        if hit != 0 {
            bits |= hit;
        } else if (bits & FAM_MODULATION) == 0 && ModulationField::from_name(&param.name).is_some()
        {
            bits |= FAM_MODULATION;
        }
    }
    bits
}

impl InsertProjection {
    /// 空链：所有器件都不存在（实时侧整段跳过，离线侧整段跳过）。
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            strip: Vec::new(),
            saturation: Vec::new(),
            reverb: Vec::new(),
            convolution: Vec::new(),
            delay: Vec::new(),
            delay_stages: Vec::new(),
            sample_delay: Vec::new(),
            limiter: Vec::new(),
            clipper: Vec::new(),
            gate: Vec::new(),
            transient: Vec::new(),
            crusher: Vec::new(),
            comb: Vec::new(),
            noise: Vec::new(),
            modulation: Vec::new(),
            amp_cab: Vec::new(),
            amp_cab_ir: Vec::new(),
            multiband_comp: Vec::new(),
            deesser: Vec::new(),
            vocal_rider: Vec::new(),
            vocal_shifter: Vec::new(),
            exciter: Vec::new(),
            stage_order: CANONICAL_INSERT_STAGES,
        }
    }

    /// 唯一投影入口：从模型层设备链投影出全部器件参数（**构造期**）。
    /// 不含真实 IR 解析（卷积设备走参数化配方合成 IR）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition], sample_rate: u32, bpm: f64) -> Self {
        Self::from_devices_resolved(devices, sample_rate, bpm, &|_| None)
    }

    /// 带真实 IR 解析的投影入口（P1 真实 IR）。
    ///
    /// `ir_resolver` 按设备 `ir_asset` 里的资产哈希返回 WAV/AIFF 字节；解析成功时
    /// 卷积设备用 `bake_impulse_response` 烘焙真实 IR，覆盖参数化合成 IR。
    /// 解析失败（返回 `None` 或解码失败）时**回退**到合成 IR，保证工程仍可渲染。
    #[must_use]
    pub fn from_devices_with_ir(
        devices: &[DeviceDefinition],
        sample_rate: u32,
        bpm: f64,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Self {
        Self::from_devices_resolved(devices, sample_rate, bpm, ir_resolver)
    }

    fn from_devices_resolved(
        devices: &[DeviceDefinition],
        sample_rate: u32,
        bpm: f64,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Self {
        let mut strip = Vec::new();
        let mut saturation = Vec::new();
        let mut reverb = Vec::new();
        let mut convolution = Vec::new();
        let mut delay = Vec::new();
        let mut delay_stages = Vec::new();
        let mut sample_delay = Vec::new();
        let mut limiter = Vec::new();
        let mut clipper = Vec::new();
        let mut gate = Vec::new();
        let mut transient = Vec::new();
        let mut crusher = Vec::new();
        let mut comb = Vec::new();
        let mut noise = Vec::new();
        let mut modulation = Vec::new();
        let mut amp_cab = Vec::new();
        let mut amp_cab_ir = Vec::new();
        let mut multiband_comp = Vec::new();
        let mut deesser = Vec::new();
        let mut vocal_rider = Vec::new();
        let mut vocal_shifter = Vec::new();
        let mut exciter = Vec::new();
        let mut stage_order = CANONICAL_INSERT_STAGES;
        let mut stage_len = 0usize;
        for device in devices {
            if device.bypassed || device.kind != DeviceKind::InternalEffect {
                continue;
            }
            let mask = device_family_mask(device);
            if mask == 0 {
                continue;
            }
            if (mask & FAM_STRIP) != 0
                && let Some(params) = strip_of(device)
            {
                strip.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Strip);
            }
            if (mask & FAM_TAPE) != 0
                && let Some(params) = tape_of(device)
            {
                saturation.push(params);
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Tape);
            }
            if (mask & FAM_REVERB) != 0
                && let Some(params) = reverb_of(device)
            {
                reverb.push(params);
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Reverb);
            }
            if (mask & FAM_CONVOLUTION) != 0 && convolution_projection(device).is_some() {
                let baked = device
                    .ir_asset
                    .as_deref()
                    .and_then(|hash| ir_file::bake_cached_ir(hash, sample_rate, ir_resolver));
                let conv_plan = baked
                    .as_ref()
                    .and_then(|ir| convolution_of_baked(device, ir))
                    .or_else(|| convolution_of(device, sample_rate));
                if let Some(params) = conv_plan {
                    convolution.push(params);
                    push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Convolution);
                }
            }
            if (mask & FAM_DELAY) != 0
                && let Some(stage) = delay_projection(device)
            {
                delay.push(delay_params_from_stage(&stage, bpm));
                delay_stages.push(stage);
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Delay);
            }
            if (mask & FAM_SAMPLE_DELAY) != 0
                && let Some(params) = sample_delay_of(device)
            {
                sample_delay.push(params);
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::SampleDelay);
            }
            if (mask & FAM_LIMITER) != 0
                && let Some(params) = limiter_of(device)
            {
                limiter.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Limiter);
            }
            if (mask & FAM_CLIPPER) != 0
                && let Some(params) = clipper_of(device)
            {
                clipper.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Clipper);
            }
            if (mask & FAM_GATE) != 0
                && let Some(params) = gate_of(device)
            {
                gate.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Gate);
            }
            if (mask & FAM_TRANSIENT) != 0
                && let Some(params) = transient_of(device)
            {
                transient.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Transient);
            }
            if (mask & FAM_CRUSHER) != 0
                && let Some(params) = crusher_of(device)
            {
                crusher.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Crusher);
            }
            if (mask & FAM_COMB) != 0
                && let Some(params) = comb_of(device)
            {
                comb.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Comb);
            }
            if (mask & FAM_NOISE) != 0
                && let Some(params) = noise_of(device)
            {
                noise.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Noise);
            }
            if (mask & FAM_MODULATION) != 0
                && let Some(params) = modulation_of(device)
            {
                modulation.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Modulation);
            }
            if (mask & FAM_AMP_CAB) != 0
                && let Some(params) = amp_cab_of(device)
            {
                let custom_ir = device
                    .ir_asset
                    .as_deref()
                    .and_then(|hash| ir_file::bake_cached_cab_ir(hash, sample_rate, ir_resolver));
                amp_cab.push(params.sanitised());
                amp_cab_ir.push(custom_ir);
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::AmpCab);
            }
            if (mask & FAM_MULTIBAND_COMP) != 0
                && let Some(params) = multiband_comp_of(device)
            {
                multiband_comp.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::MultibandComp);
            }
            if (mask & FAM_DEESSER) != 0
                && let Some(params) = deesser_of(device)
            {
                deesser.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::DeEsser);
            }
            if (mask & FAM_VOCAL_RIDER) != 0
                && let Some(params) = vocal_rider_of(device)
            {
                vocal_rider.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::VocalRider);
            }
            if (mask & FAM_VOCAL_SHIFTER) != 0
                && let Some(params) = vocal_shifter_of(device)
            {
                vocal_shifter.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::VocalShifter);
            }
            if (mask & FAM_EXCITER) != 0
                && let Some(params) = exciter_of(device)
            {
                exciter.push(params.sanitised());
                push_stage_unique(&mut stage_order, &mut stage_len, InsertStage::Exciter);
            }
        }
        Self {
            strip,
            saturation,
            reverb,
            convolution,
            delay,
            sample_delay,
            limiter,
            clipper,
            gate,
            transient,
            crusher,
            comb,
            noise,
            modulation,
            amp_cab,
            amp_cab_ir,
            multiband_comp,
            deesser,
            vocal_rider,
            vocal_shifter,
            exciter,
            delay_stages,
            stage_order: finalize_stage_order(stage_order, stage_len),
        }
    }

    /// 本链是否为空（没有任何器件）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.strip.is_empty()
            && self.saturation.is_empty()
            && self.reverb.is_empty()
            && self.convolution.is_empty()
            && self.delay.is_empty()
            && self.sample_delay.is_empty()
            && self.limiter.is_empty()
            && self.clipper.is_empty()
            && self.transient.is_empty()
            && self.crusher.is_empty()
            && self.comb.is_empty()
            && self.noise.is_empty()
            && self.modulation.is_empty()
            && self.amp_cab.is_empty()
            && self.multiband_comp.is_empty()
            && self.deesser.is_empty()
            && self.vocal_rider.is_empty()
            && self.vocal_shifter.is_empty()
            && self.exciter.is_empty()
            && self.gate.is_empty()
    }
}

/// 布尔参数取值口径：非零即真（与两侧历史 `flag` 同式）。
pub type ConvolutionParamsTuple = (ConvolutionReverbParams, f32, u32, bool, f32, f32, f32, f32);

fn flag(value: f32) -> bool {
    value != 0.0
}

/// 一台设备的通道条中间态（历史 `StripProjection` 原样搬移）。
#[derive(Clone, Copy, Debug)]
struct StripProjection {
    eq: StripEq,
    filter_seen: bool,
    compressor_seen: bool,
    hpf_seen: bool,
    deq_seen: bool,
    eq_enabled: Option<bool>,
    filter_enabled: Option<bool>,
    compressor_enabled: Option<bool>,
    params: ChannelStripParams,
}

#[derive(Clone, Copy, Debug, Default)]
struct StripEq {
    seen: bool,
    low_gain: Option<f32>,
    low_freq: Option<f32>,
    mid_gain: Option<f32>,
    mid_freq: Option<f32>,
    mid_q: Option<f32>,
    mid2_gain: Option<f32>,
    mid2_freq: Option<f32>,
    mid2_q: Option<f32>,
    mid3_gain: Option<f32>,
    mid3_freq: Option<f32>,
    mid3_q: Option<f32>,
    mid4_gain: Option<f32>,
    mid4_freq: Option<f32>,
    mid4_q: Option<f32>,
    high_gain: Option<f32>,
    high_freq: Option<f32>,
    low_ms: Option<u8>,
    mid_ms: Option<u8>,
    mid2_ms: Option<u8>,
    mid3_ms: Option<u8>,
    mid4_ms: Option<u8>,
    high_ms: Option<u8>,
}

impl Default for StripProjection {
    fn default() -> Self {
        Self {
            eq: StripEq::default(),
            filter_seen: false,
            compressor_seen: false,
            hpf_seen: false,
            deq_seen: false,
            eq_enabled: None,
            filter_enabled: None,
            compressor_enabled: None,
            params: ChannelStripParams::DEFAULT,
        }
    }
}

impl StripProjection {
    fn apply(&mut self, name: &str, value: f32) {
        match name {
            "input_gain_db" | "input_gain" | "trim_db" => self.params.input_gain_db = value,
            "output_gain_db" | "output_gain" | "fader_db" => self.params.output_gain_db = value,
            "eq_enabled" => self.eq_enabled = Some(flag(value)),
            "filter_enabled" => self.filter_enabled = Some(flag(value)),
            "compressor_enabled" => {
                self.compressor_enabled = Some(flag(value));
                self.compressor_seen = true;
            }
            "eq_low_gain" | "low_gain" => {
                self.eq.low_gain = Some(value);
                self.eq.seen = true;
            }
            "eq_low_freq" | "low_freq" => {
                self.eq.low_freq = Some(value);
                self.eq.seen = true;
            }
            "eq_mid_gain" | "mid_gain" => {
                self.eq.mid_gain = Some(value);
                self.eq.seen = true;
            }
            "eq_mid_freq" | "mid_freq" => {
                self.eq.mid_freq = Some(value);
                self.eq.seen = true;
            }
            "eq_mid_q" | "mid_q" => {
                self.eq.mid_q = Some(value);
                self.eq.seen = true;
            }
            "eq_mid2_gain" | "mid2_gain" => {
                self.eq.mid2_gain = Some(value);
                self.eq.seen = true;
            }
            "eq_mid2_freq" | "mid2_freq" => {
                self.eq.mid2_freq = Some(value);
                self.eq.seen = true;
            }
            "eq_mid2_q" | "mid2_q" => {
                self.eq.mid2_q = Some(value);
                self.eq.seen = true;
            }
            "eq_mid3_gain" | "mid3_gain" => {
                self.eq.mid3_gain = Some(value);
                self.eq.seen = true;
            }
            "eq_mid3_freq" | "mid3_freq" => {
                self.eq.mid3_freq = Some(value);
                self.eq.seen = true;
            }
            "eq_mid3_q" | "mid3_q" => {
                self.eq.mid3_q = Some(value);
                self.eq.seen = true;
            }
            "eq_mid4_gain" | "mid4_gain" => {
                self.eq.mid4_gain = Some(value);
                self.eq.seen = true;
            }
            "eq_mid4_freq" | "mid4_freq" => {
                self.eq.mid4_freq = Some(value);
                self.eq.seen = true;
            }
            "eq_mid4_q" | "mid4_q" => {
                self.eq.mid4_q = Some(value);
                self.eq.seen = true;
            }
            "eq_low_ms" => {
                self.eq.low_ms = Some(value.round().clamp(0.0, 2.0) as u8);
                self.eq.seen = true;
            }
            "eq_mid_ms" => {
                self.eq.mid_ms = Some(value.round().clamp(0.0, 2.0) as u8);
                self.eq.seen = true;
            }
            "eq_mid2_ms" => {
                self.eq.mid2_ms = Some(value.round().clamp(0.0, 2.0) as u8);
                self.eq.seen = true;
            }
            "eq_mid3_ms" => {
                self.eq.mid3_ms = Some(value.round().clamp(0.0, 2.0) as u8);
                self.eq.seen = true;
            }
            "eq_mid4_ms" => {
                self.eq.mid4_ms = Some(value.round().clamp(0.0, 2.0) as u8);
                self.eq.seen = true;
            }
            "eq_high_ms" => {
                self.eq.high_ms = Some(value.round().clamp(0.0, 2.0) as u8);
                self.eq.seen = true;
            }
            "eq_high_gain" | "high_gain" => {
                self.eq.high_gain = Some(value);
                self.eq.seen = true;
            }
            "eq_high_freq" | "high_freq" => {
                self.eq.high_freq = Some(value);
                self.eq.seen = true;
            }
            "cutoff_hz" => {
                self.params.filter.cutoff_hz = value;
                self.filter_seen = true;
            }
            "filter_slope" | "lp_slope" => {
                self.params.filter.slope_db_oct = value;
                self.filter_seen = true;
            }
            "resonance" | "filter_resonance" => {
                self.params.filter.resonance = value;
                self.filter_seen = true;
            }
            "drive" | "filter_drive" => {
                self.params.filter.drive = value;
                self.filter_seen = true;
            }
            "threshold_db" | "threshold" => {
                self.params.compressor.threshold_db = value;
                self.compressor_seen = true;
            }
            "ratio" => {
                self.params.compressor.ratio = value;
                self.compressor_seen = true;
            }
            "knee_db" | "knee" => {
                self.params.compressor.knee_db = value;
                self.compressor_seen = true;
            }
            "detector_s" | "detector" => {
                self.params.compressor.detector_s = value;
                self.compressor_seen = true;
            }
            "attack_s" | "attack" => {
                self.params.compressor.attack_s = value;
                self.compressor_seen = true;
            }
            "release_s" | "release" => {
                self.params.compressor.release_s = value;
                self.compressor_seen = true;
            }
            "makeup_db" | "makeup" => {
                self.params.compressor.makeup_db = value;
                self.compressor_seen = true;
            }
            "comp_mix" | "compressor_mix" => {
                self.params.compressor.mix = value;
                self.compressor_seen = true;
            }
            "sidechain_hpf_hz" | "comp_sc_hpf_hz" => {
                self.params.compressor.sidechain_hpf_hz = value;
                self.compressor_seen = true;
            }
            "comp_hold_s" | "compressor_hold_s" => {
                self.params.compressor.hold_s = value;
                self.compressor_seen = true;
            }
            "comp_auto_makeup" | "compressor_auto_makeup" => {
                self.params.compressor.auto_makeup = value >= 0.5;
                self.compressor_seen = true;
            }
            "comp_lookahead_ms" | "compressor_lookahead_ms" => {
                self.params.compressor.lookahead_ms = value;
                self.compressor_seen = true;
            }
            "hpf_hz" | "high_pass_hz" => {
                self.params.hpf.freq_hz = value;
                self.hpf_seen = true;
            }
            "deq_freq" | "dyn_eq_freq" => {
                self.params.dyn_eq.freq_hz = value;
                self.deq_seen = true;
            }
            "deq_threshold_db" | "dyn_eq_threshold_db" => {
                self.params.dyn_eq.threshold_db = value;
                self.deq_seen = true;
            }
            "deq_cut_db" | "dyn_eq_cut_db" => {
                self.params.dyn_eq.max_cut_db = value;
                self.deq_seen = true;
            }
            "deq_q" | "dyn_eq_q" => {
                self.params.dyn_eq.q = value;
                self.deq_seen = true;
            }
            "deq_ratio" | "dyn_eq_ratio" => {
                self.params.dyn_eq.ratio = value;
                self.deq_seen = true;
            }
            "deq_upward" | "dyn_eq_upward" => {
                // 与 DeviceParam 同一 0.5 阈值；不再把 0.001 之类的任意正数当全开。
                self.params.dyn_eq.upward = value >= 0.5;
                self.deq_seen = true;
            }
            "deq_attack_ms" | "dyn_eq_attack_ms" => {
                self.params.dyn_eq.attack_ms = value;
                self.deq_seen = true;
            }
            "deq_release_ms" | "dyn_eq_release_ms" => {
                self.params.dyn_eq.release_ms = value;
                self.deq_seen = true;
            }
            "strip_width" | "channel_width" => self.params.width = value,
            "mono_below_hz" | "mono_maker_hz" => self.params.mono_below_hz = value,
            "strip_width_bass_mono" | "width_bass_mono" => {
                self.params.width_bass_mono = value;
            }
            "ms_side_gain_db" | "ms_side_gain" => self.params.ms_side_gain_db = value,
            "ms_mid_gain_db" | "ms_mid_gain" => self.params.ms_mid_gain_db = value,
            "ms_mid_freq_hz" | "ms_mid_freq" => self.params.ms_mid_freq_hz = value,
            "strip_width_crossover_hz" | "width_crossover_hz" => {
                self.params.width_crossover_hz = value;
            }
            "strip_width_slope" | "width_slope" => {
                self.params.width_slope = value;
            }
            "strip_ceiling_db" | "channel_ceiling_db" | "strip_limit_db" => {
                self.params.ceiling_db = value;
            }
            "balance" | "stereo_balance" | "balance_lr" => self.params.balance = value,
            "swap_lr" | "swap_channels" | "channel_swap" => self.params.swap_lr = value >= 0.5,
            "invert_left" | "polarity_left" | "phase_invert_left" => {
                self.params.invert_left = value >= 0.5;
            }
            "invert_right" | "polarity_right" | "phase_invert_right" => {
                self.params.invert_right = value >= 0.5;
            }
            _ => {}
        }
    }

    fn into_params(self) -> Option<ChannelStripParams> {
        let recognised = self.eq.seen
            || self.filter_seen
            || self.compressor_seen
            || self.hpf_seen
            || self.deq_seen
            || self.eq_enabled.is_some()
            || self.filter_enabled.is_some()
            || self.params != ChannelStripParams::DEFAULT;
        if !recognised {
            return None;
        }
        let mut params = self.params;
        let eq = &mut params.eq;
        if let Some(value) = self.eq.low_gain {
            eq.low_gain = value;
        }
        if let Some(value) = self.eq.low_freq {
            eq.low_freq = value;
        }
        if let Some(value) = self.eq.mid_gain {
            eq.mid_gain = value;
        }
        if let Some(value) = self.eq.mid_freq {
            eq.mid_freq = value;
        }
        if let Some(value) = self.eq.mid_q {
            eq.mid_q = value;
        }
        if let Some(value) = self.eq.mid2_gain {
            eq.mid2_gain = value;
        }
        if let Some(value) = self.eq.mid2_freq {
            eq.mid2_freq = value;
        }
        if let Some(value) = self.eq.mid2_q {
            eq.mid2_q = value;
        }
        if let Some(value) = self.eq.mid3_gain {
            eq.mid3_gain = value;
        }
        if let Some(value) = self.eq.mid3_freq {
            eq.mid3_freq = value;
        }
        if let Some(value) = self.eq.mid3_q {
            eq.mid3_q = value;
        }
        if let Some(value) = self.eq.mid4_gain {
            eq.mid4_gain = value;
        }
        if let Some(value) = self.eq.mid4_freq {
            eq.mid4_freq = value;
        }
        if let Some(value) = self.eq.mid4_q {
            eq.mid4_q = value;
        }
        if let Some(value) = self.eq.high_gain {
            eq.high_gain = value;
        }
        if let Some(value) = self.eq.high_freq {
            eq.high_freq = value;
        }
        if let Some(value) = self.eq.low_ms {
            eq.low_ms = value;
        }
        if let Some(value) = self.eq.mid_ms {
            eq.mid_ms = value;
        }
        if let Some(value) = self.eq.mid2_ms {
            eq.mid2_ms = value;
        }
        if let Some(value) = self.eq.mid3_ms {
            eq.mid3_ms = value;
        }
        if let Some(value) = self.eq.mid4_ms {
            eq.mid4_ms = value;
        }
        if let Some(value) = self.eq.high_ms {
            eq.high_ms = value;
        }
        params.eq_enabled = self.eq_enabled.unwrap_or(self.eq.seen);
        params.filter_enabled = self.filter_enabled.unwrap_or(self.filter_seen);
        params.compressor_enabled = self.compressor_enabled.unwrap_or(self.compressor_seen);
        Some(params)
    }
}

/// 无堆分配的 ASCII 小写借用：99% 参数名本就是小写，直接零拷贝零分配透传；
/// 含大写且长度 ≤ 64 字节时落栈缓冲，仅超长字符串回退堆分配。
#[inline]
fn with_ascii_lower<R>(name: &str, f: impl FnOnce(&str) -> R) -> R {
    if !name.bytes().any(|b| b.is_ascii_uppercase()) {
        return f(name);
    }
    let bytes = name.as_bytes();
    if bytes.len() <= 64 {
        let mut buf = [0u8; 64];
        for (dst, &src) in buf.iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        let lower = std::str::from_utf8(&buf[..bytes.len()]).unwrap_or("");
        return f(lower);
    }
    let owned = name.to_ascii_lowercase();
    f(&owned)
}

/// 单台设备 → 通道条参数（`None` = 一个已识别名字都没有）。
#[must_use]
pub fn strip_of(device: &DeviceDefinition) -> Option<ChannelStripParams> {
    let mut resolved = StripProjection::default();
    for param in &device.params {
        with_ascii_lower(&param.name, |lower| {
            resolved.apply(lower, param.value);
        });
    }
    resolved.into_params()
}

/// 设备链里通道条来源的下标（`None` = 整条链没有通道条来源）。
#[must_use]
pub fn strip_source_index(devices: &[DeviceDefinition]) -> Option<usize> {
    devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && strip_of(device).is_some()
    })
}

/// 单台设备上被识别为通道条参数的参数名（T-FIX-2016253：`StripField::SPELLINGS`
/// 是“哪个名字能落点”的唯一名字表，与 `StripProjection::apply` 逐字同集；
/// ⛔ 不另写第二份名字白名单）。
///
/// 返回原样参数名（设备内顺序）；未识别的名字不入列。
#[must_use]
pub fn strip_param_names(device: &DeviceDefinition) -> Vec<String> {
    device
        .params
        .iter()
        .filter(|param| StripField::from_name(&param.name).is_some())
        .map(|param| param.name.clone())
        .collect()
}

/// 单台设备 → 混响参数。用 dsp `ReverbField`（与历史手写白名单逐字等集）。
#[must_use]
pub fn reverb_of(device: &DeviceDefinition) -> Option<ReverbParams> {
    use yeban_dsp::device_param::ReverbField;
    let mut params = ReverbParams::default();
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = ReverbField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 磁带饱和参数。用 dsp `TapeField`。
#[must_use]
pub fn tape_of(device: &DeviceDefinition) -> Option<TapeParams> {
    use yeban_dsp::device_param::TapeField;
    let mut params = TapeParams::default();
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = TapeField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 卷积的投影中间态。
///
/// 元组字段：`(标量参数, IR 衰减秒, IR 种子, 立体声开关, IR 长度秒, 低通 Hz, 高通 Hz, 预延迟秒)`。
/// 后四项是 mix3 人声空间配方；缺省（`len_s <= 0`）表示走旧版合成，保持历史工程不变。
#[must_use]
pub fn convolution_projection(device: &DeviceDefinition) -> Option<ConvolutionParamsTuple> {
    let mut params = ConvolutionReverbParams::default();
    let mut decay_s = CONV_IR_DEFAULT_DECAY_S;
    let mut seed = CONV_IR_DEFAULT_SEED as u32;
    let mut stereo = false;
    let mut len_s = 0.0f32;
    let mut lowpass_hz = 0.0f32;
    let mut highpass_hz = 0.0f32;
    let mut predelay_s = 0.0f32;
    let mut seen = false;
    for param in &device.params {
        let value = param.value;
        with_ascii_lower(&param.name, |name| {
            if let Some(field) = ConvolutionField::from_name(name) {
                field.store(&mut params, value);
                seen = true;
                return;
            }
            match name {
                "conv_ir_decay_s" | "conv_ir_decay" => {
                    decay_s = value;
                    seen = true;
                }
                "conv_ir_seed" => {
                    // ISS-MY1NDDLU-1B9590: unify seed rounding to .round() after finite non-negative clamp.
                    seed = if value.is_finite() {
                        value.round().clamp(0.0, u32::MAX as f32) as u32
                    } else {
                        0
                    };
                    seen = true;
                }
                "conv_ir_stereo" => {
                    stereo = value != 0.0;
                    seen = true;
                }
                "conv_ir_len_s" | "conv_ir_len" => {
                    len_s = value;
                    seen = true;
                }
                "conv_ir_lowpass_hz" | "conv_ir_lp_hz" | "conv_lp_hz" => {
                    lowpass_hz = value;
                    seen = true;
                }
                "conv_ir_highpass_hz" | "conv_ir_hp_hz" | "conv_hp_hz" => {
                    highpass_hz = value;
                    seen = true;
                }
                "conv_ir_predelay_s" => {
                    predelay_s = value;
                    seen = true;
                }
                _ => {}
            }
        });
    }
    if seen {
        Some((
            params,
            decay_s,
            seed,
            stereo,
            len_s,
            lowpass_hz,
            highpass_hz,
            predelay_s,
        ))
    } else {
        None
    }
}

/// 单台设备 → 卷积计划（含快照运行态字段）。
/// 内置真实感空间 IR 预设（`conv_ir_preset = 1..=5`）：
/// `1` = EMT-140 板式，`2` = 木质录音室，`3` = 交响音乐厅，`4` = 复古吉他弹簧，`5` = 石质混响室。
fn synthesise_space_ir_preset(preset: u8, sample_rate: u32) -> (Vec<f32>, Vec<f32>) {
    let sr = sample_rate.max(8000) as f32;
    // (len_s, rt60_s, lp_hz, hp_hz, predelay_ms, early_taps_ms, seed)
    let (len_s, rt60_s, lp_hz, hp_hz, pre_ms, early_ms, seed): (
        f32,
        f32,
        f32,
        f32,
        f32,
        &[f32],
        u32,
    ) = match preset {
        1 => (
            2.2,
            1.85,
            9500.0,
            140.0,
            14.0,
            &[3.2, 6.8, 11.4, 17.9, 24.5, 31.0],
            0x504C_4154,
        ), // EMT Plate
        2 => (
            1.1,
            0.78,
            6800.0,
            95.0,
            6.0,
            &[4.5, 9.2, 15.1, 22.8, 33.4, 46.0],
            0x574F_4F44,
        ), // Wood Studio
        3 => (
            3.2,
            2.75,
            7600.0,
            110.0,
            26.0,
            &[12.0, 21.5, 34.0, 48.5, 65.0, 82.0],
            0x4841_4C4C,
        ), // Concert Hall
        4 => (
            1.6,
            1.25,
            4600.0,
            180.0,
            2.0,
            &[2.1, 4.3, 6.6, 8.9, 11.3, 13.8, 16.5],
            0x5350_5247,
        ), // Vintage Spring
        _ => (
            1.8,
            1.45,
            8200.0,
            120.0,
            11.0,
            &[5.8, 12.4, 19.7, 28.1, 38.6, 51.2],
            0x4348_414D,
        ), // Stone Chamber
    };
    let frames = ((len_s * sr).round() as usize).clamp(512, (sr * 4.0) as usize);
    let mut ir_l = synthesise_impulse_response_mix3(
        frames,
        rt60_s,
        sample_rate,
        seed,
        lp_hz,
        hp_hz,
        pre_ms * 0.001,
    );
    let mut ir_r = synthesise_impulse_response_mix3(
        frames,
        rt60_s,
        sample_rate,
        seed.wrapping_add(0x9E37_79B9),
        lp_hz,
        hp_hz,
        (pre_ms + 1.8) * 0.001,
    );
    // 叠加清晰早反射群（左右微错位 Haas 立体声空间定位）
    for (idx, &ms) in early_ms.iter().enumerate() {
        let gain = 0.24 * 0.78_f32.powi(idx as i32);
        let sign = if (idx & 1) == 0 { 1.0 } else { -1.0 };
        let tap_l = ((ms + pre_ms) * 0.001 * sr) as usize;
        let tap_r = ((ms + pre_ms + 1.3 + (idx as f32) * 0.4) * 0.001 * sr) as usize;
        if tap_l < frames {
            ir_l[tap_l] += gain * sign;
        }
        if tap_r < frames {
            ir_r[tap_r] -= gain * sign;
        }
    }
    // 归一化 RMS 保持各空间预设响度一致
    let energy: f32 = ir_l
        .iter()
        .zip(&ir_r)
        .map(|(l, r)| 0.5 * (l * l + r * r))
        .sum();
    if energy > 1e-9 {
        let norm = 0.35 / energy.sqrt();
        for x in &mut ir_l {
            *x *= norm;
        }
        for x in &mut ir_r {
            *x *= norm;
        }
    }
    (ir_l, ir_r)
}

/// 单台设备 → 卷积计划（含内置空间 IR 预设 `conv_ir_preset = 1..=5`）。
#[must_use]
fn convolution_of(device: &DeviceDefinition, sample_rate: u32) -> Option<ConvolutionPlan> {
    let mut space_preset = 0u8;
    for param in &device.params {
        if param.name.eq_ignore_ascii_case("conv_ir_preset") && param.value.is_finite() {
            space_preset = param.value.round().clamp(0.0, 5.0) as u8;
        }
    }
    let (params, decay_s, seed, stereo, len_s, lowpass_hz, highpass_hz, predelay_s) =
        match convolution_projection(device) {
            Some(v) => v,
            None if space_preset > 0 => (
                ConvolutionReverbParams::default(),
                CONV_IR_DEFAULT_DECAY_S,
                CONV_IR_DEFAULT_SEED as u32,
                true,
                0.0,
                0.0,
                0.0,
                0.0,
            ),
            None => return None,
        };
    if space_preset > 0 {
        let (ir, ir_r_vec, ir_hash) = cached_space_ir_preset(space_preset, sample_rate);
        let silence = cached_silence(ir.len());
        return Some(ConvolutionPlan {
            params,
            ir,
            ir_r: Some(ir_r_vec),
            silence,
            ir_hash,
        });
    }
    let decay_s = if decay_s.is_finite() {
        decay_s.clamp(CONV_IR_MIN_DECAY_S, CONV_IR_MAX_DECAY_S)
    } else {
        CONV_IR_DEFAULT_DECAY_S
    };

    // 有 mix3 配方（len_s > 0）→ 走能量归一化的长 IR；否则保持旧版逐位行为。
    let is_mix3 = len_s.is_finite() && len_s > 0.0;
    let frames = if is_mix3 {
        convolution_ir_frames_for(len_s, sample_rate)
    } else {
        convolution_ir_frames(sample_rate)
    };

    let (ir, ir_r, ir_hash) = if is_mix3 {
        let (left, left_hash) = synthesise_impulse_response_mix3_arc(
            frames,
            decay_s,
            sample_rate,
            seed,
            lowpass_hz,
            highpass_hz,
            predelay_s,
        );
        if stereo {
            let (right, _) = synthesise_impulse_response_mix3_arc(
                frames,
                decay_s,
                sample_rate,
                seed.wrapping_add(CONV_IR_STEREO_SEED_OFFSET),
                lowpass_hz,
                highpass_hz,
                predelay_s,
            );
            let hash = ir_fingerprint_two(&left, &right);
            (left, Some(right), hash)
        } else {
            (left, None, left_hash)
        }
    } else {
        let (left, left_hash) = synthesise_impulse_response_arc(frames, decay_s, sample_rate, seed);
        if stereo {
            let (right, _) = synthesise_impulse_response_arc(
                frames,
                decay_s,
                sample_rate,
                seed.wrapping_add(CONV_IR_STEREO_SEED_OFFSET),
            );
            let hash = ir_fingerprint_two(&left, &right);
            (left, Some(right), hash)
        } else {
            (left, None, left_hash)
        }
    };

    let silence = cached_silence(frames);
    Some(ConvolutionPlan {
        params,
        ir,
        ir_r,
        silence,
        ir_hash,
    })
}

/// 单台设备 + 已烘焙的真实 IR → 既有卷积计划。
#[must_use]
pub fn convolution_of_baked(
    device: &DeviceDefinition,
    ir: &BakedImpulseResponse,
) -> Option<ConvolutionPlan> {
    let (params, _, _, _, _, _, _, _) = convolution_projection(device)?;
    let frames = ir.frames();
    if frames == 0 {
        return None;
    }
    Some(ConvolutionPlan {
        params,
        ir: ir.left_arc(),
        ir_r: ir.right_arc(),
        silence: cached_silence(frames),
        ir_hash: ir.ir_hash(),
    })
}

/// 单台设备 → 延迟的投影中间态（dsp `DelayField`）。
#[must_use]
pub fn delay_projection(device: &DeviceDefinition) -> Option<DelayStageParams> {
    let mut params = DelayStageParams::default();
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = DelayField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 延迟参数（音符同步按 `bpm` 换算）。
#[must_use]
pub fn delay_of(device: &DeviceDefinition, bpm: f64) -> Option<DelayParams> {
    let stage = delay_projection(device)?;
    Some(delay_params_from_stage(&stage, bpm))
}

/// 单台设备 → 采样延迟参数（dsp `SampleDelayField`）。
#[must_use]
pub fn sample_delay_of(device: &DeviceDefinition) -> Option<SampleDelayParams> {
    let mut params = SampleDelayParams::new();
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = SampleDelayField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 限制器参数（dsp `LimiterField`）。
#[must_use]
pub fn limiter_of(device: &DeviceDefinition) -> Option<LimiterParams> {
    let mut params = LimiterParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = LimiterField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 削波器参数（dsp `ClipperField`）。
#[must_use]
pub fn clipper_of(device: &DeviceDefinition) -> Option<ClipperParams> {
    let mut params = ClipperParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = ClipperField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 瞬态塑形参数（dsp `TransientField`）。
#[must_use]
pub fn transient_of(device: &DeviceDefinition) -> Option<TransientParams> {
    let mut params = TransientParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = TransientField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 比特碾碎参数（dsp `CrusherField`）。
#[must_use]
pub fn crusher_of(device: &DeviceDefinition) -> Option<CrushParams> {
    let mut params = CrushParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = CrusherField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 噪声源参数（dsp `NoiseField`）。
#[must_use]
pub fn noise_of(device: &DeviceDefinition) -> Option<NoiseParams> {
    let mut params = NoiseParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = NoiseField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 单台设备 → 调制效果参数（合唱 / 镶边 / 颤音共用一套 DSP）。
#[must_use]
pub fn modulation_of(device: &DeviceDefinition) -> Option<ModulationParams> {
    let mut kind: Option<ModulationKind> = None;
    let mut matched = false;
    let mut params = ModulationParams::for_kind(ModulationKind::Chorus);
    for param in &device.params {
        let Some((candidate, field)) = ModulationField::from_name(&param.name) else {
            continue;
        };
        if kind.is_none() {
            kind = Some(candidate);
            params = ModulationParams::for_kind(candidate);
        }
        if kind != Some(candidate) {
            continue;
        }
        matched = true;
        field.store(&mut params, param.value);
    }
    if matched {
        Some(params.sanitised())
    } else {
        None
    }
}

/// 单台设备 → 噪声门参数（dsp `GateField`，snake / dotted 双认拼写，审计 544 I1）。
/// 从单个内部设备参数中投影噪声门 / 侧链闪避器（`NoiseGateParams`）。
#[must_use]
pub fn gate_of(device: &DeviceDefinition) -> Option<NoiseGateParams> {
    let mut params = NoiseGateParams::default();
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = GateField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params) } else { None }
}

/// 从单台设备投影梳状滤波器参数（含 `comb_freq_hz` / `comb_resonance` / `comb_mix` 任一字段即识别）。
#[must_use]
pub fn comb_of(device: &DeviceDefinition) -> Option<CombParams> {
    let mut freq_hz = None;
    let mut resonance = None;
    let mut mix = None;
    let mut output_db = None;
    let mut ceiling_db = None;
    for p in &device.params {
        let name = p.name.to_ascii_lowercase();
        match name.as_str() {
            "comb_freq_hz" | "comb_freq" => freq_hz = Some(p.value),
            "comb_resonance" | "comb_feedback" => resonance = Some(p.value),
            "comb_mix" | "mix" => mix = Some(p.value),
            "comb_output_db" | "comb_trim_db" | "comb_makeup_db" | "comb_wet_gain_db" => {
                output_db = Some(p.value);
            }
            "comb_ceiling_db" | "comb_limit_db" => ceiling_db = Some(p.value),
            _ => {}
        }
    }
    if freq_hz.is_none() && resonance.is_none() && mix.is_none() {
        return None;
    }
    let defaults = CombParams::default();
    Some(
        CombParams {
            freq_hz: freq_hz.unwrap_or(defaults.freq_hz),
            resonance: resonance.unwrap_or(defaults.resonance),
            mix: mix.unwrap_or(defaults.mix),
            output_db: output_db.unwrap_or(defaults.output_db),
            ceiling_db: ceiling_db.unwrap_or(defaults.ceiling_db),
        }
        .sanitised(),
    )
}

/// 单台设备 → 前瞻式自动人声电平骑乘器参数。
#[must_use]
pub fn vocal_rider_of(device: &DeviceDefinition) -> Option<VocalRiderParams> {
    let mut params = VocalRiderParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = VocalRiderField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params.sanitised()) } else { None }
}

/// 将 [`VocalRiderParams`] 离线分析得到的推子骑乘轨迹烘焙为工程模型 [`yeban_model::AutomationPoint`] 列表。
///
/// - 自动补偿前瞻延迟、按 `bpm` / `ppq` / `sample_rate` 折算为音乐 tick、钳制到推子合法 dB 域；
/// - 同一 tick 上去重（保留最新值），便于直接写入音量自动化泳道并继续手工微调。
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn bake_vocal_rider_automation_points(
    params: VocalRiderParams,
    left: &[f32],
    right: &[f32],
    sample_rate: u32,
    bpm: f64,
    ppq: u32,
    step_frames: usize,
    min_delta_db: f32,
) -> Vec<yeban_model::project::AutomationPoint> {
    let sr = sample_rate.max(8_000) as f64;
    let tempo = if bpm.is_finite() && bpm > 0.0 {
        bpm
    } else {
        120.0
    };
    let ticks_per_quarter = ppq.max(1) as f64;
    let mut rider = yeban_dsp::vocal_rider::VocalRider::new(sr as f32);
    rider.set_params(params);
    let raw = rider.bake_volume_automation(left, right, step_frames.max(1), min_delta_db);
    let ticks_per_frame = (tempo * ticks_per_quarter) / (60.0 * sr);

    let mut out: Vec<yeban_model::project::AutomationPoint> = Vec::with_capacity(raw.len());
    for (frame, gain_db) in raw {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let tick = ((frame as f64) * ticks_per_frame).round().max(0.0) as u64;
        let value = gain_db.clamp(
            yeban_model::automation::NOMINAL_GAIN_MIN_DB,
            yeban_model::automation::NOMINAL_GAIN_MAX_DB,
        );
        if let Some(last) = out.last_mut()
            && last.tick == tick
        {
            last.value = value;
            continue;
        }
        out.push(yeban_model::project::AutomationPoint {
            id: yeban_model::EntityId::new(),
            tick,
            value,
            curve: yeban_model::music::CurveType::Linear,
        });
    }
    out
}

/// 单台设备 → 实时共振峰移调器参数。
#[must_use]
pub fn vocal_shifter_of(device: &DeviceDefinition) -> Option<VocalShifterParams> {
    let mut params = VocalShifterParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = VocalShifterField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params.sanitised()) } else { None }
}

/// 从单个设备定义投影独立带通谐波激励器参数（若无 `exc_*` 参数返回 `None`）。
#[must_use]
pub fn exciter_of(device: &DeviceDefinition) -> Option<ExciterParams> {
    let mut params = ExciterParams::DEFAULT;
    let mut matched = false;
    for param in &device.params {
        if let Some(field) = ExciterField::from_name(&param.name) {
            field.store(&mut params, param.value);
            matched = true;
        }
    }
    matched.then(|| params.sanitised())
}

/// 单台设备 → 吉他/贝斯箱头 + 箱体 IR 参数。
#[must_use]
pub fn amp_cab_of(device: &DeviceDefinition) -> Option<AmpCabParams> {
    let mut params = AmpCabParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = AmpCabField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params.sanitised()) } else { None }
}

/// 单台设备 → 三段多段压缩器参数。
#[must_use]
pub fn multiband_comp_of(device: &DeviceDefinition) -> Option<MultibandCompParams> {
    let mut params = MultibandCompParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = MultibandCompField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params.sanitised()) } else { None }
}

/// 单台设备 → 专属齿音消除器参数。
#[must_use]
pub fn deesser_of(device: &DeviceDefinition) -> Option<DeEsserParams> {
    let mut params = DeEsserParams::DEFAULT;
    let mut seen = false;
    for param in &device.params {
        if let Some(field) = DeEsserField::from_name(&param.name) {
            field.store(&mut params, param.value);
            seen = true;
        }
    }
    if seen { Some(params.sanitised()) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::ParameterValue;

    /// 审计 552 I1：mix3 前置静音必须是真静音——头部 `pre` 帧全零，
    /// 不能只是 `rotate_right` 把 IR 尾部回卷到主起音之前。
    #[test]
    fn mix3_predelay_head_is_true_silence() {
        // 480 帧、长 decay（尾部显著非零）、predelay 1ms @48k = 48 帧。
        let ir = synthesise_impulse_response_mix3(480, 10.0, 48_000, 7, 0.0, 0.0, 0.001);
        assert_eq!(ir.len(), 480);
        assert!(
            ir[..48].iter().all(|v| *v == 0.0),
            "头部 pre=48 帧必须全零，实际前几帧: {:?}",
            &ir[..8]
        );
        // 静音之后仍有信号，且 L2 能量归一化保持。
        assert!(ir[48..].iter().any(|v| *v != 0.0));
        let energy: f64 = ir.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
        assert!((energy - 1.0).abs() < 1e-5, "energy={energy}");
        // predelay 超长时封顶 frames-1：除最后一帧外全零。
        let capped = synthesise_impulse_response_mix3(64, 10.0, 48_000, 7, 0.0, 0.0, 1.0);
        assert!(capped[..63].iter().all(|v| *v == 0.0));
    }

    /// 缺口 #1 / #3 / #11：`strip_of` 必须完整搬运 `eq_mid3_* / eq_mid4_*`、全部 6 个 `eq_*_ms`、
    /// `filter_slope` 与 `strip_width_crossover_hz` 到 `ChannelStripParams`。
    #[test]
    fn strip_of_preserves_mid3_mid4_ms_slope_and_width_crossover() {
        let device = DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            params: vec![
                ParameterValue {
                    name: "eq_enabled".into(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid3_gain".into(),
                    value: 9.5,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid3_freq".into(),
                    value: 800.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid3_q".into(),
                    value: 2.2,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid4_gain".into(),
                    value: -4.5,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid4_freq".into(),
                    value: 6500.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid4_q".into(),
                    value: 3.1,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_low_ms".into(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid_ms".into(),
                    value: 2.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid2_ms".into(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid3_ms".into(),
                    value: 2.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_mid4_ms".into(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_high_ms".into(),
                    value: 2.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "filter_enabled".into(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "filter_slope".into(),
                    value: 12.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "strip_width".into(),
                    value: 1.6,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "strip_width_crossover_hz".into(),
                    value: 450.0,
                    unit: None,
                    param_id: None,
                },
            ],
            ..Default::default()
        };
        let params = strip_of(&device).expect("应投影为通道条");
        assert!((params.eq.mid3_gain - 9.5).abs() < 1e-5);
        assert!((params.eq.mid3_freq - 800.0).abs() < 1e-5);
        assert!((params.eq.mid3_q - 2.2).abs() < 1e-5);
        assert!((params.eq.mid4_gain - (-4.5)).abs() < 1e-5);
        assert!((params.eq.mid4_freq - 6500.0).abs() < 1e-5);
        assert!((params.eq.mid4_q - 3.1).abs() < 1e-5);
        assert_eq!(params.eq.low_ms, 1);
        assert_eq!(params.eq.mid_ms, 2);
        assert_eq!(params.eq.mid2_ms, 1);
        assert_eq!(params.eq.mid3_ms, 2);
        assert_eq!(params.eq.mid4_ms, 1);
        assert_eq!(params.eq.high_ms, 2);
        assert!((params.filter.slope_db_oct - 12.0).abs() < 1e-5);
        assert!((params.width_crossover_hz - 450.0).abs() < 1e-5);
    }

    /// T-FIX-2019995 F1：契约别名 `compressor_mix` 与运行时别名
    /// `comp_sc_hpf_hz` 都必须经 `strip_of` 读回生效，不得静默忽略。
    #[test]
    fn strip_of_reads_back_compressor_mix_and_comp_sc_hpf_aliases() {
        let device = DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            params: vec![
                ParameterValue {
                    name: "compressor_mix".into(),
                    value: 0.25,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "comp_sc_hpf_hz".into(),
                    value: 120.0,
                    unit: None,
                    param_id: None,
                },
            ],
            ..Default::default()
        };
        let params = strip_of(&device).expect("别名设备应投影为通道条");
        assert!(
            (params.compressor.mix - 0.25).abs() < 1e-6,
            "compressor_mix 写入被静默忽略: mix={}",
            params.compressor.mix
        );
        assert!(
            (params.compressor.sidechain_hpf_hz - 120.0).abs() < 1e-6,
            "comp_sc_hpf_hz 写入被静默忽略: {}",
            params.compressor.sidechain_hpf_hz
        );
        let names = strip_param_names(&device);
        assert!(names.iter().any(|name| name == "compressor_mix"));
        assert!(names.iter().any(|name| name == "comp_sc_hpf_hz"));
    }

    /// T-FIX-2016253：`strip_param_names` 与 `strip_of` 的识别集必须一致——
    /// 对 `StripField::SPELLINGS` 的每一个名字，单参数设备须同时被两者识别；
    /// 对不在表里的名字，两者都须说不。
    #[test]
    fn strip_param_names_agrees_with_strip_of() {
        assert_eq!(
            StripField::SPELLINGS.len(),
            126,
            "通道条识别名表应为 126 项"
        );
        for (spelling, _) in StripField::SPELLINGS {
            let device = DeviceDefinition {
                kind: DeviceKind::InternalEffect,
                params: vec![ParameterValue {
                    name: (*spelling).to_owned(),
                    value: 3.5,
                    unit: None,
                    param_id: None,
                }],
                ..Default::default()
            };
            assert!(strip_of(&device).is_some(), "strip_of 应识别 {spelling}");
            assert_eq!(
                strip_param_names(&device),
                vec![(*spelling).to_owned()],
                "strip_param_names 应原样返回 {spelling}"
            );
        }
        for name in ["reverb_mix", "delay_time_s", "not_a_strip_param", "gain"] {
            let device = DeviceDefinition {
                kind: DeviceKind::InternalEffect,
                params: vec![ParameterValue {
                    name: name.to_owned(),
                    value: 3.5,
                    unit: None,
                    param_id: None,
                }],
                ..Default::default()
            };
            assert!(strip_of(&device).is_none(), "strip_of 不应识别 {name}");
            assert!(
                strip_param_names(&device).is_empty(),
                "strip_param_names 不应返回 {name}"
            );
        }
    }
}

#[cfg(test)]
mod gate_projection_tests {
    use super::*;
    use yeban_dsp::gate::GateMode;
    use yeban_model::ParameterValue;

    fn gate_device(pairs: &[(&str, f32)]) -> DeviceDefinition {
        DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            params: pairs
                .iter()
                .map(|(name, value)| ParameterValue {
                    name: (*name).to_owned(),
                    value: *value,
                    unit: None,
                    param_id: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn comb_of_accepts_mixed_case_parameter_names() {
        let device = gate_device(&[
            ("COMB_FREQ_HZ", 440.0),
            ("Comb_Feedback", 0.75),
            ("comb_MIX", 0.6),
        ]);
        let params = comb_of(&device).expect("大小写混写的 comb 参数必须被识别");
        assert!((params.freq_hz - 440.0).abs() < 1e-6);
        assert!((params.resonance - 0.75).abs() < 1e-6);
        assert!((params.mix - 0.6).abs() < 1e-6);
    }

    /// 裁决 3608 F-02：侧链滤波与迟滞三个参数必须真的投影进 `NoiseGateParams`，
    /// 不能只落在 MCP schema 里被静默丢弃。
    #[test]
    fn gate_of_projects_sidechain_filters_and_hysteresis() {
        let device = gate_device(&[
            ("gate.threshold_db", -30.0),
            ("gate.ratio", 100.0),
            ("gate.hpf_hz", 120.0),
            ("gate.lpf_hz", 6000.0),
            ("gate.hysteresis_db", 4.0),
        ]);
        let params = gate_of(&device).expect("gate device must be recognised");
        assert!((params.threshold_db - (-30.0)).abs() < 1e-6);
        assert!(
            (params.ratio - 100.0).abs() < 1e-6,
            "ratio 上限 100 必须原样保留"
        );
        assert!((params.hpf_hz - 120.0).abs() < 1e-6);
        assert!((params.lpf_hz - 6000.0).abs() < 1e-6);
        assert!((params.hysteresis_db - 4.0).abs() < 1e-6);
    }

    /// 只给侧链参数也必须被识别为门，且其余字段保持默认。
    #[test]
    fn gate_of_recognises_sidechain_only_device() {
        let device = gate_device(&[("gate.hpf_hz", 80.0)]);
        let params = gate_of(&device).expect("sidechain-only device must be recognised");
        assert!((params.hpf_hz - 80.0).abs() < 1e-6);
        assert!((params.lpf_hz - 20000.0).abs() < 1e-6);
        assert_eq!(params.mode, GateMode::Gate);
    }

    /// 审计 544 I1：fx:gate 插入种子与 MCP 写入用 snake 名
    /// （`gate_threshold_db` 等），投影必须与 dotted 名同等识别，
    /// 否则设备装得上却不进 gate 投影、听不见。
    #[test]
    fn gate_of_projects_snake_seed_names() {
        let device = gate_device(&[
            ("gate_threshold_db", -24.0),
            ("gate_range_db", -60.0),
            ("gate_ratio", 8.0),
            ("gate_attack_s", 0.002),
            ("gate_hold_s", 0.05),
            ("gate_release_s", 0.2),
            ("gate_mode", 1.0),
            ("gate_hpf_hz", 100.0),
            ("gate_lpf_hz", 8000.0),
            ("gate_hysteresis_db", 3.0),
        ]);
        let params = gate_of(&device).expect("snake-named gate device must be recognised");
        assert!((params.threshold_db - (-24.0)).abs() < 1e-6);
        assert!((params.range_db - (-60.0)).abs() < 1e-6);
        assert!((params.ratio - 8.0).abs() < 1e-6);
        assert!((params.attack_s - 0.002).abs() < 1e-6);
        assert!((params.hold_s - 0.05).abs() < 1e-6);
        assert!((params.release_s - 0.2).abs() < 1e-6);
        assert_eq!(params.mode, GateMode::Expander);
        assert!((params.hpf_hz - 100.0).abs() < 1e-6);
        assert!((params.lpf_hz - 8000.0).abs() < 1e-6);
        assert!((params.hysteresis_db - 3.0).abs() < 1e-6);
    }

    #[test]
    fn insert_projection_preserves_custom_device_order() {
        let rev = gate_device(&[("reverb_wet", 0.5), ("reverb_decay_s", 1.2)]);
        let gate = gate_device(&[("gate_threshold_db", -24.0), ("gate_range_db", -60.0)]);
        let proj = InsertProjection::from_devices(&[rev, gate], 48_000, 120.0);
        let rev_pos = proj
            .stage_order
            .iter()
            .position(|&s| s == InsertStage::Reverb)
            .unwrap();
        let gate_pos = proj
            .stage_order
            .iter()
            .position(|&s| s == InsertStage::Gate)
            .unwrap();
        assert!(
            rev_pos < gate_pos,
            "Reverb declared before Noise Gate must execute before Noise Gate"
        );
    }

    #[test]
    fn space_ir_presets_and_new_studio_stages_project_cleanly() {
        for preset in 1..=5 {
            let dev = gate_device(&[("conv_ir_preset", preset as f32), ("conv_wet", 0.35)]);
            let plan = convolution_of(&dev, 48_000).expect("conv_ir_preset must produce a plan");
            assert!(plan.ir.len() > 1000, "preset {preset} IR too short");
            let ir_r = plan.ir_r.as_ref().expect("preset must be stereo");
            assert_eq!(plan.ir.len(), ir_r.len());
            assert!(plan.ir.iter().all(|v| v.is_finite()));
            assert!(ir_r.iter().all(|v| v.is_finite()));
        }
        let amp = gate_device(&[("amp_drive", 0.72), ("amp_cab_model", 1.0)]);
        let deess = gate_device(&[("deesser_freq_hz", 6800.0), ("deesser_threshold_db", -20.0)]);
        let mb = gate_device(&[("mb_mid_thresh_db", -18.0), ("mb_mid_ratio", 4.0)]);
        let rider = gate_device(&[
            ("vocal_rider_target_db", -16.0),
            ("vocal_rider_lookahead_ms", 12.0),
        ]);
        let shifter = gate_device(&[
            ("vocal_shifter_pitch_st", -12.0),
            ("vocal_shifter_formant_st", -3.0),
            ("vocal_shifter_mix", 0.35),
        ]);
        let proj = InsertProjection::from_devices(&[amp, deess, mb, rider, shifter], 48_000, 120.0);
        assert_eq!(proj.amp_cab.len(), 1);
        assert_eq!(proj.deesser.len(), 1);
        assert_eq!(proj.multiband_comp.len(), 1);
        assert_eq!(proj.vocal_rider.len(), 1);
        assert_eq!(proj.vocal_shifter.len(), 1);
        assert!((proj.vocal_rider[0].target_db - (-16.0)).abs() < 1e-4);
        assert!((proj.vocal_shifter[0].pitch_st - (-12.0)).abs() < 1e-4);
        assert!((proj.vocal_shifter[0].formant_st - (-3.0)).abs() < 1e-4);
    }

    fn collect_json_leaf_paths(prefix: &str, value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    collect_json_leaf_paths(&path, v, out);
                }
            }
            _ => out.push(prefix.to_owned()),
        }
    }

    fn assert_preset_params_all_mapped(preset_id: &str, preset: &yeban_model::preset::Preset) {
        use yeban_dsp::device_param::{ConvolutionField, DelayField, ReverbField, TapeField};
        use yeban_model::preset::{effect_param_pairs, strip_param_pairs};

        // 1. strip：每个 JSON 叶子键必须被 strip_param_pairs 展开且落入引擎通道条参数表
        if let Some(obj) = preset.strip.as_object() {
            let mut leaves = Vec::new();
            collect_json_leaf_paths("strip", &preset.strip, &mut leaves);
            let pairs = strip_param_pairs(&preset.strip);
            if pairs.len() != leaves.len() {
                // 精确定位哪个叶子键被静默跳过
                for leaf in &leaves {
                    let parts: Vec<&str> = leaf.split('.').collect();
                    let probe = match parts.as_slice() {
                        ["strip", k] => {
                            serde_json::json!({ (*k): obj.get(*k).cloned().unwrap_or(serde_json::json!(0.0)) })
                        }
                        ["strip", g, k] => {
                            let val = obj
                                .get(*g)
                                .and_then(|v| v.get(*k))
                                .cloned()
                                .unwrap_or(serde_json::json!(0.0));
                            serde_json::json!({ (*g): { (*k): val } })
                        }
                        _ => serde_json::json!({}),
                    };
                    assert!(
                        !strip_param_pairs(&probe).is_empty(),
                        "preset `{preset_id}` has unknown/unmapped parameter `{leaf}`"
                    );
                }
                panic!(
                    "preset `{preset_id}` strip leaf count ({}) != flattened count ({})",
                    leaves.len(),
                    pairs.len()
                );
            }
            for (name, val) in &pairs {
                let dev = gate_device(&[(name.as_str(), *val)]);
                assert!(
                    !strip_param_names(&dev).is_empty(),
                    "preset `{preset_id}` has unknown/unmapped parameter `strip.{name}`"
                );
            }
        }

        // 2. saturation：每个 JSON 键必须是数值且落入 TapeField
        if let Some(sat) = &preset.saturation {
            let obj = sat
                .as_object()
                .unwrap_or_else(|| panic!("preset `{preset_id}` saturation must be a JSON object"));
            for (k, v) in obj {
                assert!(
                    v.as_f64().is_some(),
                    "preset `{preset_id}` has non-numeric parameter `saturation.{k}`"
                );
                let flattened = format!("saturation_{k}");
                assert!(
                    TapeField::from_name(&flattened).is_some(),
                    "preset `{preset_id}` has unknown/unmapped parameter `saturation.{k}` (`{flattened}`)"
                );
            }
            for (name, _) in effect_param_pairs("saturation", sat) {
                assert!(
                    TapeField::from_name(&name).is_some(),
                    "preset `{preset_id}` has unknown/unmapped parameter `{name}`"
                );
            }
        }

        // 3. delay：每个 JSON 键必须是数值且落入 DelayField
        if let Some(delay) = &preset.delay {
            let obj = delay
                .as_object()
                .unwrap_or_else(|| panic!("preset `{preset_id}` delay must be a JSON object"));
            for (k, v) in obj {
                assert!(
                    v.as_f64().is_some(),
                    "preset `{preset_id}` has non-numeric parameter `delay.{k}`"
                );
                let flattened = format!("delay_{k}");
                assert!(
                    DelayField::from_name(&flattened).is_some(),
                    "preset `{preset_id}` has unknown/unmapped parameter `delay.{k}` (`{flattened}`)"
                );
            }
            for (name, _) in effect_param_pairs("delay", delay) {
                assert!(
                    DelayField::from_name(&name).is_some(),
                    "preset `{preset_id}` has unknown/unmapped parameter `{name}`"
                );
            }
        }

        // 4. reverb：每个展开参数必须落入 ReverbField
        if let Some(rev) = &preset.reverb {
            for (name, _) in rev.param_pairs() {
                assert!(
                    ReverbField::from_name(&name).is_some(),
                    "preset `{preset_id}` has unknown/unmapped parameter `{name}`"
                );
            }
        }

        // 5. convolution：每个展开参数必须落入 ConvolutionField 或 convolution_of
        if let Some(conv) = &preset.convolution {
            for (name, val) in conv.param_pairs() {
                let dev = gate_device(&[(name.as_str(), val)]);
                let mapped = ConvolutionField::from_name(&name).is_some()
                    || convolution_projection(&dev).is_some()
                    || convolution_of(&dev, 48_000).is_some();
                assert!(
                    mapped,
                    "preset `{preset_id}` has unknown/unmapped parameter `{name}`"
                );
            }
        }

        // 6. devices：InternalEffect 的每个参数名必须被引擎效果族识别，且内置 ir:* 必须真实存在
        for device in &preset.devices {
            if let Some(ir) = device.ir_asset.as_deref()
                && ir.starts_with("ir:")
            {
                assert!(
                    resolve_builtin_ir_bytes(ir).is_some(),
                    "preset `{preset_id}` device `{}` references missing builtin IR `{ir}`",
                    device.name
                );
            }
            if device.kind != DeviceKind::InternalEffect {
                continue;
            }
            for param in &device.params {
                let single = gate_device(&[(param.name.as_str(), param.value)]);
                assert!(
                    device_family_mask(&single) != 0,
                    "preset `{preset_id}` device `{}` has unknown/unmapped param `{}`",
                    device.name,
                    param.name
                );
            }
        }
    }

    #[test]
    fn all_factory_presets_have_zero_unknown_or_unmapped_params() {
        use std::collections::BTreeSet;
        use std::path::Path;

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(yeban_model::preset::FACTORY_PRESETS_DIR);
        let mut seen_ids = BTreeSet::new();
        for entry in std::fs::read_dir(&dir).expect("read assets/presets") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("json")
                || path.file_name().and_then(|n| n.to_str()) == Some("manifest.json")
            {
                continue;
            }
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            let preset = yeban_model::preset::Preset::parse(&bytes)
                .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
            assert_preset_params_all_mapped(&preset.id, &preset);
            seen_ids.insert(preset.id);
        }
        for id in yeban_model::preset::FACTORY_PRESET_IDS {
            assert!(
                seen_ids.contains(id),
                "factory preset `{id}` missing from {}",
                dir.display()
            );
        }
    }

    #[test]
    fn external_wav_ir_path_resolves_and_rejects_traversal() {
        let dir = std::env::temp_dir().join(format!("yeban_ext_ir_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let wav_path = dir.join("hall.wav");
        std::fs::write(&wav_path, b"RIFFtest").expect("write temp wav");

        assert_eq!(
            resolve_external_ir_bytes("hall.wav", Some(&dir)).as_deref(),
            Some(b"RIFFtest".as_slice())
        );
        assert_eq!(
            resolve_external_ir_bytes(wav_path.to_str().unwrap(), None).as_deref(),
            Some(b"RIFFtest".as_slice())
        );
        assert!(resolve_external_ir_bytes("../hall.wav", Some(&dir)).is_none());
        assert!(resolve_external_ir_bytes("ir:plate-vintage", Some(&dir)).is_none());
        assert!(resolve_external_ir_bytes("hall.txt", Some(&dir)).is_none());

        let _ = std::fs::remove_file(&wav_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn builtin_wav_ir_assets_resolve_for_amp_cab_and_convolution() {
        let mut amp_dev = DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            ir_asset: Some("ir:cab-4x12-v30".to_owned()),
            ..Default::default()
        };
        amp_dev.params.push(yeban_model::ParameterValue {
            name: "amp_drive".to_owned(),
            value: 0.65,
            unit: None,
            param_id: None,
        });

        let mut conv_dev = DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            ir_asset: Some("ir:plate-vintage".to_owned()),
            ..Default::default()
        };
        conv_dev.params.push(yeban_model::ParameterValue {
            name: "conv_wet".to_owned(),
            value: 0.35,
            unit: None,
            param_id: None,
        });

        let proj = InsertProjection::from_devices(&[amp_dev, conv_dev], 48_000, 120.0);
        assert_eq!(proj.amp_cab.len(), 1);
        assert_eq!(proj.amp_cab_ir.len(), 1);
        let taps = proj.amp_cab_ir[0].expect("内置 cab-4x12-v30 WAV IR 必须成功烘焙");
        let energy: f32 = taps.iter().map(|v| v * v).sum();
        assert!(
            (energy - 1.0).abs() < 1e-3,
            "箱体 IR 能量应归一化到 1.0: {energy}"
        );

        assert_eq!(proj.convolution.len(), 1);
        assert!(
            proj.convolution[0].ir_frames() > 48_000,
            "内置 plate-vintage IR 应为 >1s 真实尾音"
        );
        assert!(
            proj.convolution[0].ir_r().is_some(),
            "内置 plate-vintage IR 应为立体声"
        );
    }
    #[test]
    fn bake_vocal_rider_automation_points_aligns_ticks_and_clamps_gain() {
        let sr = 48_000u32;
        let half = 12_000usize;
        let mut sig = vec![0.0_f32; half * 2];
        for (i, s) in sig.iter_mut().enumerate() {
            let amp = if i < half { 0.056 } else { 0.56 };
            *s = amp * (core::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin();
        }
        let pts = bake_vocal_rider_automation_points(
            VocalRiderParams {
                target_db: -18.0,
                max_boost_db: 9.0,
                max_cut_db: 9.0,
                gate_db: -42.0,
                speed_ms: 40.0,
                lookahead_ms: 10.0,
                ..VocalRiderParams::DEFAULT
            },
            &sig,
            &sig,
            sr,
            120.0,
            480,
            16,
            0.25,
        );
        assert!(pts.len() >= 4);
        assert!(
            pts.windows(2).all(|w| w[0].tick < w[1].tick),
            "tick 必须严格递增"
        );
        // 0.5 秒 @ 120 BPM / 480 PPQ = 480 ticks（扣除 10ms 前瞻后约 470 ticks）
        let last_tick = pts.last().map(|p| p.tick).unwrap_or(0);
        assert!(
            (460..=485).contains(&last_tick),
            "末尾 tick 应与 0.5s 音乐时长对齐: {last_tick}"
        );
    }
}

#[cfg(test)]
mod deq_upward_threshold_tests {
    use super::StripProjection;

    #[test]
    fn deq_upward_requires_at_least_half() {
        let mut low = StripProjection::default();
        low.apply("deq_upward", 0.001);
        assert!(!low.params.dyn_eq.upward, "0.001 不得把 DEQ 向上动态全开");
        let mut high = StripProjection::default();
        high.apply("deq_upward", 0.5);
        assert!(high.params.dyn_eq.upward);
    }
}
