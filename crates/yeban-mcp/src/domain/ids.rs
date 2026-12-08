//! **确定性**夹具身份：`FNV-1a(128) → Crockford Base32 ULID`。

pub use yeban_model::ids::{deterministic_id, digest128, macro_cascade_point_id, to_ulid_text};
