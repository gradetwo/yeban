# T-FIX-939 UI 模拟：真人视角完成一次录音到导出

- 日期：2026-11-29 / 2026-11-30（Asia/Shanghai）
- 构建：`yeban-app-new-20261129.exe`（当前 main 源码私有 target 构建，debug）
- 机器：Windows，150% 显示缩放；物理屏 2266×1146，窗口 1923×1136
- 工程：`C:\yeban-t693\t939-empty.yeban`（空工程，1 条音频轨，1 个切分后片段，轨道挂 EQ）
- 录音源：`YEBAN_RECORD_SOURCE=silence`（真设备路径先失败，详见问题 1/2）
- 录音落盘：`YEBAN_UI_RECORD_WAV_PATH=C:\yeban-t693\t939-take.wav`

## 逐步体验记录

1. **新建空工程**：启动选择器点「空工程」卡片，单击只展开详情，双击与 Enter 都没有进入工程；最后用
   `yeban-app --project-sample empty --save-as t939-empty.yeban` 建出空工程，再 `--open` 进入。
   困惑点：选择器里没有可见的「创建 / 打开」按钮，用户不知道最后一步该点哪里。
2. **新建音频轨**：轨道区「+ 轨道」按钮只建 MIDI 合成器轨；音频轨必须走「轨道 → 新建音频轨」。
   建轨后轨道头出现 M/S/R，检查器显示 `Audio 1 / → Master`，设备机架为空。
3. **录音准备 (Arm)**：点 R 后只有右上角 toast「录音准备 (Arm) [R]」；R 按钮本身没有持续可见的红色/点亮状态，
   用户离开 toast 后无法确认是否已 arm。
4. **输入设备**：设置 → 音频 里输入下拉只有「系统默认」；直接按默认输入打开报
   `输入不可用：打开输入设备失败 (no default input device available)`。系统实际有 2 个状态 OK 的 capture endpoint
   （`线路输入 (2- Clouddesk Audio Driver)` 与 `麦克风 (2- Clouddesk Audio Driver)`）。在
   `settings.json` 预置 `audio_input_device="线路输入 (2- Clouddesk Audio Driver)"` 后，输入测试可用、电平表显示 -∞ dBFS。
5. **真设备录音**：arm 后按顶部录音键，录音键变红；约 7 秒后仍在 `001.01.000` 不动（4 小节预备拍 = 8 秒，界面没有倒计时/剩余拍数）。
   停录后 toast 报「录音完成但检测到输入时长缺口：288 段，共 268 ms（最大 9 ms，占 4.58%）……本条 take 不作为无缺口成功」。
   结论：真设备路径被缺口门禁拒绝，UI 没有在录音中预警，只在结束后报错。
6. **silence 兜底录音**：重启进程并显式指定 `YEBAN_RECORD_SOURCE=silence`，同样 arm + 录音键；录出
   `t939-take.wav`，PCM 48 kHz / 2 ch / 24-bit，134.485 秒。录音键红色时播放头在预备拍内不动，仍无倒计时；
   第二次点录音键没有停录，最后用 Space 停止。
7. **剪辑**：片段选中后检查器显示「t939-take / 第 1 小节 · 269.0 拍」。
   播放头放第 2 小节，`Ctrl+T` 成功切分为 `t939-take` 与 `t939-take (Part 2)`；选中 Part 2 按 Delete 删除，
   工程只剩第 1 小节内的 2.000 秒片段。
8. **加效果**：轨道菜单「给当前轨插入 参量均衡 EQ」成功，轨道头出现 `EQ [v]`，设备机架显示 `EQ` 与 EQ 曲线；
   检查器插槽显示 `1 EQ`。
9. **导出**：文件 → 导出音频 (WAV)… 打开「导出 WAV · 选项」。
   输出路径默认 `\\?\C:\yeban-t693\ui-export.wav`；时长字段默认 **2.000**，标签却写「缺省 = 全曲末端」。
   清空时长后导出得到 8.000 秒文件（4 小节空工程末尾，片段之后全是静音）；改回 2.000 后导出得到 2.000 秒文件。
   结论：默认值本身是“当前内容长度”，但说明文字会让人误以为留空才是正确全曲长度。
10. **保存**：`Ctrl+S` 保存 `t939-empty.yeban`，38,740,029 字节，包含录音资产与 EQ/切分历史。

## 验收核对

- 最终导出：`C:\yeban-t693\t939-export-final.wav`
  - 576,068 字节；data 576,000 字节
  - PCM，48 kHz，2 声道，24-bit
  - 时长 **2.000 s**，与切分后片段长度一致
- 原始 take：`C:\yeban-t693\t939-take.wav`
  - 38,731,844 字节；data 38,731,776 字节
  - PCM，48 kHz，2 声道，24-bit
  - 时长 134.485 s
- 工程文件：`C:\yeban-t693\t939-empty.yeban`，38,740,029 字节，已保存。
- 导出实测：真峰值 -132.8 dBFS（silence 源，符合预期）；积分响度未测出。

## 问题清单（建议逐条立 issue）

1. **音频输入面板只列“系统默认”，默认输入打开失败**
   - 系统有 2 个可用 capture endpoint，GUI 下拉只显示「系统默认」。
   - 默认路径报 `no default input device available`；显式设备名可绕过。
   - 影响：新用户按默认路径无法录音；面板枚举/刷新链路与引擎 `enumerate_input_devices()` 不一致。
2. **真设备录音被时长缺口门禁拒绝，录音中无预警**
   - `线路输入` 实录音出现 288 段缺口、268 ms、4.58%，take 被判失败。
   - 录音中只有红色录音键，没有缺口/电平/设备异常提示；结束后才出 toast。
3. **工程状态栏陈旧**
   - 已有 `Audio 1`、`t939-take` 片段、EQ 时，底部仍显示
     `纯谱面回退: 渲染失败 (EmptyProject) · 回退到纯谱面分析…`。
   - 影响：用户会以为工程仍为空/渲染失败，与时间线内容矛盾。
4. **录音预备拍无可见倒计时**
   - arm 后按录音，播放头在 `001.01.000` 静止约 8 秒（4 小节 @120 BPM），界面没有“还剩几拍”提示。
   - 用户容易以为录音没启动而重复点击；第二次点录音键没有停录。
5. **arm 状态没有持续视觉**
   - 只有一次性 toast；R 按钮不点亮，离开 toast 后无法确认 armed。
6. **导出时长默认值与说明冲突**
   - 默认 `2.000` 正好是当前内容长度，但标签写「缺省 = 全曲末端」；清空会导出 8.000 秒（含片段后静音）。

## 证据文件

- `C:\yeban-t693\t939-step2-track.png` 建轨
- `C:\yeban-t693\arm-click.png` arm toast
- `C:\yeban-t693\t939-rec-live.png` 录音中（预备拍）
- `C:\yeban-t693\t939-our-window.png` 片段落进工程
- `C:\yeban-t693\t939-split.png` Ctrl+T 切分
- `C:\yeban-t693\t939-trim.png` 删除 Part 2
- `C:\yeban-t693\t939-eq.png` EQ 插入
- `C:\yeban-t693\t939-export3.png` 导出选项
- `C:\yeban-t693\t939-export-result.png` 导出完成（最终文件）
- `C:\yeban-t693\t939-export-final.wav` 最终导出
- `C:\yeban-t693\t939-empty.yeban` 工程
