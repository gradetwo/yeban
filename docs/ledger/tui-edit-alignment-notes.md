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
- **T-FIX-1539 已落（交互定案）**：片段网格焦点下裸 `w` 进入两段式模式；进入时冻结当前片段身份集与源行，`j/k` 只移动**选中轨高亮**（目标轨），`Enter` 一次性提交、`Esc` 取消并还原高亮。目标行取 `display_track_ids()`（主总线只在末尾显示，不在目标集内）；组内所有成员共用“目标行 − 源行”的同一行位移，任一成员越界或目标类型不符则**整组**拒绝、工程不动、高亮还原。类型口径：MIDI 片段只进 MIDI 轨，音频片段可进 Audio / AuxReturn。`Alt+↑/↓` 仍是音量键，`Alt+Shift+↑/↓` 仍是轨高；`w` 不带修饰，故与二者无冲突；裸 `m` 已被共享表的片段静音占用，`w` 在共享表与 Vi 导航层都未占，不与 `M`/`S` 冲突。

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


## T-FIX-1540 落地与审计更正（2026-11-30，main `c2f84465e0c4f94a4e8d4e93caa6e7fd507ab359`）

**审计更正**：TUI-EDIT-GAP-003 的“GUI 的边缘拖拽、循环区、淡入淡出手柄”在活尖端
**没有对应的写模型命中区**，逐条证据：

- `crates/yeban-app/ui/arrangement.slint:2585-2668`：片段体只有一个整块拖动面
  `clip-<ulid>-body`，`clip-touch` 只接 `clip-drag-grab/move/release/cancel`；没有左右缘
  命中区，也没有淡入淡出手柄。
- `crates/yeban-app/ui/arrangement.slint:922`：`cycle-range-band` 只在
  `is-looping && cycle-end-px > cycle-start-px` 时画一条视图带，没有拖拽回调。
- `crates/yeban-app/ui/transport_bar.slint:1149` 的「按选区设循环」落到
  `host.rs:11325` 的 `apply_loop_range_from_selection`，只写
  `cycle_start_ticks/cycle_end_ticks/cycle_enabled`（`host.rs:11350-11352`）—— 是**走带视图态**，
  不是 `ClipPlacement::loop_config`。
- 全 UI 目录 `grep fade` 只命中推子（fader），没有片段淡入手柄/可视化。
- GUI 真正写模型的片段几何只有 `D-UI-17` 的 `Shift+←/→` 时值；`host.rs` 的 `clip_duration_ops_for` 共享时长构造点注释明确写着“拖动裁剪右缘是另一票（要新加命中区，会动默认帧）”。

**因此本单只落模型层真实存在的操作，不补假 GUI 开关**：

| 操作 | 模型 op | TUI 入口 | 判据 |
| :--- | :--- | :--- | :--- |
| 右缘裁剪 / 延长 | `SetClipPlacementDuration` | `:clipedit trim right <ticks>` / `:clipedit extend <ticks>` | `tui_clip_handles.rs`：改模型 + 一步撤销 + 1 tick 下限拒绝 |
| 片段 loop | `SetClipPlacementLoop` | `:clipedit loop <start> <end>` / `on` / `off` | 同上：区间写入、关闭保留区间、越界/无区间拒绝、一步撤销 |
| 片段 fade | `SetClipPlacementFade` | `:clipedit fade in\|out <ticks\|off>` | 同上：只写一侧、in+out 和越界拒绝、MIDI 拒绝、一步撤销 |

左缘裁剪**未落**：`MoveClipPlacement` 只写 `start_tick`，`source_start_samples` 只有
`AddClipPlacement` 载荷能写，MIDI 音符也没有“整体左移并裁掉”的原子 set；因此
`:clipedit trim left` 响亮拒绝，不造半截命令。GUI 侧的可编辑循环区仍受
`docs/adr/ADR-0060-loop-repeat-ui-representation.md` 的 `Proposed` 约束（本单不改 GUI 表示）。
