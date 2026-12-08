//! **确定性**夹具身份：`FNV-1a(128) → Crockford Base32 ULID`。
//!
//! ## 为什么需要它
//!
//! 工具产出的 `Op` 里带身份（`SectionV3::id`、`MidiNote::id`、`RoutingEdge::id`……）。
//! 如果这些身份用 `EntityId::new()`（ULID 里含 80 bit 加密随机），同一个请求两次
//! 会产出**两套不同的 op 载荷**，于是：
//!
//! 1. `dryRun` 的预览不可能等于真调用将要施加的东西 —— 预览只能是"大概是这么几步"；
//! 2. 判据无法断言"预览 == 实际"，只能断言"步数一样"。
//!
//! 本模块让身份**是参数的纯函数**，于是 `dryRun` 的预览与真调用施加的 `Op`
//! 可以逐字节相同（判据 `dry_run_preview_ops_equal_the_ops_actually_committed`）。
//!
//! ## 这不是加密随机源，也**不是**工程实体身份的分配器
//!
//! `Proposal::id` / 提交身份 / 保存用的临时文件名仍然用
//! [`yeban_model::EntityId::new`]。
//! 本模块只用于"同一请求应当产出同一载荷"的**确定性**场景。
//!
//! ## 单一实现
//!
//! 派生算法在 [`yeban_model::ids`]；这里只做再导出，因为渲染侧也要用同一个
//! [`macro_cascade_point_id`] 识别物化点（两条路径共享一份身份公式）。

pub use yeban_model::ids::{deterministic_id, digest128, macro_cascade_point_id, to_ulid_text};
