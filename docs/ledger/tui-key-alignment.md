# TUI 键位对齐核查（T-FIX-1470 / 返工 T-FIX-2002049）

基线：`origin/main` = `7a2a558105ca82df87ac471bad7da8b524a1ab8e`（2026-11-30）。
修订：T-FIX-2013519（审计 T-AUDIT-20261206-469 后续订正）：原基线范围截至 `7a2a558`；本次修订在活尖端 `f1322bc5` 复核，订正“仍缺”表第 3、5 项为已接、判据补第 5 条、侧栏搜索与控制台最大化替代文案按实际日志更新。
范围：GUI 快捷键表（`crates/yeban-app/src/cli.rs` 的 `SHORTCUTS`）逐行对照 TUI 的
实际按键派发（`crates/yeban-tui/src/keymap.rs` → `yeban_app::input::InputContext`
→ `App::dispatch_gui_action`）。TUI 键位以 GUI 为基准，业务只落在共享核心；VST3
不接 TUI。

## 方法

1. TUI 只做一层 `to_logical`（终端键事件 → GUI 的 `LogicalKey`/`Modifiers`），
   之后复用 GUI 策略表解析；⛔ 不在 TUI 里复制第二份键位表。
2. 本单在活尖端补了 `F2` / `F10` 两个逻辑键；`handle_normal_key` 新增
   `BeginTrackRename`、`OpenTrackContextMenu` 两个显式分支。**通用 `other =>`
   兜底已删除**：`Action` 现为穷尽匹配，GUI 以后新增动作会让 TUI 编译期变红，
   ⛔ 不会再静默落进“未实现”日志。
3. 当前 main 已由 T-FIX-1491/1492/1473/1540 等落地多数共用动作（新建轨、节拍器/
   预备拍、片段静音/复制/毫秒微移/时值、垂直缩放、移轨）；本单不重复加键，只补
   F2/Shift+F10 的缺口，并用新测试回归这些落点。
4. 面板/工具/提案专用动作在 TUI 没有可视对象时逐条 `log_line` 说明替代路径，
   ⛔ 不加假开关、⛔ 不静默吞键。

## 本单实际新增或补线

| GUI 键 | 动作 | TUI 落点 | 共享核心 |
| --- | --- | --- | --- |
| `F2` | 重命名轨道 | `begin_track_rename`（选中轨，进 Insert） | 既有 `Op::SetTrackName` 提交面；片段网格的 `i` 仍改片段名 |
| `Shift+F10` | 轨道右键菜单 | 无菜单对象，现场说明 `:track delete` / `:track midi\|audio\|aux` / `F2` | 无（TUI 未建菜单层） |

## 已由当前 main 落地、本单回归验证

| GUI 键 | 动作 | TUI 落点 |
| --- | --- | --- |
| `Ctrl+N` | 新建空白工程 | `:new` 同一入口（`start_blank`，脏工程保护） |
| `Ctrl+Shift+N` | 新建 MIDI 合成器轨 | `create_track_from_kind(NewTrackKind::Midi, "MIDI")` |
| `Ctrl+Shift+↑/↓` | 选中轨移一格 | `move_selected_track(±1)` |
| `Ctrl+↑/↓` | 垂直缩放 | `nudge_vertical_zoom(±)` |
| `Ctrl+M` | 片段静音 | `dispatch_gui_action` 的片段静音臂 |
| `Ctrl+D` | 原位复制片段 | 片段复制臂（一步撤销） |
| `Ctrl+Shift+←/→`、`+Alt` | 音频毫秒微移 | `nudge_selected_clips_ms`；MIDI/边界拒绝并写明“只作用于音频片段” |
| `Shift+←/→` | 音符/剪辑时值 ±1 网格 | 音符视图 `resize_selected_note_by_grid`；片段网格 `resize_selected_clips_by_grid` |
| `Ctrl+Alt+N` | 节拍器开关 | `set_metronome("toggle")` |
| `Ctrl+Alt+D` | 预备拍 0→1→2→0 | `set_count_in("toggle")` |

## 仍缺（功能缺口，不是“键位忘了绑”）

| # | GUI 动作 / 键 | TUI 现状 |
| --- | --- | --- |
| 1 | 箭头/铅笔工具（`B`、`1`） | 响亮说明：片段用 `H/L` 平移、`Delete` 删除、`n` 开音符视图 |
| 2 | 轨道右键菜单（`Shift+F10`） | 响亮说明替代命令；终端无弹出菜单对象 |
| 3 | 统一浏览器（`Ctrl+Shift+B`） | 已接（T-FIX-2002052）：`:browse` 开统一浏览器，`Action::ToggleBrowser`（音色/设备/效果三区合一）；旧替代说明 `:import-audio` / `:pool` 已作废（历史） |
| 4 | 侧栏搜索（`Ctrl+F`） | 焦点已切换到轨道，使用 j/k 浏览（`FocusSidebarSearch` → `Pane::Tracks`） |
| 5 | 选区撑满视口 / 全曲总览（`Z` / `Shift+Z`） | 已接（T-FIX-2003577，形态适配）：`Z` 取 `bar_cols` 放大端 8，`Shift+Z` 取缩小端 2；`+` / `-` 仍可逐档微调 |
| 6 | 控制台标签页（`F3`/`F7`/`F8`/`F9`）与最大化（`Ctrl+Alt+M`） | 标签页仍缺：响亮说明；最大化：焦点已切换到检查器，Tab 返回其他窗格（`ToggleConsoleMaximize` → `Pane::Inspector`） |
| 7 | 时光机（`Ctrl+Shift+H`） | 响亮说明 `Ctrl+Z` / `Ctrl+R` / `:undo` / `:redo` |
| 8 | AI 抽屉（`Ctrl+Alt+A`）与采纳建议（`Shift+Enter`） | 响亮说明只在 GUI |
| 9 | A/B 试听（`[` / `]`） | 响亮说明只在 GUI |

> 这些是**功能缺口**，不是键位漏绑。本单不创建远端 issue；标题即建议单标题，
> 随 submission 报告交管理侧立项。

## 判据

`crates/yeban-tui/tests/tui_key_alignment.rs`，五条：

1. 节拍器/预备拍按键改文档，再撤销回原档。
2. `Ctrl+Shift+N` 建轨并选中；`F2` 改的是**轨**（不是片段）；`Ctrl+Shift+↓` 移轨并撤销。
3. `ctrl_n_starts_a_blank_project`：`Ctrl+N` 新建空白工程（脏工程保护），新工程干净未落盘并记新建回执。
4. `Ctrl+M` 片段静音、`Ctrl+D` 原位复制、`Ctrl+Shift+→` 音频 +1 ms（48 kHz =
   +48 采样）、MIDI 片段毫秒微移被拒且日志含“只作用于音频片段”；全部一步撤销。
5. `vertical_zoom_and_context_menu_are_not_silent`：`Ctrl+↑/↓` 改全局高度乘子并回原值；`Shift+F10` 必须记“TUI 无轨道右键菜单”而不是静默。
