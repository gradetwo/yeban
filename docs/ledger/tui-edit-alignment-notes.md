# TUI 编曲编辑对齐审计（T-FIX-1473）

基线：`origin/main` = `495f9102a9b147e8a13491ba856740e61cd60730`（2026-11-29 拉取）。
审计对象：`docs/ledger/feature-alignment.md` 的 TUI 列 + 活尖端 `crates/yeban-tui/src/app.rs` /
`src/ui.rs`、共享核心 `crates/yeban-app/src/input.rs` / `bridge.rs` / `host.rs`。

## 本单已补齐（小改动，直接落）

| 缺口 | GUI 基准 | TUI 落点 | 判据 |
| :--- | :--- | :--- | :--- |
| 编曲区无框选，只有单光标 | 鼠标橡皮筋框选（矩形与片段严格相交） | `v` 起框 + `h/l/j/k` 移游标（小节 × 轨行矩形）；命中走共享 `bridge::clip_rect_hits` | `tui_box_selection.rs` 删除/平移/复制粘贴三例 |
| 片段批量操作只作用于光标一个 | 选中片段集上的 Delete / 拖动 / Ctrl+C/X/V / Ctrl+D / Ctrl+M / 切分 / Shift+←→ 改时值 / Cmd+Shift+←→ 毫秒微移 | 同一选中集读点 `selected_clip_ids`；op 构造走 `host::clip_delete_ops_for_many`、`clip_move_ops_for_many`、`clipboard_paste_ops_for_entry`、`duplicate_clip_placement_ops_for`、`clip_mute_ops_for_many`、`clip_split_ops_for_many`、`clip_duration_ops_for_many`、`clip_ms_nudge_ops_for_many`；一次提交一步撤销 | 同上 + `shift_left` / `ctrl_shift_right` 两例 |
| 卷帘只有 Ctrl+A 全选或逐音符单选，没有矩形框选 | 鼠标橡皮筋框选（矩形与音符严格相交） | 音符视图内 `v` 起框 + `h/l` 按 240 tick 移时间、`j/k` 移音高（计数前缀）；命中走共享 `bridge::note_rect_hits` | `tui_box_selection.rs` 音符框选批量删 |
| 音符视图里 Ctrl+C/X/V 错落到片段剪贴板；Ctrl+D 未接 | GUI 按上下文先分派音符，再片段；音符副本新身份右移一格 | 音符视图内同一组键走 `note_clipboard_notes_for` / `note_cut_payload_for` / `note_paste_ops_for` / `duplicate_ops_for`；视图外才落片段 | `tui_p3.rs`、`tui_box_selection.rs` 回归 |
| 编曲区 Shift+←/→ 在片段网格里只记一句“音符视图内”不动模型 | GUI `D-UI-17`：音符选区为空时同一把键落到选中片段时值 | 网格焦点下走 `resize_duration_delta_for_with_grid` + `clip_duration_ops_for_many` | `visual_box_then_shift_left_...`；`tui_p7.rs` 阴影断言改成新落点 |

形态差异（有意）：终端无指针拖拽/像素级命中，框选用键盘矩形等价表达；粘贴落点用 TUI 小节光标（`:seek` 同步移动播放头与光标），⛔ 不新建第二套时间语义。

## 仍未接（大改动，本单不改；逐条登记待立 issue）

### TUI-EDIT-GAP-001：加选 / 切换选（Shift+Click / Ctrl+Click 等价）
- 现状：`v` 只能整体重算一个矩形；没有“保留旧选、把新命中并进去 / 从旧选里摘掉”的键义。
- 为什么大：要新增 TUI 选择模式（并集/差集）与视觉反馈，且不能和 `Shift+←/→`（时值）、`Alt+↑/↓`（音量）冲突；需先定键位规范。
- 建议落点：`clip_selection` / `note_selection` 的并差集原语进共享核心，TUI 只做键义。

### TUI-EDIT-GAP-002：片段跨轨拖拽（`Op::MoveClipPlacementToTrack`）
- 现状：TUI 只能 `H/L` 横向平移，不能把片段搬到另一条轨；GUI 拖拽可跨轨。
- 为什么大：终端里需要“目标轨游标 + 确认”两段式手势，且要处理目标轨类型/主总线拒绝、组内跨轨相对行、与 `Alt+↑/↓` 音量键的冲突；属于新交互设计，不是一行键位。
- 建议落点：先出键位/交互 ADR，再把跨轨 op 构造进共享核心。

### TUI-EDIT-GAP-003：片段边缘拖拽裁剪 / loop / fade 手柄
- 现状：TUI 只支持 `Shift+←/→` 按吸附网格改时值；GUI 的边缘拖拽、循环区、淡入淡出在终端没有对应命中区。
- 为什么大：这些是鼠标几何手势，终端需改成命令/多步键义；fade/loop 的模型 op 与 GUI 投影也要一并对齐。
- 建议落点：单独一票，先审 GUI 哪些手柄真的写模型（⚠ 不得把只改视图态的手柄算进来）。

### TUI-EDIT-GAP-004：Session 视图量化触发 / Back-to-Arrangement
- 现状：台账第 176 行已记，TUI 只有 F5/F6 视图切换与场景矩阵；量化触发与回编曲未接。
- 为什么大：依赖引擎会话语义（`ROAD-M2-*` 剩余），不是 TUI 界面层能单独补的。
- 建议落点：随 SessionRuntimeState 单独开票，⛔ 不在本单硬接。

### 明确不做（非缺口）
- VST3 / 插件宿主不接 TUI（票面明令）；也不往 TUI 加插件宿主。
- ui/tree、截图、事件注入等测试端口协议面不属于“编曲编辑对齐”，仍按台账 PENDING 行保留。
