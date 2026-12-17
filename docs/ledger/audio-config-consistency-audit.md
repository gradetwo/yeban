# 音频引擎采样率／缓冲区／设备选择：配置参数与 docs 一致性审计（T-FIX-1571）

> **复核状态（2026-12-17，基线 `3b2d63a1b`）**：D01–D12 中九条已修；本轮闭合 D01/D02/D05（D01 由 mega478/mega482 修复读数与文案；D05 由 mega475/mega480 改写 ch11 入口；D02 由本单 T-FIX-2020146 更新架构 §3.5 现行缓冲口径），余项以审计 T-AUDIT-20261215-R1744-2 及现行台账/手册为准；已修条目勿重报。历史复核：2026-12-15 闭合 D03（T-FIX-2019768），基线 `a4f0af8a8`/`4560a4a37` 的旧读数保留在正文历史证据中。

- **审计基线**：`495f9102a9b147e8a13491ba856740e61cd60730`（`main`）
- **审计方式**：`git show <base>:<path>` ＋ `grep -n` 逐参数定位；只读代码、只读文档，**不编译、不改代码**
- **覆盖文档**：`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md`、`docs/adr/ADR-0049-*`、`docs/cli-reference.md`、`docs/tool-availability.md`、`docs/ledger/{audio-latency-notes,app-mixer-notes,engine-rt-notes}.md`、`docs/manual-latex/user-guide/en/chapters/{ch02,ch05,ch08,ch11}`、`docs/manual-latex/mixing/en/chapters/09-bus-mastering.tex`
- **行号口径**：下文 `file:line` 均指基线提交，不指当前工作树。

## 0. 结论摘要

参数**定义侧**是自洽的：采样率、块长、位深、声相律都只有一个事实源 `project.audio_config`，枚举、默认值、引擎投影、JSON 整数契约都能逐条对上。

问题集中在**文档与界面如何描述"可配置性"**：

| 编号 | 级别 | 一句话 |
| --- | --- | --- |
| D01 | **P1（已闭合）** | 历史审计（基线 `495f9102a`）：传输栏 `BUFFER` 格与无障碍标签声称"点击热切换…0ms 即时生效"，实现只改显示值不触碰引擎。**闭合证据**：mega478（`14417b1a7`）启动/打开工程同步真实生效读数，mega482（`0940c8522`）把文案改回"保存设置并重开设备"事实口径；现行改档走异步重开并失败回退 |
| D02 | **P1（已闭合，本单 T-FIX-2020146）** | 历史审计：架构 §3.5 以 "64 Samples Buffer" 为默认基线且只写"设置中切换"到 128。**闭合证据**：本单更新架构 §3.5，明确 64 帧表只是 5.5ms 设计预算锚点、工程默认 256（五档 64..1024）、处理量子 128、设置六档含 2048、异步重开设备与 WASAPI 固定 20ms 例外 |
| D03 | **P2（已闭合）** | 架构 `YebanProjectV1` 结构体曾列顶层 `pub pan_law`；现架构 `:334` 已声明顶层无此字段（唯一来源 `audio_config.pan_law`），判据引用保留见下 |
| D04 | **P2** | 架构 §10.2 称实时输入／输出端用 `rubato` 做重采样；实时腿无 `rubato` 依赖，用的是自研多相窗化 sinc；`rubato` 只在离线解码／渲染 |
| D05 | **P2（已闭合）** | 历史审计：用户指南 ch11 曾让用户"先查设备缓冲设置"而产品无此项。**闭合证据**：mega475（`70b9ab2e`）与 mega480（`339f082de`）把九语 ch11 改为现行设置→音频缓冲档位/走带栏溢出菜单入口、六档与失败回退口径；现状见 ch11 缓冲段 |
| D06 | **P2** | 用户指南只写"工程采样率（Hz）"，未写允许的 5 档；也未写导出／MCP 省略时的回落规则 |
| D07 | **P2** | `project.audio_config.bit_depth` 默认 32f 且只用于状态栏显示；导出位深默认 24 且与工程位深互不影响 —— 两个"位深"无任何文档说明 |
| D08 | **P2** | 设备选择（设置 → 音频；按显示名精确匹配；不在场响亮报错不静默回退）已实现，但 docs 与用户指南没有一节描述 |
| D09 | **P3** | 7 个导出修饰开关（`--wav-sample-rate` 等）只存在于 `--help`；`cli-reference` 把导出族推给 `tool-availability`，后者只登记主开关 |
| D10 | **P3** | 混音手册第 9 章称响度归一化只支持 44.1/48/88.2/96 kHz；K 加权系数实际支持 192 kHz |
| D11 | **P3** | ADR-0049 引用的 `device.rs:341-346` 已漂移到 `:557-586`（文件也从 1k 行量级涨到 3.5k 行） |
| D12 | **P3** | `cli.rs:6193` 注释仍称"2048 预滚一套机制在仓库里一处都不存在"；引擎 `mixer.rs:622` 已有 `AUDITION_PREROLL_SAMPLES = 2048` 且已接线 |

**D01／D02／D05 已于 2026-12-17 全部闭合**（历史证据保留在各节，现行口径以 `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3.5、九语用户指南 ch11 与 `docs/ledger/feature-alignment.md` 走带行为准）；不得再把这一组当作未处理项重复上报。

## 1. 参数事实表（代码为准）

| 参数 | 唯一来源／定义 | 取值 | 默认 | 消费点 | 文档现状 |
| --- | --- | --- | --- | --- | --- |
| `audio_config.sample_rate` | `yeban-model/src/project.rs:141`（枚举）、`:166-175`（Hz 臂） | `{44100,48000,88200,96000,192000}`，JSON **整数** | `48000`（`project.rs:185-190`） | 设备投影 `yeban-engine/src/device.rs:555-562`；快照 `snapshot.rs:611`、投影 `:841` | 用户指南 ch02 只写"Hz"；架构无枚举；ADR-0049 记为只读 |
| `audio_config.block_size` | `project.rs:207` | `{64,128,256,512,1024}`，JSON 整数 | `256`（`project.rs:252-257`） | 设备 `BufferSize::Fixed` 请求经 `device.rs:558` 投影；快照块长 `snapshot.rs:616`；设置覆盖六档 `AUDIO_BUFFER_SIZE_OPTIONS`（含 2048，`settings.rs`），优先于工程值 | 架构 §3.5 已更新现行五档/默认 256/量子 128/设置六档/WASAPI 例外（本单 T-FIX-2020146）；九语 ch11 已登记六档与失败回退 |
| 处理量子（不是设备缓冲） | `yeban-engine/src/block.rs:4` | 固定 `128` | 编译期常量 | 所有弹道／平滑／PDC 的量化分母 | **唯一写对的地方**是架构 `:1025` HD-28 行 |
| `audio_config.bit_depth` | `project.rs:111-119` | `Int16 / Int24 / Float32` | `Float32` | **仅状态栏显示** `yeban-app/src/bridge.rs:6586-6619` | docs 顶层零描述；用户指南只写导出默认 24 |
| `audio_config.pan_law` | `project.rs:123-136`（枚举）、`:281`（字段） | `Linear / -3 / -4.5 / -6 dB` | `ConstantPowerMinus3dB` | 快照 `snapshot.rs:641`、投影 `:945` | 架构已声明顶层无此字段（`:334`，D03 已闭合） |
| 声道数 | `device.rs:536`、投影 `:559` | 请求 2；协商可分两步接受设备通道数 | 2 | `EngineConfig::from_project` | 无文档 |
| 采样格式 | `device.rs:577`、`NegotiatedConfig.sample_format` | 仅 `F32` | — | 协商 | `docs/ledger/audio-latency-notes.md:81` 有，但非规范文档 |
| 共享模式 | `device.rs:518-531` | `Shared / PreferExclusive / RequireExclusive` | `Shared` | 协商结果恒 `Shared`；`RequireExclusive` 恒报错 | 用户手册 ch11 已覆盖（九语后端边界／无独占开关／协商恒共享）；架构／ADR 级 `ShareMode` 语义规范仍缺 |
| 输出／输入设备选择 | `yeban-app/src/settings.rs:438,440`（`audio_output_device`／`audio_input_device`） | 设备显示名；`None` = 系统默认 | `None` | `engine_host.rs:2731` `open_device_on`；录音 `record_device.rs:233-238` | 无规范文档；面板 `ui/dialogs/audio_settings_dialog.slint` 只读状态 |
| 导出采样率／位深 | 对话框 `host/project_io.rs:7889-7892`；CLI `cli.rs:402-406` | 采样率限工程率或 `auto`；位深 `16/24/32f` | `auto`／`24` | `export_wav.rs:283`、`:297` 起 `resolve` | 用户指南 ch08 写了 auto 与 24；CLI 修饰符已登记（D09 已修） |

## 2. 逐条证据与影响

### D01（P1，已闭合）`BUFFER` 热切换是只改显示的假切换

**闭合证据（2026-12-17 复核，基线 `3b2d63a1b`）**：模型默认与五档块长保持 `project.rs`（64..1024，默认 256）；设置覆盖六档含 2048（`settings.rs` 的 `AUDIO_BUFFER_SIZE_OPTIONS`）。启动/打开工程读数同步由 T-FIX-2020138（mega478，`14417b1a7`）修复，假热切换文案由 T-FIX-2020140（mega482，`0940c8522`）改为“保存设置并重开设备、设备接受固定缓冲才生效”的事实口径，实际改档在 `crates/yeban-app/src/host/tracks_mixer.rs` 保存设置并异步重开设备、失败回退三处；测试判据 `crates/yeban-app/tests/t2020140_buffer_copy_truth.rs` 钉住旧“热切换实时生效/点击热切换”文案不得复现。以下为审计基线历史证据。

**界面声明**

- `ui/transport_bar.slint:609`：`buffer-samples: 128`；`:1325-1328`、`:1360-1362`、`:1464-1466` 三处循环：`64 → 128 → 512 → 2048 → 64`。
- `src/elements.rs:411`：无障碍标签"音频缓冲区延迟: 点击热切换 (64/128/512/2048 smp)"。
- `src/host.rs:33980-33995`：回调只做 `set_buffer_samples`、按 64/128/512 改 `dsp_cpu_percent`、弹 `"[音频] 已无损热切换 Buffer 为 {samples} smp (0ms 即时生效，无需重载插件)"`。

**代码事实**

- 回调体内**没有** `EngineConfig`／`audio_config`／`open_device`／快照任何一处写操作（`git grep -n "hot_swap_buffer_size" crates/` 只有该注册点与两条 UI 测试）。
- 模型枚举不含 2048（`project.rs:275`），引擎上限 1024（`block.rs:32`）；界面却把 2048 作为可达值。
- `app.slint:256` 的初值是 128，`transport_bar.slint:609` 也是 128，但模型默认 256 —— 默认帧显示的数就不是工程声明值。

**影响**：用户点一下会看到"已无损热切换／0ms 即时生效"，并看到 DSP 百分比变化，但延迟与 XRun 风险一位没变。这是可复现的用户可见误导，且无障碍标签把它当成事实播报。

### D02（P1，已闭合，本单 T-FIX-2020146）架构 §3.5 的缓冲基线与"设置中切换"不存在

**闭合证据（2026-12-17，基线 `3b2d63a1b`）**：本单更新 `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3.5，把 5.5ms/64 帧表明确标为设计预算锚点而非现行默认，并补现行口径：工程 `BlockSize::ALL` 五档 64/128/256/512/1024、默认 256（`crates/yeban-model/src/project.rs`）；处理量子固定 128（`crates/yeban-engine/src/block.rs:4`）；设置/走带栏六档 64/128/256/512/1024/2048（`crates/yeban-app/src/settings.rs:23`）；改档异步重开设备+失败回退（`crates/yeban-app/src/host/tracks_mixer.rs`）；Windows WASAPI 固定 20ms 流缓冲例外（`crates/yeban-engine/src/device/wasapi_output.rs`）。九语 ch11 已登记同一口径。以下为审计基线历史证据。

**文档原话**

- `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:404`：`### 3.5 专业监听延迟预算分解表 (@48kHz, 64 Samples Buffer)`
- `:416`：`将缓冲提升至 128 采样点…用户可在设置中切换。`

**代码事实**

- 模型默认 `256`（`project.rs:325-329`）；引擎 `EngineConfig::default()` 的 `block_frames = 128`（`device.rs:571-573`），且 `DEFAULT_BLOCK_FRAMES = 128`（`block.rs:25`）。
- 设置存储只有语言／布局／最近工程／帮助／调试输出／输出设备／输入设备／`scroll_in_play`（`settings.rs:549-590`）——**没有缓冲区键**。
- 音频面板只读：设备清单＋状态行（名义缓冲毫秒数）＋测试音＋输入电平，无缓冲选择器（`ui/dialogs/audio_settings_dialog.slint:1-20`）。
- 唯一与"缓冲"相关的交互就是 D01 的假热切换。

**影响**：架构读者会以为出厂 64 帧、可升 128；实际默认 256、量子 128、不可调。延迟预算表的数字因此不可用于产品验收。

### D03（P2，已闭合）架构结构体残留顶层 `pan_law`

**原文档问题**：`YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` 曾在 `YebanProjectV1` 里写顶层 `pub pan_law: PanLaw`。

**闭合证据（2026-12-15 复核，基线 `4560a4a37`）**：架构 `:334` 现明写"pan_law 位于 audio_config 内，顶层无此字段"；代码侧枚举 `project.rs:123-136`、字段 `project.rs:281`（`ProjectAudioConfig` 内），`YebanProjectV1` 只在 `audio_config` 内持有。原判据引用保留：审计时 `project.rs:3279-3281` 断言"顶层不得有第二份 pan_law"（该行号为审计基线口径）。

**影响（历史）**：按旧架构写解析器／迁移工具的人会去读顶层 `pan_law`，拿到 `null` 后误判"旧工程缺字段"；也违反 `[MODEL-AST-002]` 的唯一来源约定。

### D04（P2）实时重采样不是 `rubato`，且采样率范围写窄了

**文档**：`YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:760`：`当用户声卡工作在 44.1kHz / 96kHz 而工程设定为 48kHz 时，系统通过 rubato 库在输入输出端自动激活高精多相重采样滤波`。

**代码**

- `crates/yeban-engine/Cargo.toml` 无 `rubato` 依赖；实时腿是自研 `resample::RateConverter`（`crates/yeban-engine/src/resample.rs:1-30`：多相窗化 sinc、Blackman 窗、精确有理步长、回调零分配）。
- `rubato` 只在 `yeban-decode`（离线解码，`crates/yeban-decode/Cargo.toml:48-50`）与 MCP 离线渲染路径。
- 协商第 3 步对**任意**设备标准率生效（`device.rs:1125-1150`），不是只处理 44.1/96；规范枚举有 5 档（含 88.2/192）。

**影响**：排障时按文档去 `yeban-engine` 找 rubato 会找不到；也会误以为 88.2/192 工程不走实时转换。

### D05（P2，已闭合）用户指南指向不存在的"设备缓冲设置"

**闭合证据（2026-12-17 复核，基线 `3b2d63a1b`）**：mega475（`70b9ab2e`，九语 ch11 缓冲入口订正）与 mega480（`339f082de`）已替换旧句；现行九语 ch11 明确缓冲选择在「设置 → 音频」与走带栏溢出菜单「缓冲区：N smp」行，六档循环、保存设置并重开设备、失败回退三处、2048 设置 vs 1024 工程上限与 Windows WASAPI 20ms 例外。以下为审计基线历史证据。

**文档**：`docs/manual-latex/user-guide/en/chapters/ch11-troubleshooting.tex:47-49`：`for latency-sensitive work, check the device buffer settings first rather than hunting for interface switches.`

**代码**：无此设置（见 D02）。用户能找到的只有传输栏 `BUFFER` 格（假热切换）与音频面板的只读状态行。

**影响**：这是把用户直接导向 D01 的那一格——两个缺陷叠成一个闭环：文档让你去调，界面说调好了，实际没调。

### D06（P2）采样率取值范围与回落规则未文档化

**文档**：`user-guide/en/chapters/ch02-projects.tex:135` 只写 `Sample rate: the project's audio sample rate (Hz)`，未给 5 档；`ch08-export-sharing.tex:28` 只写 `defaults to the project's (shown as auto)`。

**代码**：新工程下拉取自 `SampleRate::ALL`（`host.rs:14042`、`:14300`）；导出对话框与 CLI 都只接受这 5 档（`host.rs:15052-15062`、`cli.rs:2730-2740`）；MCP `render_master.sampleRate` 省略时回落工程率、显式不同则离线重采样（`domain/mod.rs:6193`、`domain/render.rs:2054-2074`）。

**影响**：用户输入 48000 以外的值（如 32000）会得到"不被接受"，但文档没说过边界；AI 侧也不知道"省略 sampleRate = 工程率"。

### D07（P2）两个"位深"默认值不同且无说明

**代码**：工程 `bit_depth` 默认 `Float32`（`project.rs:176-181`），但只用于状态栏显示（`bridge.rs:4595-4629`，消费点仅此一处）；导出默认 `Int24`（`export_wav.rs:210`、`:262`），CLI 默认 24（`cli.rs:554`）。

**文档**：docs 顶层对 `bit_depth` 零描述；用户指南 ch08 只写导出 "24 by default"。

**影响**：状态栏显示 "32f"、导出得到 24-bit，用户会以为是 bug；实现者也可能误以为工程位深会决定导出位深。这是**命名与语义未文档化**，不是代码错误。

### D08（P2）设备选择已实现但未文档化

**代码**：`settings.rs:571-578` 两个键；`host.rs:7921` 按名开设备；名字精确匹配、不在场报 `NamedOutputDeviceUnavailable` 且**不静默回退默认**（`device.rs:923-940`）；面板含输出／输入选择、刷新、测试音、输入电平（`audio_settings_dialog.slint`）。

**文档**：docs 顶层无"设备选择"章节；用户指南 ch11 只说"check the system output device"（系统层），ch05 只说录音面板有输入设备选择。

**影响**：用户不知道应用内能选设备、也不知道"设备拔掉后不会偷偷换默认"这一安全语义；支持成本转移给排障。

### D09（P3）CLI 导出修饰符只存在于 `--help`

**代码**：`--wav-sample-rate`（`cli.rs:557-559`、`:1930`）、`--wav-bit-depth`（`:554`、`:1922`）、`--wav-seconds`（`:560`）、`--wav-frames`（`:565`）、`--wav-limiter`（`:1950`）、`--loudness-target`（`:1967`）、`--true-peak-ceiling`（`:1974`）。

**文档**：`cli-reference.md:4` 明确"导出 / 保存 / MCP 那几族见 tool-availability 与 --help"；`tool-availability.md:115` 只登记 `--export-wav` 主开关，未列任何修饰符。

**影响**：脚本作者只能靠 `--help` 发现参数；`--wav-frames` 与 `--wav-seconds` 互斥、`auto` 回落工程率等契约没有稳定文档面。

### D10（P3）混音手册把响度支持率写窄

**文档**：`docs/manual-latex/mixing/en/chapters/09-bus-mastering.tex:201`：`Loudness normalization is available only at 44.1/48/88.2/96 kHz; other sample rates fail…`

**代码**：K 加权系数表含 192 kHz（`crates/yeban-dsp/src/loudness.rs:92`），测试同样列 192（`loudness_true_peak.rs:86`）；MCP 校验也把 192 列为合法（`crates/yeban-mcp/verify/render_pure.rs:412`）。

**影响**：192 kHz 工程被文档劝退；实际能力被低报。

### D11（P3）ADR-0049 行号漂移

`docs/adr/ADR-0049-project-field-write-reachability.md:55`、`:119` 引用 `crates/yeban-engine/src/device.rs:341-346` 作为 `audio_config` 投影点；基线实际在 `:557-586`（`EngineConfig` 与 `from_project`）。ADR 的**结论**（只读、改它是流重配置）仍成立。

### D12（P3）预滚注释与实现相反

`crates/yeban-app/src/cli.rs:6193` 仍写"2048 采样预滚，这套机制在仓库里一处都不存在"；`crates/yeban-engine/src/mixer.rs:622` 已有 `AUDITION_PREROLL_SAMPLES: usize = 2048`，且 `host.rs:22355` 记录 2026-11-28 已接线（T-FIX-259）。属代码注释债，但会让下一位审计者重复得出"不存在"的错误结论。

## 3. 可立线 Issue 规格

> 下列每条都可直接作为 backlog 条目；"非目标"一栏用于防止顺手扩大范围。优先级按"用户可见误导 > 开发者误导 > 文档债"排序。

### ISSUE-AUD-01（P1）让 `BUFFER` 格说真话：接真热切换，或降级为只读

- **背景**：D01。界面／无障碍／吐司三处声称无损热切换，实现只改显示。
- **范围**：`ui/transport_bar.slint`、`ui/app.slint`、`src/elements.rs`、`src/host.rs` 的 `on_hot_swap_buffer_size`。
- **二选一验收**：
  - A（真接）：回调走 `EngineHost::reconfigure_block_size`（需新增）→ 更新 `project.audio_config.block_size` → 重开设备腿；失败时回滚显示并吐司报错；判据证明 `engine_negotiated().buffer_size` 随点击变化。
  - B（降级）：删除 2048，控件改为只读状态（显示当前协商缓冲帧数），吐司与无障碍文案改为"只读：当前缓冲 N 帧"；判据 `git grep` 无"热切换""0ms 即时生效"字样。
- **非目标**：不实现采样率热切换；不改 PDC 预算。

### ISSUE-AUD-02（P1）修架构 §3.5：区分"设计目标"、"出厂默认"、"可配置性"

- **背景**：D02。64 帧基线／128 备选／"设置中切换"三者都与产品不符。
- **范围**：`YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:404-416`。
- **验收**：表格标题改为明确的假设（如 "设计目标示例 @48 kHz / 64 帧，非出厂默认"）；正文补一行事实：出厂 `block_size = 256`（模型）、处理量子固定 128、"当前 GUI/设置不提供缓冲切换"；删除"用户可在设置中切换"或改为"（未实现，见 ISSUE-AUD-01）"。
- **非目标**：不改延迟预算数字本身。

### ISSUE-AUD-03（P2）删掉架构结构体里的顶层 `pan_law`

- **背景**：D03。
- **范围**：`YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:296-312`。
- **验收**：`YebanProjectV1` 代码块不再含顶层 `pan_law`；在 `audio_config` 行注明"采样率／块长／位深／声相律唯一来源"；与 `project.rs:3279` 判据一致。
- **非目标**：不动 `ProjectAudioConfig` 定义。

### ISSUE-AUD-04（P2）更正实时重采样的归属与支持范围

- **背景**：D04。
- **范围**：架构 `:759-760`（ARCH-DSP-002）。
- **验收**：改为"实时腿：引擎自研多相窗化 sinc（`yeban-engine/src/resample.rs`），设备率 ≠ 工程率时启用；离线解码／渲染：`rubato`（`yeban-decode`）"；示例覆盖 44.1/48/88.2/96/192，并说明"设备给不了请求率时按设备标准率开流 + 转换"（`device.rs` 协商第 3 步）。
- **非目标**：不改实现。

### ISSUE-AUD-05（P2）用户指南排障章不要再指向不存在的缓冲设置

- **背景**：D05。
- **范围**：`user-guide/en/chapters/ch11-troubleshooting.tex:47-49`（及对应 zh 版）。
- **验收**：改为"查看 设置 → 音频 的状态行（名义缓冲毫秒数）；缓冲不可在应用内调整（见 ISSUE-AUD-01）"；若 ISSUE-AUD-01 选 A 实装，再改为指向真实控件。
- **非目标**：不新增排障条目。

### ISSUE-AUD-06（P2）补全采样率／块长的取值范围与回落规则

- **背景**：D06。
- **范围**：`user-guide/en/chapters/ch02-projects.tex:128-136`、`ch08-export-sharing.tex:28`；`tool-availability.md` 的 `--export-wav` 行。
- **验收**：列出 `{44100,48000,88200,96000,192000}` 与默认 48000；写清导出 `auto` = 工程率、显式值必须在上表内；写清 MCP `render_master.sampleRate` 省略 = 工程率、不同 = 离线重采样。
- **非目标**：不写缓冲（另条）。

### ISSUE-AUD-07（P2）说明两个"位深"的分工

- **背景**：D07。
- **范围**：`user-guide/en/chapters/ch08-export-sharing.tex` 与（新增）工程设置小节；架构 `audio_config` 注释。
- **验收**：明确 `project.audio_config.bit_depth` 目前仅用于状态栏显示（默认 32f），导出位深独立（默认 24，对话框/CLI 可选 16/24/32f，互不影响）；若未来让工程位深驱动导出，另立实现票。
- **非目标**：不改默认值。

### ISSUE-AUD-08（P2）为设备选择写一节用户文档

- **背景**：D08。
- **范围**：`user-guide/en/chapters/ch05-recording-audio.tex` 或新增 "Audio Settings" 小节；`docs/` 架构侧一句指向。
- **验收**：写清入口（菜单 音频... / 设置 → 音频）、可分别选输出与输入、"系统默认"语义、设备不在场时的点名报错与"不静默回退"、测试音与输入电平只在面板打开时有效。
- **非目标**：不写缓冲控件（不存在）。

### ISSUE-AUD-09（P3）把 7 个导出修饰符写进 `tool-availability` 或 `cli-reference`

- **背景**：D09。
- **范围**：`docs/tool-availability.md` 的 `--export-wav` 行附近，或 `cli-reference.md` 新增"导出修饰族"。
- **验收**：逐条列 `--wav-sample-rate`（5 档或 auto=工程率）、`--wav-bit-depth`（16/24/32f，默认 24）、`--wav-seconds`／`--wav-frames`（互斥、正数）、`--wav-limiter`、`--loudness-target`、`--true-peak-ceiling`，并注明"只修饰 `--export-wav`"。
- **非目标**：不复述 `--help` 全文。

### ISSUE-AUD-10（P3）修正手册的响度支持率与 ADR 行号、预滚注释

- **背景**：D10／D11／D12，三条同类文档债，可合一票。
- **范围**：`mixing/en/chapters/09-bus-mastering.tex:201`（及 de/zh 译本）、`ADR-0049:55,119`、`cli.rs:6193`。
- **验收**：手册改为"44.1/48/88.2/96/192 kHz"；ADR 引用改为函数名而非行号（`EngineConfig::from_project`）；`cli.rs` 注释改为"预滚已在 `mixer.rs` 实现并接线（T-FIX-259）"。
- **非目标**：不改代码逻辑。

## 4. 审计确认"文档正确"的部分（避免误伤）

- **HD-28**（架构 `:805`）：处理量子 128 与设备缓冲 `audio_config.block_size` 的区分正确，且与 `block.rs:25`、`rt.rs` 的 `quanta_per_second` 判据一致。建议把这一行提升为正式小节（当前埋在"典型缺陷"表里，最该被读到的人最容易漏）。
- **2048 采样预滚**（架构 `:36`、`:392`）：与 `mixer.rs:622` 一致；`audition_preroll_frames` 还按采样率放大（`:662-664`）。
- **"48 kHz by default"**（用户指南 ch05/ch11）：与 `SampleRate::default()` 一致。
- **导出 `auto`**（用户指南 ch08）：与 `export_wav.rs:224` 一致。
- **设备不在场不静默回退**（`device.rs:923-940`）：实现与 ADR/设置注释的自述一致，只是没有用户文档。
- **响度 5 档**（`loudness.rs:92`）：代码正确，错的是手册（D10）。

## 5. 待中枢裁决（"有疑问响亮回报"）

1. **审计基线 vs 交付分支**：本报告审的是 `main@495f9102a`，但本节点交付分支是 `line/incoming-doc-assemble-all`（base `ef970a34`）。报告作为 `docs/ledger/` 文档提交在该分支是否可接受？若必须落 `main`，请管理侧转投／改基线。
2. **P1 处置节奏（已办）**：D01／D02／D05 均已闭合（D01：mega478 `14417b1a7` + mega482 `0940c8522`；D02：本单 T-FIX-2020146 更新架构 §3.5；D05：mega475 `70b9ab2e` + mega480 `339f082de` 更新九语 ch11）。不再作为待裁决项。

## 6. 复现用核对命令（只读）

```bash
git show 495f9102a:crates/yeban-model/src/project.rs | sed -n '172,360p'
git show 495f9102a:crates/yeban-engine/src/block.rs | sed -n '20,35p'
git show 495f9102a:crates/yeban-engine/src/device.rs | sed -n '542,600p;1125,1150p;1235,1265p'
git show 495f9102a:crates/yeban-app/src/host.rs | sed -n '33980,34000p;15047,15082p'
git show 495f9102a:crates/yeban-app/src/settings.rs | sed -n '544,580p'
git show 495f9102a:crates/yeban-model/src/project.rs | sed -n '3270,3288p'
git show 495f9102a:docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md | sed -n '296,312p;404,417p;755,762p;803,807p'
git show 495f9102a:docs/adr/ADR-0049-project-field-write-reachability.md | sed -n '47,60p'
```
