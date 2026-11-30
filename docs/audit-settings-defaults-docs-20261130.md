# 设置面板默认值与文档一致性抽查

> RECEIPT
>
> base: 7284085640440e97912d97f05a31aeeeed30c010
> branch: work-T-FIX-2002370
> commit: (filled at submit time — see RECEIPT.md)
> box: local VM (muse-ext-001)
> fmt: not-run (read-only audit; no code changes)
> clippy: not-run (read-only audit; no code changes)
> tests: not-run (read-only audit; no code changes)
> logs: logs/audit-evidence.log
> flags: read-only audit; no code changes; no build; no full test run

- 任务：T-FIX-2002370（核查：设置面板默认值文档一致性抽查）
- 基线：`origin/main` 活尖端 `7284085640440e97912d97f05a31aeeeed30c010`
  （2026-11-30 22:2x CST `git ls-remote` 复核；提交信息
  `fix(ci): restore ADR tags, selector coverage, probe deployment and platform headroom`）
- 方法：只读文本搜索 / 静态核对，未改代码、未编译、未跑测试。
  证据命令与输出摘要见提交 bundle 内的 `logs/audit-evidence.log`。

## 1. 结论总览

- 核查面：设置面板完整默认值面共 **35 项**（全量普查，非抽样——
  覆盖口径：`Settings` 结构体 8 个字段 + `WindowLayout` 13 个字段 +
  `HelpState` 5 个字段 + 设置菜单质感 1 项 + 手册写明默认值的
  导出对话框 8 项；见 §2 清单）。
- (a) **默认值与文档不一致：0 项。** 手册明确写出的每一个默认值，
  与代码实测值逐项相符（§3）。
- (b) **文档未说明的设置项：22 项**（§4）。全部是“代码有明确默认值、
  用户手册/LaTeX 手册未写明该默认值”的缺口，无一处是文档写错。
  其中 13 项是窗口布局 13 个字段的数值默认值；其余 9 项见 §4。
- 未发现需要立即修代码的缺陷；§4 的 22 项均已写成可直接立 issue 的
  条目（§5），建议按文档补齐处理，不涉及代码改动。

## 2. 核查清单（35 项）

代码默认值来源：

- `crates/yeban-app/src/settings.rs`（`Settings`，:549；
  `WindowLayout::default()`，:702）
- `crates/yeban-app/src/help_state.rs`（`HelpState::default()`，:94）
- `crates/yeban-app/ui/app.slint`（`MainWindow` 各属性初值）
- `crates/yeban-app/src/host.rs`（导出对话框缺省播种、菜单接线）
- `crates/yeban-app/src/export_wav.rs` / `export_stems.rs` /
  `crates/yeban-diagnostics/src/lib.rs`（导出类默认值）
- `crates/yeban-model/src/project.rs`（工程缺省采样率）

文档侧来源：`docs/manual/*.md`（6 篇）、
`docs/manual-latex/user-guide/zh/chapters/*.tex`（11 章）、
`docs/manual-latex/user-guide/en/chapters/*.tex`（抽查对应章节）、
`crates/yeban-app/src/cli.rs` 的 `--help` 文案（应用内帮助，计为文档）。

| # | 设置项 | 代码默认值 | 文档是否说明 |  verdict |
|---|--------|-----------|-------------|----------|
| 1 | 语言 `language` | 未存 → 自动检测 → `zh-CN` | CLI `--help` 写明“默认 zh-CN”；手册只写“九种” | 一致 |
| 2 | 窗口布局 `layout` | 未存 → `.slint` 初值（见 §4） | 手册只写“恢复默认布局”入口存在 | 未说明（值） |
| 3 | 最近工程 `recent_projects` | 空；上限 10 条 | ch02 写明存在与共用存储；上限 10 未写 | 未说明（上限） |
| 4 | 帮助状态 `help` | 见 HelpState 5 项 | 首次启动自动弹新手引导有写 | 见下 |
| 5 | 调试输出 `debug_output` | `false`（关） | 手册只写菜单有此项 | 未说明（默认值） |
| 6 | 音频输出设备 `audio_output_device` | `None` = 系统默认 | 手册只写入口存在 | 未说明（默认值） |
| 7 | 音频输入设备 `audio_input_device` | `None` = 系统默认 | 同上 | 未说明（默认值） |
| 8 | 跟随模式 `scroll_in_play` | `false`（Logic 经典 Catch） | 手册全文无提及 | 未说明 |
| 9–21 | 窗口布局 13 字段 | 见 §4 表 | 均未写明数值 | 未说明 |
| 22 | `help.version` | `HELP_STATE_VERSION`（内部常量） | —（内部量） | 一致（不适用） |
| 23 | `help.onboarding_dismissed` | `false` | ch01 写明首次启动自动弹 | 一致 |
| 24 | `help.onboarding_finished` | `false` | 同上 | 一致 |
| 25 | `help.lessons` | 空（零进度） | 只写“教学课程”入口存在 | 未说明 |
| 26 | `help.active_lesson` | `None` | 同上 | 未说明 |
| 27 | 质感 `texture`（扁平/实体） | `Flat`（扁平），会话内有效、不写盘 | 手册只写两项存在 | 未说明（默认值） |
| 28 | 导出采样率 | `auto`（跟随工程；工程缺省 48 kHz） | 06-export.md:11 写明 | 一致 |
| 29 | 导出位深 | `24` | 06-export.md:11 写明 | 一致 |
| 30 | 导出时长 | 打开时按工程可闻末端预填；空/清空回退 8 秒 | 06-export.md:11 写明 | 一致 |
| 31 | 母线限制器 | 默认关 | 06-export.md:18 写明 | 一致 |
| 32 | WAV 路径预填 | 有工程 → 工程目录 `ui-export.wav`；未保存 → 文档目录 `Yeban/ui-export.wav` | 06-export.md:13–15 写明 | 一致 |
| 33 | 分轨 GUI 默认落点 | Windows `%USERPROFILE%\Documents\Yeban\stems`；其它平台 `TEMP/yeban-stems` | 06-export.md:29–30 写明 | 一致 |
| 34 | 诊断包默认内容 | `env.txt`、`git.txt`、`config.json`、`MANIFEST.txt` | 06-export.md:58 写明 | 一致 |
| 35 | MIDI 落点优先级 | `YEBAN_UI_EXPORT_MIDI_PATH` > 工程目录 `ui-export.mid` > 文档目录 `Yeban/ui-export.mid` | 06-export.md:43–44 写明 | 一致 |

## 3. (a) 默认值不一致：无（0 项）

逐项核对证据（文件:行号均为基线 `72840856` 时的值）：

- **语言九种、默认 zh-CN**：`cli.rs:1219–1243`，`Language::ALL: [Self; 9]`，
  `ZhCn` 带 `#[default]`；`cli.rs:781` 的 `--help` 写“默认 zh-CN”；
  `settings.rs:1470–1490` 的启动优先级与落回 zh-CN 与之一致；
  手册 `01-overview.md:10` 写“语言（九种）”，数字相符。
- **导出采样率 auto / 工程缺省 48 kHz**：`export_wav.rs:209`
  `sample_rate: 48_000`；`host.rs:16811` 空串或 `auto` 即跟随工程；
  `yeban-model/src/project.rs:251–255` `impl Default for SampleRate`
  为 `Hz48000`。手册 `06-export.md:11` 与 LaTeX ch08 均写一致。
- **位深 24**：`export_wav.rs:213` `bit_depth: BitDepth::Int24`；
  `:266` `unwrap_or(BitDepth::Int24)`。手册一致。
- **时长 8 秒回退**：`host.rs:16537` `record_seconds: 8.0`；
  `:16775–16789` 可闻末端播种函数 `audible_end_seconds`；
  `:23135–23162` 打开时播种。手册一致。
- **限制器默认关**：`export_wav.rs:214` `limiter: false`。手册一致。
- **WAV 路径预填**：`host.rs:16482–16483` 注释写明有工程落点 →
  工程目录 + `ui-export.wav`，无工程 → 文档目录 `Yeban/ui-export.wav`。
  手册一致。
- **分轨落点**：`host.rs:31003–31021` `stems_output_dir()`，
  Windows 取 `%USERPROFILE%\Documents\Yeban\stems`，其它平台
  `std::env::temp_dir().join("yeban-stems")`。手册一致。
- **诊断包内容**：`yeban-diagnostics/src/lib.rs:211`
  默认条目 `env.txt` + `git.txt`；`:215–216` 调用方给
  `config_json` 时加 `config.json`（GUI 侧 `undo.rs:888–893`
  恒传 `Some`，即 GUI 默认包内确有 `config.json`）；
  `:245`/`267` 写 `MANIFEST.txt`。手册一致。
- **MIDI 落点**：`host.rs:16727–16731` `tiered_absolute` 三级：
  环境变量 > 工程目录默认值 > 文档目录。手册一致。
- **布局初值与 .slint 一致**：`WindowLayout::default()`（13 个值，
  `settings.rs:702–728`）与 `ui/app.slint:201–282,614` 的初值逐位
  相同；其中 `show-clip-matrix` / `show-control-room` 在 .slint 里是
  persona 派生量（AbletonLive / CubasePro 时为真），默认 persona 为
  `YebanDefault`（`tokens.slint:1670`），故默认均为 `false`，
  与 `WindowLayout::default()` 的 `false/false` 一致。
  `tests/window_layout_state.rs` 另有源码对账钉住这两处。
- **新手引导首次自动弹**：`help_state.rs:94–104` 默认
  `onboarding_dismissed=false`、`onboarding_finished=false`，
  `should_auto_show_onboarding()` 为真；手册 ch01-quickstart:60–65
  与 `01-overview.md:48–49` 写明首次启动自动打开。相符。

## 4. (b) 文档未说明的设置项：22 项

| # | 设置项 | 代码默认值（证据） | 文档现状 |
|---|--------|-------------------|---------|
| B1 | `layout.left_panel_width` | `256.0`（`settings.rs:708`；`.slint:211` 同值，钳位 200–380） | 手册只写“恢复默认布局”入口，无数值 |
| B2 | `layout.clip_matrix_width` | `240.0`（`:709`；`.slint:212`，180–360） | 同上 |
| B3 | `layout.control_room_width` | `200.0`（`:710`；`.slint:213`，160–300） | 同上 |
| B4 | `layout.lower_dock_height` | `320.0`（`:711`；`.slint:214`，180–480） | 同上 |
| B5 | `layout.track_headers_width` | `240.0`（`:712`；`.slint:215`，180–320） | 同上 |
| B6 | `layout.show_left_inspector` | `true`（`:713`；`.slint:237`） | 同上 |
| B7 | `layout.show_clip_matrix` | `false`（默认 persona 下；`:714`；`.slint:238` persona 派生） | 同上 |
| B8 | `layout.show_lower_dock` | `true`（`:715`；`.slint:239`） | 同上 |
| B9 | `layout.show_control_room` | `false`（默认 persona 下；`:716`；`.slint:240` persona 派生） | 同上 |
| B10 | `layout.left_panel_tab` | `"inspector"`（`:717`；`.slint:201`） | 同上 |
| B11 | `layout.console_tab` | `0`（卷帘；`:718`；`.slint:614`） | 同上 |
| B12 | `layout.console_maximized` | `false`（`:719`；`.slint:282`） | 同上 |
| B13 | `layout.window` | `None`（无可恢复几何；`:707`） | 同上 |
| B14 | `recent_projects` 上限 | 空；上限 10 条（`RECENT_PROJECTS_MAX`，`settings.rs:591`；`touch_recent_project` 截断） | ch02-projects 写明最近工程存在与共用存储，未写上限 10 |
| B15 | `debug_output` | `false`（关；`settings.rs:570`；菜单接线 `host.rs:33836–33847`） | `01-overview.md:10` 只写菜单有此项，未写默认关 |
| B16 | `audio_output_device` | `None` = 系统默认（`settings.rs:575`；对话框首项恒为“系统默认”，`host.rs:4653–4676`） | `01-overview.md:11` 只写音频设备入口，未写默认系统默认 |
| B17 | `audio_input_device` | `None` = 系统默认（`settings.rs:581`；同上） | 同上 |
| B18 | `scroll_in_play` | `false` = Logic 经典 Catch（`settings.rs:585`；`app.slint:817` 初值 `false`；切换入口 `host.rs:38904–38907`，写回设置文件） | 手册全文（`docs/manual/` 与 LaTeX zh/en 11 章）无任何提及 |
| B19 | `help.lessons` | 空表 = 零进度（`help_state.rs:100`） | 手册只写“教学课程”入口存在（`01-overview.md:48`），未写进度默认 |
| B20 | `help.active_lesson` | `None`（`help_state.rs:101`） | 同上 |
| B21 | 质感 `texture` 默认值 | `Flat`（扁平；`host.rs:33761` 注释写明 `Texture::default() = Flat` 与 `Tokens.texture` 初值同一支；会话内有效、不写设置文件，`app.slint:408–413`） | `01-overview.md:10` 只写“质感（扁平/实体）”两项存在，未写默认扁平 |
| B22 | `layout` 整体（未存布局时不恢复） | `layout: None` = 启动不恢复、界面保持 `.slint` 初值（`settings.rs:551`） | 手册未写“从未存过布局时启动行为” |

注：B1–B13 的数值本身在代码与 .slint 两处一致（另有
`tests/window_layout_state.rs` 对账），缺口只是文档未写；
B16/B17 的“系统默认”在应用内对话框首项可见，但用户手册未写明。

## 5. 可直接立 issue 的条目（建议标题）

1. **手册未说明窗口布局 13 个字段的默认值**（B1–B13）——
   在手册“设置/界面布局”处补一张默认值表（左栏 256 / 矩阵 240 /
   控制室 200 / 底部坞 320 / 轨头 240；显隐：左检查器开、矩阵关、
   底部坞开、控制室关；标签页 检查器；控制台 Tab 0、不最大化；
   无已存几何时不恢复）。证据：`settings.rs:702–728`、
   `ui/app.slint:201–282,614`。
2. **手册未说明最近工程上限 10 条**（B14）——ch02“最近工程与恢复”
   一节补“上限 10 条，超出丢最旧”。证据：`settings.rs:591`。
3. **手册未说明调试输出默认关闭**（B15）——01-overview 设置菜单处
   补“调试输出默认关”。证据：`settings.rs:570`。
4. **手册未说明音频设备默认“系统默认”**（B16/B17）——音频设置一节
   补“未选过设备时用系统默认设备；设备不在场时响亮报错、不静默换
   默认”。证据：`settings.rs:575,581`、`host.rs:4653–4676`。
5. **手册完全未提及跟随模式 Scroll in Play**（B18）——补一节：
   默认关（Logic 经典 Catch）；开后播放头钉中央平滑滚动；切换后写回
   设置文件。证据：`settings.rs:585`、`app.slint:817`、
   `host.rs:38904–38907,4993–4995`。
6. **手册未说明教学课程进度默认值**（B19/B20）——补“未开始的课
   为零进度”。证据：`help_state.rs:100–101`。
7. **手册未说明质感默认扁平**（B21）——01-overview 设置菜单处补
   “质感默认扁平；质感只会话内有效、不写设置文件”。证据：
   `host.rs:33761`、`app.slint:408–413`。

以上 7 条均为文档补齐类，无代码改动需求；本轮未自行立 issue。

## 6. 覆盖与未覆盖

- 查过：`Settings`/`WindowLayout`/`HelpState` 全部字段；
  设置菜单全部入口（语言、质感、调试输出、恢复默认布局、
  音频设备、音源管理、跟随模式开关）；音频设置对话框；
  导出 WAV/分轨/MIDI/诊断包四类对话框的手册默认值断言；
  `docs/manual/` 6 篇全文、`manual-latex/user-guide/zh` 11 章全文、
  en 对应章节抽查、CLI `--help` 文案。
- 未覆盖：LaTeX 手册其余 7 种语言（de/es/fr/ja/ko/pt-BR/ru）逐章
  比对——只抽查了 en 的 ch08/ch10；TUI（`yeban-tui`）的设置面；
  各面板尺寸钳位界在文档中的说法（代码与 .slint 一致，已核对，
  文档未提及，归入 B1–B5 的同一缺口）；MCP 工具面暴露的设置项
  默认值（不在“设置面板”范围内）。
- 默认不能静默：无。全部 35 项均有明确结论；无未处理、未实现、
  不认识或越界情况。
