//! # yeban-ui-mcp — UI 控制面（**不是** Intent API）

#![deny(missing_docs)]
#![deny(rust_2018_idioms)]
#![forbid(unsafe_code)]

pub mod base64;
pub mod dry_run;
pub mod ime;
pub mod live;
pub mod methods;
pub mod samples;
pub mod service;
pub mod surface;
pub mod transport;
pub mod tree;

#[cfg(test)]
mod testing;

pub use dry_run::{DRY_RUN_FLAG, DRY_RUN_PARAM};
pub use ime::{IME_FIELD, ImeFocus, ImeState};
pub use live::{
    CallResult, ControlPlane, LiveProbe, ProbeError, ProbeOptions, ScreenshotProbe,
    find_family_member, find_semantic_node, scopes_for_permission,
};
pub use methods::{METHOD_COUNT, MethodSpec, ParamSpec};
pub use service::{
    CAPTURE_FAILED, ELEMENT_NOT_FOUND, GEOMETRY_UNAVAILABLE, SERVICE_NAME, UiService,
    http_status_for,
};
pub use surface::{
    AdminReport, DEFAULT_MAX_PNG_BYTES, PortAdapter, PreviewArguments, PreviewEffect, ReportValue,
    ShotEvidence, UiSurface,
};
pub use transport::{ENABLE_HTTP_FLAG, HTTP_FEATURE_NAME, HttpStartup};
pub use tree::{Coverage, TreeSource, UiNode, UiTree};

/// 本 crate 覆盖的规范 ID（供审计脚本与 notes 引用）。
pub const IMPLEMENTED_SPEC_IDS: &[&str] = &[
    "ARCH-SEC-002",
    "ARCH-SLINT-001",
    "ARCH-UI-004",
    "ARCH-UI-005",
    "MCP-DUAL-001",
    "MUST-GATE-009",
    "MUST-GATE-010",
    "MUST-GATE-015",
    "ROAD-M4-001",
    "ROAD-M4-002",
    "ROAD-M4-008",
    "TEST-SPEC-005",
    "UI-A11Y-002",
    "UI-MCP-001",
    "UI-MCP-002",
    "UI-MCP-003",
    "UI-TEST-001",
    "UI-TEST-002",
];
