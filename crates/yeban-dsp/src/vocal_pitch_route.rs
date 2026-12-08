//! 75 音分混合移调路由：渲染路由框架（P0-1，vocaledit Phase 2 第二项）。

use crate::vocal_pitch_shift::{
    ChunkRoute, DEFAULT_CHUNK_SAMPLES, MAX_SHIFT_CENTS, PitchShiftConfig, PitchShiftReceipt,
    PitchShifter,
};
use std::error::Error;
use std::fmt;
use std::path::PathBuf;

/// 默认路由阈值（音分）：块内任一有声帧 `|偏差| ≥ 75.0` 则整 chunk 走神经腿。
pub const DEFAULT_VOCODER_THRESHOLD_CENTS: f32 = 75.0;
/// 路由阈值上限（音分）：与移调器最大移调量同口径。
pub const MAX_VOCODER_THRESHOLD_CENTS: f32 = MAX_SHIFT_CENTS;

/// 声码器权重配置：只含可选权重路径，不含权重本身。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VocoderConfig {
    /// 声码器权重文件路径（用户自行下载）。`None` 表示未配置。
    pub weights_path: Option<PathBuf>,
}

impl VocoderConfig {
    /// 校验：已给的路径不得是空路径。
    pub fn validate(&self) {
        if let Some(path) = &self.weights_path {
            assert!(
                !path.as_os_str().is_empty(),
                "vocoder weights_path must not be empty"
            );
        }
    }
}

/// 混合移调路由配置：全部阈值与开关均可配置，默认值钉死（见各字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct PitchRouteConfig {
    /// 路由总开关。默认 `false`（关闭＝Phase 1 路，不修音高）。
    pub enabled: bool,
    /// 路由阈值（音分）：块内任一有声帧 `|偏差| ≥ 此值` 则整 chunk
    pub vocoder_threshold_cents: f32,
    /// chunk 长度（采样数）：路由与收据的单位。默认
    pub chunk_samples: usize,
    /// 声码器权重配置（可选路径）。
    pub vocoder: VocoderConfig,
}

impl Default for PitchRouteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            vocoder_threshold_cents: DEFAULT_VOCODER_THRESHOLD_CENTS,
            chunk_samples: DEFAULT_CHUNK_SAMPLES,
            vocoder: VocoderConfig::default(),
        }
    }
}

impl PitchRouteConfig {
    /// 校验全部字段。不合法时 panic（构造期错误，不应进入渲染）。
    pub fn validate(&self) {
        assert!(
            self.vocoder_threshold_cents > 0.0
                && self.vocoder_threshold_cents <= MAX_VOCODER_THRESHOLD_CENTS,
            "vocoder_threshold_cents {} must be in (0, {}]",
            self.vocoder_threshold_cents,
            MAX_VOCODER_THRESHOLD_CENTS
        );
        assert!(self.chunk_samples > 0, "chunk_samples must be > 0");
        self.vocoder.validate();
    }
}

/// 神经声码器后端错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VocoderError {
    /// 声码器权重未配置：渲染不得静默回落干声，必须大声失败。
    NotConfigured,
    /// 后端自身失败（模型加载、推理、输出长度不符等），附原因。
    Backend(String),
}

impl fmt::Display for VocoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VocoderError::NotConfigured => write!(
                f,
                "neural vocoder is not configured: set PitchRouteConfig.vocoder.weights_path to a user-downloaded weights file (weights are never bundled in the repo)"
            ),
            VocoderError::Backend(reason) => write!(f, "neural vocoder backend failed: {reason}"),
        }
    }
}

impl Error for VocoderError {}

/// 路由错误：神经腿失败，或调用方输入不合法。
#[derive(Debug)]
pub enum RouteError {
    /// 神经声码器后端失败（含未配置）。
    Vocoder(VocoderError),
    /// 调用方输入不合法（帧长为 0、chunk 不是帧的整数倍等）。
    InvalidInput(&'static str),
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RouteError::Vocoder(err) => write!(f, "{err}"),
            RouteError::InvalidInput(msg) => write!(f, "invalid router input: {msg}"),
        }
    }
}

impl Error for RouteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            RouteError::Vocoder(err) => Some(err),
            RouteError::InvalidInput(_) => None,
        }
    }
}

impl From<VocoderError> for RouteError {
    fn from(err: VocoderError) -> Self {
        RouteError::Vocoder(err)
    }
}

/// 神经声码器后端 trait（最小接口，P0-1 接口版）。
pub trait NeuralVocoderBackend {
    /// 重合成一个 chunk。返回的 chunk 长度必须等于输入 chunk 长度；
    fn resynthesize(
        &mut self,
        warped_chunk: &[f32],
        target_f0_hz: &[f32],
        sample_rate: f32,
    ) -> Result<Vec<f32>, VocoderError>;
}

/// 未配置的神经后端：任何调用都返回 [`VocoderError::NotConfigured`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UnconfiguredVocoder;

impl NeuralVocoderBackend for UnconfiguredVocoder {
    fn resynthesize(
        &mut self,
        _warped_chunk: &[f32],
        _target_f0_hz: &[f32],
        _sample_rate: f32,
    ) -> Result<Vec<f32>, VocoderError> {
        Err(VocoderError::NotConfigured)
    }
}

/// 一个 chunk 是否走神经腿（任一有声帧超阈则整 chunk 走神经的语义）。
pub fn chunk_needs_vocoder(
    frame_deviations_cents: &[f32],
    frame_voiced: &[bool],
    threshold_cents: f32,
) -> bool {
    frame_deviations_cents
        .iter()
        .zip(frame_voiced.iter())
        .any(|(dev, voiced)| *voiced && dev.abs() >= threshold_cents)
}

/// 75 音分混合移调路由器：DSP 腿（P1-1 移调器）＋ 神经腿（后端 trait）。
pub struct HybridPitchRouter {
    sample_rate: f32,
    config: PitchRouteConfig,
    fade_samples: usize,
    shifter: PitchShifter,
    backend: Box<dyn NeuralVocoderBackend>,
}

impl HybridPitchRouter {
    /// 构造路由器。两份配置都会校验（见
    pub fn new(
        sample_rate: f32,
        config: PitchRouteConfig,
        shift_config: PitchShiftConfig,
        backend: Box<dyn NeuralVocoderBackend>,
    ) -> Self {
        config.validate();
        assert!(
            sample_rate >= crate::MIN_SAMPLE_RATE,
            "sample_rate {sample_rate} is below {}",
            crate::MIN_SAMPLE_RATE
        );
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fade_samples = (shift_config.transition_fade_s * sample_rate)
            .round()
            .max(0.0) as usize;
        Self {
            sample_rate,
            config,
            fade_samples,
            shifter: PitchShifter::new(sample_rate, shift_config),
            backend,
        }
    }

    /// 用未配置后端构造路由器（权重未配置时神经腿大声失败）。
    pub fn with_unconfigured_backend(
        sample_rate: f32,
        config: PitchRouteConfig,
        shift_config: PitchShiftConfig,
    ) -> Self {
        Self::new(
            sample_rate,
            config,
            shift_config,
            Box::new(UnconfiguredVocoder),
        )
    }

    /// 路由一整段 warped 后单声道音频。
    pub fn route(
        &mut self,
        warped: &[f32],
        deviations_cents: &[f32],
        voiced: &[bool],
        target_f0_hz: &[f32],
        frame_samples: usize,
    ) -> Result<(Vec<f32>, PitchShiftReceipt), RouteError> {
        if frame_samples == 0 {
            return Err(RouteError::InvalidInput("frame_samples must be > 0"));
        }
        let chunk = self.config.chunk_samples;
        if !chunk.is_multiple_of(frame_samples) {
            return Err(RouteError::InvalidInput(
                "chunk_samples must be a multiple of frame_samples",
            ));
        }
        let frames_per_chunk = chunk / frame_samples;
        let n_chunks = warped.len().div_ceil(chunk);
        let mut receipt = PitchShiftReceipt::default();
        if warped.is_empty() {
            return Ok((Vec::new(), receipt));
        }
        let mut needs_vocoder = Vec::with_capacity(n_chunks);
        let mut correction = Vec::with_capacity(n_chunks);
        let mut max_abs = Vec::with_capacity(n_chunks);
        let mut voiced_any = Vec::with_capacity(n_chunks);
        for c in 0..n_chunks {
            let frame_start = c * frames_per_chunk;
            let frame_end = ((c + 1) * frames_per_chunk).min(deviations_cents.len());
            let devs = if frame_start < frame_end {
                &deviations_cents[frame_start..frame_end]
            } else {
                &[]
            };
            let vcs = if frame_start < voiced.len() {
                &voiced[frame_start..voiced.len().min((c + 1) * frames_per_chunk)]
            } else {
                &[]
            };
            let mut sum = 0.0f32;
            let mut count = 0usize;
            let mut max = 0.0f32;
            for (dev, v) in devs.iter().zip(vcs.iter()) {
                if *v {
                    sum += *dev;
                    count += 1;
                    if dev.abs() > max {
                        max = dev.abs();
                    }
                }
            }
            needs_vocoder.push(chunk_needs_vocoder(
                devs,
                vcs,
                self.config.vocoder_threshold_cents,
            ));
            correction.push(if count > 0 { sum / count as f32 } else { 0.0 });
            max_abs.push(max);
            voiced_any.push(count > 0);
        }
        if !self.config.enabled {
            for c in 0..n_chunks {
                receipt.chunks.push(crate::vocal_pitch_shift::ChunkReceipt {
                    chunk_index: c,
                    route: ChunkRoute::Passthrough,
                    cents_applied: 0.0,
                    max_abs_deviation_cents: max_abs[c],
                    voiced: voiced_any[c],
                    period_samples: None,
                    periods_inserted: 0,
                    periods_deleted: 0,
                    transition_fade: false,
                });
            }
            return Ok((warped.to_vec(), receipt));
        }
        let mut neural_out: Vec<Option<Vec<f32>>> = Vec::with_capacity(n_chunks);
        for (c, needs) in needs_vocoder.iter().enumerate() {
            if !*needs {
                neural_out.push(None);
                continue;
            }
            let start = c * chunk;
            let end = (start + chunk).min(warped.len());
            let frame_start = c * frames_per_chunk;
            let mut f0 = vec![0.0f32; frames_per_chunk];
            for (i, slot) in f0.iter_mut().enumerate() {
                if let Some(v) = target_f0_hz.get(frame_start + i) {
                    *slot = *v;
                }
            }
            let resynth = self
                .backend
                .resynthesize(&warped[start..end], &f0, self.sample_rate)?;
            if resynth.len() != end - start {
                return Err(RouteError::Vocoder(VocoderError::Backend(format!(
                    "vocoder output length {} != chunk length {}",
                    resynth.len(),
                    end - start
                ))));
            }
            neural_out.push(Some(resynth));
        }
        let schedule: Vec<f32> = (0..n_chunks)
            .map(|c| if needs_vocoder[c] { 0.0 } else { correction[c] })
            .collect();
        let (mut output, dsp_receipt) =
            self.shifter
                .process_with_shift_schedule(warped, &voiced_any, &schedule);
        let mut neural_count = 0u32;
        let mut inserted_total = 0u32;
        let mut deleted_total = 0u32;
        for c in 0..n_chunks {
            let start = c * chunk;
            let end = (start + chunk).min(warped.len());
            let mut chunk_receipt = dsp_receipt.chunks[c].clone();
            chunk_receipt.chunk_index = c;
            chunk_receipt.max_abs_deviation_cents = max_abs[c];
            chunk_receipt.voiced = voiced_any[c];
            if needs_vocoder[c] {
                let resynth = neural_out[c].take().expect("neural output missing");
                let len = end - start;
                let enter_from_dsp = c > 0 && !needs_vocoder[c - 1];
                let exit_to_dsp = c + 1 < n_chunks && !needs_vocoder[c + 1];
                let fade_len = self.fade_samples.min(len / 2);
                let head_fade = if enter_from_dsp { fade_len } else { 0 };
                let tail_fade = if exit_to_dsp { fade_len } else { 0 };

                for (i, &neural) in resynth.iter().enumerate().take(head_fade) {
                    let w = i as f32 / head_fade as f32;
                    output[start + i] = (1.0 - w) * output[start + i] + w * neural;
                }
                output[start + head_fade..end - tail_fade]
                    .copy_from_slice(&resynth[head_fade..len - tail_fade]);
                for i in 0..tail_fade {
                    let idx = len - tail_fade + i;
                    let w = (i + 1) as f32 / tail_fade as f32;
                    output[start + idx] = (1.0 - w) * resynth[idx] + w * output[start + idx];
                }

                chunk_receipt.route = ChunkRoute::NeuralVocoder;
                chunk_receipt.cents_applied = correction[c];
                chunk_receipt.period_samples = None;
                chunk_receipt.periods_inserted = 0;
                chunk_receipt.periods_deleted = 0;
                chunk_receipt.transition_fade = head_fade > 0 || tail_fade > 0;
                neural_count += 1;
            } else {
                if correction[c].abs() < f32::EPSILON {
                    chunk_receipt.route = ChunkRoute::Passthrough;
                    chunk_receipt.cents_applied = 0.0;
                    chunk_receipt.period_samples = None;
                }
                inserted_total += chunk_receipt.periods_inserted;
                deleted_total += chunk_receipt.periods_deleted;
            }
            receipt.chunks.push(chunk_receipt);
        }
        receipt.periods_inserted = inserted_total;
        receipt.periods_deleted = deleted_total;
        receipt.neural_chunks = neural_count;
        Ok((output, receipt))
    }
}

/// warped 后第二层决策入口：先 timemap 对时，再按偏差路由修正音高。
#[allow(clippy::too_many_arguments)]
pub fn route_warped_audio(
    warped: &[f32],
    sample_rate: f32,
    deviations_cents: &[f32],
    voiced: &[bool],
    target_f0_hz: &[f32],
    frame_samples: usize,
    route_config: PitchRouteConfig,
    shift_config: PitchShiftConfig,
    backend: Box<dyn NeuralVocoderBackend>,
) -> Result<(Vec<f32>, PitchShiftReceipt), RouteError> {
    let mut router = HybridPitchRouter::new(sample_rate, route_config, shift_config, backend);
    router.route(
        warped,
        deviations_cents,
        voiced,
        target_f0_hz,
        frame_samples,
    )
}
