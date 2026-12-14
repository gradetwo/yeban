# 契约面降级清单（T-FIX-142，T-FIX-2004616 返工重做）

基线：`79550b3191589366e488136c12f1b39630eee958`（T-FIX-2004616 原始普查）；当前计数与行号为 T-FIX-2010510 在 `7068f1801f77dac62e553555f944b07ec8ef49f2` 重算的快照。本文件由源码静态分类生成，**不是**「行为已验证」的证明。

> 返工说明（T-FIX-2004616）：原 T-FIX-142 补丁（`a2c5b3ec1`，2026-11-23）从未进入 main。
> 本单在当前尖端重新普查，只做派单简报所列 12 个文件：其中 4 处降级用例已改名登记，
> 其余 11 个文件在尖端均无降级标记：其中 7 个已恢复为真实行为断言、活窗口测试或真实二进制测试；`automation_labels_follow_playhead.rs`、`clip_drag.rs`、`clip_duration.rs` 3 个本无降级标记；`src/automation.rs` 的两处则一真一契约 —— `registry_carries_one_element_per_lane` 是真实模型断言，`lane_element_ids_match_the_slint_template` 是守活文件 `ui/arrangement.slint` 的契约断言（**非**行为断言，见下表）。
> 测试文件范围（含 `src/test_port_adapter.rs`）仍有 417 处 `新 UI 重构` 标记在 80 个文件，超出本单范围，不在本清单内
> 逐条登记—— 扩大范围时重跑普查并更新本文件，不要手改数字。

## 口径

- 「降级用例」= 函数体内带 `新 UI 重构…` 标记、且函数体是「读 `.slint`/`host.rs` 源码 + `contains` 断言」的 `#[test]`；
  这类用例守的是「声明/接线仍在源码里」，不守行为。命名统一改为 `contract_surface_*`（原元判据 `contract_surface_meta.rs` 已随 2026-12-08 测试剪枝 `1453fc952` 删除，命名约定现无机械强制；白名单 `crates/yeban-app/tests/contract_surface_whitelist.txt` 仍在）。
- 「可恢复」= 已有真实界面构造路径（`build_live_ui_with` / `live::` / `ui.ui()`）的同一主题；恢复工作按票排期，不在 T-FIX-142 硬啃。

## 总量（本单范围：简报所列 12 文件）

- 降级用例总数：**4**（分布于 **1** 个测试文件；另 11 个文件计 0，见下表）
- 本单标记族分布（按措辞）：
  - 0 处：`新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。`
  - 4 处：`新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。`
- 范围外（未登记）：测试文件范围另有 **413** 处 `新 UI 重构` 标记在 **79** 个文件
  （全仓 417 处 / 80 文件减去本单 4 处 / 1 文件），留待后续范围处理。

## 逐文件（降级用例数）

| 文件 | 降级用例数 | 分类 | 建议 owner |
|---|---:|---|---|
| `ai_drawer_key_ui.rs` | 0 | 已恢复为真实行为断言（原登记已清零） | — |
| `arrangement_section_seek.rs` | 0 | 已恢复为真实行为断言（原登记已清零） | — |
| `arrangement_vertical_scroll.rs` | 4 | 纯结构断言（源码 contains） | T-FIX-2004616（本单：已改名+登记） |
| `asset_pool_panel.rs` | 0 | 已恢复为真实行为断言（原登记已清零） | — |
| `automation_recording_and_controls.rs` | 0 | 已恢复为真实行为断言（原登记已清零） | — |
| `a11y_screen_reader.rs` | 0 | 模态测试已被 T-FIX-909 的活窗口测试取代 | — |
| `arrangement_ruler_seek.rs` | 0 | 测试已恢复；另有 1 条白名单（见下） | — |
| `automation_labels_follow_playhead.rs` | 0 | 无降级标记 | — |
| `cli_contract.rs` | 0 | 测试已恢复为真实二进制断言 | — |
| `clip_drag.rs` | 0 | 无降级标记 | — |
| `clip_duration.rs` | 0 | 无降级标记 | — |
| `src/automation.rs`（`mod tests`） | 0 | 拆分：`registry_carries_one_element_per_lane` 为真实模型断言；`lane_element_ids_match_the_slint_template` 为守活文件 `ui/arrangement.slint` 的契约断言（非行为断言） | — |

## 故意未改名的测试（本单范围内）

- `automation.rs` 的 `registry_carries_one_element_per_lane`：真实模型断言（读
  `ElementRegistry` / `ViewState`，不读 `.slint` 源码），不改名。
- `automation.rs` 的 `lane_element_ids_match_the_slint_template`：守**活文件**
  `ui/arrangement.slint` 的契约断言（`read_to_string` + `contains`，非行为断言）。
  T-FIX-403（`bd9ee720f`）已把旧死文件针改为活文件针，原改名理由（“守的是死文件”）
  不成立；但它仍不是真实行为断言，不应并入“已恢复为真实行为断言”的 7 个文件。
- `a11y_screen_reader.rs:350`
  `the_modal_adds_and_removes_its_addressable_surface_on_a_live_window`：T-FIX-909
  （`81424856b`）的活窗口测试，取代了原源码声明测试；原测试本身已不存在，无物可改名。
- `cli_contract.rs` 全体（如 `help_and_version_are_real_and_short_circuit`）：调用真实二进制
  并断言退出码与输出，是真实行为测试，不是降级断言。
- `arrangement_ruler_seek.rs:662`
  `contract_arrangement_source_routes_clicks_to_the_shared_seek_entry`：名字含行为动词
  `routes_`，但以 `contract_` 开头、体为静态接线断言；已登记进
  `crates/yeban-app/tests/contract_surface_whitelist.txt`，不改名。

## 白名单（`crates/yeban-app/tests/contract_surface_whitelist.txt`）

- `arrangement_ruler_seek.rs::contract_arrangement_source_routes_clicks_to_the_shared_seek_entry`：
  六处 `ruler-seek` 调用点（标尺 / 空白 / 片段三类入口）必须共享同一入口；点击行为本身由活窗口 seek 判据另行看守。
