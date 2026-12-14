//! 采样率转换：`rubato` 的 sinc（多相）重采样封装 [ARCH-DSP-002]。

use std::cell::RefCell;

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Resampler, SincInterpolationParameters, WindowFunction};

const MAX_CACHED_RESAMPLERS: usize = 4;

type ResamplerKey = (u32, u32, usize);
type ResamplerPool = Vec<(ResamplerKey, Async<f32>)>;

thread_local! {
    /// 线程本地复用的 sinc 重采样器池：避免每次调用重建 129×256 抽头多相滤波器表。
    /// `rubato::Async::reset()` 会将所有延迟线与状态复位到与 `new_sinc` 逐位一致的初态。
    static RESAMPLER_POOL: RefCell<ResamplerPool> = const { RefCell::new(Vec::new()) };
}

fn take_or_build_resampler(
    in_rate: u32,
    out_rate: u32,
    channels_usize: usize,
) -> DecodeResult<Async<f32>> {
    let key = (in_rate, out_rate, channels_usize);
    let cached = RESAMPLER_POOL.with(|cell| {
        let mut pool = cell.borrow_mut();
        pool.iter()
            .position(|(k, _)| *k == key)
            .map(|idx| pool.remove(idx).1)
    });
    if let Some(mut resampler) = cached {
        resampler.reset();
        return Ok(resampler);
    }
    let ratio = f64::from(out_rate) / f64::from(in_rate);
    let parameters = SincInterpolationParameters::new(256, WindowFunction::BlackmanHarris2);
    Async::<f32>::new_sinc(
        ratio,
        MAX_RELATIVE_RATIO,
        &parameters,
        CHUNK_FRAMES,
        channels_usize,
        FixedAsync::Input,
    )
    .map_err(|err| DecodeError::ResamplerConfiguration {
        detail: format!("{err:?}"),
    })
}

fn return_resampler(in_rate: u32, out_rate: u32, channels_usize: usize, resampler: Async<f32>) {
    RESAMPLER_POOL.with(|cell| {
        let mut pool = cell.borrow_mut();
        if pool.len() >= MAX_CACHED_RESAMPLERS {
            pool.pop();
        }
        pool.insert(0, ((in_rate, out_rate, channels_usize), resampler));
    });
}

use crate::asset::{DecodeFacts, DecodedAsset, PcmFormat};
use crate::duration::Reconciliation;
use crate::error::{DecodeError, DecodeResult};
use crate::limits::{self, LimitViolation, PcmBudget};

/// sinc 滤波器抽头数 —— 与上游构造参数里的字面量 `256` 是同一个被钉死的值。
pub const SINC_LEN: usize = 256;

/// 内部处理分块（帧）。
pub const CHUNK_FRAMES: usize = 1024;

/// 允许在构造后调整比例的最大倍数 —— 固定为 `1.0`。
pub const MAX_RELATIVE_RATIO: f64 = 1.0;

/// 本模块保证的预填充（前置静音）帧数：**0**。
pub const PREFILL_FRAMES: u64 = 0;

/// 把一段交织 `f32` 从 `in_rate` 转换到 `out_rate`（使用[默认预算][PcmBudget::default]）。
pub fn resample_interleaved(
    samples: &[f32],
    channels: u16,
    in_rate: u32,
    out_rate: u32,
) -> DecodeResult<Vec<f32>> {
    resample_interleaved_with_budget(samples, channels, in_rate, out_rate, &PcmBudget::default())
}

/// 把一段交织 `f32` 从 `in_rate` 转换到 `out_rate`，所有资源上限走 `budget`。
pub fn resample_interleaved_with_budget(
    samples: &[f32],
    channels: u16,
    in_rate: u32,
    out_rate: u32,
    budget: &PcmBudget,
) -> DecodeResult<Vec<f32>> {
    if channels == 0 {
        return Err(DecodeError::Budget(LimitViolation::ZeroChannels));
    }
    if in_rate == 0 || out_rate == 0 {
        return Err(DecodeError::Budget(LimitViolation::ZeroSampleRate));
    }
    if out_rate > budget.max_sample_rate || in_rate > budget.max_sample_rate {
        return Err(DecodeError::Budget(LimitViolation::SampleRateTooHigh {
            rate: in_rate.max(out_rate),
            limit: budget.max_sample_rate,
        }));
    }
    let channels_usize = usize::from(channels);
    if !samples.len().is_multiple_of(channels_usize) {
        return Err(DecodeError::InconsistentLayout {
            detail: format!(
                "{} interleaved samples is not a multiple of {channels} channels",
                samples.len()
            ),
        });
    }
    if channels > budget.max_channels {
        return Err(DecodeError::Budget(LimitViolation::TooManyChannels {
            channels,
            limit: budget.max_channels,
        }));
    }
    let frames = samples.len() / channels_usize;
    if frames == 0 {
        return Ok(Vec::new());
    }
    limits::check_resample_ratio(in_rate, out_rate, budget)?;
    let frames_u64 = u64::try_from(frames).unwrap_or(u64::MAX);

    if in_rate == out_rate {
        limits::check_resampled_len(frames_u64, out_rate, in_rate, frames_u64)?;
        limits::check_layout(channels, out_rate, frames_u64, budget)?;
        return Ok(samples.to_vec());
    }

    let mut resampler = take_or_build_resampler(in_rate, out_rate, channels_usize)?;

    let needed_frames = resampler.process_all_needed_output_len(frames);
    let needed_samples = needed_frames
        .checked_mul(channels_usize)
        .ok_or(DecodeError::Budget(LimitViolation::LayoutOverflow {
            frames: u64::try_from(needed_frames).unwrap_or(u64::MAX),
            channels,
        }))?;
    limits::check_layout(
        channels,
        out_rate,
        u64::try_from(needed_frames).unwrap_or(u64::MAX),
        budget,
    )?;

    let mut output: Vec<f32> = Vec::new();
    output.try_reserve(needed_samples).map_err(|_| {
        DecodeError::Budget(LimitViolation::AllocationRefused {
            samples: u64::try_from(needed_samples).unwrap_or(u64::MAX),
        })
    })?;
    output.resize(needed_samples, 0.0);

    let produced = {
        let input = InterleavedSlice::new(samples, channels_usize, frames).map_err(|err| {
            DecodeError::Resampling {
                detail: format!("input adapter: {err:?}"),
            }
        })?;
        let mut out = InterleavedSlice::new_mut(&mut output, channels_usize, needed_frames)
            .map_err(|err| DecodeError::Resampling {
                detail: format!("output adapter: {err:?}"),
            })?;
        let result = resampler
            .process_all_into_buffer(&input, &mut out, frames, None)
            .map_err(|err| DecodeError::Resampling {
                detail: format!("{err:?}"),
            });
        return_resampler(in_rate, out_rate, channels_usize, resampler);
        result?.1
    };

    let produced_samples = produced
        .checked_mul(channels_usize)
        .ok_or(DecodeError::Budget(LimitViolation::LayoutOverflow {
            frames: u64::try_from(produced).unwrap_or(u64::MAX),
            channels,
        }))?;
    if produced_samples > output.len() {
        return Err(DecodeError::InconsistentLayout {
            detail: format!(
                "resampler claims {produced} output frames but the buffer only holds {}",
                output.len() / channels_usize
            ),
        });
    }
    output.truncate(produced_samples);

    limits::check_resampled_len(
        frames_u64,
        out_rate,
        in_rate,
        u64::try_from(produced).unwrap_or(u64::MAX),
    )?;
    limits::check_layout(
        channels,
        out_rate,
        u64::try_from(produced).unwrap_or(u64::MAX),
        budget,
    )?;

    Ok(output)
}

/// 把一个解码出的资产整体转换到 `out_rate`。
pub fn resample_asset(asset: &DecodedAsset, out_rate: u32) -> DecodeResult<DecodedAsset> {
    resample_asset_with_budget(asset, out_rate, &PcmBudget::default())
}

/// 把一个解码出的资产整体转换到 `out_rate`，资源上限走 `budget`。
pub fn resample_asset_with_budget(
    asset: &DecodedAsset,
    out_rate: u32,
    budget: &PcmBudget,
) -> DecodeResult<DecodedAsset> {
    if out_rate == asset.sample_rate() {
        limits::check_layout(
            asset.channels(),
            asset.sample_rate(),
            asset.frame_count(),
            budget,
        )?;
        limits::check_resample_ratio(asset.sample_rate(), out_rate, budget)?;
        return Ok(asset.clone());
    }
    let samples = resample_interleaved_with_budget(
        asset.samples(),
        asset.channels(),
        asset.sample_rate(),
        out_rate,
        budget,
    )?;
    let frames = u64::try_from(samples.len() / usize::from(asset.channels())).unwrap_or(u64::MAX);
    let converted = DecodedAsset::new(
        DecodeFacts {
            channels: asset.channels(),
            sample_rate: out_rate,
            pcm_format: PcmFormat::F32,
            declared_bit_depth: None,
            declared_frames: None,
            encoder_delay_frames: None,
            encoder_padding_frames: None,
            duration: Reconciliation::DeclaredUnknown,
            tags: crate::asset::DecodeTags::default(),
        },
        samples,
    );
    limits::check_layout(
        converted.channels(),
        converted.sample_rate(),
        frames,
        budget,
    )?;
    Ok(converted)
}
