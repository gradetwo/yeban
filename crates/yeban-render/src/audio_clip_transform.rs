//! 音频片段弹性拉伸/音高移动的**唯一实现**（重导出 `yeban-dsp`）。
//!
//! 为什么在 `yeban-render` 再开一个同名模块：MCP 的离线渲染腿被依赖守卫
//! 禁止直接依赖 `yeban-dsp`（`scripts/gates/check_mcp_dependency_direction.py`
//! 的 `FORBIDDEN`），但本 crate **已经**依赖 `yeban-dsp`。这里只做 `pub use`，
//! 不复制一行 DSP —— app 的离线腿、MCP 的离线腿、引擎快照注入因此拿到的是
//! **同一个函数**（同一份常量、同一个固定种子）。

pub use yeban_dsp::audio_clip_transform::*;
