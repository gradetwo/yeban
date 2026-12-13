# yeban-tui — 夜半终端界面

夜半的 TUI 版本：与 Slint GUI 共用同一份工程模型、引擎宿主、快捷键策略表与
主题令牌，只换呈现层（ratatui + crossterm，平铺布局，Vi 式模态导航）。

## 接缝路线（路线甲）

`yeban-tui` 依赖 `yeban-app` 库，只调用其**无 Slint 窗口**的部件：

| 能力 | 复用的生产路径 |
| --- | --- |
| 打开工程 | `yeban_app::open::open_project_archive_file`（全保真归档） |
| 保存工程 | `yeban_app::save::{save_project_file, save_archive_file}` |
| 引擎宿主 | `yeban_app::engine_host::EngineHost`（建图、走带、墙钟泵送、电平收集） |
| 导出 WAV | `yeban_app::render_core::render_project_f32_with_assets_under` + `yeban_app::export_wav::write_interleaved_wav` |
| 导出测量 | `yeban_app::export_wav::measure_master_samples`（内部走 `yeban_render::mastering::measure_master`；`:export wav` 后与 `:measure` 共用，⛔ 不写盘、⛔ 不改样本） |
| 导入音频 | `yeban_app::import_audio::import_audio_file`（与 GUI `wire_import_audio`、MCP `yeban_import_audio` 同一份后端；字节进会话资产池与内存归档） |
| 导入 MIDI | `yeban_app::import_midi::import_midi_file`（与 GUI 导入按钮同一个函数；目标 = 选中轨 / 光标处 MIDI 片段） |
| 导出 MIDI | `yeban_app::export_midi::export_project_to_file`（与 GUI 导出按钮、CLI `--export-midi` 同一个落盘函数） |
| 鼓机生成 | `yeban_theory::{factory_drum_style, generate_drum_pattern}` + `yeban_app::bridge::drum_gen_ops`（默认新建 `<风格> Drums` 轨，与 GUI 对话框、MCP 工具同一配方；不改工程 BPM） |
| 分轨导出 | `yeban_app::export_stems::export_stems`（与 GUI 菜单臂、CLI `--export-stems` 同一份后端） |
| 诊断包 | `yeban_diagnostics::export_diagnostics`（与 GUI `UiAction::ExportDiagnostics`、MCP 工具同一个采集器） |
| 设备腿 | `yeban_app::engine_host::EngineHost::{open_device, close_device, device_rates}`（与 GUI 启动时同一条设备腿） |
| 工程信息面 | `YebanProjectV1` 的 `schema_version` / `min_reader_version` / `writer_version` / `check_readable` + `yeban_model::ids::PPQ`（时钟换算与时间码共用 `ticks_per_beat`） |
| 容器版本门 | `yeban_model::container::read_project_container`（反序列化后 `check_readable`；GUI / TUI / CLI 同一入口同一失败） |
| 无障碍语义 | `yeban_app::elements::ElementKind::accessible_role`（角色词表唯一来源） |
| 快捷键 | `yeban_app::cli::shortcut_rows` 策略表 + `yeban_app::input::InputContext` 解析器（与 GUI 同一张表、同一个解析器，不手抄第二份） |
| 推子值域 | `yeban_app::bridge::{FADER_MIN_DB, FADER_MAX_DB}` 与 `parse_hex_color` |

代价：二进制链接 Slint 与 `yeban-app`（从不初始化 GUI）。路线乙（只依赖下层
crate 自写宿主）会重复造引擎接线且被迫手抄键位表，未采用。

走带在无音频设备环境走**控制面墙钟泵送**（`EngineHost::pump_wall_clock`，
与 GUI 控制面同一机制），播放头按真实时间推进。

## 布局（平铺）

```
┌──────────────────────────────────────────────────────────────┐
│ 顶栏：模式徽章 · 工程名 · ▶/■ · 位置 小节.拍.tick · BPM · 脏标记 │
├──────────┬──────────────────────────────┬────────────────────┤
│ 轨道列表  │ 片段网格（小节列，▼=播放头列） │ 检查器（音量/声相/乐器）│
├──────────┴──────────────────────────────┴────────────────────┤
│ Canvas 盲文库点阵：位置进度 + 播放头 + 主总线电平               │
│ 日志行（最后一条回执）                                          │
│ 命令行（: 模式）/ 状态行（-- NORMAL -- 焦点 · 选中轨 · 计数）     │
└──────────────────────────────────────────────────────────────┘
```

## 导出测量（只读）

`:export wav <path>` 在**写盘前**对这次导出的同一份浮点母带做一次只读测量，并在底栏
日志行显示；`:measure`（别名 `:loudness`）只渲染与测量，不写任何文件。两者共用
`yeban_app::export_wav::measure_master_samples`，最终落到
`yeban_render::mastering::measure_master`，⛔ 不复制公式、⛔ 不修改样本。

| 读数 | 口径 |
| --- | --- |
| 真峰值 | 16× 多相过采样，单位 dBTP；立体声按左/右声道分别检测后取较大者；单声道同一路喂两个检测器。全静音 ⇒ `不可测`，⛔ 不写 0 |
| 积分响度 | BS.1770 门限积分，单位 LUFS；400 ms 门限块；短于 400 ms 或全静音 ⇒ `不可测` |
| LRA | 3 s 短时窗口、1 s 步进、−20 LU 相对门限，单位 LU；短于 3 s 或无过门限值 ⇒ `不可测` |
| 采样率 | 仅 44.1 / 48 / 88.2 / 96 / 192 kHz（K 加权系数集）；其它采样率整条测量显示 `不可测`，⛔ 不按 48 kHz 代算 |

真峰值参考上限固定为 **−1.0 dBTP**，只用于显示判读（“超参考 / 低于参考”），
⛔ 不进入 `WavExportOptions`、⛔ 不自动改增益、⛔ 不触发限幅。底栏示例：

```text
实测 · 真峰值 -1.23 dBTP（参考上限 -1.0 dBTP，低于参考 0.23 dB；仅判读） · 积分 -14.0 LUFS · LRA 6.0 LU · 口径 48.0 kHz/2ch · 积分窗 400 ms/LRA 3 s
```

## 主题映射（GUI tokens → TUI）

取样口径（基线 `c2f84465`）：TUI 不抄单值色表，而是按**令牌名**读取
`crates/yeban-app/ui/tokens.slint` 的表达式。取值随 `YebanTheme`
（`brand` / `yeban` / `inkmoor` / `plume`，`tokens.slint:78`）与
`texture-physical`（拟物 / 扁平）两档变化；同一令牌在不同主题×质感档位可以
是不同色值或渐变 brush。例如 `Tokens.bg-void`（`tokens.slint:313`）在
yeban 档拟物为 `#121314`、扁平为 `#22262a`，其它主题另有分支，故旧版
「16 行单值表」（基线 `6b9240c91`）已失效，本文件不再复制色值常量。

需要具体色值时按下列行号查 `tokens.slint` 的当前表达式，不要在本文件缓存常量。

| GUI 令牌（tokens.slint 行号） | TUI 用途 |
| --- | --- |
| `Tokens.bg-void`（:313） | 模式徽章底 |
| `Tokens.bg-lane` / `Tokens.bg-lane2`（:398 / :399） | 轨道/车道偶数行底、奇数行底 |
| `Tokens.bg-panel`（:315） | 面板底 |
| `Tokens.bg-head`（:400） | 顶栏深底（预留） |
| `Tokens.bg-raised`（:317） | 选中行底 |
| `Tokens.line` / `Tokens.line-strong`（:491 / :492） | 面板边框、进度轨道线 |
| `Tokens.ink-0` / `Tokens.ink-1` / `Tokens.ink-2`（:486 / :487 / :488） | 主 / 次 / 弱文字 |
| `Tokens.gold-bright`（:420） | 播放头/时间码/改名输入 |
| `Tokens.gold` / `Tokens.accent`（:421） | 聚焦边框/音量条 |
| `Tokens.gold-deep`（:422） | 声相条/Normal 徽章 |
| `Tokens.record-red`（:827） | 静音/未保存/Insert 徽章 |
| `Tokens.playing`（:574） | 播放字形/电平 |
| `Tokens.selection`（:575） | 选区（预留） |

TUI 以 ratatui 真彩色（24-bit）逐令牌取值；解析渐变 brush 时取端点色，
取不到令牌时响亮报错，不静默回退到写死的旧色值。

## 键位映射表（动作｜GUI 键｜TUI 键）

口径（Wang 2026-11-18 定）：**凡两边都有的动作，TUI 沿用 GUI 的键，不另
发明；Vi 模态键只加在导航与模式层。** TUI 的按键分发先过 GUI 的
`InputContext` 解析器（同一张 `SHORTCUTS` 策略表），解析未命中的键才落到
Vi 层。

| 动作 | GUI 键 | TUI 键 | 状态 |
| --- | --- | --- | --- |
| 播放/暂停 | `Space` | `Space`（同） | 已接（引擎走带） |
| 录音开/关 | `R` | `R`（同）；或 `:record` | 已接（T-FIX-800；TUI 持有 `Recorder`，起录失败/no device 响亮回执，停录带缺口读数落盘并尝试进工程） |
| 循环开关 | `C` | `C`（同）；或 `:loop [on\|off\|toggle\|<start_tick> <end_tick>]` | 已接（T-FIX-1492 开关镜像 + T-FIX-2017685 真接线：区间写工程 `transport.cycle_start/end_tick`、计划每跳同步宿主回卷；无区间开循环响亮说明不会回卷） |
| 节拍器开关 | `Cmd/Ctrl+Alt+N` | 同键；或 `:metronome [on\|off\|toggle]` | 已接（T-FIX-1492；走 `Op::SetTransportConfig`，与 GUI 同一份工程配置、可撤销） |
| 预备拍 0/1/2 | `Cmd/Ctrl+Alt+D` | 同键；或 `:count-in [0\|1\|2]` | 已接（T-FIX-1492；拨动 0→1→2→0，走同一份工程配置） |
| 从光标处续播 | `Shift+Space` | `Shift+Space`（同，小节光标定位后播放） | 已接 |
| 回到起点 | `Enter` | `Enter`（同） | 已接 |
| 保存工程 | `Ctrl+S` | `Ctrl+S`（同）；另有 `:w [path]` 命令形态 | 已接 |
| 另存为 | `Ctrl+Shift+S` | 同键 → 提示用 `:w <path>` | 形态适配 |
| 打开工程 | `Ctrl+O` | 同键 → 提示用 `:open <path>` | 形态适配 |
| 新建空白工程 | 文件菜单 → 新建空白工程 | `:new`（脏时拦）；`:new!` 强制 | 已接（T-FIX-1493；空归档走 `yeban_app::host::new_project_archive`） |
| 从模板新建 | 文件菜单 → 从模板新建... | `:template` 列出；`:new <模板>` / `:template <序号\|路径>` 新建 | 已接（T-FIX-1493；打开为未命名副本，`project_path` 为空） |
| 另存为模板 | 文件菜单 → 另存为模板... | `:save-as-template <曲风>/<子曲风>/<名>.yeban`；`!` 覆盖 | 已接（T-FIX-1493；`save_template_archive` 同一落点，模板根与三级校验不变） |
| 撤销 / 重做 | `Ctrl+Z` / `Ctrl+Shift+Z` | 同键；另加 Vi `u`（可带计数）/ `Ctrl+R`（二期 K3 改判） | 已接（走 `UndoPort`，与 GUI 同一撤销栈） |
| 删除选区 | `Delete` / `Backspace` | 同键 → 轨道焦点下删选中轨；片段网格焦点下删**选中片段集**（框选多选一次删光）；音符视图删身份选区（一次一步撤销）；主总线轨道拒绝 | 已接（T-FIX-799 删轨；T-FIX-801 音符批量删；T-FIX-1473 片段批量删，均经撤销端口） |
| 音符全选 | `Cmd/Ctrl+A` | `Ctrl+A`（仅音符视图当前片段；随后 `Delete` 批量删、方向键批量微移） | 已接（T-FIX-801） |
| 键盘框选 | （GUI 鼠标橡皮筋，无键） | 编曲片段网格 / 音符视图内 `v` 起框，`h/l/j/k` 移游标（计数前缀 = 格数/半音），`v` 或 `Esc` 收框；网格 = 小节 × 轨行矩形，卷帘 = 吸附网格 × 音高矩形，命中走与 GUI 同一`严格相交`口径的共享纯函数 | TUI 新增（T-FIX-1473；终端无指针的形态适配） |
| 片段平移 | （GUI 鼠标拖动，无键） | 片段网格焦点下 `H` / `L` 按小节平移（计数 = 小节数）；多选时整组共用同一位移 | TUI 新增（经撤销端口；T-FIX-1473 批量） |
| 片段跨轨移动 | （GUI 鼠标纵向拖动） | 片段网格焦点下 `w` 进入两段式目标轨手势：`j/k` 只移选中轨高亮（目标轨），`Enter` 一次提交、`Esc` 取消并还原高亮；组内共用同一行位移，主总线/类型不符/越界整组拒绝 | TUI 新增（T-FIX-1539；共享 `Op::MoveClipPlacementToTrack`，一步撤销） |
| 片段复制副本 | `Cmd/Ctrl+D` | 同键 → 编曲区选中片段集 / 音符视图选中音符集各复制一份（新身份，一次撤销） | 已接（T-FIX-1473；GUI 同一批 op 构造） |
| 片段右缘裁剪 / 延长 | `Shift+←/→`（吸附网格） | 同键；或 `:clipedit trim right <ticks>` / `:clipedit extend <ticks>` | 已接（T-FIX-1540；共享 `clip_duration_ops_for_many`，一步撤销，1 tick 下限响亮拒绝） |
| 片段循环区间 | （GUI 无写模型手柄；走带「按选区设循环」只写视图态） | `:clipedit loop <start> <end>` / `on` / `off` | TUI 命令（T-FIX-1540；`SetClipPlacementLoop`，越界/无区间拒绝，一步撤销） |
| 片段淡入 / 淡出 | （GUI 无写模型手柄） | `:clipedit fade in\|out <ticks\|off>` | TUI 命令（T-FIX-1540；`SetClipPlacementFade`，仅音频，in+out 和越界拒绝） |
| 量化 | 人性化对话框「量化」臂（GUI 无键） | `:quantize [网格 tick，默认 240] [强度 0..=100，默认 100] [摇摆 0..=100，默认 0]`（音符视图限已选音符，网格视图整段） | TUI 命令（T-FIX-2002051；`host::quantize_clip_ops_for_with_swing`，一步撤销；空展开分三态：无音符 / 强度 0 / 已在网格上） |
| 人性化 | 人性化对话框（GUI 无键） | `:humanize [种子，默认工程随机种子] [时间抖动 tick，默认 10] [力度抖动 0..=127，默认 10]`（作用域同量化） | TUI 命令（T-FIX-2002051；`host::humanize_clip_ops_for`，一步撤销；两档抖动均为 0 时不提交） |
| 相位对齐 | 相位对齐对话框（GUI 无键） | `:phase-align <基准轨> <目标轨> [最大延迟毫秒，默认 50] [apply]`（轨可用序号或轨名；缺省只测量） | TUI 命令（T-FIX-2002051；`phase_align_auto::measure_phase_alignment`，apply 才提交补偿） |
| OTCP 校正 | OTCP 对话框（GUI 无键） | `:otcp submit <调根音 0..=11> <音阶> [模式，默认 snapNotes] [标准音 Hz，默认 440]`；`:otcp status <任务>` / `:otcp apply <任务>` | TUI 命令（T-FIX-2002051；`otcp::submit_correction` / `job_data` / `delivery_for_job`，异步任务；本机无 OpenTune 二进制时提交响亮报错） |

> 历史口径：这四条高级编辑命令最早由 T-FIX-1495 提案（窄参数面
> `:quantize <1/4|1/8|1/16|1/32>`、`:humanize <0..=100>` 等）。该提案没有单独
> 落地，现由 T-FIX-2002051 的上述命令族取代；旧窄语法**不**做静默兼容，
> 按坏参数响亮拒绝，避免把 `1/4` 当成 tick 数误操作。
| 播放头定位 | （GUI 点标尺） | `:seek <小节号（1 起）>` | TUI 命令 |
| 工程速度 | （GUI 走带区 BPM 框） | `:tempo <BPM>` | TUI 命令（经撤销端口） |
| 强制保存 | `ui/force_save`（GUI 保存按钮） | `:w!`（无路径响亮报错；有路径原子落盘） | 已接（T-FIX-81；与 `save_to` 同一落点） |
| 重载音频引擎 | `ui/reload_engine`（GUI 控制面动作） | `:reload` / `:reload-engine` | 已接（T-FIX-81；`EngineHost::reload`，回执带代数/版本/轨数） |
| 新建轨道 | `Cmd/Ctrl+Shift+N`（GUI 新建 MIDI 轨，与轨头「+」同类入口） | `Ctrl+Shift+N`（MIDI）＋ `:track [midi|audio|aux]` | 已接（T-FIX-1491；与 `:track midi` 共用 `bridge::track_create_ops`，建完自动选中） |
| 删除轨道 | 轨头/菜单 `track-delete` | 轨道焦点 `Delete` / `Backspace`；或 `:track delete` | 已接（T-FIX-799；与 GUI 同一 `bridge::track_delete_ops_on`，主总线响亮拒绝，整批一步撤销） |
| 轨道改名 | `F2` | `F2`（选中轨进 Insert；片段网格的 `i` 仍改片段名） | 已接（T-FIX-1470；既有 `Op::SetTrackName` 提交面） |
| 轨道右键菜单 | `Shift+F10` | 同键 → 日志说明 `:track delete` / `:track midi\|audio\|aux` / `F2` | TUI 无菜单对象：响亮说明替代路径，不假装弹出菜单 |
| 新建片段 | （GUI 网格双击空位） | `:clip`（选中轨 + 小节光标处，4 小节） | TUI 命令（经撤销端口） |
| 选中轨静音 | `M` | `M`（同） | 已接 |
| 选中轨独奏 | `S` | `S`（同） | 已接 |
| 选上一/下一轨 | `Alt+↑` / `Alt+↓` | 同 | 已接 |
| 选中轨音量 ±1.0 dB | `Ctrl+Alt+↑/↓` | 同 | 已接 |
| 选中轨声相 ±0.1 | `Ctrl+Alt+←/→` | 同 | 已接 |
| 视图切换 | `Tab` | `Tab` → 窗格焦点循环（轨道→片段→检查器） | 形态适配（冲突 K6） |
| 混音台开关 | `X` | `X` → 焦点跳检查器 | 形态适配 |
| 编辑器/卷帘开关 | `E` / `P` | 同键 → 焦点跳片段网格 | 形态适配 |
| 时间轴缩放 | `Ctrl+=` / `Ctrl+-` | 同（经 GUI 解析器）→ 每小节列宽 2–8 | 已接 |
| 选区撑满 / 全曲总览 | `Z` / `Shift+Z` | 同键（形态适配）→ 列宽拉到 8 / 2（无选区/视图偏移概念，取 `bar_cols` 两端；`+`/`-` 可逐档微调） | 已接（T-FIX-2003577） |
| 导出 WAV | （GUI 走菜单，无键） | `:export wav <path>` | TUI 命令 |
| 只读测量 | GUI 导出对话框实测行 | `:measure` / `:loudness`（不带参数） | 已接；渲染后显示真峰值 / 积分响度 / LRA，⛔ 不写盘、⛔ 不改样本 |
| 导入音频 | 素材池「导入音频」 | `:import audio <path>` | 已接（T-FIX-802；只进素材池、不自动摆放；格式面与 GUI 同一条 `import_audio`，只吃 PCM/float WAV） |
| 导入 MIDI | 菜单「导入 MIDI」 | `:import midi <path>` | 已接（T-FIX-802；目标 = 选中轨 / 光标处 MIDI 片段，与 GUI 同口径） |
| 导出 MIDI | 菜单「导出 MIDI」 | `:export midi <path>` | 已接（T-FIX-802；与 CLI `--export-midi` 同一落盘函数） |
| 鼓机生成 | 菜单「编辑 → 鼓机生成 (Drums)...」 | `:drum <风格> [小节] [复杂度] [强度] [摇摆] [种子] [fill\|nofill]` | 已接（T-FIX-82①；同一预置/生成层，缺省 4/50/80/风格定值/0/fill） |
| 分轨导出 | 菜单「导出分轨 (Stems)...」 | `:stems <输出目录>` | 已接（T-FIX-82②；N+1 次渲染、32-bit float、`{序号}.{轨名}.wav` + manifest） |
| 诊断包导出 | 诊断导出动作 | `:diag [目录]`（缺省系统临时目录） | 已接（T-FIX-82③；与 GUI 同一组条目 env/git/config/MANIFEST） |
| 设备腿开关 / 状态行 | GUI 启动时自动开设备腿 | `:device [on\|off\|status]` | 已接（T-FIX-82④；开腿后底栏报设备名 + 设备率 + 工程率 + 转换状态） |
| 退出 | （GUI 关窗） | `:q`（脏时拦）/ `:q!` | TUI 命令（冲突 K5） |
| 片段切分 | `Ctrl+T`（播放头处切分选中剪辑） | `Ctrl+T`（同）→ 切分光标处片段 | 已接（三期；组合与 GUI 共用 `host::clip_split_ops_for`，经撤销端口） |
| 片段复制 / 剪切 / 粘贴 | `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 同键 → 编曲区选中片段集（框选多选时逐份）；粘贴落选中轨的小节光标处并保留组内相对偏移；音符视图内同一组键切到音符剪贴板（与 GUI `clipboard_*_from_context` 同派发） | 已接（三期；T-FIX-1473 批量与音符派发） |
| 片段改名 | （GUI 未接；MCP 有 `setClipName`） | 片段网格焦点 `i` → Insert 改名（`Op::SetClipName`） | TUI 新增（三期） |
| 音符编辑 | 钢琴卷帘（GUI） | 片段网格焦点 `n` / `:notes` 开音符视图（Esc 关） | 已接（三期；视图内键位见下） |
| 片段池管理 | （GUI 无池管理面；MCP 有 `removeClip`） | `:pool` 开池视图（Esc 关），视图内 `Delete` 删条目 | TUI 新增（三期；被引用时模型以 `ClipInUse` 拒绝） |
| 统一浏览器 | 音色库对话框（`open-sound-library`）＋预制库＋设备架（GUI 三处） | `:browse` / `:browser [过滤词]` 开浏览器视图（Esc 关）：音色（含六种内置合成器预设）/设备/效果三区合一，视图内 `j/k` 选、`Enter` 应用、`Delete` 删设备 | TUI 新增（T-FIX-2002052 + T-FIX-1494；音色预设走 `bridge::instrument_preset_ops`，SFZ 走 `instrument_install_ops_on`（含 #165 无采样探针），设备删走 `device_remove_ops_on`，效果装走 `device_insert_ops_on`；总线轨不换乐器） |
| 内置合成器音色替换 | 轨道音色菜单 `synth:*` | `:instrument [轨号] hollow\|organ\|vocal\|metallic\|glass\|bass` | 已接（T-FIX-1494；与 GUI 同一 `bridge::instrument_preset_ops`，可撤销） |
| SFZ 装载 | 轨道音色菜单 SFZ 选择 | `:sfz <path>`（作用于当前选中轨） | 已接（T-FIX-1494；与 GUI 同一 `probe_instrument_samples` + `instrument_install_ops_on_probed`，缺样本/不可读响亮拒绝） |
| 效果插入 | 设备架 EQ/Reverb/Compressor | `:effect [轨号] eq\|reverb\|compressor` | 已接（T-FIX-1494；与 GUI 同一 `bridge::device_insert_ops_on`，可撤销） |
| 统一浏览器 | 音色库对话框（`open-sound-library`）＋预制库＋设备架（GUI 三处） | `:browse` 开浏览器视图（Esc 关）：音色/设备/效果三区合一，视图内 `j/k` 选、`Enter` 应用、`Delete` 删设备 | TUI 新增（T-FIX-2002052；音色走 `bridge::instrument_install_ops_on`（含 #165 无采样探针），设备删走 `device_remove_ops_on`，效果装走 `device_insert_ops_on`；总线轨不换乐器） |
| 音源库管理 | GUI 音源库对话框 / 缺音源救援 | `:sounds`（拉目录）/ `:sound install <id> [本地.zip]`（后台下载或离线装）/ `:sound delete <id>` → `:sound delete! <id>`（两步确认卸载）/ `:sound missing`（缺音源引导） | 已接（T-FIX-1531；扫描/目录/下载/解压/删除全部复用 `yeban_app::sound_library`，缺音源识别复用 `missing_sounds::collect`，⛔ 不另造第二套扫描；打开缺音源工程自动开引导视图） |

| 音符时值（键盘） | `Shift+←/→`（一个吸附网格） | 同键（音符视图内）→ 同一对纯函数 `resize_duration_delta_for` / `resize_duration_ops_for` | 已接（T-FIX-86⑤；`Op::SetNoteTiming` 保身份，1 tick 下限） |
| 工程信息面 | （GUI 无单独信息面） | `:info` / `:clock`（契约 / 960 PPQ / 身份 / 规模四行） | TUI 新增（T-FIX-86①②） |
| 语义清单 | `ui/tree` 的角色/标签/序 | `:a11y`（`role=… id=… index=… label=…`） | TUI 新增（T-FIX-86③；终端无 OS 无障碍树，清单是可核的语义面） |
| 移轨（显示顺序） | `Ctrl+Shift+↑/↓`；轨头拖拽重排 | `Ctrl+Shift+↑/↓`（同）＋ `J` / `K`（计数 = 格数）；`:move <位置>`（0 起，与 `newIndex` 同口径） | 已接（T-FIX-76 / T-FIX-1491；`Op::MoveTrack` 同一条 op） |
| 轨道高度 | `Ctrl+↓/↑`（GUI 全局乘子 ±20%）；轨头纵向拖拽 | `Ctrl+↓/↑`（同，40..300 夹紧）＋ `Alt+Shift+↑/↓` 每轨基准 ±16 px；`{` / `}` 全局乘子 ±10%；`:height <px>` / `:height% <n>` | 已接（T-FIX-76 / T-FIX-1491；`bridge::TrackHeightLayout`，夹紧仍只有一处；裸 `[`/`]` 是 GUI 试听，⛔ 不抢） |
| 主视图 Session / Arrangement | `F5` / `F6` | 同键；另有 `:view session|arrangement`；Session 内 `j/k/gg/G` 选场景、`i` 改名、`Del` 删场景，`:scene [list|next|prev|launch [序号 1 起]|add <名称> [BPM]|rename <名称>|tempo <BPM|clear>|del]` | 已接（T-FIX-76 / T-FIX-2002074；同一 `View` 枚举与 `Op::SetScene`/`Op::RemoveScene`） |
| Session 场景行 / 启动 | 场景矩阵按钮（GUI 无键） | Session 视图 `j`/`k`（及 `Alt+↑/↓`）移场景行、`gg`/`G` 首/尾、`Enter` 启动选中场景；命令行 `:scene`（读数）／`:scene next\|prev`／`:scene launch [序号 1 起]` | 已接（T-FIX-1022 导航 + `Enter`；`:scene` 命令为 T-FIX-1471 重做面，与 GUI 同一条 `EngineHost::queue_scene_launch`） |
| 自动化编辑 | 自动化泳道鼠标画点；`Ctrl+Shift+A` 开关泳道（GUI），`yeban_edit_automation`（MCP） | `Ctrl+Shift+A` 开关音量泳道、`P` 开声相泳道；`:auto` 列现有泳道（序号 · 目标名 · 单位 · 点数），`:auto <序号>` 打开，`:auto volume\|pan\|send <路由边ULID>\|device <设备槽> <参数序>\|macro <宏号>\|cc <0-127>` 打开/新建六类目标；视图内 `a` 设点、`-` / `+` 改值、`Delete` 删点 | 已接（T-FIX-76 音量/声相；T-FIX-97 补齐设备参数/宏/发送/CC，目标名直接调 `yeban_app::automation::target_label`，与 GUI 同一命名口径；读走唯一求值入口，写一条 `Op::SetAutomationPoint`；目标不存在由 `AutomationTarget::validate_against` 拒。裸 `p` 是 GUI 编辑器开关、`Ctrl+Alt+A` 是 AI 抽屉，⛔ 不抢） |

Vi 层新增（仅导航与模式，不占共享动作）：

| TUI 键 | 作用 |
| --- | --- |
| `h` / `l` | 小节光标左/右移（片段网格的列光标，顶栏位置与续播定位以它为准） |
| `j` / `k` | 选轨下/上移（与 GUI 的 `Alt+↓/↑` 并存，同为选轨） |
| `gg` / `G` | 跳首/尾（轨道焦点=首/尾轨，片段焦点=首/尾小节） |
| `1`–`9` 计数前缀 | 动作重复计数（如 `5j`、`3u`）；`0` 不作计数起始（同 vi） |
| `u` | 撤销（二期 K3 改判；与 GUI 的 `Ctrl+Z` 同落一个撤销端口） |
| `Ctrl+R` | 重做（二期 K3 改判；GUI 表无此格，为 TUI 自加键） |
| `i` | 进 Insert 改名（轨道/检查器焦点 = 轨道名；片段网格焦点 = 片段名，三期） |
| `:` | 进 Command 命令行 |
| `Esc` | 回 Normal / 清计数与半成品序列；列表视图开着时先关视图（三期） |
| `n` | 片段网格焦点下开音符视图（三期；共享表 PassThrough、Vi 层未占） |

**数字键分工（K1，TUI 保留 Vi 计数前缀）**

| 裸键 | GUI | TUI v1 |
| --- | --- | --- |
| `1`–`5` | 选工具（`SelectTool`） | **保留为 Vi 计数前缀**（如 `5j` / `12j`）；工具切换通过 `B`（铅笔切换）与 `:tool <select|pencil|knife|velocity|eraser>` 完成 |
| `6`–`9` | 未绑定 | 仅作 Vi 计数前缀，不另绑动作 |
| `0` | 未绑定 | 不作计数起始；仅在已有计数时作尾数（同 vi） |

`F3` / `F7` / `F8` / `F9` / `X` 与 `Shift+F3` 已完整接入 TUI 底部控制台抽屉（`1:混音台`、`2:设备链`、`3:响度电平`、`4:AI提案` 及抽屉最大化），亦支持 `:console [1-4|mixer|rack|meters|ai|max|close]`。NORMAL 模式未绑定字符（如裸 `q`）仍写「键 q：NORMAL 模式未绑定，已忽略…」；退出仍只认 `:q` / `:q!`（K5）。

自动化视图内（片段网格的内容变体，不是新窗格）：

| TUI 键 | 作用 |
| --- | --- |
| `j` / `k`、`gg` / `G` | 选点（选中小节光标跟随该点的 tick，读数与 `-`/`+` 都落在它上面） |
| `a` | 在光标 tick 处按**当前生效值**落一个点（同 tick 更新同一个点，不堆积） |
| `-` / `+` | 值 ∓/± 一档（音量 0.5 dB、声相 0.05；越出泳道有效值域即**拒绝**） |
| `Delete` / `Backspace` | 删光标 tick 处的点（`Op::RemoveAutomationPoint`，可撤销） |
| `Esc` | 返回片段网格 |
引擎状态与电平（T-FIX-81）：

- 底栏第一行常显**引擎状态**：工程采样率、引擎采样率/每块帧数/通道、设备腿状态、
  采样率转换说明、走带状态与 tick —— 全部取既有读数（`EngineState` 的快照与 `transport()`），
  TUI 不开设备腿时如实写「未开设备腿（TUI 走墙钟泵送）」。
- 轨道栏每行带 4 格**通道电平**：与主总线电平点阵同一份 SPSC 队列抽干结果（`drain_latest`），
  每跳 0.92 保持衰减；电平心跳 `METER_HEARTBEAT_MS = 16`（62.5 Hz）与 GUI 的
  `HEARTBEAT_PERIOD_MS` 同口径，重绘靠 ratatui 差量缓冲，只写变化的格子。

音符视图内（片段网格的内容变体，不是新窗格）：

| TUI 键 | 作用 |
| --- | --- |
| `j` / `k`、`gg` / `G` | 选上/下一个音符、首/尾音符（Vi 动作按视图分流） |
| `h` / `l`、方向键 `←` / `→` | 移动选中音符的时间（一格 = 240 tick；方向键走 GUI 的 `NudgeSelection`） |
| `J` / `K`、方向键 `↑` / `↓` | 移动选中音符的音高（±1 半音；`Shift+↑/↓` = ±12，与 GUI 同） |
| `a` | 在小节光标处加音符（音高随选中音符、时值一拍、力度 100） |
| `v` | 起框/收框：以选中音符的 tick/音高为锚点，`h/l` 按 240 tick 移时间、`j/k` 移音高（计数前缀 = 步数），命中矩形与音符相交的全部音符 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 音符剪贴板复制/剪切/粘贴（与 GUI 同一 `note_clipboard_notes_for` / `note_paste_ops_for`，一次撤销） |
| `Ctrl+D` | 复制选中音符副本（新身份、右移 240 tick，一次撤销） |
| `Delete` / `Backspace` | 删选中音符（`DeleteSelection` 按视图分流） |
| `<` / `>` | 时值 ∓/± 一拍（下限 240 tick） |
| `-` / `+` | 力度 ∓/± 10（视图内分流；视图外仍是缩放） |
| `Esc` | 返回片段网格 |

片段池视图内：`j`/`k`/`gg`/`G` 选条目，`Delete` 删选中条目
（`Op::RemoveClip`；有摆放引用时模型拒绝、日志如实报），`Esc` 返回。

浏览器视图内：`j`/`k`/`gg`/`G` 选行，`Enter` 应用选中行（音色行换乐器、
效果行装到选中轨链尾），`Delete` 删「设备」区的选中设备，`Esc` 返回。

Command 命令集：`q`、`q!`、`w [path]`、`wq [path]`、`play`、`stop`、`sounds`、`sound [list|refresh|missing|install|delete]`、
`rewind`、`seek <小节号（1 起）>`、`tempo <BPM>`、`export wav <path>`、`measure` / `loudness`、`open[!] <path>`、
`demo[!]`、`new [模板]` / `new! [模板]`、`template [序号\|路径\|名]` / `template! <模板>`、
`save-as-template[!] <曲风>/<子曲风>/<名>.yeban`、`notes`、`pool`、`stems <目录>`、`diag [目录]`、
`drum <风格> [小节] [复杂度] [强度] [摇摆] [种子] [fill|nofill]`、`device [on|off|status]`、
`info` / `clock`、`a11y`、`browse` / `browser [过滤词]`、
`instrument [轨号] <hollow|organ|vocal|metallic|glass|bass>`、`sfz <path>`、
`effect [轨号] <eq|reverb|compressor>`、
`console [1-4|mixer|rack|meters|ai|max|close]`、
`ai [open|close|propose [风格] [小节]|accept|reject|next|prev|clear|main|proposal]`、
`tool [select|pencil|knife|velocity|eraser]`、
`history`、`autosave [on|off|status|now]`。

## 终端表达不了的取舍（T-FIX-86④）

| 项 | GUI | TUI | 取舍 |
| :--- | :--- | :--- | :--- |
| 扫描码热键 | `PhysicalKey`（`crates/yeban-app/src/input.rs`）按**物理键位**解析，与键盘布局无关 | 只能拿 crossterm 的**逻辑键**（`KeyCode`） | 终端协议不提供扫描码。TUI 用逻辑键走**同一张**策略表：命令全是 ASCII 字母与功能键，AZERTY/Dvorak 上"按哪个物理键"不同、`KeyCode` 的语义仍一致；布局外的字符（`é`）不会命中任何动作 |
| IME 合成态 | Slint `on_ime_composition_changed` → `InputContext::begin/end_composition` | `App::set_ime_composing`（同一份 `InputContext`） | 终端**不上报**合成态。TUI 的规则：合成中除 `F5`/`F6` 外一律吞掉（与 GUI 解析器第 1/2 步同一句）；能检测合成态的宿主（Windows 控制台桥、将来的 IME 包装层）调这个入口即可，判据按它钉住 |
| Cmd/Win 组合 | 原生修饰键由平台层分发 | 终端会把 `SUPER`/`META`/`HYPER` 组合作为 `Char` 送进来 | TUI 一概不认（`is_modifier_leak`）：⛔ 不把 `Cmd+V` 读成 `v`、⛔ 不把 `Cmd+Z` 读成撤销；文本缓冲同样拒收 |
| 无障碍树 | Slint `accessible-*` → 平台 a11y 树 | `App::semantic_rows` / `:a11y` | 终端没有 OS a11y 树。TUI 把**同一套角色词**（`ElementKind::accessible_role`）+ 标签 + 序导出成可核清单；读屏器接入需要终端/宿主支持（未做，登记为限制） |

## 冲突清单（逐条，按「共享动作从 GUI、导航从 Vi」解）

- **K1 数字键**：GUI 裸数字 `1`–`5` = 选工具；TUI 裸 `1`–`9`（含 `1`–`5`）
  继续保留为 Vi 计数前缀（`0` 不作起始），工具系统通过 `B`（切换铅笔）与
  `:tool <select|pencil|knife|velocity|eraser>` 访问（顶栏与检查器常显当前工具）。
- **K2 音量键**：早期 brief 曾定检查器 `+`/`-` 调音量，**作废**——改用 GUI
  的 `Ctrl+Alt+↑/↓`（音量）与 `Ctrl+Alt+←/→`（声相）；`+`/`-` 不作音量键。
- **K3 撤销**：一期裁决「不用 Vi 的 `u`、只从 GUI 键」且一期未接撤销栈。
  二期（Wang 2026-11-18 令推进完善）改判：GUI 键仍是基础，TUI 再加自己的
  Vi 键 —— `u`（可带计数）撤销、`Ctrl+R` 重做。编辑（静音/独奏/音量/声相/
  改名/片段平移与删除/速度）一律经 `UndoPort::commit_ops` 提交，与 GUI 共用
  同一个撤销端口与同一种 `Op`；保存时提交图谱写回 `history.dag`，重开可恢复。
- **K4 `Enter`**：从 GUI = 回到起点；Insert/Command 模式内 Enter 是模式内
  提交，不在此列。
- **K5 退出**：裸 `q` 不绑定（避免误退），只认 `:q` / `:q!`。
- **K6 `Tab`**：GUI = 视图切换；TUI 无 GUI 的视图集，适配为窗格焦点循环。
- **K7 列表视图（三期）**：音符/片段池视图是片段网格窗格的内容变体，
  不是新窗格（Tab 循环仍三格）。视图内删除/微移复用共享表的
  `DeleteSelection` / `NudgeSelection` 在分发层按视图定落点；裸 `-`/`+`
  只在音符视图内分流为力度。新占键只有裸 `n` 与视图内的
  `a`/`<`/`>`/`J`/`K`（共享表 PassThrough 或未占，视图外不拦截）。

## 本轮真实测试修复（2026-11-20）

| 缺口 | 修复 |
| :--- | :--- |
| `[yeban-app]` 诊断直写 stdout/stderr，撕碎整屏 | `EngineHost::set_quiet_diagnostics`；TUI 装配置位，音频注入读数改走日志行 |
| 音频片段永不进引擎（`set_audio_asset_source` 未接） | 装配时把归档 `assets` 的字节接成来源；判据 `tui_fixes::demo_audio_assets_reach_the_engine` |
| `:export wav`（无路径）把 `wav` 当文件名写盘 | 按词法解析，无路径 ⇒ 报用法 |
| `:seek` 越界不钳位 | 钳到最后一小节并提示「工程只有 N 小节」 |
| `:tempo` 0 只回「用法」 | 给合法范围 `MIN_BPM..=MAX_BPM`（模型域 20–999），越界说明原因 |
| 改名预填旧名无提示 | 进入即提示，并支持 `Ctrl+U` 清空 |
| 非片段网格按 `n` 静默 | 提示「先 Tab 到片段网格」；状态行补 `n 音符` |
| WAV 错误文案不可执行 | 先探测父目录，报「目录不存在…先创建或换路径」 |
| 创作面只能看不能建 | `:track [midi\|audio\|aux]` 建轨并选中；`:clip` 在选中轨的光标小节建 4 小节片段 |

## 能力状态（v1，活尖端）

本表是能力状态的唯一口径；键位表「状态」列与本表冲突时以本表为准。每条
「已接/未接」都给出源码或测试落点，由 `tests/readme_capability_status.rs` 机械核对，防止同一文件再次自相矛盾。

| 能力 | 当前状态 | 证据 |
| --- | --- | --- |
| 录音开/关（`R` / `:record`） | 已接：无输入设备时起录失败响亮回执，停录落盘并尝试进工程 | `src/app.rs` (`Action::ToggleRecord`)；`tests/tui_fixes.rs` |
| 新建轨道（`:track`） | 已接：MIDI/音频/辅助轨，建完选中；TUI 用 `Ctrl+Shift+N`（MIDI）或 `:track`，与 GUI `Cmd/Ctrl+Shift+N` 同源 | `src/app.rs` (`command_track`) |
| 实时输出：默认 | 已接：默认控制面模式，墙钟泵送、**无声**；播放头按真实时间推进 | `src/app.rs` (`EngineHost::pump_wall_clock`) |
| 实时输出：`:device on` 成功后 | 已接：音频线程由真实设备时钟驱动；打开失败**响亮报错**并留在墙钟泵送；TUI 不自动开设备腿，需显式 `:device on` | `src/app.rs` (`command_device`) |
| 新建工程 | 已接：`:new` 新建空白工程、`:template` 从模板新建；脏时拦 | `src/app.rs` (`command_new` / `command_template`) |
| 换乐器、加设备/效果、SFZ 装载 | 已接：`:browse` 统一浏览器 + `:instrument` + `:sfz <path>` + `:effect` | `src/app.rs` (`command_browse` / `command_sfz`) |
| 循环、节拍器 | 已接：`C` / `:loop` 循环开关，`Cmd/Ctrl+Alt+N` / `:metronome` 节拍器；预备拍 `Cmd/Ctrl+Alt+D` | `src/app.rs` (`Action::ToggleLoop` / `Action::ToggleMetronome`) |
| AI 抽屉与 A/B 盲听 | 已接：`Ctrl+Alt+A` 开关抽屉，`Ctrl+Enter` 采纳，`[`/`]` A/B 盲听，`Esc` 拒绝，`:ai propose|accept|reject|next|prev|clear|main|proposal` | `src/alignment.rs` (`AiDrawerState`)；`src/app.rs` (`command_ai`)；`src/ui.rs` (`draw_console_drawer`) |
| 控制台页签（GUI `F3` / `Shift+F3` / `X`） | 已接：底部抽屉 4 页签（`1:混音台`、`2:设备链`、`3:响度电平`、`4:AI提案`），支持 `F3`/`F7`/`F8`/`F9`/`X`/`Shift+F3` 与 `:console` | `src/alignment.rs` (`ConsoleTab`)；`src/app.rs` (`command_console`)；`src/ui.rs` (`draw_console_drawer`) |
| 工具选择（`B` / `:tool`） | 已接：共享 `yeban_app::input::Tool`（选择/铅笔/剪刀/力度/橡皮），顶栏与检查器实时显示；裸数字 `1`–`5` 按 K1 保留为 Vi 计数前缀 | `src/alignment.rs` (`parse_tool` / `tool_label`)；`src/app.rs` (`command_tool`) |
| 逐轨电平、音频波形与真峰值/LUFS | 已接：逐轨 4 格电平条 + 音频片段 `▁▂▃▄▅▆▇█` Unicode 波形包络 + `:measure`/`:export wav` 持久真峰值/LUFS 读数（检查器与控制台「响度电平」页签常显） | `src/alignment.rs` (`WaveformCache` / `LoudnessSnapshot`)；`src/ui.rs` (`draw_grid` / `draw_inspector` / `draw_console_drawer`) |
| 历史时光机与自动保存 | 已接：`Ctrl+Alt+H` / `:history` 展示 DAG 分支与可撤销/重做步数；`:autosave [on\|off\|status\|now]` 开启后每次提交自动原子落盘 `.autosave.yeban` 快照 | `src/alignment.rs` (`AutosaveState`)；`src/app.rs` (`report_history_summary` / `command_autosave`) |

## 其他已知边界

- （已全部对齐）切分/复制/粘贴片段、片段改名、音符编辑、片段池条目删除、逐轨电平、音频波形、SFZ 装载、真峰值/LUFS 持久显示、控制台四页签抽屉、AI 提案抽屉与 A/B 盲听、工具选择、DAG 历史时光机与自动保存均已接入 TUI。
- 混音与器件：`:mix reset volume|pan` 复位到中性；`:macro <号 0起> <值 0.0..=1.0>` 写宏位置；`:rack` 列设备链、`:rack bypass <槽 1起>` 切旁通；`:preset list|apply <id>|save <名>|bypass on|off` 管预制。
- 实时播放默认走控制面墙钟（无音频设备输出）；`:device on` 可开真实设备腿，音频线程
  改由设备时钟驱动并实时输出（设备不可用时响亮报错并留在墙钟泵送），`:device off`
  关腿重建控制面引擎。TUI v1 不自动开设备腿，需显式 `:device on`；无音频设备时无声，
  默认仍走墙钟泵送 + 离线渲染导出。
- 中文轨道名在轨道列表按显示宽度对齐（unicode-width），片段网格内不显示
  片段名（只画占用块），长工程名在顶栏可能截断。
