# 撤销接线（UI + MCP 两侧，共用同一实现）—— 台账 [ADR-0001 D45, D46, D25, MODEL-ISO-001, ARCH-OPS-002]

人类负责人裁决 **D45**（逐字）："撤销入口 UI+MCP 两侧同接，共用同一实现。"

本册于 2026-12-16 按活尖端整册重核重写（T-FIX-2019976）：锚点一律写
文件 + 符号，不写裸行号（行号随提交漂移，旧册因此全册过期）；旧册的
注入记录与当期运行读数属历史记录，已压缩为 §7 的 dated 摘要，不再冒充
现行判据。原判据文件 `crates/yeban-mcp/tests/undo_wiring.rs` 与
`crates/yeban-app/tests/undo_wiring_ui.rs` 已在测试瘦身中删除，§6 改指
现存判据；`crates/yeban-app/src/host.rs` 已拆为 `host/` 模块目录。

## 0. 一句话结论

模型侧生产级撤销（`CommitGraph::undo_with`）有两侧调用者：MCP 侧是工具
`yeban_undo` / `yeban_redo`，UI 侧是 `Cmd+Z` / `Cmd+Shift+Z` /
`Cmd+Shift+H` 与时光机弹窗的"撤销一步"按钮。两侧编译同一份源码
（`crates/yeban-mcp/src/undo_session.rs`，UI 侧以 `#[path]` 引入），
"人按 Cmd+Z"与"AI 发 yeban_undo"走同一执行者。

## 1. 两侧入口（文件 + 符号锚点）

| 侧 | 入口 | 锚点 |
| :--- | :--- | :--- |
| MCP | 工具注册（`yeban_undo` / `yeban_redo` 两条 `ToolSpec`） | `crates/yeban-mcp/src/tools.rs` 的 `name: "yeban_undo"` / `name: "yeban_redo"` |
| MCP | 只读规划 | `crates/yeban-mcp/src/domain/mod.rs` 的 `plan_undo` / `plan_redo` |
| MCP | 施加 | 同文件的 `apply_undo` / `apply_redo` |
| MCP | 契约错误码映射 | 同文件的 `undo_refusal_to_fault` |
| MCP | 唯一执行者 | `crates/yeban-mcp/src/undo_session.rs` 的 `undo`（内调 `graph.undo_with`）与 `redo` |
| MCP | 游标重开推导 | 同文件的 `UndoState::align_with` 与 `op_applied_state_is_indeterminate` |
| MCP | 提案合并提交 | 同文件的 `commit_merge`（合并父经 `commit_with` 落图谱，含撤销后 fork 的情形） |
| UI | 时光机弹窗 | `crates/yeban-app/ui/dialogs/undo_tree_modal.slint` 的 `can-undo` 属性与 `callback undo-step()` |
| UI | 界面 → 会话的唯一入口 | `crates/yeban-app/src/undo.rs` 的 `UndoPort::perform` |
| UI | 键盘链 | 同文件的 `dispatch_key` / `perform_key` |
| UI | Slint 接线 | `crates/yeban-app/src/host/roll_editing.rs` 的 `wire_undo`；`crates/yeban-app/src/host/exports_library.rs` 的 `apply_undo` 与 `undo_tree_projection` |
| UI | 语义元素登记 | `crates/yeban-app/src/elements.rs` 的 `undo-tree-undo-button` 条目 |

## 2. "共用同一实现"的机械证据

### 2.1 文件级：一份源码，两个 crate

| 侧 | 引入方式 | 编译它的 crate |
| :--- | :--- | :--- |
| MCP | `crates/yeban-mcp/src/lib.rs` 的 `pub mod undo_session;` | `yeban-mcp` |
| UI | `crates/yeban-app/src/undo.rs` 的 `#[path = "../../yeban-mcp/src/undo_session.rs"] pub mod undo_session;` | `yeban-app` |

共享模块的 `#[cfg(test)]` 因此在两个 crate 里各跑一遍——这是"同一份
实现"的直接可观测后果。

### 2.2 grep 级：生产代码里只有一个撤销实现

`undo_session.rs` 保留扫描纯函数 `scan_second_undo_implementations`
（及 `production_region` / `is_the_shared_session`）：生产区
（`#[cfg(test)]` 之前、注释不计）不得出现自写反向应用
（`apply_inverse` / `structural_inverse` / `invert(`）与绕开共享入口
直调模型（`.undo_with(` / `.undo(`）。注意：调用该扫描的守卫判据已在
测试瘦身中删除，纯函数现无调用者——本条是可复跑的机械读法，不是
在跑的门禁；恢复守卫判据属后续立项，不在本册冒充已接线。

2026-12-16 实测：`crates/yeban-mcp/src` 与 `crates/yeban-app/src`
中 `apply_inverse` 仅剩扫描针文本本身一处（`undo_session.rs` 的
needle 表），生产代码零自写反向应用。旧册 §2.3 的 93 行普查（多为
已拆分的 `host.rs` 路径）已过期删除，不再逐条分类。

### 2.3 游标推导与合并父（2026-12-16 订正登记）

- 重开游标由 `UndoState::align_with` 按"保存的文档 + 历史图"推导，
  游标本身不落盘。音符移动操作 `Op::MoveNote`
  （`crates/yeban-model/src/ops.rs`）自 T-FIX-2019976 起携带移动前
  位置锚点（`from_start_tick` / `from_pitch`），推导可判定其已应用
  或已撤销；锚点引入前的旧历史无锚点移动不可判定，一律按未应用计，
  后果（误报可重做、少计可撤销、重做可能 `StateMismatch`）已登记
  九语手册 ch02。
- 提案合并经 `commit_merge` 提交，提案头始终作为合并父落图谱；
  撤销后合并（fork 与 merge 同时发生）时合并父同样保留
  （`crates/yeban-model/src/commit.rs` 的 `fork_anonymous` 接受
  额外父），口径已登记九语手册 ch02 提案节。

## 3. 游标为什么不落盘

历史以 `history.dag` 段随工程持久化（提交图谱）；`UndoCursor` /
`UndoState` 是会话态，不序列化。重开时由 §2.3 的推导从文档与图谱
重建"已撤销几步"，因此关闭前已撤销未重做的状态重开后仍保持。

## 4. MCP 工具面

`yeban_undo` / `yeban_redo` 的 `steps` 缺省 1、有效域 1..=10,000，
0 与非整数拒绝，超上限夹取；拒绝面为 `UndoRefusal` 各变体
（`NoHistory` / `NoRedo` / `NoBranch` / `NotAtCommitBoundary` /
`Model` / `StateMismatch` / `RolledBack` / `Serialization` /
`BatchTooLarge`），经 `undo_refusal_to_fault` 映射契约错误码。
用户口径见九语手册 ch02 撤销节。

## 5. UI 面

键盘：`Cmd/Ctrl+Z` 撤销、`Cmd/Ctrl+Shift+Z`（及 `Cmd+Y`/`Ctrl+Y`）
重做、`Cmd/Ctrl+Shift+H` 开时光机。时光机只画当前分支第一父链
（最多 6 节点），点节点移动游标；多分支视图未开放。走带栏撤销/
重做按钮无历史时真禁用；弹窗内两枚按钮显示"无历史可撤/可重做"
但点击仍派发、由宿主响亮拒绝。细节口径见九语手册 ch02。

## 6. 现行判据落点

| 判据 | 落点 |
| :--- | :--- |
| 重开推导读带锚点音符移动（已应用不误报、已撤销如实） | `undo_session.rs` 的 `reopen_cursor_derivation_reads_anchored_move_note` |
| 旧无锚点移动按未应用计（登记例外） | 同文件的 `reopen_cursor_derivation_keeps_anchorless_move_note_indeterminate` |
| 撤销后合并保留合并父 | 同文件的 `merge_after_undo_keeps_merge_parents_on_the_fork` |
| 共享工程快照为 Arc 移动非深拷贝 | 同文件的 `shared_project_snapshot_is_arc_move_not_deep_clone` |
| 根提交消息只有一个 open 动词 | 同文件的 `open_root_message_has_single_open_verb` |
| MCP stdio 端到端提及撤销工具 | `crates/yeban-mcp/tests/stdio_e2e.rs` |

旧册 14 条要求 → 落点表指向的两个判据文件已删除，该表随之作废；
上表只登记现存、可复跑的判据。本地运行结果只是本地参考，CI 判决
为准（仓库 AGENTS.md §5.5）。

## 7. 历史记录（dated，不冒充现行状态）

原工作线 `line/undo-wiring`（基线 `b1d783b`）曾做四条注入验证
（独立实现 ⇒ 变红、游标落盘 ⇒ 变红、拆批 ⇒ 变红、打开不重置
会话态 ⇒ 变红，均还原变绿），并在当期树上逐字节核对两侧同串、
记录本机与 CI 读数差异。那些判据文件与行号锚点均已随后续拆分与
测试瘦身失效；注入结论本身（共用实现、游标不落盘、批算一步、
打开重置会话）仍由 §2 的结构与 §6 的现行判据支撑。

## 8. 未实现项 / 边界

- 多分支视图与分支切换的弹窗控件未开放（宿主已能切换）。
- "清空历史"动作不存在；命名版本/检查点不存在。
- 扫描守卫判据（§2.2）待恢复立项。
- 旧历史无锚点音符移动的推导例外见 §2.3，无法事后补锚。

## 9. 与裁决 / 规范 ID 的对应

ADR-0001 D45（两侧同接、共用同一实现）、D46（MCP 工具面）、
D25、MODEL-ISO-001、ARCH-OPS-002（提交图谱为历史唯一事实源）。
