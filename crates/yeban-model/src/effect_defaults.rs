//! 引擎侧效果器参数的定义域与缺省值（**转发** `yeban-dsp` 的唯一事实源）。
//!
//! 为什么要有这一层：`yeban-mcp` 的效果器参数契约必须报出与引擎**同一个**
//! `min`/`max`/`default`，但依赖方向门禁
//! （`scripts/gates/check_mcp_dependency_direction.py`）禁止 MCP 直接依赖音频栈
//! `yeban-dsp`。本 crate 已是 MCP 的合法上游（且已依赖 `yeban-dsp`），因此由这里
//! 把 DSP 的常量转出来给 MCP 读（T-FIX-2017160，审计 T-AUDIT-20261212-359）。
//!
//! **边界（T-FIX-2019735 订正、T-FIX-2019995 扩围）**：本层转发**噪声门组**
//! （`gate`，含扩展器／闪避器）、**多段压缩组**（`multiband`）与**齿音消除组**
//! （`deesser`）三组「数值只定义一次」的定义域与缺省。其余器件分组
//! （EQ／动态／混响／磁带等）的 `min`/`max`/`default` 仍由
//! `crates/yeban-mcp/src/effect_params.rs` 各自维护字面量——MCP 不能直接依赖 `yeban-dsp`，
//! 本层也不为它们提供投影。两侧计数与 schema 覆盖口径由
//! `scripts/gates/check_effect_param_coverage.py` 机检报数，任何一侧增删参数都会点名差异。

/// 噪声门 / 扩展器 / 闪避器的定义域与缺省（转发 [`yeban_dsp::gate::spec`]）。
pub use yeban_dsp::gate::spec as gate;

/// 三段多段压缩的定义域与缺省（转发 [`yeban_dsp::multiband_comp::spec`]）。
pub use yeban_dsp::multiband_comp::spec as multiband;

/// 齿音消除的定义域与缺省（转发 [`yeban_dsp::deesser::spec`]）。
pub use yeban_dsp::deesser::spec as deesser;
