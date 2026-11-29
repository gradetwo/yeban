# T-FIX-1000 走查问题清单

| Issue | 标题 | 步骤 | 状态 | 证据 |
| :--- | :--- | :--- | :--- | :--- |
| ISS-MX0BVCEW-436AA5 | 空工程「Click to Add A Track」是死控件：单击/双击都不建轨，只有 Ctrl+N 有效 | 2 加轨 | open | `t1000-evidence/02-after-add-track-click.jpg`；日志 `after one click tracks=0` / `after double click tracks=0` / `Ctrl+N` |
| ISS-MX0BVDX8-E5816A | 主界面没有可见导出 WAV 入口：`ModuleActions` 未挂载 | 7 导出 | open | `t1000-evidence/07-export-gap.jpg`；`module_actions.slint` 定义 vs `app.slint` 无 import |
| ISS-MX0BXFAL-552ADC | 主工作区没有可见的“打开工程”入口 | 6 重开 | open | `t1000-evidence/07-export-gap.jpg`；`module-open-project-button` 未挂载；本次只用 `open_project_file` 做数据读回 |

## 复现共同环境

- `be45e8d3c`，`build_live_ui_with` 1920×1080 活窗口，MCP 真实指针/按键注入。
- 日志：`/home/dawang/yeban-1000-walkthrough.log`。
- 走查报告：`docs/walkthroughs/T-FIX-1000-human-walkthrough.md`。

## 覆盖缺口

- 原生文件选择器（新建 / 打开）在无头 Linux 不可用，没有真人点击；未把替代路径当通过。
- 导出没有可见入口，未生成 WAV；不把命令面板可行当 UI 通过。
