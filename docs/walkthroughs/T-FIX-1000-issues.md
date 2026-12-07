# T-FIX-1000 走查问题清单

> 本文件为 `be45e8d3c` 历史走查快照（T-FIX-1000 真人走查）；三项问题已在活尖端修复，覆盖缺口与复现环境均为历史记录，不代表当前状态。

| Issue | 标题 | 步骤 | 状态 | 证据 |
| :--- | :--- | :--- | :--- | :--- |
| ISS-MX0BVCEW-436AA5 | 空工程「Click to Add A Track」是死控件：单击/双击都不建轨，只有 Ctrl+N 有效 | 2 加轨 | 已修复 | `t1000-evidence/02-after-add-track-click.jpg`；日志 `after one click tracks=0` / `after double click tracks=0` / `Ctrl+N`；已修复（活尖端 `96b50323b`，T-FIX-2012705）：`arrangement.slint:4254–4269` 双击建轨（T-FIX-1487），文案「双击以新增轨道」 |
| ISS-MX0BVDX8-E5816A | 主界面没有可见导出 WAV 入口：`ModuleActions` 未挂载 | 7 导出 | 已修复 | `t1000-evidence/07-export-gap.jpg`；`module_actions.slint` 定义 vs `app.slint` 无 import；已修复（活尖端 `96b50323b`，T-FIX-2012705）：顶栏右岛常显导出 WAV 入口 `transport_bar.slint:2438`（T-FIX-1162） |
| ISS-MX0BXFAL-552ADC | 主工作区没有可见的“打开工程”入口 | 6 重开 | 已修复 | `t1000-evidence/07-export-gap.jpg`；`module-open-project-button` 未挂载；本次只用 `open_project_file` 做数据读回；已修复（活尖端 `96b50323b`，T-FIX-2012705）：顶栏右岛常显「打开工程」入口 `transport_bar.slint:2507`（T-FIX-1158） |

> 状态同步：2026-12-07 按活尖端 `96b50323b` 复核（T-FIX-2012705），三条全部已修复；复现环境仍为 `be45e8d3c` 历史记录。

## 复现共同环境

- `be45e8d3c`，`build_live_ui_with` 1920×1080 活窗口，MCP 真实指针/按键注入。
- 日志：`/home/dawang/yeban-1000-walkthrough.log`（宿主机历史证据，不随仓库分发，仓库内不可复核）。
- 走查报告：`docs/walkthroughs/T-FIX-1000-human-walkthrough.md`。

## 覆盖缺口

- 原生文件选择器（新建 / 打开）在无头 Linux 不可用，没有真人点击；未把替代路径当通过。
- 导出当时无可见入口、未生成 WAV（历史缺口，基线 `be45e8d3c`；不把命令面板可行当 UI 通过）。活尖端已有顶栏右岛常显导出 WAV 入口 `transport_bar.slint:2438`（T-FIX-1162），不再是当前缺口。
