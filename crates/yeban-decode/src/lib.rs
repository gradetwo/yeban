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
