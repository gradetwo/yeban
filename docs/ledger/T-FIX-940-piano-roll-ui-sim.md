# T-FIX-940 — 夜半钢琴卷帘真人视角 UI 模拟报告

> **当前状态注记（2026-12-07）**：本文是 **2026-11-28 的历史 UI 模拟证据**，不是当前缺陷清单；下文第 3 节保留的是当时现场。文中五项缺口已修复。`约 3px` 是旧数字，现默认 1/16 网格为 8px（240 tick ÷ 30 tick/px）。截图路径为 Windows box-only，不作仓库证据。Wayland 无可靠工作区信号时窗口夹取不收敛，不得概括为所有平台都夹。

- 任务：UI 模拟：真人视角用钢琴卷帘写一段旋律并量化
- 执行节点：`dou-win-133`（Windows Server 2022，1920×1080，8 GB RAM）
- 日期：2026-11-28（Asia/Shanghai）
- 工程：`C:\yeban-t940\ui-sim.yeban`（由 `C:\yeban-t693\projects\variants\empty.yeban` 复制后打开）
- 当前 `origin/main`：`822ab14fb72b62819686197654f6550f483ddb9b`
- 应用二进制：`C:\yeban-target\target\debug\yeban-app.exe`
  - `yeban-app 0.0.1`
  - 108,559,360 bytes，mtime `2026-11-27 16:14:16 +08:00`
  - SHA-256 `FC457A3A220B6D143E04FB48E79C144D296E06EB78B8C6DAF136F0C2A00A5704`

> 基线说明：仓库当前 main 与任务要求一致；本次使用的是本机唯一可用的已构建 `yeban-app.exe`。其 mtime 晚于 `822ab14` 的提交时间（2026-11-23 03:58 UTC），但没有嵌入/可读的构建 SHA，8 GB 本机历史上对 `yeban-app` 的完整构建会 OOM，因此本报告**不声称**该二进制是 `822ab14` 的新鲜构建。UI 结论以该二进制 + 本工程副本为准；若管理中心要求 current-main 构建复验，需要在大内存节点重建同一流程。

## 1. 验收结论

**通过（有缺口）**：真人操作链路已完整走通——打开钢琴卷帘、写 4 音旋律、执行量化、上移一个半音、复制并粘贴 4 音小节；所有音符变化均通过保存后的 `project.json` 读回确认。

- 写入音符：`A4 → F5 → G5 → G#5`（MIDI pitch `69,77,79,80`），每颗 `start_tick=240,720,1200,1920`，`duration=960`，`velocity=100`。
- 量化：在卷帘工具条点击“量化 Q”打开面板；Ctrl+A 选中 4 颗后点击“应用量化”。面板显示“将作用于选区 4 颗音符”；但见缺口 3，无成功回执。
- 移调：全选后按 `↑` 一次，保存读回 pitch 为 `70,78,80,81`，即整体 +1 半音；时值未变。
- 复制粘贴：全选 4 颗后 `Ctrl+C`、`Ctrl+V`，toast 显示“已粘贴 4 个音符”；新音符起点为 `3840,4320,4800,5520`（第 2 小节），共 8 颗。定位到第 2 小节需先用上方编曲标尺的点击（见缺口 4），无法在卷帘内完成。
- 当前工程 `ui-sim.yeban` 125,462 bytes；最终 `project.json` 的 `clip_pool` 有 8 颗音符，第 1 小节与第 2 小节各 4 颗。

## 2. 真人操作记录（按实际点击顺序）

1. 启动 `yeban-app.exe --open C:\yeban-t940\ui-sim.yeban`；窗口打开干净空工程（仅 Master）。
2. 点击轨道区的 `+ 点击添加新轨道`，出现 `MIDI 1`；右上角立刻出现提示“混音台电平暂停：界面 1 条通道、工程 0 条轨道；换工程完成后自动恢复。”
3. 打开底部 `钢琴卷帘`，点击 `2 铅笔`。在网格内依次点击 4 个位置，视觉上生成 4 颗上行音符；第一次点击自动新建 `Clip 1`（4 小节长度）并写音符。
4. 切回 `1 选择`，从卷帘左侧拖框尝试覆盖 4 颗；状态栏显示 `001.01.720 – 001.04.000`，量化面板显示“3 颗音符”。用 `Ctrl+A` 后变为 4 颗；保存/解包证明始终是 4 颗。
5. 点击 `量化 Q`，打开“人性化 · 量化”面板；面板显示 4 颗后点击“应用量化”。面板不关闭，无成功 toast，错误行为空；手动关闭面板后继续。
6. `Ctrl+A` 全选，按 `↑` 一次；保存并解包确认四颗全部 +1 半音。
7. `Ctrl+A`、`Ctrl+C`、`Ctrl+V` 在 001.01.000 粘贴；toast 显示粘贴 4 颗，音符与原音符重叠。随后发现上方编曲标尺 `(966,180)` 可把 transport 改到 `002.01.000`；卷帘内的走带光标拖动无效。为把粘贴小节落到第 2 小节，按 `→` 16 次（1/16 网格），最终选区为 `002.01.000 – 002.03.720`，新增音符起点 `3840/4320/4800/5520`。
8. 附加观察：顶部编曲区 `H+` 能同时把卷帘音符横向放大；但卷帘自身没有缩放按钮/标尺；`H−` 已恢复默认视图。

## 3. 缺口清单（逐条已立 Issue）

| # | 级别 | Issue ID | 缺口 | 关键复现/证据 |
|---|---|---|---|---|
| 1 | high | `ISS-MX090TQL-F9300C` | 钢琴卷帘无小节/拍号标尺、无卷帘专用缩放；默认 1/16 网格约 3 px，视觉覆盖 4 颗的框选只选中 3 颗 | 框选后 `selection=001.01.720–001.04.000`，量化面板“3 颗”；`Ctrl+A` 才 4 颗；`project.json` 实际 4 颗 |
| 2 | high | `ISS-MX0914EM-DA962C` | 1080p 主窗高度溢出：窗口 UIA `(11,75,1901,1050)`，下沿 y=1125；状态栏 y=1089–1125 在屏外 | 真实屏幕看不到底部选区/和弦；`PrintWindow` 能抓到；`settings.json` 的 `height` 被写成 1050 |
| 3 | normal | `ISS-MX0915N9-13849C` | 量化“应用量化”后不关闭、无成功 toast/错误行，按钮可重复点，像无响应 | 4 颗已选，面板显示 4 颗；点击 apply / UIA Invoke 后面板仍在，`humanize-error-line` 为空 |
| 4 | high | `ISS-MX0916XQ-ABCEC9` | 卷帘内无自己的 ruler/可拖走带光标；`piano-roll-playhead` ValuePattern 写入被忽略；粘贴缺落点引导 | 卷帘内 x=125→386 拖动后 timecode 仍 001.01.000；上方编曲标尺 `(966,180)` 可改成 002.01.000；粘贴后叠在原小节，需 → 16 次 |
| 5 | normal | `ISS-MX09184V-4AD9BD` | 新增首条 MIDI 轨后常驻提示“工程 0 条轨道”，与可见轨道/保存工程计数矛盾 | 空工程点击添加轨道 → `轨道 MIDI 1` 出现；toast 仍说 0 轨道；解包 `project.json` 有 `MIDI 1` |

### 缺口 1：卷帘缩放/标尺与框选

- 复现：空工程 → 添加 MIDI 1 → 2 铅笔 → 写 4 颗；1 选择 → 用鼠标从左侧覆盖 4 颗框选；看状态栏和量化面板。
- 实际：只选中 3 颗，必须 `Ctrl+A`；卷帘没有小节/拍号 ruler，也没有卷帘内缩放控件。顶部编曲区 `H+` 可联动放大，但入口不在卷帘。
- 建议：卷帘内增加 ruler、`Ctrl+滚轮` 或局部 `H+/H−`；修正框选 hit-test；提供“选择本片段全部音符”按钮。

### 缺口 2：窗口高度溢出 1080p

- 复现：1920×1080 启动，打开工程；UIA 读主窗口矩形和 `settings.json`。
- 实际：`(11,75,1901,1050)`，下沿 1125 > 1080；底部状态栏在屏外；`settings.json` 的 height 被写成 1050，而既有记录的原值是 958。
- 建议：恢复窗口尺寸前 clamp 到 `SPI_GETWORKAREA`，保证 `status-bar` bottom ≤ 工作区 bottom；补 1366×768/1920×1080 布局回归。

### 缺口 3：量化面板无结果回执

- 复现：4 颗全选 → 量化 Q → 面板显示 4 颗 → 应用量化。
- 实际：面板不关闭、无 toast、`humanize-error-line` 为空；重复点击仍可用。由于 4 颗已在 1/16 网格上，画面没有可观察变化，用户无法区分“成功无变化”和“按钮无响应”。
- 建议：成功 toast + 入撤销栈；显示应用前后/已量化数量；应用时禁用按钮。

### 缺口 4：卷帘内无法定位，粘贴无落点

- 复现：4 颗全选 → Ctrl+C → 在卷帘内拖动/点击走带光标 → Ctrl+V。
- 实际：`piano-roll-playhead` 的 ValuePattern 可写标记为 false 但写 002.01.000 无效；卷帘内拖动不改 timecode；Ctrl+V 固定在 001.01.000。上方编曲标尺能定位，但用户需要离开卷帘视线；粘贴后需 → 16 次才到第 2 小节。
- 建议：卷帘内部 ruler 可点击/拖拽；显示粘贴落点；增加“粘贴到下一小节/按小节平移选区”。

### 缺口 5：首条 MIDI 轨道计数提示自相矛盾

- 复现：空工程 → 点击 `+ 点击添加新轨道` → 观察 toast 和检查器。
- 实际：检查器有 `MIDI 1`，toast 仍称“工程 0 条轨道”；提示持续数秒到写音符后。保存工程证明轨道存在。
- 建议：AddTrack 成功后刷新工程/混音台同一计数；引擎重连时改为“正在接入 1 条新轨道”，成功自动消失。

## 4. 复现环境与命令

```powershell
Copy-Item 'C:\yeban-t693\projects\variants\empty.yeban' 'C:\yeban-t940\ui-sim.yeban' -Force
C:\yeban-target\target\debug\yeban-app.exe --open C:\yeban-t940\ui-sim.yeban
```

保存后解包工程（PowerShell）：

```powershell
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip=[System.IO.Compression.ZipFile]::OpenRead('C:\yeban-t940\ui-sim.yeban')
$entry=$zip.Entries | Where-Object FullName -eq 'project.json'
$json=(New-Object System.IO.StreamReader($entry.Open())).ReadToEnd()
$obj=$json|ConvertFrom-Json
$obj.clip_pool | ConvertTo-Json -Depth 6
```

最终音符（来自 `project.json`）：

| 序号 | start_tick | pitch | duration_ticks | velocity |
|---|---:|---:|---:|---:|
| 1 | 240 | 70 (A#4) | 960 | 100 |
| 2 | 720 | 78 (F#5) | 960 | 100 |
| 3 | 1200 | 80 (G#5) | 960 | 100 |
| 4 | 1920 | 81 (A5) | 960 | 100 |
| 5 | 3840 | 70 (A#4) | 960 | 100 |
| 6 | 4320 | 78 (F#5) | 960 | 100 |
| 7 | 4800 | 80 (G#5) | 960 | 100 |
| 8 | 5520 | 81 (A5) | 960 | 100 |

## 5. 证据截图

均在 `C:\yeban-t940\shots/`（截图用 `PrintWindow` 读取窗口客户区；因缺口 2，真实屏幕底部被裁）：

- `10-empty-track.png`：空工程 + 首条 MIDI 1 轨，右上角错误计数 toast
- `11-four-notes.png`：4 颗初始旋律（A4/F5/G5/G#5）
- `12-quantize.png`：量化面板打开
- `14-quantized.png`、`15-quantize-applied.png`：应用量化后仍打开的面板
- `17-copy-paste.png`：Ctrl+V 后 toast 与重叠音符
- `19-paste-nudged.png`：粘贴后右移一小节的中间态
- `20-final-state.png`：最终第 1/第 2 小节各 4 颗，transport 002.01.000
- `21-hzoom-plus.png`：上方 H+ 联动放大卷帘（随后 H− 恢复）

## 6. 未做/边界

- 未修改任何 `crates/` 源码；本报告和 Issue 是 UI 模拟结论，不存在可修代码补丁。交付的 format-patch 仅新增本报告文档，便于评审留档。
- 未重新完整编译 `yeban-app`：8 GB 本机历史同机 OOM；因此未把本报告当作“current-main 二进制已验证”。
- 未测试 1366×768、DPI 125%/150%、多显示器；缺口 2 的 clamp 建议需在这些尺寸补回归。
- 量化应用未观察到视觉变化（音符原本已对齐 1/16）；缺口 3 的“无成功回执”按实际界面行为报告，不把“无变化”误判为“未执行”。
