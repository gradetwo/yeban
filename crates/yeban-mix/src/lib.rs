//! 插入链投影的**唯一实现**（`T-FIX-1546`）。
//!
//! # 为什么住在这里
//!
//! `yeban-engine`（实时）与 `yeban-render`（离线）各自需要把同一条设备链
//! （`&[DeviceDefinition]`）投影成各器件的参数。历史上这两处各写了一份
//! `from_devices` ＋ 四个参数名白名单，漂移只能靠镜像判据兜住（见
//! `crates/yeban-render/src/inserts.rs` 模块头与
//! `crates/yeban-engine/src/insert.rs` 模块头的「副本」登记）。
//!
//! 依赖方向决定了这份共享实现**不能**放进 `yeban-dsp`：投影签名吃
//! `yeban_model::DeviceDefinition`，而 `yeban-model` 已经依赖 `yeban-dsp`
//! （dsp 反向依赖 model 会成环）。因此本 crate 是 **model 级**的：依赖
//! `yeban-model` ＋ `yeban-dsp`，被 engine / render 共同下游引用，谁都不用
//! 反向依赖对方 —— 也就不必给 `yeban-mcp` 新增任何依赖边（依赖方向门照旧绿）。
//!
//! # 边界
//!
//! - 本 crate 只做**构造期投影**：名字 → 字段、逐台串联投影、IR 合成、真实 IR 文件
//!   导入烘焙、参数集。除 `bake_impulse_response` 的一次性文件 I/O 外都是控制线程上的
//!   纯函数；全部 ⛔ 不碰音频线程、不碰运行态。
//! - **运行态与离线调度留在各自 crate**：`yeban-engine` 的快照/池、
//!   `yeban-render` 的 `force_*` 强制实例化与 `RenderPlan`。
//! - 参数名拼写表不在本 crate 复制：strip/reverb/tape/conv 的四个手写 match
//!   从 `yeban-engine` 原样搬来（与 `yeban_dsp::device_param` 的 `SPELLINGS`
//!   逐字等集，由 `device_param_spellings_pinned` 钉住）；delay/sample_delay
//!   以及 render 独有的 limiter/clipper/transient/crusher/noise 直接读 dsp 的
//!   `DeviceParamField`，⛔ 不写第二张表。
//!
//! # 位级纪律
//!
//! IR 合成用同一个 `yeban_dsp::noise::Rng` ＋ `libm::expf`，与原 engine/render
//! 逐字同式 ⇒ 同一组旋钮得到同一条 IR；`ConvolutionPlan` 统一为 engine 那份
//! （带 `silence` / `ir_hash` 运行态字段），render 只用前三个 getter。于是
//! PDC 与离线导出的位级摘要不回归。

#![forbid(unsafe_code)]

use yeban_model::{DeviceDefinition, DeviceKind};

pub use yeban_dsp::channel_strip::ChannelStripParams;
pub use yeban_dsp::clipper::ClipperParams;
pub use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
pub use yeban_dsp::delay::DelayParams;
pub use yeban_dsp::limiter::LimiterParams;
pub use yeban_dsp::modulation::{ModulationKind, ModulationParams};
pub use yeban_dsp::noise_source::NoiseParams;
pub use yeban_dsp::reverb::ReverbParams;
pub use yeban_dsp::sample_delay::SampleDelayParams;
pub use yeban_dsp::shaping::{CrushParams, TransientParams};
pub use yeban_dsp::tape::TapeParams;

use yeban_dsp::device_param::{DelayStageParams, ModulationField, delay_params_from_stage};

/// 参数名拼写表的**唯一事实源**（dsp `device_param`）再导出。
///
/// 历史 `yeban-render/tests/insert_chain.rs` 里逐字冻结的 `STRIP_NAMES` /
/// `DELAY_NAMES` 副本已删除：判据改为直接遍历这里的 `SPELLINGS`，于是
/// "改白名单只改一处"（dsp 表），引擎/渲染/测试同时跟随，不再漂移。
/// 这些名字同时被本模块内部的投影函数使用（同一模块内直接可见）。
pub use yeban_dsp::device_param::{
    ClipperField, ConvolutionField, CrusherField, DelayField, LimiterField, NoiseField,
    ReverbField, SampleDelayField, StripField, TapeField, TransientField,
};
use yeban_dsp::noise::Rng;

mod ir_file;
pub use ir_file::{BakedImpulseResponse, IrImportError, bake_impulse_response};

// ---------------------------------------------------------------------------
// 卷积 IR 合成的常量与函数（原 engine/render 逐字同式）
// ---------------------------------------------------------------------------

const CONV_IR_SAMPLE_RATE_DIVISOR: usize = 10;
const CONV_IR_DEFAULT_DECAY_S: f32 = 0.35;
const CONV_IR_MIN_DECAY_S: f32 = 0.005;
const CONV_IR_MAX_DECAY_S: f32 = 5.0;
const CONV_IR_DEFAULT_SEED: f32 = 1.0;
const CONV_IR_STEREO_SEED_OFFSET: u32 = 0x9E37_79B9;

/// 卷积 IR 帧数 = `采样率 ÷ 10`（至少 1 帧），整数除法 ⇒ 逐位确定。
#[must_use]
pub const fn convolution_ir_frames(sample_rate: u32) -> usize {
    let frames = sample_rate as usize / CONV_IR_SAMPLE_RATE_DIVISOR;
    if frames == 0 { 1 } else { frames }
}

/// 构造期合成一条单声道 IR：白噪声 × 指数衰减包络，再峰值归一化。
/// 与历史 engine/render 的 `synthesise_impulse_response` 逐字同式。
///
/// `pub` 只为让下游的历史确定性判据（engine `insert.rs` 的 IR 引脚）继续能
/// 直接断言这一份实现的逐位行为；⛔ 生产代码只需经 [`convolution_of`] 使用。
#[doc(hidden)]
pub fn synthesise_impulse_response(
    frames: usize,
    decay_s: f32,
    sample_rate: u32,
    seed: u32,
) -> Vec<f32> {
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
///
/// 这是历史 `yeban_engine::insert::ConvolutionPlan` 的原样搬移（含 `silence` /
/// `ir_hash`）。`yeban-render` 只用 `params()` / `ir()` / `ir_r()` 三个 getter，
/// 多出的两个字段对它无害；引擎侧则照旧用它们做「同一条 IR 不重设」判定。
#[derive(Clone, Debug, PartialEq)]
pub struct ConvolutionPlan {
    params: ConvolutionReverbParams,
    ir: Vec<f32>,
    ir_r: Option<Vec<f32>>,
    silence: Vec<f32>,
    ir_hash: u64,
}

impl ConvolutionPlan {
    #[must_use]
    pub const fn params(&self) -> ConvolutionReverbParams {
        self.params
    }
    #[must_use]
    pub fn ir(&self) -> &[f32] {
        &self.ir
    }
    #[must_use]
    pub fn ir_r(&self) -> Option<&[f32]> {
        self.ir_r.as_deref()
    }
    #[must_use]
    pub fn silence(&self) -> &[f32] {
        &self.silence
    }
    #[must_use]
    pub const fn ir_hash(&self) -> u64 {
        self.ir_hash
    }
    #[must_use]
    pub fn ir_frames(&self) -> usize {
        self.ir.len()
    }
}

// ---------------------------------------------------------------------------
// 投影结果
// ---------------------------------------------------------------------------

/// 一条设备链投影出的全部器件参数（构造期、纯数据）。
///
/// 前六件与历史 `yeban_engine::insert::InsertParams` 同字段；后五件是
/// `yeban-render` 离线链独有的器件。两侧都从这里取自己需要的字段，
/// ⛔ 不再各自写一份 `from_devices`。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct InsertProjection {
    pub strip: Vec<ChannelStripParams>,
    pub saturation: Vec<TapeParams>,
    pub reverb: Vec<ReverbParams>,
    pub convolution: Vec<ConvolutionPlan>,
    pub delay: Vec<DelayParams>,
    pub sample_delay: Vec<SampleDelayParams>,
    pub limiter: Vec<LimiterParams>,
    pub clipper: Vec<ClipperParams>,
    pub transient: Vec<TransientParams>,
    pub crusher: Vec<CrushParams>,
    pub noise: Vec<NoiseParams>,
    pub modulation: Vec<ModulationParams>,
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
            sample_delay: Vec::new(),
            limiter: Vec::new(),
            clipper: Vec::new(),
            transient: Vec::new(),
            crusher: Vec::new(),
            noise: Vec::new(),
            modulation: Vec::new(),
        }
    }

    /// 唯一投影入口：从模型层设备链投影出全部器件参数（**构造期**）。
    ///
    /// 规则（与历史两侧逐条一致）：
    /// 1. 只看**非旁通**的 [`DeviceKind::InternalEffect`]；
    /// 2. 每件器件按设备链顺序取**全部**含该件已识别参数名的设备，逐台串联执行
    ///    （[T-FIX-2006378]；旧口径“只取第一个”已废止，见 WIN-VAL-128）；
    /// 3. 未出现的字段保持 dsp 器件默认值；
    /// 4. 同名参数**后者胜**；参数名大小写不敏感；
    /// 5. 没写旋钮的级不执行（`eq_enabled` 等显式写值优先）；
    /// 6. `sample_rate` 只在卷积那一支用于 IR 帧数；`bpm` 只在延迟那一支用于
    ///    音符同步换算（同步关或 `bpm` 非法时保留写值）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition], sample_rate: u32, bpm: f64) -> Self {
        // [T-FIX-2006378] 每族按设备链顺序取全部来源设备，逐台串联执行；
        // 旧口径“每族只取第一台”会静默丢弃后续同族设备（WIN-VAL-128）。
        let mut strip = Vec::new();
        let mut saturation = Vec::new();
        let mut reverb = Vec::new();
        let mut convolution = Vec::new();
        let mut delay = Vec::new();
        let mut sample_delay = Vec::new();
        let mut limiter = Vec::new();
        let mut clipper = Vec::new();
        let mut transient = Vec::new();
        let mut crusher = Vec::new();
        let mut noise = Vec::new();
        let mut modulation = Vec::new();
        for device in devices {
            if device.bypassed || device.kind != DeviceKind::InternalEffect {
                continue;
            }
            if let Some(params) = strip_of(device) {
                strip.push(params.sanitised());
            }
            if let Some(params) = tape_of(device) {
                saturation.push(params);
            }
            if let Some(params) = reverb_of(device) {
                reverb.push(params);
            }
            if let Some(params) = convolution_of(device, sample_rate) {
                convolution.push(params);
            }
            if let Some(params) = delay_of(device, bpm) {
                delay.push(params);
            }
            if let Some(params) = sample_delay_of(device) {
                sample_delay.push(params);
            }
            if let Some(params) = limiter_of(device) {
                limiter.push(params.sanitised());
            }
            if let Some(params) = clipper_of(device) {
                clipper.push(params.sanitised());
            }
            if let Some(params) = transient_of(device) {
                transient.push(params.sanitised());
            }
            if let Some(params) = crusher_of(device) {
                crusher.push(params.sanitised());
            }
            if let Some(params) = noise_of(device) {
                noise.push(params.sanitised());
            }
            if let Some(params) = modulation_of(device) {
                modulation.push(params.sanitised());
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
            transient,
            crusher,
            noise,
            modulation,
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
            && self.noise.is_empty()
            && self.modulation.is_empty()
    }
}

// ---------------------------------------------------------------------------
// 单设备投影（供 from_devices 与各 source_* 入口共用，⛔ 唯一定义）
// ---------------------------------------------------------------------------

/// 布尔参数取值口径：非零即真（与两侧历史 `flag` 同式）。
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
    high_gain: Option<f32>,
    high_freq: Option<f32>,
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
            "strip_width" | "channel_width" => self.params.width = value,
            "mono_below_hz" | "mono_maker_hz" => self.params.mono_below_hz = value,
            "ms_mid_gain_db" | "ms_mid_gain" => self.params.ms_mid_gain_db = value,
            "ms_mid_freq_hz" | "ms_mid_freq" => self.params.ms_mid_freq_hz = value,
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
        if let Some(value) = self.eq.high_gain {
            eq.high_gain = value;
        }
        if let Some(value) = self.eq.high_freq {
            eq.high_freq = value;
        }
        params.eq_enabled = self.eq_enabled.unwrap_or(self.eq.seen);
        params.filter_enabled = self.filter_enabled.unwrap_or(self.filter_seen);
        params.compressor_enabled = self.compressor_enabled.unwrap_or(self.compressor_seen);
        Some(params)
    }
}

/// 单台设备 → 通道条参数（`None` = 一个已识别名字都没有）。
///
/// ⚠ 纯投影：⛔ 不检查 `bypassed`/`kind`（调用方 [`strip_source_index`] 与
/// `InsertProjection::from_devices` 循环负责过滤），与历史两侧 `strip_of` 同式。
#[must_use]
pub fn strip_of(device: &DeviceDefinition) -> Option<ChannelStripParams> {
    let mut resolved = StripProjection::default();
    for param in &device.params {
        resolved.apply(&param.name.to_ascii_lowercase(), param.value);
    }
    resolved.into_params()
}

/// 设备链里通道条来源的下标（`None` = 整条链没有通道条来源）。
/// 与历史 `yeban_engine::insert::strip_source_index` 逐字同式。
#[must_use]
pub fn strip_source_index(devices: &[DeviceDefinition]) -> Option<usize> {
    devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && strip_of(device).is_some()
    })
}

// --- reverb / tape / conv / delay / sample_delay：直接读 dsp 拼写表 ---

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

/// 单台设备 → 卷积的投影中间态：`(标量参数, IR 衰减秒, IR 种子, 立体声开关)`。
#[must_use]
pub fn convolution_projection(
    device: &DeviceDefinition,
) -> Option<(ConvolutionReverbParams, f32, u32, bool)> {
    let mut params = ConvolutionReverbParams::default();
    let mut decay_s = CONV_IR_DEFAULT_DECAY_S;
    let mut seed = CONV_IR_DEFAULT_SEED as u32;
    let mut stereo = false;
    let mut seen = false;
    for param in &device.params {
        let name = param.name.to_ascii_lowercase();
        let value = param.value;
        if let Some(field) = ConvolutionField::from_name(&name) {
            field.store(&mut params, value);
            seen = true;
            continue;
        }
        match name.as_str() {
            "conv_ir_decay_s" | "conv_ir_decay" => {
                decay_s = value;
                seen = true;
            }
            "conv_ir_seed" => {
                seed = value as u32;
                seen = true;
            }
            "conv_ir_stereo" => {
                stereo = value != 0.0;
                seen = true;
            }
            _ => {}
        }
    }
    if seen {
        Some((params, decay_s, seed, stereo))
    } else {
        None
    }
}

/// 单台设备 → 卷积计划（含快照运行态字段）。
#[must_use]
pub fn convolution_of(device: &DeviceDefinition, sample_rate: u32) -> Option<ConvolutionPlan> {
    let (params, decay_s, seed, stereo) = convolution_projection(device)?;
    let decay_s = if decay_s.is_finite() {
        decay_s.clamp(CONV_IR_MIN_DECAY_S, CONV_IR_MAX_DECAY_S)
    } else {
        CONV_IR_DEFAULT_DECAY_S
    };
    let frames = convolution_ir_frames(sample_rate);
    let ir = synthesise_impulse_response(frames, decay_s, sample_rate, seed);
    let ir_r = stereo.then(|| {
        synthesise_impulse_response(
            frames,
            decay_s,
            sample_rate,
            seed.wrapping_add(CONV_IR_STEREO_SEED_OFFSET),
        )
    });
    let ir_hash = match &ir_r {
        Some(right) => ir_fingerprint_two(&ir, right),
        None => ir_fingerprint(&ir),
    };
    let silence = vec![0.0f32; frames];
    Some(ConvolutionPlan {
        params,
        ir,
        ir_r,
        silence,
        ir_hash,
    })
}

/// 单台设备 + 已烘焙的真实 IR → 既有卷积计划。
///
/// 标量参数仍来自设备的 `ConvolutionField` / `conv_ir_*` 投影；IR 帧数据改由
/// [`BakedImpulseResponse`] 提供（单声道文件 `ir_r = None`，立体声文件两路都带）。
/// `conv_ir_stereo` 只影响合成 IR，对真实文件不伪造第二路。
#[must_use]
pub fn convolution_of_baked(
    device: &DeviceDefinition,
    ir: &BakedImpulseResponse,
) -> Option<ConvolutionPlan> {
    let (params, _, _, _) = convolution_projection(device)?;
    let frames = ir.frames();
    if frames == 0 {
        return None;
    }
    Some(ConvolutionPlan {
        params,
        ir: ir.left().to_vec(),
        ir_r: ir.right().map(<[f32]>::to_vec),
        silence: vec![0.0f32; frames],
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
///
/// 参数名按族前缀区分：`chorus_*` / `flanger_*` / `vibrato_*`。同一前缀下接受
/// `rate_hz`／`rate`、`depth_ms`／`depth`、`delay_ms`／`delay`、`feedback`／`fb`、
/// `mix`／`wet`、`stereo_phase`／`phase`；大小写不敏感，同名后者胜。
/// 一台设备同时写两个族的前缀时，按设备参数出现顺序**第一个族**胜（不混参数）。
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
            // 另一族的前缀混在同一台设备上：不把参数搬到当前族。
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

#[cfg(test)]
mod modulation_projection_tests {
    use super::*;
    use yeban_model::{EntityId, ParameterValue};

    fn device(params: &[(&str, f32)]) -> DeviceDefinition {
        DeviceDefinition {
            id: EntityId::new(),
            name: "Mod".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: params
                .iter()
                .map(|(name, value)| ParameterValue {
                    name: (*name).to_owned(),
                    value: *value,
                    unit: None,
                })
                .collect(),
            latency_samples: 0,
            plugin: None,
        }
    }

    #[test]
    fn chorus_flanger_vibrato_project_and_keep_family_defaults() {
        let chorus = modulation_of(&device(&[
            ("chorus_rate", 0.7),
            ("chorus_depth_ms", 6.0),
            ("chorus_mix", 0.35),
        ]))
        .expect("chorus");
        assert_eq!(chorus.kind, ModulationKind::Chorus);
        assert_eq!(chorus.rate_hz.to_bits(), 0.7f32.to_bits());
        assert_eq!(chorus.depth_ms.to_bits(), 6.0f32.to_bits());
        assert_eq!(chorus.mix.to_bits(), 0.35f32.to_bits());
        assert_eq!(
            chorus.delay_ms.to_bits(),
            ModulationParams::for_kind(ModulationKind::Chorus)
                .delay_ms
                .to_bits()
        );

        let flanger = modulation_of(&device(&[
            ("FLANGER_RATE_HZ", 0.25),
            ("flanger_feedback", 0.6),
            ("flanger_wet", 0.5),
        ]))
        .expect("flanger");
        assert_eq!(flanger.kind, ModulationKind::Flanger);
        assert_eq!(flanger.rate_hz.to_bits(), 0.25f32.to_bits());
        assert_eq!(flanger.feedback.to_bits(), 0.6f32.to_bits());
        assert_eq!(flanger.mix.to_bits(), 0.5f32.to_bits());

        let vibrato = modulation_of(&device(&[("vibrato_rate", 4.0), ("vibrato_depth", 3.0)]))
            .expect("vibrato");
        assert_eq!(vibrato.kind, ModulationKind::Vibrato);
        assert_eq!(vibrato.mix.to_bits(), 1.0f32.to_bits());
    }

    #[test]
    fn bypassed_non_internal_and_unknown_names_do_not_project() {
        assert!(modulation_of(&device(&[("chorus_rate", 1.0)])).is_some());
        let mut bypassed = device(&[("chorus_rate", 1.0)]);
        bypassed.bypassed = true;
        assert!(
            InsertProjection::from_devices(&[bypassed], 48_000, 120.0)
                .modulation
                .is_empty()
        );
        let mut instrument = device(&[("chorus_rate", 1.0)]);
        instrument.kind = DeviceKind::InternalInstrument;
        assert!(
            InsertProjection::from_devices(&[instrument], 48_000, 120.0)
                .modulation
                .is_empty()
        );
        assert!(modulation_of(&device(&[("delay_time_s", 0.2)])).is_none());
    }
}
