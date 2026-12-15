//! `yeban-otcp`：OpenTune Standalone 子进程驱动（OTCP 协议）。

#![deny(missing_docs)]

pub mod client;
pub mod config;
pub mod discovery;
pub mod error;
pub mod measure;
pub mod pipeline;
pub mod recovery;
pub mod supervisor;
pub mod wav;

pub use client::{OtcpClient, redact};
pub use config::{
    DEFAULT_MAX_CONCURRENT_JOBS, DisplayConfig, DriverStatus, OtcpConfig, OtcpTimeouts,
    SelfTestRecord,
};
pub use error::{OtcpError, OtcpRpcError, REASONS};
pub use measure::{Measurement, measure_export};
pub use pipeline::{
    CorrectionRequest, JobReceipt, Key, Note, OtcpDriver, VALID_SCALES, mark_delivered,
    read_receipt, write_initial_receipt, write_receipt,
};
pub use supervisor::{ServerSession, shutdown_server, start_server};
