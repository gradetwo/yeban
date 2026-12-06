# 导出 durability 警告的用户可见面 — 覆盖表（2026-12-03 复核）

> 本文件为回应一次误判：2026-12-02 的合入轮次把 **T-FIX-990** 判为 needs_rework，理由列的三个
> 符号"absent"。复核发现这三个符号**都在 main 上**（`midi_export_receipt_fields_clean_are_byte_identical` / `midi_export_receipt_fields_and_success_line_carry_a_durability_warning` / `stems_export_receipt_fields_clean_are_byte_identical`），
> 990 的改动完整落地，而且后续单把它扩到了当时明确排除的两条腿。
> 下表钉住"现在每条导出腿到底有没有 durability"，免得再有人按 990 的旧范围重写一遍。

判据锚点基线：`448b03c`（2026-12-07 活尖端；行号已全部改为符号锚点，本行仅留历史参照）。

| 导出腿 | 数据生产侧 | GUI 回执字段 | GUI 提示条 / 人话行 | 判据 |
| --- | --- | --- | --- | --- |
| MIDI | `export_midi.rs`（`durability_warning`） | `midi_export_receipt_fields`（仅有警告时加 `durability_warning="…"`） | `midi_export_success_line`（警告写在路径前，省尾不省警告） | `midi_export_receipt_fields_clean_are_byte_identical` / `midi_export_receipt_fields_and_success_line_carry_a_durability_warning` / `midi_export_gui_surfaces_carry_a_real_durability_warning` 单测 + `tests/export_durability_gui_wiring.rs` 调用点钉 |
| 分轨 stems | `export_stems.rs`（`durability_warnings: Vec<String>`） | `stems_export_receipt_fields`（`durability_warnings={n}` + 首条原文 `durability_warning="…"`） | `toast_message`（`export_stems.rs`）有警告即降级为"分轨警告"并点名条数+首条；零警告逐字沿用旧文案 | `export_stems.rs` 单测（`toast_message_names_a_durability_warning` / `toast_message_without_warnings_is_unchanged`）+ 调用点钉 |
| WAV | `export_wav.rs`（`write_interleaved_wav_with_durability`） | `on_export_wav` 的 `fields`（`durability_warning="…"`）+ 警示行 + 成功行的 `durability_clause` | `导出 WAV 完成（持久化警告：…）· …` | `wav_export_success_receipt_surfaces_durability_warning`（`host.rs`）、`wav_write_with_durability_matches_the_legacy_path_when_clean`（`export_wav.rs`） |
| ALS（`experimental-als-export` 门控） | `export_als.rs` | `als_export_receipt_fields`（`durability_warning="…"`） | `als_export_success_line` | `als_export_receipt_fields_and_success_line_carry_a_durability_warning` 单测、`tests/export_logic_als_gui_wiring_1029.rs` 调用点钉 |
| Logic（`experimental-logic-export` 门控） | `export_logic.rs` | `logic_export_receipt_fields`（条数 + 全部警告 join 进一条） | `logic_export_success_line` | `logic_export_receipt_fields_carry_all_durability_warnings` 单测、`tests/export_logic_als_gui_wiring_1029.rs` 调用点钉 |

共同口径（三条，改动别破坏）：

1. **只有警告时多出字段**：干净回执逐字保持旧形态（各有 `*_clean_are_byte_identical` 类判据钉住）。
2. **警告不是失败**：`outcome=ok` 不变，人话行只缀"（持久化警告：…）"；失败臂不缀。
3. **提示条把警告写在路径之前**：省略号只裁尾，警告不能被裁掉。

另：`humanize_module_receipt`（`host.rs`）只认回执里的 `durability_warning=` 字段，
所以任何新导出腿要显示警告，必须让它的回执构造器带上该字段 —— 只改 toast 不改回执会漏掉状态栏那一面。判据：`humanize_module_receipt_names_a_durability_warning`。

## 与 T-FIX-990 原范围的关系

990 交付时 WAV 因"无 durability 数据"被列为 blocked（等 T-FIX-690），Logic / ALS 因"无 GUI 入口"
列为 out of scope。现在这两条前提都变了：WAV 已有 durability 数据且已接线；ALS / Logic 已有
feature 门控的 GUI 入口，且都带 durability。**990 的整个范围已闭环，不要再开返工。**
