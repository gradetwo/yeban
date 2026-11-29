# T-FIX-946 — 夜半鼓机真人视角 UI 模拟报告

- 任务：选鼓机风格、生成 pattern、调整大旋钮、导出 loop；记录听感相关操作与缺口
- 执行节点：`dou-win-133`（Windows Server 2022，1920×1080，8 GB RAM）
- 日期：2026-11-28（Asia/Shanghai）
- 工程：`C:\yeban-t946\drum-sim.yeban`（由 `C:\yeban-t693\projects\variants\drums.yeban` 复制后打开）
- 当前 `origin/main`：`822ab14fb72b62819686197654f6550f483ddb9b`（2026-11-23 03:58:37 UTC）
- 应用：`C:\yeban-target\target\debug\yeban-app.exe`
  - `yeban-app 0.0.1`
  - 108,559,360 bytes，mtime `2026-11-27 16:14:16 +08:00`
  - SHA-256 `FC457A3A220B6D143E04FB48E79C144D296E06EB78B8C6DAF136F0C2A00A5704`

> 基线边界：仓库当前 main 与任务要求一致；本次沿用本机唯一可用的已构建 `yeban-app.exe`。该二进制 mtime 晚于 `822ab14` 的提交时间，但没有可读的构建 SHA；8 GB 本机历史上对 `yeban-app` 完整构建会 OOM。因此本报告**不声称**这是 current-main 的新鲜构建；如需 current-main 二进制复验，应在大内存节点重建同一流程。

## 1. 验收结论

**通过（有缺口）**：鼓机生成、参数调整、导出 loop 的真人链路已走通；WAV 文件可加载/播放，但“听感”存在关键缺口——生成结果落在新建 MIDI 轨的默认内置合成器上，没有装载鼓组；导出默认限制器关闭且真峰值 +3.3 dBFS，已经削波。

- 选风格：`浩室 House`；选中后摇摆框播种为 House 出厂值 `525‰`（可复现）。
- 参数：复杂度 65、强度 75、摇摆 525、小节数 4、末小节填充开；种子为工程缺省。
  - **“大旋钮”不存在**：这些参数只能点窄 `Edit` 框、键盘输入并 Tab 提交；设备机架里 `POS:64%` 也是只读文本。见 Issue 1。
- 生成：目标轨 `MIDI 2`，生成 1 条 `House Drums` clip，48 颗音符，4 小节（duration 15360 ticks，最后一颗 start_tick 15132）。
- 目标轨器件：`内置合成器 + Channel Strip + Reverb + Delay`；**没有鼓组/鼓机**，见 Issue 2。
- 导出：`C:\yeban-t946\exports\T-FIX-946-house-loop.wav`，2,304,068 bytes；RIFF/WAVE，2ch，48 kHz，24-bit，8.000 秒。
- 可播放性：`System.Media.SoundPlayer.Load=OK`；但导出面板真实读数 **真峰值 3.3 dBFS、积分响度 -11.3 LUFS、LRA 0.4 LU**，削波；默认限制器关。见 Issue 5。

## 2. 真人操作记录

1. 启动 `yeban-app.exe --open C:\yeban-t946\drum-sim.yeban`。示例工程原本已有 `Trap Drums` 轨和 80 音符的 `Trap Drums 4 小节` 片段，时间轴已经显示 `Loop` 区。
2. 点击轨道列表底部 `+ 点击添加新轨道`，得到 `MIDI 2`；界面顶部立刻出现“混音台电平暂停：界面 2 条通道、工程 1 条轨道…”（未影响生成，但为已有错误回执噪声）。
3. 选中 `MIDI 2`，打开“编辑 → 鼓机生成 (Drums)...”。目标行显示“当前轨道 [MIDI 2]”。
4. 选择 `浩室 House`；摇摆自动从 515 变成 525。用 UIA 把强度从 80 改为 75、复杂度从 50 改为 65；为把值写进模型，必须点进 Edit 框、Ctrl+A、键入，再按 Tab。
5. 点击 `生成鼓型片段`。弹窗关闭；时间轴新增 `House Drums` 片段，但没有任何“已生成”的 toast。保存后解包确认 1 条 clip、48 音符、15360 ticks；`MIDI 2` 没有鼓组，仍是内置合成器 + 三个效果器。
6. “大旋钮”尝试：生成面板以及设备机架都找不到大旋钮；`Trap Drums Machine` 的设备卡只有 `POS: 64%`/`4800Hz` 的只读文本，不能拖。实际只能改文本参数。
7. 导出：`文件 → 导出音频 (WAV)...`；默认路径 `...\ui-export.wav`，我改为 `...\exports\T-FIX-946-house-loop.wav`，时长填 `8.000`，限制器保持关闭，点“导出”。状态栏变“导出 WAV 完成”；面板实测显示真峰值 3.3 dBFS、积分 -11.3 LUFS、LRA 0.4 LU。
8. 记录过程中曾因“没有生成完成回执/选中态不明显”重复生成了多条重叠 House 片段；用菜单“撤销上一步”多次清理到 1 条，最终工程只保留一条 `House Drums`。这本身证明 Issue 4 的重复生成风险。

## 3. 缺口清单（逐条已立 Issue）

| # | 级别 | Issue ID | 缺口 | 关键证据 |
|---|---|---|---|---|
| 1 | normal | `ISS-MX0A3HS0-14322A` | 鼓机生成/设备机架没有大旋钮；强度/复杂度只能文本框输入 | `drum-gen-intensity-input` 为 Edit；设备卡 `POS:64%` 为 Text |
| 2 | high | `ISS-MX0A3JUL-7B8FDA` | 新建 MIDI 轨默认内置合成器被当作已有音源，鼓机生成不装鼓组；House pattern 实际走合成器 | `MIDI 2.devices=内置合成器 + 效果器`；`House Drums` 48 notes |
| 3 | high | `ISS-MX0A3L53-A5EC8E` | 12 个风格行超出 520px 面板底沿，底部 2 行被裁、无滚动 | `style-10 y=918..972`、`style-11 y=978..1032`；面板到 y=990 |
| 4 | normal | `ISS-MX0A3MGH-52C2A7` | 风格选中态不可见；生成后无成功 toast；clip 无风格/参数摘要 | House 选中只从 swing=525 推断；无成功 toast；clip 名仅 `House Drums` |
| 5 | high | `ISS-MX0A3NQK-B57B86` | 导出 Loop 无循环区间/选中片段入口；默认限制器关，导出真峰值 +3.3 dBFS 削波 | 导出对话框只有“时长秒”；实测 3.3 dBFS / -11.3 LUFS |

## 4. 关键数据与听感结论

### 4.1 House 片段

- 1 条 `House Drums` clip；48 notes；4 小节；`duration=15360` ticks（120 BPM）。
- 音符示例：`start=0, pitch=49, dur=960`；`start=0, pitch=36, dur=120`；`start=480, pitch=42/82, dur=120`；最后 `start=15132`。
- 目标轨：`MIDI 2`，器件顺序 `内置合成器, Channel Strip, Reverb, Delay`，没有 `House Drums Machine` / 采样鼓组。
- 结论：工程结构上这是“House 鼓型 MIDI 片段 + 合成器”，不是“House 鼓机音色”。在没有实体音频输出的节点上不做主观听音断言；设备链和生成逻辑足以判断音色不对。

### 4.2 导出 WAV

| 项 | 值 |
|---|---|
| 路径 | `C:\yeban-t946\exports\T-FIX-946-house-loop.wav` |
| 容器 | RIFF/WAVE |
| 通道/采样率/位深 | 2ch / 48,000 Hz / 24-bit |
| 时长 | 8.000 s（2304000 data bytes） |
| 文件大小 | 2,304,068 bytes |
| 可加载性 | `SoundPlayer.Load=OK` |
| 面板实测 | 真峰值 **3.3 dBFS**；积分 **-11.3 LUFS**；LRA 0.4 LU |
| 风险 | 真峰值 >0 dBFS，已削波；默认限制器关 |

## 5. 复现环境与检查命令

```powershell
Copy-Item 'C:\yeban-t693\projects\variants\drums.yeban' 'C:\yeban-t946\drum-sim.yeban' -Force
C:\yeban-target\target\debug\yeban-app.exe --open C:\yeban-t946\drum-sim.yeban
```

工程检查（PowerShell）：

```powershell
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip=[System.IO.Compression.ZipFile]::OpenRead('C:\yeban-t946\drum-sim.yeban')
$entry=$zip.Entries | Where-Object FullName -eq 'project.json'
$o=(New-Object System.IO.StreamReader($entry.Open())).ReadToEnd() | ConvertFrom-Json
$o.tracks.PSObject.Properties | Where-Object { $_.Value.name -eq 'MIDI 2' } |
  ForEach-Object { $_.Value.devices | ForEach-Object { $_.name } }
```

WAV 头检查（无 ffprobe 时用 RIFF 读取）：`RIFF/WAVE`、`audio=65534`（WAVE_FORMAT_EXTENSIBLE）、`channels=2`、`sample_rate=48000`、`bits=24`、`data=2304000`、`duration=8.000s`。本机 `SoundPlayer.Load=OK`。

## 6. 已做的取舍与边界

- 未修改 `crates/` 源码；本次是 UI 模拟，报告和 Issue 是交付物，不存在代码修复补丁。format-patch 仅新增本报告文档。
- 未在大内存节点重新构建 `yeban-app`；本报告不声称 current-main 二进制 fresh build。
- 导出 WAV 是**整工程 8 秒**（Trap Drums + House），不是只导 House 轨；见 Issue 5：对话框没有“当前片段/loop 区间”入口，只能手填秒数。文件可播放，但作为“单轨 loop”不够干净。
- 没在实体监听环境做主观 AB；用设备链、生成计数、WAV 头、导出峰值/LUFS 和 SoundPlayer 加载作为客观证据。
- 过程中出现过重复生成/重叠 clip，已撤销清理；最终工程只有一条 House Drums。重复生成风险写入 Issue 4。

## 7. 证据截图

- `shots/05-drum-dialog.png`：风格列表底部被裁
- `shots/08-house-params.png`：House 参数、五个文本框
- `shots/15-generated.png`：首次生成后 House Drums（当时存在重复片段）
- `shots/18-house-once.png`：清理后唯一 House Drums + `MIDI 2` 内置合成器
- `shots/19-device-rack.png`：MIDI 2 的 `内置合成器/Channel Strip/Reverb/Delay`，无鼓组
- `shots/23-export-real.png`：导出完成，实测 3.3 dBFS / -11.3 LUFS
- `shots/25-trap-device-rack.png`：Trap Drums Machine 设备卡只有 POS 文本，无大旋钮
- `shots/26-after-sound-undo.png`：误触音色后撤销，最终工程仍为内置合成器

## 8. 待验收点

- [x] 已选鼓机风格（House，swing 525）
- [x] 已生成鼓型 pattern（1 条 House Drums，48 notes，4 小节）
- [x] 已尝试调整参数（强度 75、复杂度 65；没有大旋钮，使用文本框）
- [x] 已导出 loop WAV（8.000s，RIFF/WAVE 2ch/48k/24-bit，可加载）
- [x] 缺口逐条立 Issue（5 条，均 open）
- [ ] 鼓组自动装载（当前失败，见 Issue 2）
- [ ] loop 不削波（当前 3.3 dBFS，见 Issue 5）
