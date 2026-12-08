//! 统一解码错误类型。

use thiserror::Error;

use crate::duration::Mismatch;
use crate::limits::{LenContractViolation, LimitViolation};

/// `yeban-decode` 的统一错误类型。
#[derive(Debug, Error)]
pub enum DecodeError {
    /// 底层 I/O 失败（文件打不开、读过程中断、seek 失败）。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// 容器格式无法识别（symphonia 的探测器没有认领该流）。
    #[error("unrecognized or unsupported container format")]
    UnsupportedFormat,

    /// 流里没有可解码的音频轨道。
    #[error("container has no decodable audio track")]
    NoAudioTrack,

    /// 轨道缺少编解码参数（symphonia 判定该轨道不可播放）。
    #[error("track is missing codec parameters")]
    MissingCodecParameters,

    /// 本构建没有启用该编解码器所需的 cargo feature。
    #[error("codec not enabled in this build: {detail}")]
    UnsupportedCodec {
        /// symphonia 给出的原文说明。
        detail: String,
    },

    /// 轨道没有上报采样率。
    #[error("track does not report a sample rate")]
    MissingSampleRate,

    /// 流中途要求重建解码器（`ResetRequired`，例如串联 Ogg 物理流）。
    #[error("stream requires a decoder reset mid-decode (chained stream)")]
    ResetRequired,

    /// 数据畸形（symphonia 的 `DecodeError` / `LimitError` 文本）。
    #[error("malformed stream: {detail}")]
    Malformed {
        /// 上游给出的原文说明。
        detail: String,
    },

    /// 解码在开始之前就被拒绝：超出了尺寸/布局预算。
    #[error("asset exceeds the decode budget: {0}")]
    Budget(#[from] LimitViolation),

    /// 流在解码过程中改变了形状（声道数变了、`samples != frames × channels`）。
    #[error("stream layout is inconsistent: {detail}")]
    InconsistentLayout {
        /// 具体哪里不一致。
        detail: String,
    },

    /// 流式解码腿的声道数超过流式通路的结构上限。
    #[error("streaming leg takes only 1/{limit} channels (ledger §15.5), got {channels} channels")]
    TooManyStreamChannels {
        /// 本流的声道数。
        channels: u16,
        /// 流式通路的声道数上限。
        limit: u16,
    },

    /// 流没有解出任何采样（空资产）。
    #[error("stream decoded to zero audio frames")]
    EmptyStream,

    /// 容器声明的总帧数与解出的帧数不一致 [ARCH-DET-001]。
    #[error("declared duration disagrees with decoded frames: {0}")]
    DurationMismatch(#[from] Mismatch),

    /// 重采样器无法按给定参数构造。
    #[error("resampler could not be configured: {detail}")]
    ResamplerConfiguration {
        /// 上游给出的原文说明（`ResamplerConstructionError` 的 `Debug` 形式）。
        detail: String,
    },

    /// 重采样过程失败（缓冲布局不符、比例越界等）。
    #[error("resampling failed: {detail}")]
    Resampling {
        /// 上游给出的原文说明（`ResampleError` 的 `Debug` 形式）。
        detail: String,
    },

    /// 重采样输出帧数不满足长度契约 [ARCH-DSP-002]。
    #[error("resampler violated the length contract: {0}")]
    LengthContract(#[from] LenContractViolation),
}

impl DecodeError {
    /// 把 symphonia 的错误映射为本 crate 的错误。
    #[must_use]
    pub(crate) fn from_symphonia(err: &symphonia::core::errors::Error) -> Self {
        use symphonia::core::errors::Error as S;
        match err {
            S::IoError(io) => Self::Io(std::io::Error::new(io.kind(), io.to_string())),
            S::DecodeError(detail) => Self::Malformed {
                detail: (*detail).to_owned(),
            },
            S::Unsupported(detail) => Self::UnsupportedCodec {
                detail: (*detail).to_owned(),
            },
            S::LimitError(detail) => Self::Malformed {
                detail: format!("decoder limit reached: {detail}"),
            },
            S::SeekError(kind) => Self::Malformed {
                detail: format!("seek failed: {kind:?}"),
            },
            S::ResetRequired => Self::ResetRequired,
            other => Self::Malformed {
                detail: format!("{other:?}"),
            },
        }
    }
}

/// 本 crate 的 `Result` 别名。
pub type DecodeResult<T> = Result<T, DecodeError>;
