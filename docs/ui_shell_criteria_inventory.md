# T-FIX-910 — 剩余 UI 空心判据清单与分批方案

数据源：`scripts/guards/ui_shell_criteria_baseline.json`（由 `check_ui_shell_criteria.py` 的同款扫描逻辑生成）。

- 含迁移标记文件：**99**；标记总数 **526** 处。
- 高风险命名文件：**19**；判定为“纯空壳、无运行时信号”文件：**21**。
- 管理侧在 `977cbcc8b` 抽核为 67 文件 / 329 处（仅 canonical 标记 A）；本单在活尖端 `7fee1aca` 以“标记 A ∪ 同型标记 B”统计，故数量更大，且 `977cbcc8b`→`8a23a64b` 之间另有一批文件被并行恢复，两个口径不矛盾。

## 高风险优先清单（首批）

| 文件 | 标记数 | 运行时信号 | 风险类 | 建议 |
| :--- | ---: | ---: | :--- | :--- |
| `pane_no_overlap.rs` | 17 | 7 | geometry | audit_mixed |
| `file_picker_dialogs.rs` | 7 | 12 | userpath | audit_mixed |
| `d_ui_11_serve_header_gestures.rs` | 5 | 9 | userpath | audit_mixed |
| `d_ui_29_metronome_writes_the_document.rs` | 5 | 9 | docwrite | audit_mixed |
| `device_rack_narrow_window.rs` | 5 | 9 | geometry | audit_mixed |
| `in_process_mcp_lock.rs` | 5 | 1 | security | audit_mixed |
| `single_writer_session.rs` | 5 | 0 | docwrite | restore_runtime |
| `d_ui_1_serve_write_surface.rs` | 3 | 5 | docwrite | audit_mixed |
| `undo_tree_honesty.rs` | 3 | 1 | docwrite,undo | audit_mixed |
| `d_ui_8_serve_save_gesture.rs` | 2 | 1 | docwrite,userpath | audit_mixed |
| `export_midi_ui.rs` | 2 | 4 | docwrite | audit_mixed |
| `export_wav_browse.rs` | 2 | 1 | docwrite | audit_mixed |
| `fps_gpu_path.rs` | 2 | 1 | userpath | audit_mixed |
| `gui_export_limiter.rs` | 2 | 3 | docwrite | audit_mixed |
| `send_strip_no_overlap.rs` | 2 | 7 | geometry | audit_mixed |
| `d_ui_28_export_length_seeds_from_audible_end.rs` | 1 | 2 | docwrite | audit_mixed |
| `gui_save_writes_live_session.rs` | 1 | 1 | docwrite | audit_mixed |
| `production_save_ui.rs` | 1 | 0 | docwrite | restore_runtime |
| `ui_adr0057a_test_session.rs` | 1 | 4 | docwrite | audit_mixed |

## 已处理（本单）

- `undo_wiring_ui.rs`：10 条空壳全部恢复为 `UndoPort`/`UndoSession` 运行时判据（指纹、`UndoDisplay`、`ActionOutcome`、`validate()`），负向对照见回执。

## 分批方案（可继续派发）

1. **批次 A — 文档写入/权限**：`production_save_ui.rs`、`single_writer_session.rs`、`d_ui_29_metronome_writes_the_document.rs`、`gui_save_writes_live_session.rs`、`d_ui_8_serve_save_gesture.rs`。用真保存回调 + 容器字节断言恢复。
2. **批次 B — 几何/真实用户路径**：`send_strip_no_overlap.rs`、`file_picker_dialogs.rs`、`d_ui_1_serve_write_surface.rs`、`track_routing_crud.rs`。用活窗口控制树包围盒 + 假选择器调用计数恢复。
3. **批次 C — 其余高风险**：上表剩余项，逐文件判定“恢复运行时 / 改声明守卫 / 观测面缺失 blocked”。
4. **批次 D — 普通空壳**：`class=shell_only` 的其余文件；优先改成 `@ui-declaration-guard` 头注并重命名判据，避免继续占行为判据名义。

## 门禁

- `scripts/guards/check_ui_shell_criteria.py`：基线台账 + 新增/加厚报红 + 声明守卫头注纪律；`--self-test` 与 `check_guard_teeth.py` 的变异规格都提供红对照。
- 台账是债务清单不是豁免：每恢复一条，基线计数只许降；本单恢复后需同步下调 `undo_wiring_ui.rs` 的登记值。
