//! # yeban-ui-test-port — 无头 UI 测试端口（Tier-1 软件光栅化 + 语义控件树）

#![deny(rust_2018_idioms)]

pub mod golden;
pub mod image;
pub mod inspect;
pub mod mask;
pub mod png;
pub mod port;
pub mod render;
pub mod ssim;
pub mod tree;

pub use golden::{GOLDEN_ROOT, GoldenError, PlatformTag};
pub use image::{ImageError, LumaImage, MASK_COLOR, Rect, Rgb8Image, Size};
pub use inspect::{
    OPTIONAL_PROPERTY_NAMES, find_by_accessible_id, install_testing_backend, is_optional_property,
    node_from_handle, property_of, role_name, tree_from_element_root,
};
pub use mask::{apply_masks, equal_after_masking, mask_is_effective, mask_rects_from_tree, masked};
pub use png::{PngError, REPO_MAX_FILE_BYTES, encode_rgb8, encode_rgb8_limited, encoded_len};
pub use port::{KeyCode, Operation, Permission, PointerButton, PortError, UiTestPort, authorize};
pub use render::{
    DEFAULT_SCALE_FACTOR, GoldenEvidence, LivePort, RenderError, Tier1Window, artifact_dir,
    compare_with_dynamic_masking, enable_event_loop_proxy, golden_evidence, logical_size_for,
    pump_event_loop, report_capability, report_evidence, report_line, write_artifact,
};
pub use ssim::{SSIM_THRESHOLD, SsimError, Verdict, compare};
pub use tree::{
    ControlNode, ControlTree, Coverage, KNOWN_ROLES, Role, TreeError, is_well_formed_id,
};

/// 本 crate 覆盖的规范 ID（供 `--dump-elements` 一类的清单与审计脚本引用）。
pub const IMPLEMENTED_SPEC_IDS: &[&str] = &[
    "ARCH-SLINT-001",
    "ARCH-UI-004",
    "ARCH-UI-005",
    "MUST-GATE-015",
    "ROAD-M0-005",
    "ROAD-M0-008",
    "ROAD-M3-007",
    "TEST-SPEC-004",
    "UI-MCP-001",
    "UI-MCP-002",
    "UI-MCP-003",
    "UI-TEST-001",
    "UI-TEST-002",
    "UI-TEST-003",
];
