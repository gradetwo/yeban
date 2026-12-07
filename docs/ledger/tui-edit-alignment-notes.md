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

## 已落（审计时仍开着，后续单已补齐）

### TUI-EDIT-GAP-001：加选 / 切换选（Shift+Click / Ctrl+Click 等价）——已落（T-FIX-1538）
- 现状：已接。裸 `v` 仍是 Replace（覆盖旧选）；`Shift+V` 是 Union（旧选 ∪ 新命中）；
  `Ctrl+Shift+V` 是 Subtract（旧选 − 新命中）。裸 `Ctrl+V` 继续留给 GUI 粘贴，⛔ 不被框选抢走。
- 落点：共享原语 `bridge::SelectionCombineMode` / `selection_combine`
  （`crates/yeban-app/src/bridge.rs:12093-12122`）；TUI 键义在
  `crates/yeban-tui/src/app.rs:7527-7552`，统一落到 `toggle_visual_selection_with_mode`
  （`app.rs:3256`），片段框选与音符框选共用。
- 判据：`crates/yeban-tui/tests/tui_add_toggle_selection.rs` 共 6 个 `#[test]`
  （覆盖 Replace / Union / Subtract / `Ctrl+V` 不抢）。

### TUI-EDIT-GAP-002：片段跨轨拖拽（`Op::MoveClipPlacementToTrack`）——已落（T-FIX-1539）
- 现状：已接。`H/L` 仍是横向平移；片段网格焦点下裸 `w` 进入“目标轨高亮 + Enter 确认”的
  两段式手势。进入时冻结当前片段身份集与源行，`j/k` 只移动**选中轨高亮**，`Enter`
  一次性提交、`Esc` 取消并还原高亮。目标行取 `display_track_ids()`（主总线只在末尾显示，
  不在目标集内）；组内所有成员共用“目标行 − 源行”的同一行位移，任一成员越界或目标类型
  不符则**整组**拒绝、工程不动、高亮还原。
- 落点：`begin_clip_move_to_track` / `commit_clip_move_to_track`
  （`crates/yeban-tui/src/app.rs:3835`、`3907-3970`）；提交 op 为
  `Op::MoveClipPlacementToTrack`（`app.rs:3970`）。
- 键位边界：`Alt+↑/↓` 仍是音量、`Alt+Shift+↑/↓` 仍是轨高；裸 `w` 不带修饰，且 `m`
  已被片段静音占用，故与共享表不冲突。判据：`crates/yeban-tui/tests/tui_cross_track.rs`
  共 4 个 `#[test]`。

## 仍未接（剩下的是循环区表示与 Session 播放权回归）

### TUI-EDIT-GAP-003：片段边缘拖拽裁剪 / loop / fade 手柄——trim/fade 已落，loop 表示未接
- 现状：GUI 编曲区已有左右缘裁剪命中区（`clip-<ulid>-trim-left` / `-trim-right`，
  `crates/yeban-app/ui/arrangement.slint:3413` / `:3452`）和淡入/淡出手柄
  （`-fade-in-handle` / `-fade-out-handle`，同文件 `:3323` / `:3366`），回调为
  `clip-trim-*` / `clip-fade-*`（`:668-676`）。模型落点分别是
  `host::clip_trim_ops_for`（`crates/yeban-app/src/host.rs:48426`）和
  `host::clip_fade_ops_for_many`（`host.rs:48031`）。TUI 对应命令
  `:clipedit trim right|extend`、`:clipedit fade in|out` 已接。
- 仍未接：GUI 循环区仍是只读视图带 `cycle-range-band`
  （`arrangement.slint:1137`），没有拖拽回调；可编辑 loop 表示仍受
  `docs/adr/ADR-0060-loop-repeat-ui-representation.md` 的 `Proposed` 约束。TUI 的
  `:clipedit loop` 已能写模型（`host::clip_loop_ops_for_many`，`host.rs:47779`），但终端
  没有对应的指针手柄。
- 建议落点：只等循环区的可编辑表示（ADR-0060）定稿；trim/fade 不再登记为缺口。

### TUI-EDIT-GAP-004：Session 视图量化触发 / Back-to-Arrangement——量化已落，回编曲未接
- 现状：TUI 的场景启动已接量化：`launch_selected_scene`（`app.rs:5593`）现读
  `project.transport.launch_quantization`，组装 `SceneLaunchRequest` 后调用
  `host.queue_scene_launch`（`app.rs:5603-5610`）；`:scene launch` / Session 视图
  `Enter` 都走这一条入口。量化触发不再是缺口。
- 仍未接：Back-to-Arrangement 的**播放权回归**。GUI 的 `on_back_to_arrangement`
  体内只有 `ui.set_arrangement_view(true)`（`crates/yeban-app/src/host.rs:16281-16288`），
  是纯视图切换；TUI 没有回编曲入口，`SessionRuntimeState` 也没有播放权字段。该项随
  `T-FIX-2012326` 的引擎语义单处理，⛔ 不在 TUI 界面层硬接。

### 明确不做（非缺口）
- VST3 / 插件宿主不接 TUI（票面明令）；也不往 TUI 加插件宿主。
- ui/tree、截图、事件注入等测试端口协议面不属于“编曲编辑对齐”，仍按台账 PENDING 行保留。


## T-FIX-1540 落地与审计更正（2026-11-30 首轮；2026-12-07 复核）

首轮基线：main `c2f84465e0c4f94a4e8d4e93caa6e7fd507ab359`。首轮结论“GUI 只有整块拖动面，
没有 trim / fade / loop 命中区”在 **2026-12-07 的 main `5ddf5e72f` 已过期**：左右缘裁剪与
fade 手柄已落，只有循环区仍是无拖拽回调的视图带。当前口径如下：

| 操作 | 模型 op / 构造点 | GUI 命中区 | TUI 入口 |
| :--- | :--- | :--- | :--- |
| 左缘裁剪 | `clip_trim_ops_for(..., ClipTrimEdge::Start, ...)`（`host.rs:48426`；改起点/时值/素材内起点，MIDI 音符重排） | `clip-<ulid>-trim-left`（`arrangement.slint:3413`） | `:clipedit trim left` 仍**拒绝**：TUI 命令入口未接，⛔ 不是模型缺 op |
| 右缘裁剪 / 延长 | `SetClipPlacementDuration`（`clip_duration_ops_for`，`host.rs:48342`） | `clip-<ulid>-trim-right`（`arrangement.slint:3452`） | `:clipedit trim right <ticks>` / `:clipedit extend <ticks>`（`tui_clip_handles.rs`） |
| 片段 loop | `SetClipPlacementLoop`（`clip_loop_ops_for_many`，`host.rs:47779`） | 仅 `cycle-range-band` 视图带（`arrangement.slint:1137`）；可编辑表示受 ADR-0060 Proposed 约束 | `:clipedit loop <start> <end>` / `on` / `off`（`tui_clip_handles.rs`） |
| 片段 fade | `SetClipPlacementFade`（`clip_fade_ops_for_many`，`host.rs:48031`） | `clip-<ulid>-fade-in-handle` / `-fade-out-handle`（`arrangement.slint:3323` / `:3366`） | `:clipedit fade in\|out <ticks\|off>`（`tui_clip_handles.rs`） |

左缘裁剪的 TUI 拒绝文案已同步为“命令入口未接”（`crates/yeban-tui/src/app.rs:2159-2162`），
⛔ 不再写成“模型没有原子 op、GUI 也没有左缘命中区”。循环区仍是 GUI 侧唯一未落的可编辑
手势，待 `docs/adr/ADR-0060-loop-repeat-ui-representation.md` 定稿。
