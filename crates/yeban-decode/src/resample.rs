//! 采样率转换：`rubato` 的 sinc（多相）重采样封装 [ARCH-DSP-002]。
//!
//! ## 为什么是 sinc 而不是 FFT
//!
//! 规范 §10.2 的原话是"高精**多相**重采样滤波"，而 `rubato` 的多相实现就是
//! sinc 插值（`Async::new_sinc`）。`rubato` 5.0.1 里还有同步 FFT 重采样
//! （`Fft`），它更快，但要打开 `fft_resampler` feature（会拉入 `realfft`/`rustfft`）。
//! 本 crate 选择 sinc，理由是：
//!
//! 1. **规范措辞**点名"多相/sinc"，不是 FFT；
//! 2. `fft_resampler` 是**额外 feature**，而根 `Cargo.toml` 已把 `rubato` 钉成
//!    `default-features = false` —— 不开 feature 就不需要为依赖图新增任何包；
//! 3. FFT 路径的最后一步在频域做实数到实数变换，其舍入行为与编译期 SIMD 选择耦合，
//!    对 [ARCH-DET-001] 的 L2（跨架构 `< 1e-6`）而言是额外的噪声源。
//!
//! ## 延迟 / 预填充语义（**写死进判据**）
//!
//! `rubato` 的 sinc 重采样器内部有一个"前置延迟"（滤波器需要先填充历史）。本模块
//! 一律走 `Resampler::process_all_into_buffer`，它**按文档把启动延迟裁掉**：
//!
//! > "The processed frames are written to the output buffer, with the initial silence
//! > (caused by the resampler delay) trimmed off."
//!
//! 因此本模块的契约是：
//! - **输出不带前置静音**：`prefill_frames() == 0`，且若输入以直流 `1.0` 开头，
//!   输出的第 0 个样本就已经接近 `1.0`（判据 `no_leading_pad_*`）；
//! - **输出帧数**满足 [`crate::limits::resample_len_contract`]：
//!   `⌊输入帧数 × 输出率 / 输入率⌋`（±0.1% 或 ±8 帧，取大者；短片段再放宽滤波器长度）；
//! - **比例不可调**：[`MAX_RELATIVE_RATIO`] = 1.0，本模块**不**暴露 `set_resample_ratio`。
//!   一次导入只对应一个固定比例，免得"同输入两次导入结果不同"。
//!
//! ## 确定性（[ARCH-DET-001]）
//!
//! - 固定算法（sinc）、固定窗（`BlackmanHarris2`）、固定 `sinc_len`（[`SINC_LEN`]）、
//!   固定分块（[`CHUNK_FRAMES`]）、固定最大相对比例；
//! - 不使用任何随机源，不依赖时钟、线程数或环境变量；
//! - 判据 `same_input_resamples_identically_in_two_threads` 直接跑两次比对**位模式**。

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Resampler, SincInterpolationParameters, WindowFunction};

use crate::asset::{DecodeFacts, DecodedAsset, PcmFormat};
use crate::duration::Reconciliation;
use crate::error::{DecodeError, DecodeResult};
use crate::limits::{self, LimitViolation, PcmBudget};

/// sinc 滤波器抽头数 —— 与上游构造参数里的字面量 `256` 是同一个被钉死的值。
///
/// 上游参数位宽（`usize` vs `u32`）不确定，因此调用点写字面量、这里留常量供判据引用；
/// 判据 `configuration_is_pinned` 保证两者不会漂移。
pub const SINC_LEN: usize = 256;

/// 内部处理分块（帧）。
///
/// 1024 与 [ARCH-DET-001] 里"固定统一处理块大小（128 采样点）"的精神一致：**固定**才是
/// 确定性的关键，具体数字不是。上游文档推荐的起点就是"1024 这种 2 的幂"。
pub const CHUNK_FRAMES: usize = 1024;

/// 允许在构造后调整比例的最大倍数 —— 固定为 `1.0`。
///
/// 上游要求该值 `>= 1.0`。取 1.0 的语义是"比例从构造那一刻起就是死的"，因此本模块
/// 不存在"被谁在运行中改过比例"的可能，也把内部缓冲需求压到最小。
pub const MAX_RELATIVE_RATIO: f64 = 1.0;

/// 本模块保证的预填充（前置静音）帧数：**0**。
///
/// 见模块文档的延迟语义一节。
pub const PREFILL_FRAMES: u64 = 0;

/// 把一段交织 `f32` 从 `in_rate` 转换到 `out_rate`（使用[默认预算][PcmBudget::default]）。
///
/// 这是给"只做一次转换、不关心预算口径"的调用方（例如 `yeban-mcp` 的
/// `yeban_render_master`）准备的薄入口：它**不是**兼容层 —— 它走的是同一个
/// [`PcmBudget`]，只是填默认值，与 `DecodeOptions::default()` 填默认预算是同一件事。
/// 需要按工程调预算的调用方请用 [`resample_interleaved_with_budget`]。
///
/// 返回值长度满足 [`limits::resample_len_contract`]；`in_rate == out_rate` 时是**恒等**
/// （原样返回，不做任何滤波），因此"同率转换"是零成本的，也天然确定。
///
/// # Errors
///
/// 同 [`resample_interleaved_with_budget`]。
pub fn resample_interleaved(
    samples: &[f32],
    channels: u16,
    in_rate: u32,
    out_rate: u32,
) -> DecodeResult<Vec<f32>> {
    resample_interleaved_with_budget(samples, channels, in_rate, out_rate, &PcmBudget::default())
}

/// 把一段交织 `f32` 从 `in_rate` 转换到 `out_rate`，所有资源上限走 `budget`。
///
/// 为什么重采样也要走预算：上采样会让长度翻倍（48k → 192k 是 4×），输出缓冲是**新**
/// 分配的一份完整 PCM。若这里继续用写死的常量，调用方给 `decode` 的预算就在重采样这一
/// 步被悄悄绕过 —— `HD-24` 改建后所有使用点必须走同一个 [`PcmBudget`]。
///
/// ## 非有限样本（NaN / ±∞）**不被拒绝** —— 这是有意的
///
/// 本函数是纯 DSP 函数，吃的是调用方给的类型化 `&[f32]`，不是不可信字节：它只校验
/// **形状**（`samples.len()` 是 `channels` 的整数倍、三者都在闸门内）。线性滤波对非有限
/// 输入的行为由 IEEE 754 逐位规定，因此本函数保留传播而不是清洗 —— 清洗会静默改变
/// 信号，而"静默改变信号"正是本 crate 要避免的。判据
/// `non_finite_input_propagates_deterministically_and_keeps_the_length_contract` 把这条
/// 语义钉住（恒等路径逐位原样、滤波路径两次调用逐位一致、输出长度与有限输入相同）。
///
/// 不可信字节的边界在 [`crate::decode`]：`decode_*` 会拒绝**含非有限浮点样本的容器**
/// （判据 `a_float_container_with_non_finite_samples_is_refused`），因此本 crate 内部
/// 唯一一条"资产 → 重采样"的路径（[`resample_asset_with_budget`]）拿到的样本必然有限。
///
/// # Errors
///
/// - 采样率为 0 或超出 [`PcmBudget::max_sample_rate`]；
/// - 输出率超过输入率的 [`PcmBudget::max_resample_ratio`] 倍（比例闸门，见 [`limits::check_resample_ratio`]）；
/// - `samples.len()` 不是 `channels` 的整数倍；
/// - 声道数超出 [`PcmBudget::max_channels`]（在任何分配之前判，见
///   `an_over_budget_channel_count_is_refused_before_any_resampling`）；
/// - 输出会超出 [`PcmBudget::max_pcm_bytes`] 或 [`PcmBudget::max_duration_secs`]；
/// - 重采样器构造或处理失败；
/// - 输出帧数落在长度契约之外（这会是一条真正的实现缺陷）。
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
    // 声道数闸门**在这里**判，也就是在任何分配之前、且与帧数无关。
    //
    // 改建前它只由下面的 `check_layout`（以及恒等分支里的那一次）判，而那两次都晚于
    // `Async::new_sinc`：重采样器在构造时就会分配 `channels` 份内部缓冲
    // （`rubato` 的 `vec![vec![0.0; chunk_size + 2 * sinc_len]; channels]`）。实测
    // （`/tmp` 计数分配器探针，65535 声道 = `u16::MAX`、1 帧、48 kHz → 96 kHz）：
    // 峰值存活**额外** 404 420 659 字节 ≈ 385.7 MiB，然后才返回 `TooManyChannels`；
    // 同一个输入走**恒等**路径（48 kHz → 48 kHz）时该读数是 **0 字节** —— 同一条闸门在
    // 同一个函数的两条分支上位置不同。
    //
    // 同一处还有第二个缺口：`frames == 0` 的提前返回位于 `check_layout` **之前**，因此
    // 「65535 声道 + 0 帧」改建前是 `Ok(空)`，而紧挨着的「0 声道 + 0 帧」是
    // `ZeroChannels` —— 同一道闸门的两半在 0 帧输入上得到相反待遇。判定与
    // `check_layout` 的首道闸门同源同值（[`LimitViolation::TooManyChannels`]），因此这里
    // **只提前判定，不改判据**；唯一可见的差异是「0 帧 + 超预算声道数」由放行改为拒绝，
    // 方向是收紧（判据 `an_over_budget_channel_count_is_refused_before_any_resampling`）。
    if channels > budget.max_channels {
        return Err(DecodeError::Budget(LimitViolation::TooManyChannels {
            channels,
            limit: budget.max_channels,
        }));
    }
    let frames = samples.len() / channels_usize;
    if frames == 0 {
        // 0 帧输入不消耗任何资源，因此**不**做比例判定 —— "非空输入才谈尺寸"是这条
        // 提前返回的既有语义（判据 `zero_frame_input_stays_zero_frame_output`），
        // 新闸门不在这里加宽它。
        return Ok(Vec::new());
    }
    // 比例闸门（第六道，判据 `an_over_the_cap_sample_rate_ratio_is_refused_before_any_resampling`）。
    //
    // 为什么这道闸门不可省：下面 `Async::new_sinc` 之后的那一步会按
    // `(CHUNK_FRAMES + SINC_LEN/2) × 比例` 要求输出缓冲 —— 与输入帧数**无关**。合法上界
    // （1 Hz → 768 kHz）下，**1 帧**输入要到 885 504 010 帧 ≈ 3.54 GB，而 `check_layout`
    // 的四道闸门全部放行（时长闸门按输出率折算只有 1 153 秒）。比例因此是资源放大的
    // 唯一来源，必须在**任何分配之前**单独判一次。
    //
    // 位置：它排在 `resample_interleaved_with_budget` 既有的**全部**前置判定与零帧提前
    // 返回之后，也就是最后一道前置闸门。这样任何在改建前被拒的输入报的还是原来那个错误
    // （零率、采样率越界、布局不整、超预算声道数都不被它改写），它只**新增**拒绝 ——
    // 唯一的例外是"0 帧 + 超比例对"，那一格仍然放行（见上面的提前返回）。
    limits::check_resample_ratio(in_rate, out_rate, budget)?;
    let frames_u64 = u64::try_from(frames).unwrap_or(u64::MAX);

    // 恒等路径：不做滤波，逐样本原样返回（位模式完全相同）—— 但它**仍然复制一整份
    // PCM**（`samples.to_vec()`），所以同样要过预算。
    if in_rate == out_rate {
        limits::check_resampled_len(frames_u64, out_rate, in_rate, frames_u64)?;
        limits::check_layout(channels, out_rate, frames_u64, budget)?;
        return Ok(samples.to_vec());
    }

    let ratio = f64::from(out_rate) / f64::from(in_rate);
    let parameters = SincInterpolationParameters::new(256, WindowFunction::BlackmanHarris2);
    let mut resampler = Async::<f32>::new_sinc(
        ratio,
        MAX_RELATIVE_RATIO,
        &parameters,
        CHUNK_FRAMES,
        channels_usize,
        FixedAsync::Input,
    )
    .map_err(|err| DecodeError::ResamplerConfiguration {
        detail: format!("{err:?}"),
    })?;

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

    // `try_reserve` 而不是 `vec![0.0; n]`：分配失败要变成错误，不能 abort。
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
        let (_consumed, produced) = resampler
            .process_all_into_buffer(&input, &mut out, frames, None)
            .map_err(|err| DecodeError::Resampling {
                detail: format!("{err:?}"),
            })?;
        produced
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

    // 长度契约 [ARCH-DSP-002]：输入长度 → 输出长度必须是可预测的关系。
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
///
/// 语义：
/// - `out_rate == asset.sample_rate()` ⇒ 原样克隆（含 `pcm_hash`，因此"同率转换"可被
///   摘要判据直接证明是没有副作用的）；
/// - 否则返回一个**新的**资产：`sample_rate` 变为 `out_rate`，`pcm_format` 变为
///   [`PcmFormat::F32`]（重采样在 `f32` 域进行），`declared_bit_depth` /
///   `declared_frames` / 编码器延迟填充全部清空（它们描述的是**原容器**，对新资产不再成立，
///   留着就是撒谎）；
/// - 新资产的对账结论是 [`Reconciliation::DeclaredUnknown`]：重采样后的长度由本函数给出，
///   没有"容器声明"可对。
///
/// # Errors
///
/// 见 [`resample_interleaved`]。
pub fn resample_asset(asset: &DecodedAsset, out_rate: u32) -> DecodeResult<DecodedAsset> {
    resample_asset_with_budget(asset, out_rate, &PcmBudget::default())
}

/// 把一个解码出的资产整体转换到 `out_rate`，资源上限走 `budget`。
///
/// 语义与 [`resample_asset`] 完全一致，只是预算可配置：上采样会把长度放大
/// （48k → 192k 是 4×），因此转换后的新资产同样必须过 `budget` 的两道长度闸门。
///
/// # Errors
///
/// 见 [`resample_interleaved_with_budget`]。
pub fn resample_asset_with_budget(
    asset: &DecodedAsset,
    out_rate: u32,
    budget: &PcmBudget,
) -> DecodeResult<DecodedAsset> {
    if out_rate == asset.sample_rate() {
        // 恒等路径**也**过调用方的预算：`asset.clone()` 深拷贝一整份 PCM（`DecodedAsset`
        // 持有 `Vec<f32>`），与 `resample_interleaved_with_budget` 的恒等路径是同一件事。
        // 不查预算就等于留下一个"绕过 `budget` 复制整份资产"的入口（[ARCH-SEC-003]）。
        // 这里**不**另查长度契约：恒等转换的输出长度就是输入长度，`produced == input`
        // 是恒真式，查它不携带任何信息。
        limits::check_layout(
            asset.channels(),
            asset.sample_rate(),
            asset.frame_count(),
            budget,
        )?;
        // 第六道闸门（重采样比例）。`2026-10-10` 由裁决 `R31` 加上：改建前这一条只在
        // `resample_interleaved_with_budget` 里判，而它排在**那个函数的**恒等分支之前
        // ⇒ 同一份输入、同一份预算下，样本级入口报 `ResampleRatioTooHigh`、资产级入口
        // 返回 `Ok(asset.clone())`，两个**公开**入口对同一件事给出相反结论。
        //
        // 位置：排在 `check_layout` **之后**，与样本级入口的判定顺序对齐（那里也是
        // "声道数/采样率/时长/字节"先判、比例后判），因此多道闸门同时收紧时两个入口
        // 报的也是同一个错误。判据
        // `the_two_identity_paths_agree_on_all_six_gates` 双向钉住这一致性。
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
    // 新资产同样受预算约束（重采样可能把长度放大，例如 48k -> 192k）。
    limits::check_layout(
        converted.channels(),
        converted.sample_rate(),
        frames,
        budget,
    )?;
    Ok(converted)
}
