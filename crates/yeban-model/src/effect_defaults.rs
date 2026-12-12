//! 引擎侧效果器参数的定义域与缺省值（**转发** `yeban-dsp` 的唯一事实源）。
//!
//! 为什么要有这一层：`yeban-mcp` 的效果器参数契约必须报出与引擎**同一个**
//! `min`/`max`/`default`，但依赖方向门禁
//! （`scripts/gates/check_mcp_dependency_direction.py`）禁止 MCP 直接依赖音频栈
//! `yeban-dsp`。本 crate 已是 MCP 的合法上游（且已依赖 `yeban-dsp`），因此由这里
//! 把 DSP 的常量转出来给 MCP 读：数值仍然**只定义一次**，MCP 侧不写第二份字面量
//! （T-FIX-2017160，审计 T-AUDIT-20261212-359）。

/// 噪声门 / 扩展器 / 闪避器的定义域与缺省（转发 [`yeban_dsp::gate::spec`]）。
pub use yeban_dsp::gate::spec as gate;
