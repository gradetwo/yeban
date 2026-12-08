//! ⭐ 任务单 `#271`：采样器路径的**根**推导 —— 委托 [`yeban_sfz::sample_roots`] 唯一实现。
//!
//! 此前因依赖边界约束在 MCP 内重算了一份；现已下移至 `yeban-sfz::sample_roots`，
//! `yeban-app` 与 `yeban-mcp` 共用同一份代码，消除双份漂移风险。

#[cfg(test)]
pub(crate) use yeban_sfz::sample_roots::{LibraryPlatform, preset_library_root};
pub(crate) use yeban_sfz::sample_roots::{
    SAMPLE_LIBRARY_ENV, library_root, library_root_is_explicit, repo_root, runtime_asset_root,
};
