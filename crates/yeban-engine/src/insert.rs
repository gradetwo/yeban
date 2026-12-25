//! **每轨插入器件**的引擎侧接线：把 `TrackV3.devices` 里的内置效果器投影成

use yeban_model::DeviceDefinition;

pub use yeban_dsp::amp_cab::{AmpCab, AmpCabParams};
pub use yeban_dsp::channel_strip::ChannelStrip as DspChannelStrip;
pub use yeban_dsp::channel_strip::{
    ChannelStrip, ChannelStripParams, FilterParams, MAX_CUTOFF_HZ, MAX_GAIN_DB, MIN_CUTOFF_HZ,
    MIN_GAIN_DB,
};
pub use yeban_dsp::clipper::{Clipper, ClipperParams};
pub use yeban_dsp::comb::{CombFilter, CombParams};
pub use yeban_dsp::compressor::{Compressor, CompressorParams};
pub use yeban_dsp::convolution_reverb::ConvolutionReverb as DspConvolutionReverb;
pub use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
pub use yeban_dsp::deesser::{DeEsser, DeEsserParams};
pub use yeban_dsp::delay::Delay as DspDelay;
pub use yeban_dsp::delay::{Delay, DelayParams};
use yeban_dsp::device_param::DelayStageParams;
pub use yeban_dsp::exciter::{Exciter, ExciterParams};
pub use yeban_dsp::gate::{GateMode, NoiseGate, NoiseGateParams};
pub use yeban_dsp::limiter::{InsertLimiter, LimiterParams};
pub use yeban_dsp::modulation::{Modulation, ModulationKind, ModulationParams};
pub use yeban_dsp::multiband_comp::{MultibandComp, MultibandCompParams};
pub use yeban_dsp::noise_source::{NoiseParams, NoiseSource};
pub use yeban_dsp::reverb::Reverb as DspReverb;
pub use yeban_dsp::reverb::{Reverb, ReverbParams};
pub use yeban_dsp::sample_delay::SampleDelay as DspSampleDelay;
pub use yeban_dsp::sample_delay::{SampleDelay, SampleDelayParams};
pub use yeban_dsp::shaping::{BitCrusher, CrushParams, EqParams, TransientParams, TransientShaper};
pub use yeban_dsp::tape::{TapeParams, TapeSaturation};
pub use yeban_dsp::vocal_rider::{VocalRider, VocalRiderParams};
pub use yeban_dsp::vocal_shifter::{VocalShifter, VocalShifterParams};
use yeban_mix as projection;
pub use yeban_mix::CANONICAL_INSERT_STAGES;
pub use yeban_mix::ConvolutionPlan;
pub use yeban_mix::InsertStage;
pub use yeban_mix::convolution_ir_capacity_frames;
pub use yeban_mix::convolution_ir_frames;
#[doc(hidden)]
pub use yeban_mix::synthesise_impulse_response;

/// 一条轨的**插入链**投影（六件器件：通道条、磁带饱和、混响、卷积混响、乒乓延迟与采样延迟）。
#[derive(Clone, Debug, PartialEq)]
pub struct InsertParams {
    /// 本轨的通道条参数（按设备链顺序；空 = 本轨**没有**通道条，实时侧那段跳过）。
    strip: Vec<ChannelStripParams>,
    /// 本轨的磁带饱和参数（按设备链顺序；空 = 本轨**没有**磁带饱和，离线链那段跳过；
    saturation: Vec<TapeParams>,
    /// 本轨的混响参数（按设备链顺序；空 = 本轨**没有**混响，实时侧那段跳过）。
    reverb: Vec<ReverbParams>,
    /// 本轨的**卷积混响计划**（按设备链顺序；空 = 本轨**没有**卷积混响，实时侧那段跳过）。
    convolution: Vec<ConvolutionPlan>,
    /// 本轨的**乒乓延迟参数**（按设备链顺序；空 = 本轨**没有**延迟，实时侧那段跳过）。
    delay: Vec<DelayParams>,
    /// 与 `delay` 一一对应的延迟阶段参数（保留 sync 开关，tempo map 变化时重算）。
    delay_stages: Vec<DelayStageParams>,
    /// 本轨的**采样延迟参数**（按设备链顺序；空 = 本轨**没有**采样延迟，实时侧那段跳过）。
    sample_delay: Vec<SampleDelayParams>,
    /// 本轨的**调制效果参数**（合唱 / 镶边 / 颤音；按设备链顺序）。
    modulation: Vec<ModulationParams>,
    /// 本轨的**削波器参数**（按设备链顺序；空 = 本轨没有削波器，实时侧跳过）。
    clipper: Vec<ClipperParams>,
    /// 本轨的**噪声门 / 侧链闪避器参数**（按设备链顺序）。
    gate: Vec<NoiseGateParams>,
    /// 本轨的**插入式限制器参数**（按设备链顺序）。
    limiter: Vec<LimiterParams>,
    /// 本轨的**瞬态塑形参数**（按设备链顺序）。
    transient: Vec<TransientParams>,
    /// 本轨的**比特碾碎参数**（按设备链顺序）。
    crusher: Vec<CrushParams>,
    /// 本轨的**反馈梳状滤波器参数**（按设备链顺序）。
    comb: Vec<CombParams>,
    /// 本轨的**噪声源参数**（按设备链顺序）。
    noise: Vec<NoiseParams>,
    /// 本轨的**吉他箱头 + 箱体 IR 参数**（按设备链顺序）。
    amp_cab: Vec<AmpCabParams>,
    /// 与 `amp_cab` 一一对应的自定义真实箱体 FIR IR。
    amp_cab_ir: Vec<Option<[f32; yeban_dsp::amp_cab::CAB_IR_TAPS]>>,
    /// 本轨的**三段多段压缩参数**（按设备链顺序）。
    multiband_comp: Vec<MultibandCompParams>,
    /// 本轨的**专属齿音消除器参数**（按设备链顺序）。
    deesser: Vec<DeEsserParams>,
    exciter: Vec<ExciterParams>,
    /// 本轨的**前瞻式自动人声电平骑乘器参数**（按设备链顺序）。
    vocal_rider: Vec<VocalRiderParams>,
    /// 本轨的**实时共振峰移调器参数**（按设备链顺序）。
    vocal_shifter: Vec<VocalShifterParams>,
    /// 本轨的**插入链执行顺序**（按设备链声明顺序投影）。
    stage_order: [InsertStage; 20],
}

/// 设备链里**通道条来源**的下标（`None` = 整条链没有通道条来源）。
#[must_use]
pub fn strip_source_index(devices: &[DeviceDefinition]) -> Option<usize> {
    projection::strip_source_index(devices)
}

impl InsertParams {
    /// **空链**：实时侧对这条轨整段跳过 ⇒ 输出逐位不变。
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
            clipper: Vec::new(),
            gate: Vec::new(),
            limiter: Vec::new(),
            transient: Vec::new(),
            crusher: Vec::new(),
            comb: Vec::new(),
            noise: Vec::new(),
            amp_cab: Vec::new(),
            amp_cab_ir: Vec::new(),
            multiband_comp: Vec::new(),
            deesser: Vec::new(),
            exciter: Vec::new(),
            vocal_rider: Vec::new(),
            vocal_shifter: Vec::new(),
            stage_order: CANONICAL_INSERT_STAGES,
        }
    }
    /// 从模型层的设备链投影（**构造期**；见模块文档 §4、§8 与 §9 的规则表）。
    ///
    /// 不含真实 IR 解析：卷积设备走参数化合成 IR。需要真实 IR 时用
    /// [`Self::from_devices_with_ir`]。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition], sample_rate: u32, bpm: f64) -> Self {
        Self::from_devices_with_ir(devices, sample_rate, bpm, &|_| None)
    }

    /// 带真实 IR 解析的投影（**构造期**；实时侧 P1 真实 IR）。
    ///
    /// `ir_resolver` 按卷积设备的 `ir_asset` 哈希返回 WAV/AIFF 字节；解析成功时
    /// 烘焙真实 IR 覆盖参数化合成 IR，解析失败（返回 `None` 或解码失败）时
    /// **回退**到合成 IR，保证工程仍可播放。与离线渲染
    /// `yeban_render::InsertChain::from_devices_with_ir` 同一口径。
    #[must_use]
    pub fn from_devices_with_ir(
        devices: &[DeviceDefinition],
        sample_rate: u32,
        bpm: f64,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Self {
        let p = projection::InsertProjection::from_devices_with_ir(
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
            clipper: p.clipper,
            gate: p.gate,
            limiter: p.limiter,
            transient: p.transient,
            crusher: p.crusher,
            comb: p.comb,
            noise: p.noise,
            amp_cab: p.amp_cab,
            amp_cab_ir: p.amp_cab_ir,
            multiband_comp: p.multiband_comp,
            deesser: p.deesser,
            exciter: p.exciter,
            vocal_rider: p.vocal_rider,
            vocal_shifter: p.vocal_shifter,
            stage_order: p.stage_order,
        }
    }

    /// 本轨的**通道条参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn strip(&self) -> &[ChannelStripParams] {
        &self.strip
    }

    /// 本轨的**混响参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn reverb(&self) -> &[ReverbParams] {
        &self.reverb
    }

    /// 本轨的**磁带饱和参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn saturation(&self) -> &[TapeParams] {
        &self.saturation
    }

    /// 本轨的**卷积混响计划**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn convolution(&self) -> &[ConvolutionPlan] {
        &self.convolution
    }

    /// 本轨的**乒乓延迟参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn delay(&self) -> &[DelayParams] {
        &self.delay
    }

    /// 与 [`Self::delay`] 一一对应的延迟阶段参数。
    #[must_use]
    pub fn delay_stages(&self) -> &[DelayStageParams] {
        &self.delay_stages
    }

    /// 本轨的**采样延迟参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn sample_delay(&self) -> &[SampleDelayParams] {
        &self.sample_delay
    }

    /// 本轨的**调制效果参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn modulation(&self) -> &[ModulationParams] {
        &self.modulation
    }

    /// 本轨的**削波器参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn clipper(&self) -> &[ClipperParams] {
        &self.clipper
    }

    /// 本轨的**噪声门 / 侧链闪避器参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn gate(&self) -> &[NoiseGateParams] {
        &self.gate
    }

    /// 本轨的**插入式限制器参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn limiter(&self) -> &[LimiterParams] {
        &self.limiter
    }

    /// 本轨的**瞬态塑形参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn transient(&self) -> &[TransientParams] {
        &self.transient
    }

    /// 本轨的**比特碾碎参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn crusher(&self) -> &[CrushParams] {
        &self.crusher
    }

    /// 本轨的**反馈梳状滤波器参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn comb(&self) -> &[CombParams] {
        &self.comb
    }

    /// 本轨的**噪声源参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn noise(&self) -> &[NoiseParams] {
        &self.noise
    }

    /// 本轨的**吉他箱头 + 箱体 IR 参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn amp_cab(&self) -> &[AmpCabParams] {
        &self.amp_cab
    }

    /// 与 `amp_cab()` 一一对应的自定义箱体 FIR IR。
    #[must_use]
    pub fn amp_cab_ir(&self) -> &[Option<[f32; yeban_dsp::amp_cab::CAB_IR_TAPS]>] {
        &self.amp_cab_ir
    }

    /// 本轨的**三段多段压缩参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn multiband_comp(&self) -> &[MultibandCompParams] {
        &self.multiband_comp
    }

    /// 本轨的**专属齿音消除器参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn deesser(&self) -> &[DeEsserParams] {
        &self.deesser
    }

    /// 取出全部未旁路且生效的带通谐波激励器参数（按链上顺序）。
    #[must_use]
    pub fn exciter(&self) -> &[ExciterParams] {
        &self.exciter
    }

    /// 本轨的**前瞻式自动人声电平骑乘器参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn vocal_rider(&self) -> &[VocalRiderParams] {
        &self.vocal_rider
    }

    /// 本轨的**实时共振峰移调器参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn vocal_shifter(&self) -> &[VocalShifterParams] {
        &self.vocal_shifter
    }

    /// 本轨或逐件链的插入阶段执行顺序。
    #[must_use]
    pub const fn stage_order(&self) -> &[InsertStage; 20] {
        &self.stage_order
    }

    /// 本轨通道条的**动态级**参数（`ChannelStripParams::compressor` 的直读）。
    #[must_use]
    pub fn compressor(&self) -> Option<CompressorParams> {
        self.strip.first().map(|strip| strip.compressor)
    }

    /// 本链是否为空（没有任何激活的器件）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strip.is_empty()
            && self.saturation.is_empty()
            && self.reverb.is_empty()
            && self.convolution.is_empty()
            && self.delay.is_empty()
            && self.sample_delay.is_empty()
            && self.modulation.is_empty()
            && self.clipper.is_empty()
            && self.gate.is_empty()
            && self.limiter.is_empty()
            && self.transient.is_empty()
            && self.crusher.is_empty()
            && self.comb.is_empty()
            && self.noise.is_empty()
            && self.amp_cab.is_empty()
            && self.multiband_comp.is_empty()
            && self.deesser.is_empty()
            && self.exciter.is_empty()
            && self.vocal_rider.is_empty()
            && self.vocal_shifter.is_empty()
    }
}

impl Default for InsertParams {
    fn default() -> Self {
        Self::empty()
    }
}
