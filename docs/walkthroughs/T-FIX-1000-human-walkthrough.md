# T-FIX-1000 真人 UI 走查：新建 → 加轨 → 写音符 → 加效果 → 保存 → 重开 → 导出

> ⚠ **历史记录**：本文档是 `be45e8d3c` 基线的真人走查记录，**不再描述当前行为**。步骤 2、6、7 的三个卡点在活尖端 `96b50323b`（2026-12-07 复核，T-FIX-2012705）已全部修复，见文末「后续状态」；`T-FIX-1000-issues.md` 三条状态已同步。步骤 1、3、4、5 的描述在活尖端仍成立。

- 基线：`be45e8d3c`（任务单 main，开工 `git fetch origin main` 后的 HEAD）
- 窗口：1920×1080 Slint 活窗口（`build_live_ui_with`，真实 MCP 指针注入，不是直接调回调）
- 机器：hajimy-desktop / Linux，无头活窗口；原生文件选择器不可用（见“覆盖缺口”）
- 日志：`/home/dawang/yeban-1000-walkthrough.log`
- 截图：`docs/walkthroughs/t1000-evidence/`

## 逐步结果

| # | 用户动作 | 结果 | 用户能不能知道机器在干什么 | 证据 |
| :-- | :--- | :--- | :--- | :--- |
| 1 | 新建空工程 | 以空白工程 `default_project`（0 非主总线轨）为起点。启动页有“新建工程”入口；本走查没有打开原生文件选择器 | 空白工程有明确空态与 “Click to Add A Track” 提示 | `00-new-project.jpg` |
| 2 | 加轨 | **卡住**：在 “Click to Add A Track” 上真实单击、双击各一次，非主总线轨数始终 0，无 toast。按 Ctrl+N 后 0→1，toast 写“已新建轨道：MIDI 1” | 可见入口写着 Click，但点击无反馈；成功路径反而是隐藏快捷键 | `02-after-add-track-click.jpg`；日志 `after one click tracks=0` / `after double click tracks=0` / `Ctrl+N` |
| 3 | 写音符 | 切 Piano Roll、点铅笔工具，在网格内真实单击；权威工程出现 1 颗音符（与轨道/片段一并落库） | 音符出现在卷帘里，状态栏/工具态可见；但没有“已写入 tick”的即时提示，只能看像素 | `04-after-note.jpg` |
| 4 | 加效果 | 切 Devices，空态明确写 “No Devices on the Current Track / Build a chain…”。点 Parametric EQ 后设备数 0→1，轨头出现 EQ | 空态与插入按钮都在同一面板，操作后 EQ 面板出现 | `05-after-eq.jpg`；日志 `devices after click=1` |
| 5 | 保存 | 点顶栏保存图标；状态栏写“已保存 5223 字节 → /tmp/t1000-walkthrough/project.yeban（本地原子写）” | 保存结果、字节数、路径都可见 | `06-after-save.jpg`；日志 `saved exists=true` |
| 6 | 重开 | 用 `open_project_file` 读回：tracks=1、notes=1、devices=1、bpm=120；但**没有走 UI 的“打开工程”入口**（主窗口找不到打开按钮/菜单） | 读回成功，但用户在主窗口里没有可见入口做这一步 | 日志 `REOPEN tracks=1 notes=1 devices=1 bpm=120` |
| 7 | 导出 | **卡点，未完成**：主窗口没有可见“导出 WAV”入口；`module_actions.slint` 里的 `module-export-wav-button` 没有被 `app.slint` 挂载。宿主命令表有 `"export-wav"`，只能在命令面板按名字找到 | 用户找不到导出按钮；本次未执行导出音频，不能算通过 | `07-export-gap.jpg`；源码：`module_actions.slint`、`app.slint`（无 `ModuleActions` import） |

合计：7 步；3 个卡点/缺口（步骤 2、6、7）；步骤 6 仅完成数据读回、未完成 UI 路径；步骤 1 未验证原生新建对话框。

## 问题清单（已立 issue）

1. **ISS-MX0BVCEW-436AA5** — 空工程「Click to Add A Track」是死控件：真实单击/双击都不建轨，只有 Ctrl+N 有效。
2. **ISS-MX0BVDX8-E5816A** — 主界面没有可见导出 WAV 入口：`ModuleActions` 未挂载，导出只在命令面板/宿主 action 里。
3. **ISS-MX0BXFAL-552ADC** — 主工作区没有可见的“打开工程”入口：`module-open-project-button` 同样未挂载，只能在启动页打开；本次只用 `open_project_file` 做数据读回。

## 感受与卡点（用户视角）

- 空工程中央的 “Click to Add A Track” 是最显眼的行动召唤，点下去却没有反应；用户会怀疑应用卡死，而不是想到按 Ctrl+N。这是本次最严重的“机器没在干什么也不说”的卡点。
- 加轨成功后排列区当前帧仍显示空态（切 dock 页签后才看到轨头/片段）；可能是抓帧重绘时序，但用户侧也缺少“轨道已加入”的空间反馈，建议另立一条重绘/可见性判据复核。
- 保存反馈很清楚（字节数 + 路径 + 原子写）；设备空态也写清了下一步。
- 导出没有可见入口，最后一步只能猜命令面板；对“从新工程到导出”的完整路径是硬阻断。

## 覆盖缺口（没有冒充通过）

- 本机没有 X/Windows 原生文件对话框，T-FIX-1000 的“新建工程”和“打开工程”原生 picker 分支没有真人点击；只用空白工程和 `open_project_file` 做了数据等价替代。
- 没有可用的音频输出设备路径用于真实导出；导出入口本身已缺失，未生成 WAV，不把“命令可行”当成“UI 走查通过”。
- 本报告只查不改产品代码；临时指针脚本不进入提交。

## 后续状态（2026-12-07，活尖端 `96b50323b` 复核，T-FIX-2012705）

- **步骤 2（加轨）已修复**：空态双击新增轨道已接线。`crates/yeban-app/ui/arrangement.slint:4275`（`drop_zone_touch` 的 `double-clicked => { root.add-track(); }`，T-FIX-1487）；可见文案已改为「在此区域拖拽音频、MIDI 文件或双击以新增轨道」（:4244）。旧文案「Click to Add A Track」已不存在。注意：单击仍不建轨是**有意的**（T-FIX-1487：一次双击的两次 click 各建一条轨，旧行为实测建两条），空态只认双击。
- **步骤 6（重开）已修复**：主工作区顶栏右岛常显「打开工程」入口。`crates/yeban-app/ui/transport_bar.slint:2507`（`transport-open-project-button`，T-FIX-1158），落点复用 `open-project`（与启动选择器同一链）。无需再用 `open_project_file` 做数据读回替代。
- **步骤 7（导出）已修复**：主窗口顶栏右岛常显导出 WAV 入口。`crates/yeban-app/ui/transport_bar.slint:2438`（`workspace-export-wav-button`，T-FIX-1162），落点 `open-export-wav()`。旧的 `module_actions.slint`（`module-export-wav-button`）仍定义，但从未被任何活 `.slint` import（`elements.rs:1143`），已不再是导出入口。
- **步骤 1、3、4、5 仍成立**：启动页新建工程入口（`dialogs/startup_chooser.slint:440/448`「新建工程」）、铅笔工具（`console/piano_roll.slint:145-146`，`pencil`）、设备空态中文（`console/device_rack.slint:2042`「无设备（点上方「装 EQ」或「装混响」）」）、顶栏保存按钮（`transport_bar.slint:2540`，T-FIX-676）在活尖端均在。
- **未在本单复核**：「感受与卡点」中加轨后排列区仍显示空态、切 dock 页签后才看到轨头/片段的疑似重绘时序问题，走查时仅为建议（另立判据复核），不是 FAIL；本文档历史化不改变该建议的状态。

<!-- task_id: T-FIX-1000 -->
