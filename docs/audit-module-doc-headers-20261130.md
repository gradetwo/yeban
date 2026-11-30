# crates 源码文件头模块注释缺失盘点（T-FIX-2082）

- 任务：T-FIX-2082「盘点：crates 源码文件头模块注释缺失盘点（纯文本）」
- 基线：`origin/main` 尖端 `ec7ee7dc675ff80dead2bb36288c4e164d867898`（2026-11-30 拉取时）
- 仓库：https://github.com/gradetwo/yeban，分支 main
- 方法：纯文本核查，未运行 cargo。逐文件扫描文件头前导块（空行、`//` 普通注释、`//!` 模块文档注释、`#![...]` 内层属性），以首个代码项（`use`/`mod`/`fn`/`struct` 等）为界；前导块内出现 `//!` 即判定「有文件头模块注释」，否则判定「缺失」。
- 结论：**共 1202 个 `.rs` 文件，1197 个有文件头模块注释，缺失 5 处**（见 §2）。`src/` 全部 372 个文件无一缺失。

## 1. 核查清单与计数

### 1.1 按位置分类

| 位置 | 有注释 | 缺失 | 合计 |
| --- | --- | --- | --- |
| `crates/*/src/` | 372 | 0 | 372 |
| `crates/*/tests/` | 787 | 4 | 791 |
| `crates/*/examples/` | 32 | 0 | 32 |
| 其他（`build.rs`、`*verify/*.rs`、fuzz 目标） | 6 | 1 | 7 |
| `crates/*/benches/` | 0 | 0 | 0（无此目录文件） |
| **合计** | **1197** | **5** | **1202** |

### 1.2 按 crate 分类（有注释/合计）

| crate | 有/合计 | crate | 有/合计 |
| --- | --- | --- | --- |
| yeban-app | 532/535 | yeban-model | 57/57 |
| yeban-mcp | 183/183 | yeban-render | 53/53 |
| yeban-engine | 121/121 | yeban-sfz | 33/33 |
| yeban-dsp | 80/81 | yeban-tui | 23/23 |
| yeban-theory | 19/19 | yeban-plugin-host | 18/18 |
| yeban-ui-mcp | 18/18 | yeban-midi | 14/14 |
| yeban-otcp | 12/12 | yeban-ui-test-port | 12/12 |
| yeban-decode | 11/11 | yeban-midi-io | 4/4 |
| yeban-diagnostics | 2/3 | yeban-mix | 2/2 |
| yeban-record | 1/1 | yeban-services | 1/1 |
| yeban-vst | 1/1 | | |

18 个 crate 中 15 个零缺失；仅 yeban-app、yeban-dsp、yeban-diagnostics 各有缺失。

### 1.3 判定口径说明

- 10 个 `yeban-app/tests/` 文件首行是 `// @ui-declaration-guard:` 普通注释，但同一文件头注释块内随后即有 `//!` 模块文档（位于首个代码项之前），按判定规则计为「有注释」，不在缺失之列：`aether_wiring_duplicate.rs`、`arrangement_ruler_seek.rs`、`arrangement_zoom_entry.rs`、`audition_wiring.rs`、`compressor_contract_parity.rs`、`pianoroll_playhead_seek.rs`、`send_gain_display_tracks_project.rs`、`t555_narrow_metronome.rs`、`ui_export_dialog.rs`、`undo_refusal_feedback.rs`。
- `build.rs` 不属于 crate 的模块树（cargo 构建脚本），但仓库惯例是另外两份 `build.rs`（`crates/yeban-app/build.rs:1`、`crates/yeban-ui-test-port/build.rs:1`）同样以 `//!` 开头，故 §2.5 仍按缺失登记，严重度记为低。
- `crates/yeban-mcp/verify/*.rs` 与 `crates/yeban-render/verify/pure_modules.rs`、`crates/yeban-sfz/fuzz/fuzz_targets/sfz_parse.rs` 均有 `//!`，无缺失。

## 2. 缺失清单（5 处）

### 2.1 `crates/yeban-app/tests/clip_multiselect_edit.rs:1`（815 行）

首行是普通注释，全文件无任何 `//!`：

```text
L1: // T-FIX-207：编排多选剪辑驱动编辑路径（删除/复制/剪切/静音/分割/拖拽）。
```

该文件已有大段 `//` 任务说明注释，只缺 `//!` 模块文档。建议把首段说明改为 `//!`，或在文件头补一段 `//!` 概述。

### 2.2 `crates/yeban-app/tests/device_rack_insert_stability.rs:1`（107 行）

首行即代码，全文件无任何 `//!`：

```text
L1: use slint::Model as _;
L2: use std::rc::Rc;
L3: use yeban_app::bridge::ViewState;
```

建议在文件头补 `//!`，说明该测试覆盖「设备架插入稳定性」。

### 2.3 `crates/yeban-app/tests/empty_project_add_track.rs:1`（101 行）

首行是普通注释，全文件无任何 `//!`：

```text
L1: // T-FIX-923：启动空工程主入口「添加新轨道」必须建真实轨道。
```

与 2.1 同类：已有 `//` 任务说明，只缺 `//!`。建议把首段说明改为 `//!`，或在文件头补一段 `//!` 概述。

### 2.4 `crates/yeban-dsp/tests/transient_in_place.rs:1`（43 行）

首行即代码，全文件无任何 `//!`：

```text
L1: use yeban_dsp::shaping::{TransientParams, TransientShaper};
L2:
L3: #[test]
L4: fn transient_shaper_process_in_place_matches_process() {
```

建议在文件头补 `//!`，说明该测试覆盖瞬态塑形器原地处理与普通处理的一致性。

### 2.5 `crates/yeban-diagnostics/build.rs:1`（35 行，低严重度）

首行即代码，全文件无任何 `//!`：

```text
L1: use std::path::Path;
L2:
L3: fn resolve_git_head() -> Option<String> {
```

`build.rs` 不进模块树，缺失只影响与另两份 `build.rs` 的惯例一致性。建议补一句 `//!`，说明该构建脚本解析 git HEAD 生成版本信息（与文件实际行为一致）。

## 3. 建议

- 无需移动、删除或重命名任何文件；只需给上述 5 个文件补文件头 `//!` 模块文档（2.1 与 2.3 可直接把已有 `//` 任务说明改写为 `//!`）。
- 建议后续新增测试文件沿用仓库惯例：文件头以 `//!` 一句话概述该文件覆盖的行为或契约。
