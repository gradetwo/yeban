# D56 实现简报（已归档｜历史施工简报）

> **已归档（历史施工简报）**：D56 的 MCP、UI 与 TUI 三侧诊断包导出均已落地，本文件只保留历史施工背景与决策来源。**不得按本简报重复施工**；现行实现与契约以文首锚点和源码为准。

## 现行落点（2026-12-07 复核）

| 面 | 现行锚点 | 说明 |
| :--- | :--- | :--- |
| 共享采集器 | `crates/yeban-diagnostics/src/lib.rs` | 现行唯一实现；**不在** `crates/yeban-engine/src/diagnostics.rs`（旧路径已废止，仓库不存在） |
| MCP 领域 | `crates/yeban-mcp/src/domain/diagnostics.rs` | `DiagnosticsExport` + `plan` / `apply`，zip 落盘在 `apply` |
| MCP 工具注册 | `crates/yeban-mcp/src/tools.rs` 的 `TOOL_COUNT` / `EXTENSION_TOOL_COUNT` / `EXTENSION_NAMES` | 现读 `TOOL_COUNT = 54`、`DOCUMENTED_TOOL_COUNT = 10`、`EXTENSION_TOOL_COUNT = 44`；`EXTENSION_NAMES` 已含 `yeban_export_diagnostics` |
| Schema | `schemas/mcp-tools.schema.json` | 已枚举 `yeban_export_diagnostics` 与 `ExtensionToolArguments` 定义 |
| UI | `crates/yeban-app/src/undo.rs` 的 `UiAction::ExportDiagnostics` | 与 MCP 共用 `yeban_diagnostics::export_diagnostics` |
| TUI | `crates/yeban-tui/src/app.rs` 的 `export_diagnostics` | 同一采集器、同一参数面 |
| 依赖 | 根 `Cargo.toml` 的 `zip = 9.0.3` | 现行锁定版本；不是历史简报写的 8.6 |

## 已取代的旧契约（不得按旧文施工）

- 共享采集器**不在** `crates/yeban-engine/src/diagnostics.rs`；现行实现为 `crates/yeban-diagnostics/src/lib.rs`。
- `side_effect` 为 `SideEffect::Disk`（zip 会落盘），不是历史草稿里的只读标记。
- 参数含 `includeProject`（默认 `false`，隐私默认；`true` 才采集工程文档）。
- `outDir` 缺省为**系统临时目录**（`std::env::temp_dir()`），不是进程当前目录。
- 错误码为 `ErrorCode::IoError` 与 `ErrorCode::InvalidParameterRange`。
- 工具类别为 `ToolCategory::Edit`。
- `TOOL_COUNT` 与工具清单的耦合已按符号常量维护；schema 已枚举工具名，stdio 计数使用 `TOOL_COUNT`，不再依赖手工行号。
- 判据不再引用 `domain/mod.rs` 的脆弱行号；按 `Plan::Diagnostics`、`plan_export_diagnostics`、`apply` 分支等符号定位。

## 历史背景（只读）

来源：负责人指令「UI 和 MCP 都要有采集调试信息及相关文件然后压缩包导出的功能，在遇到特殊问题时候，手工调用后采集信息回来复现和排查」。
规格全文见 `docs/DEVELOPMENT_LEDGER.md` 第 151 轮；侦察结论见第 152、157、158、159、160 轮。下文是当时的施工记录，均已完成。

### 当时的核心决策

- 共享采集器产出 `MANIFEST.txt`，其条目列表与写入 zip 的列表同源，并逐项比对 sha256。
- 两阶段契约：`plan(...)` 只校验参数与组装采集清单；`apply(...)` 调 `yeban_diagnostics::export_diagnostics(...)` 并落盘 zip、映射 `BundleReport` 为 `ToolResponse`。
- 隐私默认：`includeProject=false` 时不含工程；`includeProject=true` 但无活跃工程时明确拒绝且不写包。
- UI 与 MCP 必须共用同一采集器，判据是两边产出的 MANIFEST 除时间戳与路径外逐字段一致。

### 历史工具声明（已被现行注册表取代）

```rust
ToolSpec {
    spec_id: "MCP-TOOL-EXT-DIAGNOSTICS",
    name: "yeban_export_diagnostics",
    category: ToolCategory::Edit,
    summary: "把调试信息与相关文件采集并导出成 zip 诊断包 (人工触发, 供复现排查)",
    scope: Scope::AppAdmin,
    side_effect: SideEffect::Disk,
    params: &[
        param("outDir", "string", false, "输出目录; 缺省为系统临时目录"),
        param("includeProject", "boolean", false, "是否采集工程文档; 默认 false"),
    ],
    errors: &[ErrorCode::IoError, ErrorCode::InvalidParameterRange],
}
```

### 历史接线形状（已落地，勿重复接线）

- `Plan::Diagnostics { export: Box<DiagnosticsExport> }` 变体。
- `plan_export_diagnostics` 包装函数不调 `require_active`。
- `apply` 侧 `Plan::Diagnostics { export } => diagnostics::apply(domain, export)`。
- 文件顶部 `mod diagnostics;`。

### 历史判据（均已落地）

- 必需条目在场：`MANIFEST.txt` / `env.txt` / `git.txt` / `engine-state.json` / `config.json`；启用 `includeProject` 时另有 `project/`。
- 逐项 sha256 与 MANIFEST 一致。
- 脱敏：包内不出现真实 `$HOME`、`token`/`secret` 字面值。
- UI、TUI 与 MCP 共用同一实现，MANIFEST 除时间戳与路径外逐字段一致。
- 牙测：去掉一个采集条目，必需条目判据变红。
- 当时判断为无阻塞；这些步骤现已全部落地，不再有任何未完成的施工项。
