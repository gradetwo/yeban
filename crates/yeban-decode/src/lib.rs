//! # yeban-decode — 离线解码与高精重采样

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod aiff;
pub mod asset;
pub mod decode;
pub mod duration;
pub mod error;
pub mod limits;
pub mod resample;
pub mod trim;

#[cfg(test)]
mod propcheck;

#[cfg(any(test, feature = "test-fixtures"))]
#[doc(hidden)]
pub mod testfix;

pub use asset::{
    DecodeFacts, DecodeTags, DecodedAsset, ImportedAsset, PcmFormat, asset_index, import_bytes,
    import_path,
};
pub use decode::{
    DecodeOptions, MeasuredSource, MediaProbe, MonoSample, decode_bytes, decode_mono_channel0,
    decode_path, decode_reader, decode_source, probe_path,
};
pub use duration::{Mismatch, Reconciliation, effective_tolerance, encoder_tolerance, reconcile};
pub use error::{DecodeError, DecodeResult};
pub use limits::PcmBudget;
pub use resample::{
    resample_asset, resample_asset_with_budget, resample_interleaved,
    resample_interleaved_with_budget,
};
pub use trim::trim_span;
pub use yeban_model::{AssetHash, AssetHasher};

/// 解码器实测接受的音频扩展名（小写、不带点；**唯一事实源**）。
///
/// 导入判定、文件对话框过滤器与 MCP 目录盘点的样本口径都复用它，
/// ⛔ 不得各自手抄一份。统一经本 crate（symphonia：WAV / FLAC / Ogg Vorbis）
/// 解码，WAV 同时保留宽松 RIFF 回退；不在编解码集内的扩展名（如 `.mp3` /
/// `.rf64` / `.bw64`）在读盘前即响亮拒绝。清单增删只改这一处，消费方
/// 不得写死项数。
pub const SUPPORTED_AUDIO_IMPORT_EXTENSIONS: &[&str] =
    &["wav", "wave", "flac", "ogg", "aif", "aiff", "aifc"];
