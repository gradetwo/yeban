//! **每轨插入链**的离线投影与运行态：[通道条（增益 → EQ → 低通）] ＋ [调制（合唱/镶边/颤音）] ＋ [磁带饱和] ＋ [Freeverb] ＋ [卷积混响] ＋ [乒乓延迟]。

pub use yeban_mix::resolve_external_ir_bytes;

use std::collections::{BTreeMap, BTreeSet};

use yeban_dsp::amp_cab::{AmpCab, AmpCabParams};
use yeban_dsp::channel_strip::{ChannelStrip, ChannelStripParams, MONO_BELOW_BYPASS_HZ};
use yeban_dsp::clipper::{Clipper, ClipperParams};
use yeban_dsp::comb::{CombFilter, CombParams};
use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
use yeban_dsp::deesser::{DeEsser, DeEsserParams};
use yeban_dsp::delay::{Delay, DelayParams};
use yeban_dsp::exciter::{Exciter, ExciterParams};
use yeban_dsp::gate::{NoiseGate, NoiseGateParams};
use yeban_dsp::limiter::{InsertLimiter, LimiterParams};
use yeban_dsp::modulation::{Modulation, ModulationParams};
use yeban_dsp::multiband_comp::{MultibandComp, MultibandCompParams};
use yeban_dsp::noise_source::{NoiseParams, NoiseSource};
use yeban_dsp::oversample::OS_TAPS;
use yeban_dsp::reverb::{Reverb, ReverbParams};
use yeban_dsp::sample_delay::{SampleDelay, SampleDelayParams};
use yeban_dsp::shaping::{BitCrusher, CrushParams, EqParams, TransientParams, TransientShaper};
use yeban_dsp::tape::{TapeParams, TapeSaturation};
use yeban_dsp::vocal_rider::{VocalRider, VocalRiderParams};
use yeban_dsp::vocal_shifter::{VocalShifter, VocalShifterParams};
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, TrackV3, YebanProjectV1};

pub use yeban_mix::CANONICAL_INSERT_STAGES;
pub use yeban_mix::ConvolutionPlan;
pub use yeban_mix::InsertStage;
pub use yeban_mix::convolution_ir_frames;
/// T-FIX-2016253：通道条参数名识别（`StripField::SPELLINGS` 唯一名字表），
/// 供分轨回执的被忽略通道条清单复用。
pub use yeban_mix::strip_param_names;

/// 一条轨的**插入链投影**（通道条、调制、瞬态塑形、磁带、比特碾碎、削波、Freeverb、
#[derive(Clone, Debug, PartialEq)]
pub struct InsertChain {
    /// 通道条参数（增益 / EQ / 滤波 / 压缩）；空 = 没有通道条来源。
    strip: Vec<ChannelStripParams>,
    /// 磁带饱和参数；空 = 本轨没有磁带饱和。
    saturation: Vec<TapeParams>,
    /// Freeverb 参数；空 = 本轨没有混响。
    reverb: Vec<ReverbParams>,
    /// 卷积混响计划；空 = 本轨没有卷积混响。
    convolution: Vec<ConvolutionPlan>,
    /// 乒乓延迟参数（音符同步已在投影期按工程 `bpm` 换算成 `time_s`）；
    delay: Vec<DelayParams>,
    /// 与 `delay` 一一对应的延迟阶段参数（供块边界按 tempo map 重算 sync 时间）。
    delay_stages: Vec<DelayStageParams>,
    /// 采样延迟参数（手动相位对齐第一层）；空 = 本轨没有采样延迟。
    sample_delay: Vec<SampleDelayParams>,
    /// 调制效果参数（合唱 / 镶边 / 颤音）；空 = 本轨没有调制效果。
    modulation: Vec<ModulationParams>,
    /// 插入式限制器参数；空 = 本轨没有限制器。
    limiter: Vec<LimiterParams>,
    /// 软削波器参数；空 = 本轨没有削波器（C-1）。
    clipper: Vec<ClipperParams>,
    /// 噪声门／扩展器／侧链闪避器参数列表（空 = 无噪声门）。
    gate: Vec<NoiseGateParams>,
    /// 瞬态塑形参数；空 = 本轨没有瞬态塑形（D3 接线）。
    transient: Vec<TransientParams>,
    /// 比特碾碎参数；空 = 本轨没有比特碾碎（D4 接线）。
    crusher: Vec<CrushParams>,
    /// 反馈梳状滤波器参数；空 = 本轨没有梳状滤波器。
    comb: Vec<CombParams>,
    /// 噪声源参数；空 = 本轨没有噪声源（D5 新器件）。
    noise: Vec<NoiseParams>,
    /// 吉他箱头 + 经典箱体 IR 参数。
    amp_cab: Vec<AmpCabParams>,
    amp_cab_ir: Vec<Option<[f32; yeban_dsp::amp_cab::CAB_IR_TAPS]>>,
    /// 三段 Linkwitz-Riley 多段压缩参数。
    multiband_comp: Vec<MultibandCompParams>,
    /// 专属人声齿音消除器参数。
    deesser: Vec<DeEsserParams>,
    /// 前瞻式自动人声电平骑乘器参数。
    vocal_rider: Vec<VocalRiderParams>,
    /// 实时共振峰移调器参数。
    vocal_shifter: Vec<VocalShifterParams>,
    exciter: Vec<ExciterParams>,
    /// 内部设备**声明延迟**（帧，按设备链顺序逐台一条）：声明值计入 PDC 账
    /// （`track_latencies`），但空参数内部效果器本身不延迟信号；离线链必须
    /// 把声明实现为链尾延迟线，否则 PDC 的 onset trim 会把音乐开头裁掉
    /// （ISS-MYA8UWM3-45E6AC）。外部设备声明由宿主插件自身实现，不在此列。
    declared_latency: Vec<u32>,
    /// **编译期强制实例化通道条**（任务单 `#266`）。
    force_strip: bool,
    /// **编译期强制实例化磁带饱和**（`ADR-0062`）。与 [`Self::force_reverb`] 同理：
    force_saturation: bool,
    /// **编译期强制实例化 Freeverb**（`#293`）。
    force_reverb: bool,
    /// **编译期强制实例化卷积混响**（`#293`）。与 [`Self::force_reverb`] 同理：
    force_convolution: bool,
    /// **编译期强制实例化乒乓延迟**（与 `#293` 同理）：静态 `delay_mix: 0`
    force_delay: bool,
    /// **编译期强制实例化限制器**（与 `#293` 同理）：一条非恒等的限制器泳道
    force_limiter: bool,
    /// **编译期强制实例化削波器**（与 `#293` 同理）：静态 `clipper_mix: 0`
    force_clipper: bool,
    /// **编译期强制实例化瞬态塑形**（与 `#293` 同理）：静态参数恒等
    force_transient: bool,
    /// **编译期强制实例化比特碾碎**（与 `#293` 同理）：碾碎投影为 `Some`
    force_crusher: bool,
    /// **编译期强制实例化噪声源**（与 `#293` 同理）：静态参数恒等
    force_noise: bool,
    /// **编译期强制实例化采样延迟**（与 `#293` 同理）：静态参数恒等
    force_sample_delay: bool,
    /// **编译期强制实例化箱头箱体**（静态 `amp_mix = 0` 可由自动化拉起）。
    force_amp_cab: bool,
    /// **编译期强制实例化三段多段压缩**（静态 `mb_mix = 0` 可由自动化拉起）。
    force_multiband_comp: bool,
    /// **编译期强制实例化齿音消除器**（静态参数可由自动化拉起）。
    force_deesser: bool,
    /// **编译期强制实例化自动人声骑乘**（静态 `vocal_rider_mix = 0` 可由自动化拉起）。
    force_vocal_rider: bool,
    /// **编译期强制实例化实时共振峰移调**（静态 `vocal_shifter_mix = 0` 可由自动化拉起）。
    force_vocal_shifter: bool,
    /// **编译期强制实例化激励器**（静态 `exc_mix = 0` 可由自动化拉起）。
    force_exciter: bool,
    /// **编译期强制实例化噪声门**（静态参数可由自动化拉起）。
    force_gate: bool,
    /// **编译期强制实例化梳状滤波器**（静态参数可由自动化拉起）。
    /// **编译期强制实例化梳状滤波器**。
    force_comb: bool,
    /// **编译期强制实例化调制效果**（静态 `mix = 0` 可由自动化拉起）[P1-9]。
    force_modulation: bool,
    /// 按设备链声明顺序投影出的执行顺序。
    stage_order: [InsertStage; 20],
}

impl InsertChain {
    /// **空链**：本轨没有可执行的插入器件。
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
            modulation: Vec::new(),
            limiter: Vec::new(),
            clipper: Vec::new(),
            gate: Vec::new(),
            transient: Vec::new(),
            crusher: Vec::new(),
            comb: Vec::new(),
            noise: Vec::new(),
            amp_cab: Vec::new(),
            amp_cab_ir: Vec::new(),
            multiband_comp: Vec::new(),
            deesser: Vec::new(),
            vocal_rider: Vec::new(),
            vocal_shifter: Vec::new(),
            exciter: Vec::new(),
            declared_latency: Vec::new(),
            force_strip: false,
            force_saturation: false,
            force_reverb: false,
            force_convolution: false,
            force_delay: false,
            force_limiter: false,
            force_clipper: false,
            force_transient: false,
            force_crusher: false,
            force_noise: false,
            force_sample_delay: false,
            force_amp_cab: false,
            force_multiband_comp: false,
            force_deesser: false,
            force_vocal_rider: false,
            force_vocal_shifter: false,
            force_exciter: false,
            force_gate: false,
            force_comb: false,
            force_modulation: false,
            stage_order: CANONICAL_INSERT_STAGES,
        }
    }

    /// 从模型层的设备链投影（**构造期**，允许分配：卷积的 IR 在这里合成）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition], sample_rate: u32, bpm: f64) -> Self {
        Self::from_devices_with_ir(devices, sample_rate, bpm, &|_| None)
    }

    /// 带真实 IR 解析的投影（P1 真实 IR）：`ir_resolver(hash) -> WAV/AIFF 字节`。
    #[must_use]
    pub fn from_devices_with_ir(
        devices: &[DeviceDefinition],
        sample_rate: u32,
        bpm: f64,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Self {
        let p = yeban_mix::InsertProjection::from_devices_with_ir(
            devices,
            sample_rate,
            bpm,
            ir_resolver,
        );
        Self {
            strip: p.strip,
            saturation: p.saturation,
            reverb: p.reverb,
            convolution: p.convolution,
            delay: p.delay,
            delay_stages: p.delay_stages,
            sample_delay: p.sample_delay,
            modulation: p.modulation,
            limiter: p.limiter,
            clipper: p.clipper,
            gate: p.gate,
            transient: p.transient,
            crusher: p.crusher,
            comb: p.comb,
            noise: p.noise,
            amp_cab: p.amp_cab,
            amp_cab_ir: p.amp_cab_ir,
            multiband_comp: p.multiband_comp,
            deesser: p.deesser,
            vocal_rider: p.vocal_rider,
            vocal_shifter: p.vocal_shifter,
            exciter: p.exciter,
            declared_latency: devices
                .iter()
                .filter(|device| {
                    !device.bypassed
                        && matches!(
                            device.kind,
                            DeviceKind::InternalEffect | DeviceKind::InternalInstrument
                        )
                        && device.latency_samples > 0
                })
                .map(|device| device.latency_samples)
                .collect(),
            force_strip: false,
            force_saturation: false,
            force_reverb: false,
            force_convolution: false,
            force_delay: false,
            force_limiter: false,
            force_clipper: false,
            force_transient: false,
            force_crusher: false,
            force_noise: false,
            force_sample_delay: false,
            force_amp_cab: false,
            force_multiband_comp: false,
            force_deesser: false,
            force_vocal_rider: false,
            force_vocal_shifter: false,
            force_exciter: false,
            force_gate: false,
            force_comb: false,
            force_modulation: false,
            stage_order: p.stage_order,
        }
    }

    /// 置"强制实例化通道条"位（任务单 `#266`；见模块头 §3.1）。
    #[must_use]
    pub const fn with_forced_strip(mut self, force: bool) -> Self {
        self.force_strip = force;
        self
    }

    /// 置"强制实例化磁带饱和"位（`ADR-0062`）。见 [`Self::force_saturation`]。
    #[must_use]
    pub const fn with_forced_saturation(mut self, force: bool) -> Self {
        self.force_saturation = force;
        self
    }

    /// 置"强制实例化 Freeverb"位（任务单 `#293`）。见 [`Self::force_reverb`]。
    #[must_use]
    pub const fn with_forced_reverb(mut self, force: bool) -> Self {
        self.force_reverb = force;
        self
    }

    /// 置"强制实例化卷积混响"位（任务单 `#293`）。见 [`Self::force_convolution`]。
    #[must_use]
    pub const fn with_forced_convolution(mut self, force: bool) -> Self {
        self.force_convolution = force;
        self
    }

    /// 置"强制实例化乒乓延迟"位（与 `#293` 同理）。见 [`Self::force_delay`]。
    #[must_use]
    pub const fn with_forced_delay(mut self, force: bool) -> Self {
        self.force_delay = force;
        self
    }

    /// 本链是否被编译期强制实例化了通道条（读数用）。
    #[must_use]
    pub const fn is_forced_strip(&self) -> bool {
        self.force_strip
    }

    /// 本链是否被编译期强制实例化了磁带饱和（读数用）。
    #[must_use]
    pub const fn is_forced_saturation(&self) -> bool {
        self.force_saturation
    }

    /// 本链是否被编译期强制实例化了 Freeverb（读数用）。
    #[must_use]
    pub const fn is_forced_reverb(&self) -> bool {
        self.force_reverb
    }

    /// 本链是否被编译期强制实例化了卷积混响（读数用）。
    #[must_use]
    pub const fn is_forced_convolution(&self) -> bool {
        self.force_convolution
    }

    /// 本链是否被编译期强制实例化了乒乓延迟（读数用）。
    #[must_use]
    pub const fn is_forced_delay(&self) -> bool {
        self.force_delay
    }

    /// 置"强制实例化限制器"位（与 `#293` 同理）。见 [`Self::force_limiter`]。
    #[must_use]
    pub const fn with_forced_limiter(mut self, force: bool) -> Self {
        self.force_limiter = force;
        self
    }

    /// 本链是否被编译期强制实例化了限制器（读数用）。
    #[must_use]
    pub const fn is_forced_limiter(&self) -> bool {
        self.force_limiter
    }

    /// 本链的插入式限制器参数（读数用；按设备链顺序）。
    #[must_use]
    pub fn limiter(&self) -> &[LimiterParams] {
        &self.limiter
    }

    /// 置"强制实例化削波器"位（与 `#293` 同理）。见 [`Self::force_clipper`]。
    #[must_use]
    pub const fn with_forced_clipper(mut self, force: bool) -> Self {
        self.force_clipper = force;
        self
    }

    /// 本链是否被编译期强制实例化了削波器（读数用）。
    #[must_use]
    pub const fn is_forced_clipper(&self) -> bool {
        self.force_clipper
    }

    /// 本链的软削波器参数（读数用；按设备链顺序）。
    #[must_use]
    pub fn clipper(&self) -> &[ClipperParams] {
        &self.clipper
    }

    /// 吉他箱头 + 经典箱体 IR 参数。
    #[must_use]
    pub fn amp_cab(&self) -> &[AmpCabParams] {
        &self.amp_cab
    }

    /// 三段多段压缩参数。
    #[must_use]
    pub fn multiband_comp(&self) -> &[MultibandCompParams] {
        &self.multiband_comp
    }

    /// 专属齿音消除器参数。
    #[must_use]
    pub fn deesser(&self) -> &[DeEsserParams] {
        &self.deesser
    }

    /// 本链投影出的噪声门／侧链闪避器参数。
    #[must_use]
    pub fn gate(&self) -> &[NoiseGateParams] {
        &self.gate
    }

    /// 置"强制实例化瞬态塑形"位（与 `#293` 同理）。见 [`Self::force_transient`]。
    #[must_use]
    pub const fn with_forced_transient(mut self, force: bool) -> Self {
        self.force_transient = force;
        self
    }

    /// 本链是否被编译期强制实例化了瞬态塑形（读数用）。
    #[must_use]
    pub const fn is_forced_transient(&self) -> bool {
        self.force_transient
    }

    /// 本链的瞬态塑形参数（读数用；已 sanitised；按设备链顺序）。
    #[must_use]
    pub fn transient(&self) -> &[TransientParams] {
        &self.transient
    }

    /// 置"强制实例化比特碾碎"位（与 `#293` 同理）。见 [`Self::force_crusher`]。
    #[must_use]
    pub const fn with_forced_crusher(mut self, force: bool) -> Self {
        self.force_crusher = force;
        self
    }

    /// 本链是否被编译期强制实例化了比特碾碎（读数用）。
    #[must_use]
    pub const fn is_forced_crusher(&self) -> bool {
        self.force_crusher
    }

    /// 本链的比特碾碎参数（读数用；已 sanitised；按设备链顺序）。
    #[must_use]
    pub fn crusher(&self) -> &[CrushParams] {
        &self.crusher
    }

    /// 本链的反馈梳状滤波器参数（读数用；已 sanitised；按设备链顺序）。
    #[must_use]
    pub fn comb(&self) -> &[CombParams] {
        &self.comb
    }

    /// 置"强制实例化噪声源"位（与 `#293` 同理）。见 [`Self::force_noise`]。
    #[must_use]
    pub const fn with_forced_noise(mut self, force: bool) -> Self {
        self.force_noise = force;
        self
    }

    /// 本链是否被编译期强制实例化了噪声源（读数用）。
    #[must_use]
    pub const fn is_forced_noise(&self) -> bool {
        self.force_noise
    }

    /// 本链的噪声源参数（读数用；已 sanitised；按设备链顺序）。
    #[must_use]
    pub fn noise(&self) -> &[NoiseParams] {
        &self.noise
    }

    /// 置"强制实例化采样延迟"位（与 `#293` 同理）。见 [`Self::force_sample_delay`]。
    #[must_use]
    pub const fn with_forced_sample_delay(mut self, force: bool) -> Self {
        self.force_sample_delay = force;
        self
    }

    /// 本链是否被编译期强制实例化了采样延迟（读数用）。
    #[must_use]
    pub const fn is_forced_sample_delay(&self) -> bool {
        self.force_sample_delay
    }

    /// 置"强制实例化箱头箱体"位。
    #[must_use]
    pub const fn with_forced_amp_cab(mut self, force: bool) -> Self {
        self.force_amp_cab = force;
        self
    }

    /// 置"强制实例化三段多段压缩"位。
    #[must_use]
    pub const fn with_forced_multiband_comp(mut self, force: bool) -> Self {
        self.force_multiband_comp = force;
        self
    }

    /// 置"强制实例化齿音消除器"位。
    #[must_use]
    pub const fn with_forced_deesser(mut self, force: bool) -> Self {
        self.force_deesser = force;
        self
    }

    /// 置"强制实例化自动人声骑乘"位。
    #[must_use]
    pub const fn with_forced_vocal_rider(mut self, force: bool) -> Self {
        self.force_vocal_rider = force;
        self
    }

    /// 置"强制实例化实时共振峰移调"位。
    #[must_use]
    pub const fn with_forced_vocal_shifter(mut self, force: bool) -> Self {
        self.force_vocal_shifter = force;
        self
    }

    /// 强制实例化独立带通谐波激励器。
    #[must_use]
    pub const fn with_forced_exciter(mut self, force: bool) -> Self {
        self.force_exciter = force;
        self
    }

    /// 置「强制实例化噪声门」位。
    #[must_use]
    pub const fn with_forced_gate(mut self, force: bool) -> Self {
        self.force_gate = force;
        self
    }

    /// 本链是否被强制实例化了噪声门。
    #[must_use]
    pub const fn is_forced_gate(&self) -> bool {
        self.force_gate
    }

    /// 置「强制实例化梳状滤波器」位。
    #[must_use]
    pub const fn with_forced_comb(mut self, force: bool) -> Self {
        self.force_comb = force;
        self
    }

    /// 本链是否被强制实例化了梳状滤波器。
    #[must_use]
    pub const fn is_forced_comb(&self) -> bool {
        self.force_comb
    }

    /// 置「强制实例化调制效果」位 [P1-9]。
    #[must_use]
    pub const fn with_forced_modulation(mut self, force: bool) -> Self {
        self.force_modulation = force;
        self
    }

    /// 本链是否被强制实例化了调制效果 [P1-9]。
    #[must_use]
    pub const fn is_forced_modulation(&self) -> bool {
        self.force_modulation
    }

    /// 本链是否为空（没有任何**离线会执行**的器件）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.effective_strip().is_empty()
            && self.saturation.is_empty()
            && self.reverb.is_empty()
            && self.convolution.is_empty()
            && self.delay.is_empty()
            && self.sample_delay.is_empty()
            && self.modulation.is_empty()
            && self.limiter.is_empty()
            && self.clipper.is_empty()
            && self.gate.is_empty()
            && self.transient.is_empty()
            && self.crusher.is_empty()
            && self.comb.is_empty()
            && self.noise.is_empty()
            && self.amp_cab.is_empty()
            && self.multiband_comp.is_empty()
            && self.deesser.is_empty()
            && self.vocal_rider.is_empty()
            && self.vocal_shifter.is_empty()
            && self.exciter.is_empty()
            && self.declared_latency.is_empty()
    }

    /// 本链内部设备声明延迟总和（帧；运行态以链尾延迟线实现）。
    #[must_use]
    pub fn declared_latency_frames(&self) -> u32 {
        self.declared_latency
            .iter()
            .fold(0u32, |total, frames| total.saturating_add(*frames))
    }

    /// 本链的**静态投影**是否会执行**压缩级**（读数用；⛔ 不是生产判据）。
    #[must_use]
    pub fn compresses_statically(&self) -> bool {
        self.effective_strip()
            .iter()
            .any(|params| params.compressor_enabled)
            || self.multiband_comp.iter().any(|params| params.is_active())
            || !self.gate.is_empty()
    }

    /// 投影出来的通道条参数（判据用：把"将要交给器件的那个数"变成可读的；按设备链顺序）。
    #[must_use]
    pub fn strip(&self) -> &[ChannelStripParams] {
        &self.strip
    }

    /// 实际会交给运行态的通道条参数：`compressor_enabled` **照投影执行**，
    fn effective_strip(&self) -> Vec<ChannelStripParams> {
        if self.force_strip && self.strip.is_empty() {
            return vec![forced_identity_strip()];
        }
        let mut out: Vec<ChannelStripParams> = self
            .strip
            .iter()
            .copied()
            .filter(|params| !Self::strip_is_transparent(params))
            .collect();
        if self.force_strip
            && out.is_empty()
            && let Some(first) = self.strip.first().copied()
        {
            out.push(first);
        }
        out
    }

    /// 一台通道条**是否完全透明**（＝跑与不跑逐位相同 ⇒ 可以不建级）。
    fn strip_is_transparent(params: &ChannelStripParams) -> bool {
        params.input_gain_db == 0.0
            && params.output_gain_db == 0.0
            && !params.eq_enabled
            && !params.filter_enabled
            && !params.compressor_enabled
            && params.hpf.is_bypassed()
            && params.dyn_eq.is_bypassed()
            && params.width == 1.0
            && params.mono_below_hz == MONO_BELOW_BYPASS_HZ
            && params.ms_mid_gain_db == 0.0
    }

    /// 投影出来的 EQ 参数（判据用；取首台启用了 EQ 级的通道条；都没有时为 `None`）。
    #[must_use]
    pub fn eq(&self) -> Option<EqParams> {
        self.strip
            .iter()
            .find(|params| params.eq_enabled)
            .map(|params| params.eq)
    }

    /// 投影出来的磁带饱和参数（判据用；未 sanitised，器件 `set_params` 再钳制；按设备链顺序）。
    #[must_use]
    pub fn saturation(&self) -> &[TapeParams] {
        &self.saturation
    }

    /// 投影出来的混响参数（判据用；按设备链顺序）。
    #[must_use]
    pub fn reverb(&self) -> &[ReverbParams] {
        &self.reverb
    }

    /// 投影出来的卷积计划（判据用；按设备链顺序）。
    #[must_use]
    pub fn convolution(&self) -> &[ConvolutionPlan] {
        &self.convolution
    }

    /// 投影出来的延迟参数（判据用；音符同步已按工程 `bpm` 换算；按设备链顺序）。
    #[must_use]
    pub fn delay(&self) -> &[DelayParams] {
        &self.delay
    }

    /// 投影出来的采样延迟参数（判据用；手动相位对齐第一层；按设备链顺序）。
    #[must_use]
    pub fn sample_delay(&self) -> &[SampleDelayParams] {
        &self.sample_delay
    }
}

impl Default for InsertChain {
    fn default() -> Self {
        Self::empty()
    }
}

/// 把整个工程的每轨设备链投成"节点 → 插入链"（**只收录非空链**）。
#[must_use]
pub fn project_inserts(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
    bpm: f64,
) -> BTreeMap<EntityId, InsertChain> {
    project_inserts_with_forced_instances(
        tracks,
        sample_rate,
        bpm,
        &ForcedInsertInstances::default(),
    )
}

/// 编译期强制实例化的**按器件族**集合（任务单 `#293`；`#266` 的通道条是其中一族）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForcedInsertInstances {
    /// 需要强制实例化通道条的轨。
    pub strip: BTreeSet<EntityId>,
    /// 需要强制实例化磁带饱和的轨。
    pub saturation: BTreeSet<EntityId>,
    /// 需要强制实例化 Freeverb 的轨。
    pub reverb: BTreeSet<EntityId>,
    /// 需要强制实例化卷积混响的轨。
    pub convolution: BTreeSet<EntityId>,
    /// 需要强制实例化乒乓延迟的轨。
    pub delay: BTreeSet<EntityId>,
    /// 需要强制实例化限制器的轨。
    pub limiter: BTreeSet<EntityId>,
    /// 需要强制实例化削波器的轨。
    pub clipper: BTreeSet<EntityId>,
    /// 需要强制实例化瞬态塑形的轨（D3 接线）。
    pub transient: BTreeSet<EntityId>,
    /// 需要强制实例化比特碾碎的轨（D4 接线）。
    pub crusher: BTreeSet<EntityId>,
    /// 需要强制实例化噪声源的轨（D5 新器件）。
    pub noise: BTreeSet<EntityId>,
    /// 需要强制实例化采样延迟的轨（手动相位对齐第一层）。
    pub sample_delay: BTreeSet<EntityId>,
    /// 需要为调制效果保有实例的轨（`T-FIX-2012500`；静态 `mix = 0` 也可由泳道拉起）。
    pub modulation: BTreeSet<EntityId>,
    /// 需要强制实例化箱头箱体的轨。
    pub amp_cab: BTreeSet<EntityId>,
    /// 需要强制实例化三段多段压缩的轨。
    pub multiband_comp: BTreeSet<EntityId>,
    /// 需要强制实例化齿音消除器的轨。
    pub deesser: BTreeSet<EntityId>,
    /// 需要强制实例化自动人声骑乘的轨。
    pub vocal_rider: BTreeSet<EntityId>,
    /// 需要强制实例化实时共振峰移调的轨。
    pub vocal_shifter: BTreeSet<EntityId>,
    /// 需要强制实例化激励器的轨道/总线。
    pub exciter: BTreeSet<EntityId>,
    /// 需要强制实例化噪声门的轨道/总线。
    pub gate: BTreeSet<EntityId>,
    /// 需要强制实例化梳状滤波器的轨道/总线。
    pub comb: BTreeSet<EntityId>,
}

impl ForcedInsertInstances {
    /// 各族都空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strip.is_empty()
            && self.saturation.is_empty()
            && self.reverb.is_empty()
            && self.convolution.is_empty()
            && self.delay.is_empty()
            && self.limiter.is_empty()
            && self.clipper.is_empty()
            && self.transient.is_empty()
            && self.crusher.is_empty()
            && self.noise.is_empty()
            && self.sample_delay.is_empty()
            && self.modulation.is_empty()
            && self.amp_cab.is_empty()
            && self.multiband_comp.is_empty()
            && self.deesser.is_empty()
            && self.vocal_rider.is_empty()
            && self.vocal_shifter.is_empty()
            && self.exciter.is_empty()
            && self.gate.is_empty()
            && self.comb.is_empty()
    }
}

/// 与 [`project_inserts`] 相同，但按 [`ForcedInsertInstances`] **强制实例化**对应器件。
#[must_use]
pub fn project_inserts_with_forced_instances(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
    bpm: f64,
    forced: &ForcedInsertInstances,
) -> BTreeMap<EntityId, InsertChain> {
    project_inserts_with_forced_instances_and_ir(tracks, sample_rate, bpm, forced, &|_| None)
}

/// 同 [`project_inserts_with_forced_instances`]，但带真实 IR 解析（P1 真实 IR）。
#[must_use]
pub fn project_inserts_with_forced_instances_and_ir(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
    bpm: f64,
    forced: &ForcedInsertInstances,
    ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> BTreeMap<EntityId, InsertChain> {
    tracks
        .iter()
        .filter_map(|(&id, track)| {
            let chain =
                InsertChain::from_devices_with_ir(&track.devices, sample_rate, bpm, ir_resolver)
                    .with_forced_strip(forced.strip.contains(&id))
                    .with_forced_saturation(forced.saturation.contains(&id))
                    .with_forced_reverb(forced.reverb.contains(&id))
                    .with_forced_convolution(forced.convolution.contains(&id))
                    .with_forced_delay(forced.delay.contains(&id))
                    .with_forced_limiter(forced.limiter.contains(&id))
                    .with_forced_clipper(forced.clipper.contains(&id))
                    .with_forced_transient(forced.transient.contains(&id))
                    .with_forced_crusher(forced.crusher.contains(&id))
                    .with_forced_noise(forced.noise.contains(&id))
                    .with_forced_sample_delay(forced.sample_delay.contains(&id))
                    .with_forced_amp_cab(forced.amp_cab.contains(&id))
                    .with_forced_multiband_comp(forced.multiband_comp.contains(&id))
                    .with_forced_deesser(forced.deesser.contains(&id))
                    .with_forced_vocal_rider(forced.vocal_rider.contains(&id))
                    .with_forced_vocal_shifter(forced.vocal_shifter.contains(&id))
                    .with_forced_exciter(forced.exciter.contains(&id))
                    .with_forced_gate(forced.gate.contains(&id))
                    .with_forced_comb(forced.comb.contains(&id))
                    .with_forced_modulation(forced.modulation.contains(&id));
            if chain.is_empty() {
                None
            } else {
                Some((id, chain))
            }
        })
        .collect()
}

/// 与 [`project_inserts`] 相同，但给 `forced_strip` 里的每条轨**强制实例化通道条**
#[must_use]
pub fn project_inserts_with_forced_strips(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
    bpm: f64,
    forced_strip: &BTreeSet<EntityId>,
) -> BTreeMap<EntityId, InsertChain> {
    let forced = ForcedInsertInstances {
        strip: forced_strip.clone(),
        ..ForcedInsertInstances::default()
    };
    project_inserts_with_forced_instances(tracks, sample_rate, bpm, &forced)
}

/// 本工程里**静态投影**会执行压缩级的节点集合（任务单 `#303` 的 pre-pan tap 预扫描）。
#[must_use]
pub fn statically_compressing_nodes(tracks: &BTreeMap<EntityId, TrackV3>) -> BTreeSet<EntityId> {
    tracks
        .iter()
        .filter(|(_, track)| {
            strip_source_params(track)
                .is_some_and(|params| params.compressor_enabled || !params.dyn_eq.is_bypassed())
                || multiband_comp_source_params(track).is_some_and(|params| params.is_active())
                || gate_source_params(track).is_some()
        })
        .map(|(&id, _)| id)
        .collect()
}

/// 本轨是否仍有**离线路径没有消费**的设备参数（MCP 的 `deviceChainDsp` 登记口径）。
#[must_use]
pub fn track_has_unhandled_dsp(track: &TrackV3) -> bool {
    let hosted = hosted_external_device_indices(track);
    track.devices.iter().enumerate().any(|(index, device)| {
        device_has_unhandled_dsp(device, Some(index), (hosted.0, hosted.1.as_slice()))
    })
}

/// 全链版的未消费判据（T-FIX-2012324）：与 [`track_has_unhandled_dsp`] 同口径，
#[must_use]
pub fn track_has_unhandled_dsp_for_chain(track: &TrackV3) -> bool {
    let (plugin, effects) = hosted_external_device_indices_for_chain(track);
    track
        .devices
        .iter()
        .enumerate()
        .any(|(index, device)| device_has_unhandled_dsp(device, Some(index), (plugin, &effects)))
}

/// 返回指定轨道上未被离线 DSP 消费的非旁通设备名称列表（供 `deviceChainDspSkipped` 告警采样）。
#[must_use]
pub fn track_unhandled_dsp_device_names(track: &TrackV3) -> Vec<String> {
    let (plugin, effects) = hosted_external_device_indices_for_chain(track);
    track
        .devices
        .iter()
        .enumerate()
        .filter(|(index, device)| {
            device_has_unhandled_dsp(device, Some(*index), (plugin, &effects))
        })
        .map(|(_, device)| device.name.clone())
        .collect()
}

/// 本次装配**真的宿主并消费**的外部设备槽位（ADR-0069 的 first-source 口径）：
#[must_use]
pub fn hosted_external_device_indices(track: &TrackV3) -> (Option<usize>, Option<usize>) {
    let plugin = track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::ExternalInstrument && device.plugin.is_some()
    });
    let effect = track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::ExternalEffect && device.plugin.is_some()
    });
    (plugin, effect)
}

/// 全链版的宿主槽位（T-FIX-2012324）：乐器仍首台胜出，效果器取**全部**非旁通、
#[must_use]
pub fn hosted_external_device_indices_for_chain(track: &TrackV3) -> (Option<usize>, Vec<usize>) {
    let plugin = crate::plugin_hosting::hosted_instrument_index(track);
    let effects = crate::plugin_hosting::hosted_effect_indices(track);
    (plugin, effects)
}

/// 一台**轨**设备有没有未被任何离线路径消费的部分（[`track_has_unhandled_dsp`]
fn device_has_unhandled_dsp(
    device: &DeviceDefinition,
    index: Option<usize>,
    hosted: (Option<usize>, &[usize]),
) -> bool {
    if device.bypassed {
        return false;
    }
    match device.kind {
        DeviceKind::InternalEffect => {
            device.params.is_empty()
                || device
                    .params
                    .iter()
                    .any(|param| !is_supported_param(&param.name.to_ascii_lowercase()))
        }
        DeviceKind::InternalInstrument => device.params.iter().any(|param| {
            !yeban_engine::synth::is_consumed_instrument_param(&param.name.to_ascii_lowercase())
        }),
        DeviceKind::ExternalInstrument | DeviceKind::ExternalEffect => match index {
            Some(index) => Some(index) != hosted.0 && !hosted.1.contains(&index),
            None => true,
        },
    }
}

/// ⭐ 逐件链版的未消费判据（逐件处理线期 3）：`track.lane_chains` 里的设备
#[must_use]
pub fn lane_chain_has_unhandled_dsp(track: &TrackV3) -> bool {
    track.lane_chains.iter().any(|chain| {
        chain
            .devices
            .iter()
            .enumerate()
            .any(|(index, device)| device_has_unhandled_dsp(device, Some(index), (None, &[])))
    })
}

/// 本切片**消费**的参数名（小写）全集。
fn is_supported_param(name: &str) -> bool {
    DeviceParamField::from_name(name).is_some()
        || matches!(
            name,
            "conv_ir_decay_s"
                | "conv_ir_decay"
                | "conv_ir_seed"
                | "conv_ir_stereo"
                // ISS-MXWQEV7R-1247F0: align with yeban_mix::convolution params so no false deviceChainDspSkipped.
                | "conv_ir_preset"
                | "conv_ir_len_s"
                | "conv_ir_len"
                | "conv_ir_lowpass_hz"
                | "conv_ir_lp_hz"
                | "conv_lp_hz"
                | "conv_ir_highpass_hz"
                | "conv_ir_hp_hz"
                | "conv_hp_hz"
                | "conv_ir_predelay_s"
                | "conv_ir_pre_delay_s"
                | "conv_ir_predelay"
        )
        || yeban_engine::synth::CONSUMED_INSTRUMENT_PARAMS.contains(&name)
}

/// 设备是否可作通道条来源（T-FIX-2016253：与 `strip_source_slot` 同一谓词；
/// 首台来源与被忽略来源都用它，⛔ 不另写第二份判定）。
fn is_strip_source(device: &DeviceDefinition) -> bool {
    !device.bypassed && device.kind == DeviceKind::InternalEffect && strip_of(device).is_some()
}

/// 本轨通道条的**来源设备下标**：`from_devices` 的"首个含已识别通道条名字的设备"规则。
#[must_use]
pub fn strip_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(is_strip_source)
}

/// 本轨被忽略的通道条设备下标（T-FIX-2016253）：首台通道条来源之后的全部通道条
/// 来源（设备链顺序）；没有首台来源时为空——bypass 的设备不是来源，不入列。
#[must_use]
pub fn ignored_strip_slots(track: &TrackV3) -> Vec<usize> {
    let mut slots: Vec<usize> = track
        .devices
        .iter()
        .enumerate()
        .filter(|(_, device)| is_strip_source(device))
        .map(|(index, _)| index)
        .collect();
    if slots.is_empty() {
        return Vec::new();
    }
    slots.remove(0);
    slots
}

/// 本轨通道条**来源设备**的投影参数（已 `sanitised`，与 `from_devices` 交给器件的同一份）。
#[must_use]
pub fn strip_source_params(track: &TrackV3) -> Option<ChannelStripParams> {
    let slot = strip_source_slot(track)?;
    strip_of(&track.devices[slot]).map(ChannelStripParams::sanitised)
}

/// 本轨磁带饱和**来源设备**的投影参数（未 sanitised；器件 `set_params` 再钳制）。
#[must_use]
pub fn saturation_source_params(track: &TrackV3) -> Option<TapeParams> {
    let slot = saturation_source_slot(track)?;
    tape_of(&track.devices[slot])
}

/// 本轨 **磁带饱和来源设备**的下标（`from_devices` 的“首个含已识别饱和名字的设备”）。
#[must_use]
pub fn saturation_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && tape_of(device).is_some()
    })
}

/// 本轨 **Freeverb 来源设备**的下标（`from_devices` 的“首个含已识别混响名字的设备”）。
#[must_use]
pub fn reverb_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && reverb_of(device).is_some()
    })
}

/// 本轨 Freeverb **来源设备**的投影参数（未 sanitised；器件 `set_params` 再钳制）。
#[must_use]
pub fn reverb_source_params(track: &TrackV3) -> Option<ReverbParams> {
    let slot = reverb_source_slot(track)?;
    reverb_of(&track.devices[slot])
}

/// 本轨 **卷积混响来源设备**的下标（`from_devices` 的“首个含已识别卷积名字的设备”）。
#[must_use]
pub fn convolution_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && convolution_projection(device).is_some()
    })
}

/// 判断单台设备是否为卷积混响（含外置 IR 与参数化合成 IR，REQ-12）。
#[must_use]
pub fn is_convolution_reverb_device(device: &DeviceDefinition) -> bool {
    device.kind == DeviceKind::InternalEffect && convolution_projection(device).is_some()
}

/// 本轨卷积混响**来源设备**的四个标量参数（不合成 IR；IR 形状由静态投影烘）。
#[must_use]
pub fn convolution_source_params(track: &TrackV3) -> Option<ConvolutionReverbParams> {
    let slot = convolution_source_slot(track)?;
    convolution_projection(&track.devices[slot]).map(|(params, _, _, _, _, _, _, _)| params)
}

/// 本轨 **乒乓延迟来源设备**的下标（`from_devices` 的“首个含已识别延迟名字的设备”）。
#[must_use]
pub fn delay_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && delay_projection(device).is_some()
    })
}

/// 单台设备 → 限制器参数（`None` = 一个已识别的限制器名字都没有）。
fn limiter_of(device: &DeviceDefinition) -> Option<LimiterParams> {
    yeban_mix::limiter_of(device)
}

/// 本轨 **限制器来源设备**的下标（`from_devices` 的"首个含已识别限制器名字的设备"）。
#[must_use]
pub fn limiter_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && limiter_of(device).is_some()
    })
}

/// 本轨限制器**来源设备**的投影参数（未 sanitised；器件 `config` 再净化一次）。
#[must_use]
pub fn limiter_source_params(track: &TrackV3) -> Option<LimiterParams> {
    let slot = limiter_source_slot(track)?;
    limiter_of(&track.devices[slot])
}

/// 本轨限制器引入的**上报延迟**（帧）——**全部**限制器设备的前瞻之和。
#[must_use]
pub fn limiter_latency_frames(track: &TrackV3) -> u32 {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(limiter_of)
        .map(LimiterParams::latency_frames)
        .fold(0u32, u32::saturating_add)
}

/// 本轨磁带饱和引入的**离线推导延迟**（帧）[ADR-0078]。
#[must_use]
pub fn tape_latency_frames(track: &TrackV3, sample_rate: u32) -> u32 {
    let mut total = 0u32;
    for params in track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(tape_of)
    {
        let mut state = TapeSaturation::new();
        state.configure(sample_rate as f32);
        state.set_params(params);
        if !state.is_active() {
            continue;
        }
        let frames = state.latency_samples() + state.modulation_latency_samples();
        total = total.saturating_add(u32::try_from(frames).unwrap_or(u32::MAX));
    }
    total
}

/// 本轨软削波引入的**离线推导延迟**（帧）——**全部**削波设备的过采样往返之和。
#[must_use]
pub fn clipper_latency_frames(track: &TrackV3) -> u32 {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(clipper_of)
        .map(ClipperParams::latency_frames)
        .fold(0u32, u32::saturating_add)
}

/// 本轨自动人声电平骑乘引入的**离线推导前瞻延迟**（帧）。
#[must_use]
pub fn vocal_rider_latency_frames(track: &TrackV3, sample_rate: u32) -> u32 {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(yeban_mix::vocal_rider_of)
        .map(|params| params.latency_frames(sample_rate))
        .fold(0u32, u32::saturating_add)
}

/// 本轨实时共振峰移调器引入的**离线推导颗粒窗延迟**（帧）。
#[must_use]
pub fn vocal_shifter_latency_frames(track: &TrackV3, sample_rate: u32) -> u32 {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(yeban_mix::vocal_shifter_of)
        .map(|params| params.latency_frames(sample_rate))
        .fold(0u32, u32::saturating_add)
}

/// 任意设备列表（轨级 `track.devices` 或逐件 `lane_chain.devices`）的**声明 + 离线推导延迟**之和（帧）[ADR-0078 D5]。
#[must_use]
pub fn devices_derived_latency_frames(devices: &[DeviceDefinition], sample_rate: u32) -> u32 {
    let mut total = 0u32;
    for device in devices.iter().filter(|device| !device.bypassed) {
        total = total.saturating_add(device.latency_samples);
        if device.kind != DeviceKind::InternalEffect {
            continue;
        }
        if let Some(params) = limiter_of(device) {
            total = total.saturating_add(params.latency_frames());
        }
        if let Some(params) = tape_of(device) {
            let mut state = TapeSaturation::new();
            state.configure(sample_rate as f32);
            state.set_params(params);
            if state.is_active() {
                let frames = state.latency_samples() + state.modulation_latency_samples();
                total = total.saturating_add(u32::try_from(frames).unwrap_or(u32::MAX));
            }
        }
        if let Some(params) = clipper_of(device) {
            total = total.saturating_add(params.latency_frames());
        }
        if let Some(params) = yeban_mix::vocal_rider_of(device) {
            total = total.saturating_add(params.latency_frames(sample_rate));
        }
        if let Some(params) = yeban_mix::vocal_shifter_of(device) {
            total = total.saturating_add(params.latency_frames(sample_rate));
        }
    }
    total
}

/// 轨道内所有逐件 `lane_chains` 的并行最大延迟（帧）[ADR-0078 D5]。
#[must_use]
pub fn lane_chains_max_latency_frames(track: &TrackV3, sample_rate: u32) -> u32 {
    track
        .lane_chains
        .iter()
        .map(|chain| devices_derived_latency_frames(&chain.devices, sample_rate))
        .max()
        .unwrap_or(0)
}

/// 单台设备 → 削波器参数（`None` = 一个已识别的削波器名字都没有）。
fn clipper_of(device: &DeviceDefinition) -> Option<ClipperParams> {
    yeban_mix::clipper_of(device)
}

/// 本轨 **削波器来源设备**的下标（`from_devices` 的"首个含已识别削波器名字的设备"）。
#[must_use]
pub fn clipper_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && clipper_of(device).is_some()
    })
}

/// 本轨削波器**来源设备**的投影参数（已 sanitised 口径由 `from_devices` 统一处理；
#[must_use]
pub fn clipper_source_params(track: &TrackV3) -> Option<ClipperParams> {
    let slot = clipper_source_slot(track)?;
    clipper_of(&track.devices[slot])
}
/// 单台设备 → 瞬态塑形参数（`None` = 一个已识别的塑形名字都没有）。
fn transient_of(device: &DeviceDefinition) -> Option<TransientParams> {
    yeban_mix::transient_of(device)
}

/// 本轨 **瞬态塑形来源设备**的下标（`from_devices` 的"首个含已识别塑形名字的设备"）。
#[must_use]
pub fn transient_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && transient_of(device).is_some()
    })
}

/// 本轨瞬态塑形**来源设备**的投影参数（已 sanitised 口径由 `from_devices`
#[must_use]
pub fn transient_source_params(track: &TrackV3) -> Option<TransientParams> {
    let slot = transient_source_slot(track)?;
    transient_of(&track.devices[slot])
}

/// 单台设备 → 比特碾碎参数（`None` = 一个已识别的碾碎名字都没有）。
fn crusher_of(device: &DeviceDefinition) -> Option<CrushParams> {
    yeban_mix::crusher_of(device)
}

/// 本轨 **比特碾碎来源设备**的下标（`from_devices` 的"首个含已识别碾碎名字的设备"）。
#[must_use]
pub fn crusher_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && crusher_of(device).is_some()
    })
}

/// 本轨比特碾碎**来源设备**的投影参数（口径与 [`transient_source_params`] 同）。
#[must_use]
pub fn crusher_source_params(track: &TrackV3) -> Option<CrushParams> {
    let slot = crusher_source_slot(track)?;
    crusher_of(&track.devices[slot])
}

/// 单台设备 → 噪声源参数（`None` = 一个已识别的噪声名字都没有）。
fn noise_of(device: &DeviceDefinition) -> Option<NoiseParams> {
    yeban_mix::noise_of(device)
}

/// 本轨 **噪声源来源设备**的下标（`from_devices` 的"首个含已识别噪声名字的设备"）。
#[must_use]
pub fn noise_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && noise_of(device).is_some()
    })
}

/// 本轨噪声源**来源设备**的投影参数（口径与 [`crusher_source_params`] 同）。
#[must_use]
pub fn noise_source_params(track: &TrackV3) -> Option<NoiseParams> {
    let slot = noise_source_slot(track)?;
    noise_of(&track.devices[slot])
}

/// 本轨乒乓延迟**来源设备**的投影期参数（未换算；音符同步换算在 `delay_of` 里做，
#[must_use]
pub fn delay_source_params(track: &TrackV3) -> Option<DelayStageParams> {
    let slot = delay_source_slot(track)?;
    delay_projection(&track.devices[slot])
}

/// 设备参数落点表（四个器件族的字段枚举 ＋ 拼写表 ＋ 钳制）现读
pub use yeban_dsp::device_param::{
    ClipperField, ConvolutionField, CrusherField, DelayField, DelayStageParams, DeviceParamFamily,
    DeviceParamField, LimiterField, NoiseField, ReverbField, SampleDelayField, StripField,
    TapeField, TransientField, sanitised_output_gain_db,
};

/// 通道条被**强制实例化**、但本轨没有投影来源时的参数（任务单 `#266` 的缝）。
#[must_use]
pub fn forced_identity_strip() -> ChannelStripParams {
    ChannelStripParams {
        eq_enabled: false,
        filter_enabled: false,
        compressor_enabled: false,
        ..ChannelStripParams::DEFAULT
    }
}

/// 一次**成功解析**的设备参数地址（序数 → 稳定身份）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDeviceParam {
    /// 这个序数**此刻**指到的设备身份。
    pub device_id: EntityId,
    /// 这个序数**此刻**指到的参数名（**原文**，不改大小写）。
    pub param_name: String,
    /// 该名字是否在**本切片真的消费**的白名单里（[`is_supported_param`]，大小写不敏感）。
    pub is_supported: bool,
}

impl ResolvedDeviceParam {
    /// 名字解析到了、但 DSP 不认时的**唯一**原因串。
    #[must_use]
    pub const fn unresolved_reason(&self) -> Option<&'static str> {
        if self.is_supported {
            None
        } else {
            Some("paramNotSupported")
        }
    }
}

/// 序数地址**解析失败**的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnresolvedReason {
    /// 音轨不存在（`project.tracks` 里没有这个身份）。
    TrackNotFound,
    /// `slot_index` 越界（`track.devices` 没有这个下标）。
    SlotOutOfRange,
    /// `param_index` 越界（该设备的 `params` 没有这个下标）。
    ParamIndexOutOfRange,
}

impl UnresolvedReason {
    /// 进 JSON 的逐字原因串（MCP 读数 `unresolved` 的唯一词表）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TrackNotFound => "trackNotFound",
            Self::SlotOutOfRange => "slotOutOfRange",
            Self::ParamIndexOutOfRange => "paramIndexOutOfRange",
        }
    }
}

/// 把 `(track_id, slot_index, param_index)` 这组**序数**翻译成稳定名字
pub fn resolve_device_param(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> Result<ResolvedDeviceParam, UnresolvedReason> {
    let track = project
        .track(&track_id)
        .map_err(|_| UnresolvedReason::TrackNotFound)?;
    let device = track
        .devices
        .get(slot_index)
        .ok_or(UnresolvedReason::SlotOutOfRange)?;
    let param = device
        .params
        .get(param_index)
        .ok_or(UnresolvedReason::ParamIndexOutOfRange)?;
    Ok(ResolvedDeviceParam {
        device_id: device.id,
        param_name: param.name.clone(),
        is_supported: is_supported_param(&param.name.to_ascii_lowercase()),
    })
}

/// 单台设备 → 通道条参数（`None` = 一个已识别的通道条名字都没有）。
fn strip_of(device: &DeviceDefinition) -> Option<ChannelStripParams> {
    yeban_mix::strip_of(device)
}

/// 单台设备 → 混响参数（`None` = 本设备不是混响来源）。
fn reverb_of(device: &DeviceDefinition) -> Option<ReverbParams> {
    yeban_mix::reverb_of(device)
}

/// 单台设备 → 磁带饱和参数（`None` = 一个已识别的饱和名字都没有）。
fn tape_of(device: &DeviceDefinition) -> Option<TapeParams> {
    yeban_mix::tape_of(device)
}

/// 单台设备 → 卷积的**投影中间态**：
/// `(标量参数, IR 衰减秒, IR 种子, IR 立体声开关, IR 长度秒, 低通 Hz, 高通 Hz, 预延迟秒)`。
fn convolution_projection(device: &DeviceDefinition) -> Option<yeban_mix::ConvolutionParamsTuple> {
    yeban_mix::convolution_projection(device)
}

/// 单台设备 → 延迟的**投影中间态**（`None` = 本设备不是延迟来源）。
fn delay_projection(device: &DeviceDefinition) -> Option<DelayStageParams> {
    yeban_mix::delay_projection(device)
}

/// 单台设备 → 采样延迟参数（`None` = 本设备不是采样延迟来源）。
fn sample_delay_of(device: &DeviceDefinition) -> Option<SampleDelayParams> {
    yeban_mix::sample_delay_of(device)
}

/// 本轨 **采样延迟来源设备**的下标（`from_devices` 的"首个含已识别采样延迟名字的设备"）。
#[must_use]
pub fn sample_delay_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && sample_delay_of(device).is_some()
    })
}

/// 本轨采样延迟**来源设备**的投影参数（未 sanitised；`SampleDelayField::sanitise`
#[must_use]
pub fn sample_delay_source_params(track: &TrackV3) -> Option<SampleDelayParams> {
    let slot = sample_delay_source_slot(track)?;
    sample_delay_of(&track.devices[slot])
}

/// 本轨第一台调制效果设备的参数（按设备链顺序；旁通/非内置效果器不算）。
#[must_use]
pub fn modulation_source_params(track: &TrackV3) -> Option<ModulationParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::modulation_of)
}

/// 本轨调制效果来源的下标（与 [`modulation_source_params`] 同一个扫描顺序）。
#[must_use]
pub fn modulation_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::modulation_of(device).is_some()
    })
}

/// 本轨箱头箱体来源参数（供自动化恒等判定使用）。
#[must_use]
pub fn amp_cab_source_params(track: &TrackV3) -> Option<AmpCabParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::amp_cab_of)
}

/// 本轨箱头箱体来源设备槽位下标。
#[must_use]
pub fn amp_cab_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::amp_cab_of(device).is_some()
    })
}

/// 本轨噪声门 / 侧链闪避器来源参数（取首台未旁路内部效果）。
#[must_use]
pub fn gate_source_params(track: &TrackV3) -> Option<NoiseGateParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::gate_of)
}

/// 本轨噪声门来源设备槽位下标。
#[must_use]
pub fn gate_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::gate_of(device).is_some()
    })
}

/// 本轨反馈梳状滤波器来源参数。
#[must_use]
pub fn comb_source_params(track: &TrackV3) -> Option<CombParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::comb_of)
}

/// 本轨反馈梳状滤波器来源设备槽位下标。
#[must_use]
pub fn comb_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::comb_of(device).is_some()
    })
}

/// 本轨三段多段压缩来源参数（供自动化恒等判定使用）。
#[must_use]
pub fn multiband_comp_source_params(track: &TrackV3) -> Option<MultibandCompParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::multiband_comp_of)
}

/// 本轨三段多段压缩来源设备槽位下标。
#[must_use]
pub fn multiband_comp_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::multiband_comp_of(device).is_some()
    })
}

/// 本轨齿音消除器来源参数（供自动化恒等判定使用）。
#[must_use]
pub fn deesser_source_params(track: &TrackV3) -> Option<DeEsserParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::deesser_of)
}

/// 本轨齿音消除器来源设备槽位下标。
#[must_use]
pub fn deesser_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::deesser_of(device).is_some()
    })
}

/// 本轨自动人声骑乘来源参数（供自动化恒等判定使用）。
#[must_use]
pub fn vocal_rider_source_params(track: &TrackV3) -> Option<VocalRiderParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::vocal_rider_of)
}

/// 本轨自动人声骑乘来源设备槽位下标。
#[must_use]
pub fn vocal_rider_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::vocal_rider_of(device).is_some()
    })
}

/// 本轨实时共振峰移调来源参数（供自动化恒等判定使用）。
#[must_use]
pub fn vocal_shifter_source_params(track: &TrackV3) -> Option<VocalShifterParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::vocal_shifter_of)
}

/// 本轨实时共振峰移调来源设备槽位下标。
#[must_use]
pub fn vocal_shifter_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::vocal_shifter_of(device).is_some()
    })
}

/// 轨道上首个未旁通激励器设备的参数。
#[must_use]
pub fn exciter_source_params(track: &TrackV3) -> Option<ExciterParams> {
    track
        .devices
        .iter()
        .filter(|d| !d.bypassed)
        .find_map(yeban_mix::exciter_of)
}

/// 轨道上首个未旁通激励器设备的槽位下标。
#[must_use]
pub fn exciter_source_slot(track: &TrackV3) -> Option<usize> {
    track
        .devices
        .iter()
        .position(|device| !device.bypassed && yeban_mix::exciter_of(device).is_some())
}

/// 一条链的**运行态**（每个渲染节点一份）。
pub(crate) struct InsertRuntime {
    /// 通道条状态（输入增益 → EQ → 低通 → **动态** → 输出增益；动态级自 `#303` 起执行）。
    strip: Vec<ChannelStrip>,
    /// 磁带饱和状态；`None` = 不动（`drive = 0` 或 `mix = 0` 或没有）。
    saturation: Vec<TapeSaturation>,
    /// Freeverb 状态；`None` = 不动（`mix = 0` 或没有）。
    reverb: Vec<Reverb>,
    /// 卷积混响状态；`None` = 不动（`wet = 0` 或没有）。
    convolution: Vec<ConvolutionReverb>,
    /// 乒乓延迟状态；`None` = 不动（静态 `delay_mix` 钳制后为 0 且未强制）。
    delay: Vec<Delay>,
    /// 延迟当前参数（块边界自动化改这一份；`process` 按钳制后 `mix` 门控，
    delay_params: Vec<DelayParams>,
    /// 与 `delay_params` 一一对应的投影阶段参数（tempo map 重算 sync 时间）。
    delay_stages: Vec<DelayStageParams>,
    /// 采样延迟状态（手动相位对齐第一层）；`None` = 不动（恒等参数）。
    sample_delay: Vec<SampleDelay>,
    /// 采样延迟当前参数（块边界自动化改这一份；`process` 每块读它）。
    sample_delay_params: Vec<SampleDelayParams>,
    /// 调制效果状态（合唱 / 镶边 / 颤音）。
    modulation: Vec<Modulation>,
    /// 插入式限制器状态；`None` = 本轨没有限制器。
    limiter: Vec<InsertLimiter>,
    /// 限制器当前参数（块边界自动化改这一份，再 `configure` 成器件配置）。
    limiter_params: Vec<LimiterParams>,
    /// 软削波器状态；`None` = 不动（`clipper_mix` 钳制后为 0 且未强制）。
    clipper: Vec<Clipper>,
    /// 削波器当前参数（块边界自动化改这一份，再 `set_params`）。
    clipper_params: Vec<ClipperParams>,
    /// 噪声门／扩展器／侧链闪避器状态。
    gate: Vec<NoiseGate>,
    /// 噪声门当前参数（块边界自动化改这一份并 set_params）。
    gate_params: Vec<NoiseGateParams>,
    /// 瞬态塑形状态；`None` = 不动（参数恒等且未强制，或本轨没有塑形）。
    transient: Vec<TransientShaper>,
    /// 瞬态塑形当前参数（块边界自动化改这一份；器件按块读它）。
    transient_params: Vec<TransientParams>,
    /// 比特碾碎状态；`None` = 本轨没有碾碎。
    crusher: Vec<BitCrusher>,
    /// 比特碾碎当前参数（块边界自动化改这一份；器件按块读它）。
    crusher_params: Vec<CrushParams>,
    /// 反馈梳状滤波器立体声状态。
    comb: Vec<[CombFilter; 2]>,
    /// 反馈梳状滤波器参数。
    comb_params: Vec<CombParams>,
    /// 噪声源状态；`None` = 不动（参数恒等且未强制，或本轨没有噪声源）。
    noise: Vec<NoiseSource>,
    /// 噪声源当前参数（块边界自动化改这一份；器件按块读它，种子变化
    noise_params: Vec<NoiseParams>,
    /// 吉他箱头 + 箱体 IR 状态。
    amp_cab: Vec<AmpCab>,
    /// 三段多段压缩状态。
    multiband_comp: Vec<MultibandComp>,
    /// 专属齿音消除器状态。
    deesser: Vec<DeEsser>,
    /// 前瞻式自动人声电平骑乘器状态。
    vocal_rider: Vec<VocalRider>,
    /// 实时共振峰移调器状态。
    vocal_shifter: Vec<VocalShifter>,
    exciter: Vec<Exciter>,
    /// 内部设备声明延迟线（逐台一条，立体声交错；见 `InsertChain::declared_latency`）。
    declared_delay: Vec<crate::pdc::DelayLine>,
    /// 声明延迟线的工作缓冲（`2 × block_size` 交错样本）。
    declared_scratch: Vec<f32>,
    /// 采样率：只为把限制器的 dB/ms 参数换算成器件域（构造期一次，之后复用）。
    sample_rate: f32,
    /// 左声道去交错缓冲。
    left: Vec<f32>,
    /// 右声道去交错缓冲。
    right: Vec<f32>,
    /// 键左声道去交错缓冲（仅 `process_with_key` 用，按块大小分配）。
    key_left: Vec<f32>,
    /// 键右声道去交错缓冲（仅 `process_with_key` 用，按块大小分配）。
    key_right: Vec<f32>,
    /// 磁带饱和过采样缓冲（`2 × block_size`；`TapeSaturation::process` 的工作区）。
    tape_upsampled: Vec<f32>,
    /// 磁带饱和过采样划痕缓冲（`OS_TAPS − 1 + 2 × block_size`；同上）。
    tape_scratch: Vec<f32>,
    /// 本轨已激活插入阶段的紧凑执行顺序。
    active_stages: [InsertStage; 20],
    /// 已激活插入阶段数量（`0..=14`）。
    active_stage_len: usize,
}

/// 通道条**动态级**的只读读数（任务单 `#303`；[`crate::render::InsertMeterReading`]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StripMeter {
    /// 通道条处理过的帧数（自本次 `execute` 起）。
    pub(crate) strip_frames: u64,
    /// 被压缩过的帧数。
    pub(crate) gain_reductions: u64,
    /// 全程最大增益衰减（dB，`≥ 0`）。
    pub(crate) max_reduction_db: f32,
    /// 读到的那一刻的增益衰减（dB，`≥ 0`）。
    pub(crate) current_reduction_db: f32,
    /// 检波器看到的电平（dBFS）。
    pub(crate) detector_level_db: f32,
    /// 独立限制器最大衰减（dB，`≥ 0`）[P1-7]。
    pub(crate) limiter_max_reduction_db: f32,
    /// 噪声门最大衰减（dB，`≥ 0`）[P1-7]。
    pub(crate) gate_max_reduction_db: f32,
    /// 齿音消除器最大衰减（dB，`≥ 0`）[P1-7]。
    pub(crate) deesser_max_reduction_db: f32,
    /// 三段多段压缩最大衰减（dB，`≥ 0`，低/中/高）[P1-7]。
    pub(crate) multiband_max_reduction_db: [f32; 3],
    /// 通道条压缩平均衰减（dB）；无计入帧时 `None`（T-FIX-2020453）。
    pub(crate) mean_reduction_db: Option<f32>,
    /// 独立限制器平均衰减（dB）。
    pub(crate) limiter_mean_reduction_db: Option<f32>,
    /// 噪声门平均衰减（dB）。
    pub(crate) gate_mean_reduction_db: Option<f32>,
    /// 齿音消除器平均衰减（dB）。
    pub(crate) deesser_mean_reduction_db: Option<f32>,
    /// 三段多段压缩平均衰减（dB，低/中/高）。
    pub(crate) multiband_mean_reduction_db: Option<[f32; 3]>,
}

/// 单个卷积混响运行态的干/湿能量读数快照（REQ-12，crate 内部传递用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ConvolutionEnergySample {
    pub(crate) dry_energy_sum: f64,
    pub(crate) wet_energy_sum: f64,
    pub(crate) dry_rms_db: Option<f64>,
    pub(crate) wet_rms_db: Option<f64>,
    pub(crate) measured_wet_dry_ratio_db: Option<f64>,
}

impl InsertRuntime {
    /// 读取本轨全部卷积混响运行态的干/湿能量与实测湿/干比（REQ-12，按槽位顺序）。
    #[must_use]
    pub(crate) fn convolution_energy_readings(&self) -> Vec<ConvolutionEnergySample> {
        self.convolution
            .iter()
            .map(|conv| ConvolutionEnergySample {
                dry_energy_sum: conv.dry_energy_sum(),
                wet_energy_sum: conv.wet_energy_sum(),
                dry_rms_db: conv.dry_rms_db(),
                wet_rms_db: conv.wet_rms_db(),
                measured_wet_dry_ratio_db: conv.measured_wet_dry_ratio_db(),
            })
            .collect()
    }

    /// 动态处理器读数；`None` = 本轨没有通道条或任何动态处理器运行态 [P1-7]。
    pub(crate) fn strip_meter(&self) -> Option<StripMeter> {
        let strip = self.strip.first();
        let limiter_max_reduction_db = self
            .limiter
            .iter()
            .fold(0.0_f32, |acc, l| acc.max(l.max_reduction_db()));
        let gate_max_reduction_db = self
            .gate
            .iter()
            .fold(0.0_f32, |acc, g| acc.max(g.max_reduction_db()));
        let deesser_max_reduction_db = self
            .deesser
            .iter()
            .fold(0.0_f32, |acc, d| acc.max(d.max_reduction_db()));
        let multiband_max_reduction_db =
            self.multiband_comp.iter().fold([0.0_f32; 3], |acc, mb| {
                let b = mb.max_band_reduction_db();
                [acc[0].max(b[0]), acc[1].max(b[1]), acc[2].max(b[2])]
            });
        // 多台同族设备平均衰减取各台均值的均值（同渲染帧数下即加权均值）。
        let mean_of = |values: Vec<f32>| -> Option<f32> {
            if values.is_empty() {
                None
            } else {
                #[allow(clippy::cast_precision_loss)]
                Some(values.iter().sum::<f32>() / values.len() as f32)
            }
        };
        let limiter_mean_reduction_db = mean_of(
            self.limiter
                .iter()
                .filter_map(|l| l.mean_reduction_db())
                .collect(),
        );
        let gate_mean_reduction_db = mean_of(
            self.gate
                .iter()
                .filter_map(|g| g.mean_reduction_db())
                .collect(),
        );
        let deesser_mean_reduction_db = mean_of(
            self.deesser
                .iter()
                .filter_map(|d| d.mean_reduction_db())
                .collect(),
        );
        let multiband_means: Vec<[f32; 3]> = self
            .multiband_comp
            .iter()
            .filter_map(|mb| mb.mean_band_reduction_db())
            .collect();
        let multiband_mean_reduction_db = if multiband_means.is_empty() {
            None
        } else {
            #[allow(clippy::cast_precision_loss)]
            let count = multiband_means.len() as f32;
            Some([
                multiband_means.iter().map(|m| m[0]).sum::<f32>() / count,
                multiband_means.iter().map(|m| m[1]).sum::<f32>() / count,
                multiband_means.iter().map(|m| m[2]).sum::<f32>() / count,
            ])
        };
        if strip.is_none()
            && self.limiter.is_empty()
            && self.gate.is_empty()
            && self.deesser.is_empty()
            && self.multiband_comp.is_empty()
        {
            return None;
        }
        Some(StripMeter {
            strip_frames: strip.map_or(0, ChannelStrip::processed_frames),
            gain_reductions: strip.map_or(0, ChannelStrip::gain_reduction_count),
            max_reduction_db: strip.map_or(0.0, ChannelStrip::max_gain_reduction_db),
            current_reduction_db: strip.map_or(0.0, ChannelStrip::current_gain_reduction_db),
            detector_level_db: strip.map_or(-120.0, ChannelStrip::detector_level_db),
            limiter_max_reduction_db,
            gate_max_reduction_db,
            deesser_max_reduction_db,
            multiband_max_reduction_db,
            mean_reduction_db: strip.and_then(ChannelStrip::mean_gain_reduction_db),
            limiter_mean_reduction_db,
            gate_mean_reduction_db,
            deesser_mean_reduction_db,
            multiband_mean_reduction_db,
        })
    }

    /// 从一条非空链构造运行态（`block_size` 是单块帧数，`sample_rate` 是采样率）。
    pub(crate) fn new(chain: &InsertChain, sample_rate: u32, block_size: usize) -> Self {
        let sample_rate_f32 = sample_rate as f32;
        let strip = chain
            .effective_strip()
            .into_iter()
            .map(|params| ChannelStrip::new(params, sample_rate_f32))
            .collect::<Vec<_>>();
        let saturation = chain
            .saturation
            .iter()
            .filter_map(|&params| {
                let mut state = TapeSaturation::new();
                state.configure(sample_rate_f32);
                state.set_params(params);
                if state.is_active() || chain.is_forced_saturation() {
                    Some(state)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let reverb = chain
            .reverb
            .iter()
            .filter_map(|&params| {
                let mut state = Reverb::new();
                state.set_sample_rate(sample_rate_f32);
                state.set_params(params);
                if state.is_active() || chain.is_forced_reverb() {
                    Some(state)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let convolution = chain
            .convolution
            .iter()
            .filter_map(|plan| {
                let mut state = ConvolutionReverb::new();
                state.set_sample_rate(sample_rate_f32);
                let ir = plan.ir();
                let frames = match plan.ir_r() {
                    Some(right) => state.set_stereo_impulse_response(ir, right),
                    None => state.set_mono_impulse_response(ir),
                };
                if frames == 0 {
                    return None;
                }
                state.set_params(plan.params());
                if state.is_active() || chain.is_forced_convolution() {
                    Some(state)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let mut delay = Vec::new();
        let mut delay_params = Vec::new();
        let mut delay_stages = Vec::new();
        let delay_source: Vec<DelayParams> = if chain.delay.is_empty() && chain.is_forced_delay() {
            vec![DelayParams::default()]
        } else {
            chain.delay.clone()
        };
        let delay_stage_source: Vec<DelayStageParams> =
            if chain.delay.is_empty() && chain.is_forced_delay() {
                vec![DelayStageParams::default()]
            } else {
                chain.delay_stages.clone()
            };
        for (index, params) in delay_source.into_iter().enumerate() {
            let mut state = Delay::new();
            state.configure(sample_rate_f32);
            if DelayField::Mix.sanitise(params.mix) != 0.0 || chain.is_forced_delay() {
                delay.push(state);
                delay_params.push(params);
                delay_stages.push(delay_stage_source.get(index).copied().unwrap_or_default());
            }
        }
        let modulation = chain
            .modulation
            .iter()
            .filter_map(|&params| {
                if !params.is_active() && !chain.is_forced_modulation() {
                    return None;
                }
                let mut state = Modulation::new(sample_rate_f32);
                state.set_params(params);
                Some(state)
            })
            .collect::<Vec<_>>();
        let mut limiter = Vec::new();
        let mut limiter_params = Vec::new();
        let limiter_source: Vec<LimiterParams> =
            if chain.limiter.is_empty() && chain.is_forced_limiter() {
                vec![LimiterParams::default()]
            } else {
                chain.limiter.clone()
            };
        for params in limiter_source {
            limiter.push(InsertLimiter::with_config(params.config(sample_rate_f32)));
            limiter_params.push(params);
        }
        let mut clipper = Vec::new();
        let mut clipper_params = Vec::new();
        let clipper_source: Vec<ClipperParams> =
            if chain.clipper.is_empty() && chain.is_forced_clipper() {
                vec![ClipperParams::default()]
            } else {
                chain.clipper.clone()
            };
        for params in clipper_source {
            let mut state = Clipper::new();
            state.configure(sample_rate_f32);
            state.set_params(params);
            if state.is_active() || chain.is_forced_clipper() {
                clipper.push(state);
                clipper_params.push(params);
            }
        }
        let mut gate = Vec::with_capacity(chain.gate.len().max(1));
        let mut gate_params = Vec::with_capacity(chain.gate.len().max(1));
        let gate_source: Vec<NoiseGateParams> = if chain.gate.is_empty() && chain.is_forced_gate() {
            vec![NoiseGateParams::DEFAULT]
        } else {
            chain.gate.clone()
        };
        for params in gate_source {
            gate.push(NoiseGate::new(params, sample_rate_f32));
            gate_params.push(params);
        }
        let mut sample_delay = Vec::new();
        let mut sample_delay_params = Vec::new();
        let sample_delay_source: Vec<SampleDelayParams> =
            if chain.sample_delay.is_empty() && chain.is_forced_sample_delay() {
                vec![SampleDelayParams::default()]
            } else {
                chain.sample_delay.clone()
            };
        for params in sample_delay_source {
            if params.is_identity() && !chain.is_forced_sample_delay() {
                continue;
            }
            let mut state = SampleDelay::new();
            state.configure(sample_rate_f32);
            state.set_params(params);
            sample_delay.push(state);
            sample_delay_params.push(params);
        }
        let mut transient = Vec::new();
        let mut transient_params = Vec::new();
        let transient_source: Vec<TransientParams> =
            if chain.transient.is_empty() && chain.is_forced_transient() {
                vec![TransientParams::default()]
            } else {
                chain.transient.clone()
            };
        for params in transient_source {
            if params.is_identity() && !chain.is_forced_transient() {
                continue;
            }
            transient.push(TransientShaper::new());
            transient_params.push(params);
        }
        let mut crusher = Vec::new();
        let mut crusher_params = Vec::new();
        let crusher_source: Vec<CrushParams> =
            if chain.crusher.is_empty() && chain.is_forced_crusher() {
                vec![CrushParams::default()]
            } else {
                chain.crusher.clone()
            };
        for params in crusher_source {
            crusher.push(BitCrusher::new());
            crusher_params.push(params);
        }
        let mut comb = Vec::new();
        let mut comb_params = Vec::new();
        let comb_source: Vec<CombParams> = if chain.comb.is_empty() && chain.is_forced_comb() {
            vec![CombParams::default()]
        } else {
            chain.comb.clone()
        };
        for params in comb_source {
            let mut l = CombFilter::new();
            let mut r = CombFilter::new();
            l.prepare(sample_rate_f32);
            r.prepare(sample_rate_f32);
            l.tune(sample_rate_f32, params.freq_hz, params.resonance);
            r.tune(sample_rate_f32, params.freq_hz, params.resonance);
            comb.push([l, r]);
            comb_params.push(params);
        }
        let mut noise = Vec::new();
        let mut noise_params = Vec::new();
        let noise_source: Vec<NoiseParams> = if chain.noise.is_empty() && chain.is_forced_noise() {
            vec![NoiseParams::default()]
        } else {
            chain.noise.clone()
        };
        for params in noise_source {
            if params.is_identity() && !chain.is_forced_noise() {
                continue;
            }
            noise.push(NoiseSource::new(params));
            noise_params.push(params);
        }
        let mut amp_cab = Vec::new();
        for (idx, &params) in chain.amp_cab.iter().enumerate() {
            let custom_ir = chain.amp_cab_ir.get(idx).and_then(|ir| ir.as_ref());
            if params.is_active()
                || (custom_ir.is_some() && params.mix > 0.0)
                || chain.force_amp_cab
            {
                let mut state = AmpCab::new(sample_rate_f32);
                if let Some(taps) = custom_ir {
                    state.set_custom_cab_ir(taps);
                }
                state.set_params(params);
                amp_cab.push(state);
            }
        }
        let mut multiband_comp = Vec::new();
        for &params in &chain.multiband_comp {
            if params.is_active() || chain.force_multiband_comp {
                let mut state = MultibandComp::new(sample_rate_f32);
                state.set_params(params);
                multiband_comp.push(state);
            }
        }
        let mut deesser = Vec::new();
        for &params in &chain.deesser {
            if params.is_active() || chain.force_deesser {
                let mut state = DeEsser::new(sample_rate_f32);
                state.set_params(params);
                deesser.push(state);
            }
        }
        let mut vocal_rider = Vec::new();
        for &params in &chain.vocal_rider {
            if params.is_active() || chain.force_vocal_rider {
                let mut state = VocalRider::new(sample_rate_f32);
                state.set_params(params);
                vocal_rider.push(state);
            }
        }
        let mut vocal_shifter = Vec::new();
        for &params in &chain.vocal_shifter {
            if params.is_active() || chain.force_vocal_shifter {
                let mut state = VocalShifter::new(sample_rate_f32);
                state.set_params(params);
                vocal_shifter.push(state);
            }
        }
        let mut exciter = Vec::new();
        for &params in &chain.exciter {
            if params.is_active() || chain.force_exciter {
                let mut state = Exciter::new(sample_rate_f32);
                state.set_params(params);
                exciter.push(state);
            }
        }
        let mut active_stages = CANONICAL_INSERT_STAGES;
        let mut active_stage_len = 0usize;
        for stage in chain.stage_order {
            let present = match stage {
                InsertStage::SampleDelay => !sample_delay.is_empty(),
                InsertStage::Noise => !noise.is_empty(),
                InsertStage::Gate => !gate.is_empty(),
                InsertStage::Strip => !strip.is_empty(),
                InsertStage::Modulation => !modulation.is_empty(),
                InsertStage::Transient => !transient.is_empty(),
                InsertStage::Tape => !saturation.is_empty(),
                InsertStage::Crusher => !crusher.is_empty(),
                InsertStage::Comb => !comb.is_empty(),
                InsertStage::Clipper => !clipper.is_empty(),
                InsertStage::Reverb => !reverb.is_empty(),
                InsertStage::Convolution => !convolution.is_empty(),
                InsertStage::Delay => !delay.is_empty(),
                InsertStage::Limiter => !limiter.is_empty(),
                InsertStage::AmpCab => !amp_cab.is_empty(),
                InsertStage::MultibandComp => !multiband_comp.is_empty(),
                InsertStage::DeEsser => !deesser.is_empty(),
                InsertStage::VocalRider => !vocal_rider.is_empty(),
                InsertStage::VocalShifter => !vocal_shifter.is_empty(),
                InsertStage::Exciter => !exciter.is_empty(),
            };
            if present {
                active_stages[active_stage_len] = stage;
                active_stage_len += 1;
            }
        }
        Self {
            strip,
            saturation,
            reverb,
            convolution,
            delay,
            delay_params,
            delay_stages,
            sample_delay,
            sample_delay_params,
            modulation,
            limiter,
            limiter_params,
            clipper,
            clipper_params,
            gate,
            gate_params,
            transient,
            transient_params,
            crusher,
            crusher_params,
            comb,
            comb_params,
            noise,
            noise_params,
            amp_cab,
            multiband_comp,
            deesser,
            vocal_rider,
            vocal_shifter,
            exciter,
            declared_delay: chain
                .declared_latency
                .iter()
                .map(|&frames| crate::pdc::DelayLine::new(frames as usize, 2))
                .collect(),
            declared_scratch: vec![0.0; 2 * block_size],
            sample_rate: sample_rate_f32,
            left: vec![0.0; block_size],
            right: vec![0.0; block_size],
            key_left: vec![0.0; block_size],
            key_right: vec![0.0; block_size],
            tape_upsampled: vec![0.0; 2 * block_size],
            tape_scratch: vec![0.0; OS_TAPS - 1 + 2 * block_size],
            active_stages,
            active_stage_len,
        }
    }

    /// 按当前工程 BPM（tempo map 块边界值）重算同步延迟的 `time_s`，保留其余运行参数。
    pub(crate) fn retune_delay_sync(&mut self, bpm: f64) {
        if !bpm.is_finite() || bpm <= 0.0 {
            return;
        }
        for (params, stage) in self.delay_params.iter_mut().zip(self.delay_stages.iter()) {
            if stage.sync_enabled {
                params.time_s = yeban_dsp::device_param::delay_sync_time_s(
                    bpm,
                    stage.sync_num,
                    stage.sync_den,
                    stage.sync_dotted,
                )
                .clamp(0.001, yeban_dsp::delay::MAX_DELAY_SECONDS);
            }
        }
    }
    /// 复位全部器件的时间状态（下一次 `execute` 与"刚编译"逐位等价）。
    pub(crate) fn reset(&mut self) {
        for strip in &mut self.strip {
            strip.reset();
        }
        for saturation in &mut self.saturation {
            saturation.reset();
        }
        for reverb in &mut self.reverb {
            reverb.reset();
        }
        for convolution in &mut self.convolution {
            convolution.reset();
        }
        for delay in &mut self.delay {
            delay.reset();
        }
        for sample_delay in &mut self.sample_delay {
            sample_delay.reset();
        }
        for modulation in &mut self.modulation {
            modulation.reset();
        }
        for limiter in &mut self.limiter {
            limiter.reset();
        }
        for clipper in &mut self.clipper {
            clipper.reset();
        }
        for amp in &mut self.amp_cab {
            amp.reset();
        }
        for mb in &mut self.multiband_comp {
            mb.reset();
        }
        for deess in &mut self.deesser {
            deess.reset();
        }
        for rider in &mut self.vocal_rider {
            rider.reset();
        }
        for shifter in &mut self.vocal_shifter {
            shifter.reset();
        }
        for exc in &mut self.exciter {
            exc.reset();
        }
        for line in &mut self.declared_delay {
            line.reset();
        }
        for gate in &mut self.gate {
            gate.reset();
        }
        for transient in &mut self.transient {
            transient.reset();
        }
        for crusher in &mut self.crusher {
            crusher.reset();
        }
        for [l, r] in &mut self.comb {
            l.reset();
            r.reset();
        }
        for noise in &mut self.noise {
            noise.reset();
        }
    }

    /// 把一个新的**原生绝对值**交给某个插入器件的字段并**重算系数**
    pub(crate) fn apply_device_params(&mut self, field: DeviceParamField, value: f32) {
        match field {
            DeviceParamField::Strip(field) => {
                if let Some(strip) = self.strip.first_mut() {
                    let mut params = strip.params();
                    field.store(&mut params, value);
                    strip.set_params(params);
                }
            }
            DeviceParamField::Tape(field) => {
                if let Some(saturation) = self.saturation.first_mut() {
                    let mut params = saturation.params();
                    field.store(&mut params, value);
                    saturation.set_params(params);
                }
            }
            DeviceParamField::Reverb(field) => {
                if let Some(reverb) = self.reverb.first_mut() {
                    let mut params = reverb.params();
                    field.store(&mut params, value);
                    reverb.set_params(params);
                }
            }
            DeviceParamField::Convolution(field) => {
                if let Some(convolution) = self.convolution.first_mut() {
                    let mut params = convolution.params();
                    field.store(&mut params, value);
                    convolution.set_params(params);
                }
            }
            DeviceParamField::Limiter(field) => {
                if let (Some(params), Some(limiter)) =
                    (self.limiter_params.first_mut(), self.limiter.first_mut())
                {
                    field.store(params, value);
                    let config = params.config(self.sample_rate);
                    limiter.configure(config);
                }
            }
            DeviceParamField::Clipper(field) => {
                if let (Some(params), Some(clipper)) =
                    (self.clipper_params.first_mut(), self.clipper.first_mut())
                {
                    field.store(params, value);
                    clipper.set_params(*params);
                }
            }
            DeviceParamField::Transient(field) => {
                if let Some(params) = self.transient_params.first_mut() {
                    field.store(params, value);
                }
            }
            DeviceParamField::Crusher(field) => {
                if let Some(params) = self.crusher_params.first_mut() {
                    field.store(params, value);
                }
            }
            DeviceParamField::Noise(field) => {
                if let Some(params) = self.noise_params.first_mut() {
                    field.store(params, value);
                }
            }
            DeviceParamField::SampleDelay(field) => {
                if let Some(params) = self.sample_delay_params.first_mut() {
                    field.store(params, value);
                }
            }
            DeviceParamField::Modulation(kind, field) => {
                if let Some(device) = self.modulation.first_mut() {
                    let mut params = device.params();
                    if params.kind == kind {
                        field.store(&mut params, value);
                        device.set_params(params);
                    }
                }
            }
            DeviceParamField::AmpCab(field) => {
                if let Some(device) = self.amp_cab.first_mut() {
                    let mut params = device.params();
                    field.store(&mut params, value);
                    device.set_params(params);
                }
            }
            DeviceParamField::MultibandComp(field) => {
                if let Some(device) = self.multiband_comp.first_mut() {
                    let mut params = device.params();
                    field.store(&mut params, value);
                    device.set_params(params);
                }
            }
            DeviceParamField::DeEsser(field) => {
                if let Some(device) = self.deesser.first_mut() {
                    let mut params = device.params();
                    field.store(&mut params, value);
                    device.set_params(params);
                }
            }
            DeviceParamField::VocalRider(field) => {
                if let Some(device) = self.vocal_rider.first_mut() {
                    let mut params = device.params();
                    field.store(&mut params, value);
                    device.set_params(params);
                }
            }
            DeviceParamField::VocalShifter(field) => {
                if let Some(device) = self.vocal_shifter.first_mut() {
                    let mut params = device.params();
                    field.store(&mut params, value);
                    device.set_params(params);
                }
            }
            DeviceParamField::Exciter(field) => {
                if let Some(device) = self.exciter.first_mut() {
                    let mut params = device.params();
                    field.store(&mut params, value);
                    device.set_params(params);
                }
            }
            DeviceParamField::Gate(field) => {
                if let Some((gate, params)) =
                    self.gate.first_mut().zip(self.gate_params.first_mut())
                {
                    field.store(params, value);
                    *params = params.sanitised();
                    gate.set_params(*params);
                }
            }
            DeviceParamField::Comb(field) => {
                let sample_rate = self.sample_rate;
                if let Some((pair, params)) =
                    self.comb.first_mut().zip(self.comb_params.first_mut())
                {
                    field.store(params, value);
                    *params = params.sanitised();
                    if matches!(
                        field,
                        yeban_dsp::device_param::CombField::FreqHz
                            | yeban_dsp::device_param::CombField::Resonance
                    ) {
                        pair[0].tune(sample_rate, params.freq_hz, params.resonance);
                        pair[1].tune(sample_rate, params.freq_hz, params.resonance);
                    }
                }
            }
            DeviceParamField::Delay(field) => {
                if let Some(params) = self.delay_params.first_mut() {
                    match field {
                        DelayField::TimeS => params.time_s = value,
                        DelayField::Feedback => params.feedback = value,
                        DelayField::Mix => params.mix = value,
                        DelayField::Damp => params.damp = value,
                        DelayField::PingPong => params.ping_pong = value != 0.0,
                        DelayField::OutputDb => params.output_db = value,
                        DelayField::CeilingDb => params.ceiling_db = value,
                        // 同步四字段不可自动化（`DelayField::is_automatable`），
                        // 泳道在 `applicable_device_param` 已被拒，此臂不可达；
                        // 保留穷尽匹配防新增字段静默漏处理。
                        DelayField::SyncEnabled
                        | DelayField::SyncNum
                        | DelayField::SyncDen
                        | DelayField::SyncDotted => {}
                    }
                }
            }
        }
    }

    /// 原地处理一个**立体声交错**块（`buffer.len() == frames * 2`）。
    pub(crate) fn process(&mut self, buffer: &mut [f32]) {
        self.process_impl(buffer, None);
    }

    /// 原地处理一个**立体声交错**块（键模式）：与 [`Self::process`] 共用同一条管线，
    pub(crate) fn process_with_key(&mut self, buffer: &mut [f32], key: &[f32], key_gain: f32) {
        self.process_impl(buffer, Some((key, key_gain)));
    }

    fn process_impl(&mut self, buffer: &mut [f32], key: Option<(&[f32], f32)>) {
        let frames = buffer.len() / 2;
        if frames == 0 {
            return;
        }
        let Self {
            strip,
            saturation,
            reverb,
            convolution,
            delay,
            delay_params,
            delay_stages: _,
            sample_delay,
            sample_delay_params,
            modulation,
            limiter,
            clipper,
            gate,
            gate_params: _,
            transient,
            transient_params,
            crusher,
            crusher_params,
            comb,
            comb_params,
            noise,
            noise_params,
            amp_cab,
            multiband_comp,
            deesser,
            vocal_rider,
            vocal_shifter,
            exciter,
            declared_delay,
            declared_scratch,
            sample_rate,
            left,
            right,
            key_left,
            key_right,
            tape_upsampled,
            tape_scratch,
            active_stages,
            active_stage_len,
            ..
        } = self;
        let (buf_pairs, _) = buffer[..frames * 2].as_chunks::<2>();
        if let Some((key_buf, key_gain)) = key {
            let (key_pairs, _) = key_buf[..frames * 2].as_chunks::<2>();
            for ((((l, r), kl), kr), (&[bl, br], &[kbl, kbr])) in left[..frames]
                .iter_mut()
                .zip(right[..frames].iter_mut())
                .zip(key_left[..frames].iter_mut())
                .zip(key_right[..frames].iter_mut())
                .zip(buf_pairs.iter().zip(key_pairs.iter()))
            {
                *l = bl;
                *r = br;
                *kl = kbl * key_gain;
                *kr = kbr * key_gain;
            }
        } else {
            for ((l, r), &[bl, br]) in left[..frames]
                .iter_mut()
                .zip(right[..frames].iter_mut())
                .zip(buf_pairs.iter())
            {
                *l = bl;
                *r = br;
            }
        }
        for &stage in &active_stages[..*active_stage_len] {
            match stage {
                InsertStage::SampleDelay => {
                    for (sample_delay, params) in
                        sample_delay.iter_mut().zip(sample_delay_params.iter())
                    {
                        sample_delay.process(*params, &mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::Noise => {
                    for (noise, params) in noise.iter_mut().zip(noise_params.iter()) {
                        noise.process_in_place(
                            &mut left[..frames],
                            &mut right[..frames],
                            *params,
                            *sample_rate,
                        );
                    }
                }
                InsertStage::Gate => {
                    if key.is_some() {
                        for gate in gate.iter_mut() {
                            gate.process_stereo_with_key(
                                &mut left[..frames],
                                &mut right[..frames],
                                &key_left[..frames],
                                &key_right[..frames],
                            );
                        }
                    } else {
                        for gate in gate.iter_mut() {
                            gate.process_stereo(&mut left[..frames], &mut right[..frames]);
                        }
                    }
                }
                InsertStage::Strip => {
                    if key.is_some() {
                        for strip in strip.iter_mut() {
                            strip.process_stereo_with_key(
                                &mut left[..frames],
                                &mut right[..frames],
                                &key_left[..frames],
                                &key_right[..frames],
                            );
                        }
                    } else {
                        for strip in strip.iter_mut() {
                            strip.process_stereo(&mut left[..frames], &mut right[..frames]);
                        }
                    }
                }
                InsertStage::Modulation => {
                    for modulation in modulation.iter_mut() {
                        modulation.process_stereo(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::Transient => {
                    for (transient, params) in transient.iter_mut().zip(transient_params.iter()) {
                        transient.process_in_place(
                            &mut left[..frames],
                            &mut right[..frames],
                            *params,
                            *sample_rate,
                        );
                    }
                }
                InsertStage::Tape => {
                    for saturation in saturation.iter_mut() {
                        saturation.process(
                            &mut left[..frames],
                            &mut right[..frames],
                            &mut tape_upsampled[..2 * frames],
                            &mut tape_scratch[..OS_TAPS - 1 + 2 * frames],
                        );
                    }
                }
                InsertStage::Crusher => {
                    for (crusher, params) in crusher.iter_mut().zip(crusher_params.iter()) {
                        crusher.process_in_place(
                            &mut left[..frames],
                            &mut right[..frames],
                            *params,
                            *sample_rate,
                        );
                    }
                }
                InsertStage::Comb => {
                    for (pair, params) in comb.iter_mut().zip(comb_params.iter()) {
                        pair[0].process_in_place_mix(
                            &mut left[..frames],
                            params.mix,
                            params.output_db,
                            params.ceiling_db,
                        );
                        pair[1].process_in_place_mix(
                            &mut right[..frames],
                            params.mix,
                            params.output_db,
                            params.ceiling_db,
                        );
                    }
                }
                InsertStage::Clipper => {
                    for clipper in clipper.iter_mut() {
                        clipper.process(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::Reverb => {
                    for reverb in reverb.iter_mut() {
                        reverb.process(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::Convolution => {
                    for convolution in convolution.iter_mut() {
                        let (conv_pairs, _) = buffer[..frames * 2].as_chunks_mut::<2>();
                        for (pair, (&l, &r)) in conv_pairs
                            .iter_mut()
                            .zip(left[..frames].iter().zip(right[..frames].iter()))
                        {
                            pair[0] = l;
                            pair[1] = r;
                        }
                        convolution.process(&mut buffer[..2 * frames]);
                        let (conv_pairs, _) = buffer[..frames * 2].as_chunks::<2>();
                        for ((l, r), &[bl, br]) in left[..frames]
                            .iter_mut()
                            .zip(right[..frames].iter_mut())
                            .zip(conv_pairs.iter())
                        {
                            *l = bl;
                            *r = br;
                        }
                    }
                }
                InsertStage::Delay => {
                    for (delay, params) in delay.iter_mut().zip(delay_params.iter()) {
                        if DelayField::Mix.sanitise(params.mix) != 0.0 {
                            delay.process(*params, &mut left[..frames], &mut right[..frames]);
                        }
                    }
                }
                InsertStage::Limiter => {
                    for limiter in limiter.iter_mut() {
                        limiter.process_stereo(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::AmpCab => {
                    for amp in amp_cab.iter_mut() {
                        amp.process_stereo(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::MultibandComp => {
                    if key.is_some() {
                        for mb in multiband_comp.iter_mut() {
                            let low_only = mb.params().sidechain_low_only;
                            mb.process_stereo_with_key(
                                &mut left[..frames],
                                &mut right[..frames],
                                &key_left[..frames],
                                &key_right[..frames],
                                low_only,
                            );
                        }
                    } else {
                        for mb in multiband_comp.iter_mut() {
                            mb.process_stereo(&mut left[..frames], &mut right[..frames]);
                        }
                    }
                }
                InsertStage::DeEsser => {
                    for deess in deesser.iter_mut() {
                        deess.process_stereo(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::VocalRider => {
                    for rider in vocal_rider.iter_mut() {
                        rider.process_block(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::VocalShifter => {
                    for shifter in vocal_shifter.iter_mut() {
                        shifter.process_block(&mut left[..frames], &mut right[..frames]);
                    }
                }
                InsertStage::Exciter => {
                    for exc in exciter.iter_mut() {
                        exc.process_stereo(&mut left[..frames], &mut right[..frames]);
                    }
                }
            }
        }
        let (out_pairs, _) = buffer[..frames * 2].as_chunks_mut::<2>();
        for (pair, (&l, &r)) in out_pairs
            .iter_mut()
            .zip(left[..frames].iter().zip(right[..frames].iter()))
        {
            pair[0] = l;
            pair[1] = r;
        }
        // 内部设备声明延迟在链尾实现：节点输出整体延迟声明帧数，PDC
        // 补偿其它通路并 trim onset 后音乐开头完整保留，而不是被裁掉。
        for line in declared_delay.iter_mut() {
            line.process(&buffer[..frames * 2], &mut declared_scratch[..frames * 2]);
            buffer[..frames * 2].copy_from_slice(&declared_scratch[..frames * 2]);
        }
    }
}

#[cfg(test)]
mod vocal_rider_pdc_tests {
    use super::*;
    use yeban_model::EntityId;
    use yeban_model::project::ParameterValue;

    #[test]
    fn vocal_rider_lookahead_reports_pdc_latency_and_respects_bypass() {
        let mut device = DeviceDefinition {
            id: EntityId::new(),
            name: "Vocal Rider".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "vocal_rider_lookahead_ms".to_owned(),
                    value: 10.0,
                    unit: Some("ms".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "vocal_rider_mix".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            plugin: None,
            ir_asset: None,
            latency_samples: 0,
        };
        assert_eq!(
            devices_derived_latency_frames(std::slice::from_ref(&device), 48_000),
            480
        );
        device.bypassed = true;
        assert_eq!(
            devices_derived_latency_frames(std::slice::from_ref(&device), 48_000),
            0
        );
    }
    #[test]
    fn vocal_shifter_pitch_shift_reports_pdc_latency_and_respects_bypass() {
        let mut track = TrackV3::default();
        let mut dev = DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            ..Default::default()
        };
        dev.params.push(yeban_model::ParameterValue {
            name: "vocal_shifter_pitch_st".to_owned(),
            value: -12.0,
            unit: None,
            param_id: None,
        });
        dev.params.push(yeban_model::ParameterValue {
            name: "vocal_shifter_mix".to_owned(),
            value: 0.45,
            unit: None,
            param_id: None,
        });
        track.devices.push(dev);
        assert_eq!(vocal_shifter_latency_frames(&track, 48_000), 770);
        assert_eq!(devices_derived_latency_frames(&track.devices, 48_000), 770);
        track.devices[0].bypassed = true;
        assert_eq!(vocal_shifter_latency_frames(&track, 48_000), 0);
        assert_eq!(devices_derived_latency_frames(&track.devices, 48_000), 0);
    }
    #[test]
    fn amp_cab_builtin_wav_ir_renders_through_track_inserts() {
        let sr = 48_000u32;
        let mut dev_bypass = DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            ..Default::default()
        };
        dev_bypass.params.push(yeban_model::ParameterValue {
            name: "amp_drive".to_owned(),
            value: 0.5,
            unit: None,
            param_id: None,
        });
        dev_bypass.params.push(yeban_model::ParameterValue {
            name: "amp_cab_model".to_owned(),
            value: 0.0,
            unit: None,
            param_id: None,
        });

        let mut dev_ir = dev_bypass.clone();
        dev_ir.ir_asset = Some("ir:cab-4x12-v30".to_owned());

        let chain_bypass = InsertChain::from_devices(&[dev_bypass], sr, 120.0);
        let chain_ir = InsertChain::from_devices(&[dev_ir], sr, 120.0);
        let mut ins_bypass = InsertRuntime::new(&chain_bypass, sr, 1024);
        let mut ins_ir = InsertRuntime::new(&chain_ir, sr, 1024);

        // 10 kHz 高频测试音（立体声交错 1024 帧）
        let mut buf_bypass = vec![0.0_f32; 2048];
        for i in 0..1024 {
            let s = 0.4 * (core::f32::consts::TAU * 10_000.0 * i as f32 / sr as f32).sin();
            buf_bypass[2 * i] = s;
            buf_bypass[2 * i + 1] = s;
        }
        let mut buf_ir = buf_bypass.clone();
        ins_bypass.process(&mut buf_bypass);
        ins_ir.process(&mut buf_ir);

        let rms_bypass =
            (buf_bypass[512..].iter().map(|x| x * x).sum::<f32>() / (2048 - 512) as f32).sqrt();
        let rms_ir =
            (buf_ir[512..].iter().map(|x| x * x).sum::<f32>() / (2048 - 512) as f32).sqrt();
        assert!(
            rms_ir < rms_bypass * 0.55,
            "内置 4x12 V30 WAV 箱体 IR 应显著滚降 10 kHz 刺耳高频: bypass={rms_bypass}, ir={rms_ir}"
        );
    }

    #[test]
    fn multiband_comp_external_sidechain_ducks_low_band_in_track_inserts() {
        let sr = 48_000u32;
        let mut dev = DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            ..Default::default()
        };
        for (name, value) in [
            ("mb_low_hz", 220.0),
            ("mb_high_hz", 2600.0),
            ("mb_low_thresh_db", -24.0),
            ("mb_low_ratio", 10.0),
            ("mb_mid_thresh_db", -24.0),
            ("mb_mid_ratio", 10.0),
            ("mb_attack_ms", 2.0),
            ("mb_release_ms", 60.0),
            ("mb_sc_low_only", 1.0),
        ] {
            dev.params.push(yeban_model::ParameterValue {
                name: name.to_owned(),
                value,
                unit: None,
                param_id: None,
            });
        }

        let chain = InsertChain::from_devices(&[dev], sr, 120.0);
        let mut ins = InsertRuntime::new(&chain, sr, 2048);

        let frames = 2048usize;
        let mut bass_lo = vec![0.0_f32; frames * 2];
        let mut kick_key = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let b = 0.03 * (core::f32::consts::TAU * 80.0 * i as f32 / sr as f32).sin();
            let k = 0.8 * (core::f32::consts::TAU * 60.0 * i as f32 / sr as f32).sin();
            bass_lo[2 * i] = b;
            bass_lo[2 * i + 1] = b;
            kick_key[2 * i] = k;
            kick_key[2 * i + 1] = k;
        }
        let in_rms = (bass_lo[1024..].iter().map(|x| x * x).sum::<f32>()
            / (frames * 2 - 1024) as f32)
            .sqrt();
        ins.process_with_key(&mut bass_lo, &kick_key, 1.0);
        let out_rms = (bass_lo[1024..].iter().map(|x| x * x).sum::<f32>()
            / (frames * 2 - 1024) as f32)
            .sqrt();
        assert!(
            out_rms < in_rms * 0.45,
            "TrackInserts 外部底鼓侧链应压低多段压缩低频段: in={in_rms}, out={out_rms}"
        );
    }

    #[test]
    fn forced_vocal_shifter_lifts_from_zero_mix_via_device_param_automation() {
        let dev = DeviceDefinition {
            id: EntityId::new(),
            name: "Vocal Shifter".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "vocal_shifter_pitch_st".to_owned(),
                    value: 12.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "vocal_shifter_mix".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
            ],
            plugin: None,
            ir_asset: None,
            latency_samples: 0,
        };
        // 静态 mix=0，但强制实例化开启（模拟自动化曲线从 0 拉起到 1）。
        let chain =
            InsertChain::from_devices(&[dev], 48_000, 120.0).with_forced_vocal_shifter(true);
        let mut rt = InsertRuntime::new(&chain, 48_000, 256);

        let mut dry_buf = vec![0.0f32; 256 * 2];
        for i in 0..256 {
            let s = 0.4 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 48_000.0).sin();
            dry_buf[2 * i] = s;
            dry_buf[2 * i + 1] = s;
        }
        let orig = dry_buf.clone();
        rt.process(&mut dry_buf);
        let dry_diff: f32 = dry_buf
            .iter()
            .zip(orig.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(dry_diff < 1e-4, "mix=0 时应直通干声，diff={dry_diff}");

        let field =
            DeviceParamField::from_name("vocal_shifter_mix").expect("应识别 vocal_shifter_mix");
        rt.apply_device_params(field, 1.0);
        let mut wet_buf = orig.clone();
        for _ in 0..6 {
            wet_buf.copy_from_slice(&orig);
            rt.process(&mut wet_buf);
        }
        let wet_diff: f32 = wet_buf
            .iter()
            .zip(orig.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            wet_diff > 0.05,
            "自动化拉起 vocal_shifter_mix=1.0 后应输出移调湿声，diff={wet_diff}"
        );
    }

    #[test]
    fn device_param_field_resolves_all_six_studio_plugins() {
        for (name, expect_auto) in [
            ("amp_drive", true),
            ("amp_cab_model", true),
            ("mb_low_thresh_db", true),
            ("mb_sc_low_only", true),
            ("deesser_threshold_db", true),
            ("deesser_q", true),
            ("vocal_rider_target_db", true),
            ("vocal_rider_lookahead_ms", false),
            ("vocal_shifter_pitch_st", true),
            ("vocal_shifter_formant_st", true),
            ("micropitch_cents", true),
        ] {
            let field = DeviceParamField::from_name(name)
                .unwrap_or_else(|| panic!("DeviceParamField 应识别 {name}"));
            assert_eq!(
                field.is_automatable(),
                expect_auto,
                "{name} is_automatable 不符合预期"
            );
        }
    }
}

#[cfg(test)]
mod delay_tempo_tests {
    use super::*;
    use yeban_model::EntityId;
    use yeban_model::project::{DeviceKind, ParameterValue};

    #[test]
    fn retune_delay_sync_follows_bpm_changes() {
        let device = DeviceDefinition {
            id: EntityId::new(),
            name: "Sync Delay".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "delay_sync_enabled".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "delay_sync_num".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "delay_sync_den".to_owned(),
                    value: 4.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "delay_sync_dotted".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "delay_mix".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            plugin: None,
            ir_asset: None,
            latency_samples: 0,
        };
        let chain = InsertChain::from_devices(std::slice::from_ref(&device), 48_000, 120.0);
        assert!((chain.delay()[0].time_s - 0.5).abs() < 0.001);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        runtime.retune_delay_sync(60.0);
        assert!(
            (runtime.delay_params[0].time_s - 1.0).abs() < 0.001,
            "60 BPM 四分音符同步延迟应为 1.0s，实际 {}",
            runtime.delay_params[0].time_s
        );
    }
}
