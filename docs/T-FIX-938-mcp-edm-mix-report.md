# T-FIX-938 MCP 创作实测报告：16 小节电子舞曲 + 基础混音

<!-- task_id: T-FIX-938 -->

> **2026-12-07 订正（`T-FIX-2014324`，审计 `T-AUDIT-20261206-490` 后续）**：本文件是 2026-11-30 的实测记录，
> 作为活文档已过期。本次只做七处**事实订正** —— 工具数（`46` → `54`）、`tools/list` 的默认语义、
> 键名（`truePeakDbfs` → `truePeakDbtp`）、混音 op 算术（`23` → `24`）、`propose_section` 的真实参数名、
> 构建前提口径、贡献条数的表述 —— 方法学、issue 判断与结论未动。**原文的错值在对应位置写明**，便于追溯。

## 1. 结论

只用 MCP 工具完成了 16 小节电子舞曲创作：建工程、`propose_section` 生成贝斯/Pad/女高音/旋律骨架、`generate_drum_pattern` 生成 EDM 鼓机 pattern、`edit_notes` 做音量/声像/EQ/混响/母线限制器基础混音、`render_master` 导出 WAV。单会话 8 次 `tools/call` 全部成功，WAV 30.1171875 秒（16 小节 30.0 秒 + 鼓 fill 尾 0.1171875 秒），非静音且逐轨贡献可辨。实测发现 3 个新缺口并逐条立 issue；另复现了 T-FIX-937 已立的 `nextStep.arguments` 回带坏参数问题（引用既有 issue，不重复立单）。

## 2. 基线与前提

| 项 | 值 |
| :--- | :--- |
| 任务 | T-FIX-938「MCP 创作：用 MCP 做一段 16 小节电子舞曲并混音导出」 |
| 代理 | wb-dev-003 |
| 分支 | `tfix938-mcp-edm-mix`，基线 `c59d1ea034a3489d9973d2352a1db58920043be2` |
| 构建前提 | **（2026-12-07 订正）** 原记「默认 cargo 1.93 解析 workspace 失败；`cargo +1.99.0 build …` 成功」—— 本仓 `rust-toolchain.toml` 自 `e3eee8f86`（2026-10-05）起就锁 `channel = "1.99.0"`，在仓库目录里直接 `cargo build` 会由 rustup 自动选 1.99.0；原记没有写运行位置与工具链来源。**该 1.93 归因不可复现**（报告的 `work/` 原件未入库），按纪律不再当事实引用；`ISS-MX05SSXO-40BA7A` 同样缺前提，本行不再据它断言「必须用 1.99 构建」 |
| MCP 工具面 | **54 个工具**（`TOOL_COUNT` = `DOCUMENTED_TOOL_COUNT` 10 + `EXTENSION_TOOL_COUNT` 44，`crates/yeban-mcp/src/tools.rs:129/132/170`）；**默认一次返回全集**，显式 `pageSize` 才分页（每页仍为 5 条；`crates/yeban-mcp/src/dispatch.rs:1147-1148` 与测试 `tools_list_requires_a_valid_token_and_returns_all_tools_by_default`）；`tools/list` 原始记录见 `trace_tools.jsonl`（当时的「46 个工具、10 页 × 5/页」是错的） |
| 音乐参数 | 128 BPM、4/4、16 小节；`progressive_house` 骨架 + `edm` 鼓机风格 |

## 3. 调用统计

最终单会话脚本 `flow_full.py`，原始记录 `trace.jsonl`（1 次 `initialize` + 8 次 `tools/call`）。

| # | tag | 工具 | 关键参数 | 结果 |
| ---: | :--- | :--- | :--- | :--- |
| 1 | `full-open` | `yeban_open_project` | `create:true`、128 BPM、4/4 | `created=true` |
| 2 | `full-propose` | `yeban_propose_section` | **真实参数名**：`sectionName`（必填；原报告未记录其字面取值）、`stylePreset:"progressive_house"`、`materialSource:"theory"`、16 小节、`includeMelody:true`、`voiceSubdivisions:{Bass:4,Soprano:2}`、`autoMerge:true`（`progressive_house`／`theory` 是**取值**，不是参数名；`crates/yeban-mcp/src/domain/mod.rs:4733/4753/4788`） | 21 个 op，Bass/Alto/Soprano/Melody 骨架合并 |
| 3 | `full-drums` | `yeban_generate_drum_pattern` | `style:"edm"`、16 小节、complexity 60、intensity 85、seed 1234、fill true | 新建鼓轨与鼓总线，插入 6 台设备 |
| 4 | `full-query-before-mix` | `yeban_query_project` | 无参数 | 取到 8 条 track 身份（含 Master 与 drum bus） |
| 5 | `full-mix` | `yeban_edit_notes` | **24 条 op**：改名 Pad/Lead 2 条、3 台 InternalInstrument、4 台 EQ、3 台混响、1 台母线限制器、11 条音量/声像（2+3+4+3+1+11 = 24；原写「23 条」是写作时的算术错误，与版本无关） | `autoMerged=true`，插入 11 台设备；1 条非阻断 `ignoredStripDevices` |
| 6 | `full-save` | `yeban_save_project` | 无参数 | `saved=true` |
| 7 | `full-render` | `yeban_render_master` | `format:"wav"`、`targetLufs:-14`、`contributions:true`、`threads:2` | 1445625 frames / 30.1171875s / 24-bit；`truePeakDbtp=-9.7648`、`clippedSamples=0` |
| 8 | `full-query-final` | `yeban_query_project` | 无参数 | 6 个片段（含鼓与旋律骨架） |

**统计**：`tools/call` 8 次，成功 8 次，失败 0 次；工具频次 `yeban_query_project` ×2，其余 6 个工具各 ×1。

## 4. 基础混音明细

- 音量（dB）：Drums -2.0、Drum Bus -1.0、Bass -0.5、Pad -4.0、Soprano -5.0、Lead -2.5。
- 声像（-1 左 .. +1 右）：Drums 0、Bass 0、Pad -0.25、Soprano +0.25、Lead +0.10。
- EQ：Drums / Bass / Pad / Lead 各一台 `InternalEffect`，分别做低频提升、中低频衰减、高频提亮。
- 混响：Pad wet 0.22、Soprano wet 0.18、Lead wet 0.16（Freeverb，size 0.62 / decay 1.8s / damp 0.42）。
- 母线：`InternalEffect` 限制器，threshold -1.0 dB、ceiling -0.3 dB。
- 已知易错：`Drum EQ` 插在鼓轨第 5 槽位，其通道条参数被 `ignoredStripDevices` 忽略（已立 `ISS-MX05SPH6-ADC786`）；其余混音参数经逐轨贡献与渲染读数确认生效。

## 5. 参数写错处与错误信息引导

错误原始记录：`trace_edm_errors.jsonl`。

| 错误参数 | 错误码 / reason | 引导性评价 |
| :--- | :--- | :--- |
| `voiceSubdivisions: 2`（应为对象或改用单数 `voiceSubdivision:2`） | `invalidParamType` | detail 只说“期望 object”，`nextStep` 给空对象 `{}`，能重放但丢了用户意图；未提示兄弟参数。已立 `ISS-MX05SQU7-26A0CE`。 |
| `device.params[].name = "reverb_wett"` | `INVALID_PARAMETER_RANGE` / `unknownEffectParam` | detail 精确建议 `reverb_wet`（编辑距离 1），但 `nextStep.arguments` 仍回带 `reverb_wett`；与 T-FIX-937 的 `ISS-MX05G4U6-4401B8` 同类，引用不重复立单。 |

## 6. WAV 验收与逐轨可辨

- 谱面：16 小节 × 4 拍 × 60 / 128 BPM = **30.0 秒**；鼓 fill 延长 240 tick = 0.1171875 秒 ⇒ 预期尾端 30.1171875 秒。
- WAV：RIFF / 2 channels / 48000 Hz / 24-bit，`frames=1445625` ⇒ **30.1171875 秒**，与谱面 + fill 一致；`sha256=d8c5bda85a9f1f9c65fed24835fb0664ff8d938139541b5397921980631fb7e3`。
- 非静音：Python 24-bit PCM 复验 `peak=0.3202`、`rms=0.1577`，全 30 秒每秒 RMS 稳定在 0.15~0.16，无静音段。
- 无削波：`truePeakDbtp=-9.7648`、`clippedSamples=0`。
- 逐轨可辨：`contributions[]` 给出 **7 条**贡献（deltaPeak/RMS）；本报告点名其中 **5 条**：Bass `-1.44/-7.98 dBFS`、Synth Lead `-3.72/-14.77`、Synth Pad `-12.06/-21.07`、EDM Big Room Drums `-1.78/-21.33`、Soprano `-7.01/-17.55`。**余下 2 条的身份未在留存的记录里列出**（WAV 与 trace 原件未入库，无法复核）⇒ 不作推断、不补名字；各轨电平层次不同；`emptySources.count=0`。

## 7. 新立 issue 清单

| issue | seq | 优先级 | 标题 |
| :--- | ---: | :--- | :--- |
| `ISS-MX05SPH6-ADC786` | 22230 | normal | MCP insertDevice 后槽位通道条参数被忽略但仍写入，缺可执行修正 |
| `ISS-MX05SQU7-26A0CE` | 22231 | low | propose_section 的 voiceSubdivision / voiceSubdivisions 名称近似且类型不同，易错 |
| `ISS-MX05SSXO-40BA7A` | 22232 | normal | cargo 1.93 下 workspace manifest 解析失败，yeban-mcp 需用 1.99 构建 |

另引用 T-FIX-937 既有 issue `ISS-MX05G4U6-4401B8`：`nextStep.arguments` 回带坏参数。

## 8. 证据文件

| 文件 | 说明 |
| :--- | :--- |
| `work/driver.py` | MCP stdio JSON-RPC 驱动（复用 T-FIX-937） |
| `work/tools.json` / `trace_tools.jsonl` | 54 工具清单与分页记录（默认一次返回全集，显式 `pageSize` 才分页；原记「46 工具、10 页」是错的） |
| `work/probe_edm.py` / `trace_probe.jsonl` | 骨架 + 鼓机探测与查询结构 |
| `work/probe_errors.py` / `trace_edm_errors.jsonl` | 两类参数易错点原始记录 |
| `work/flow_full.py` / `trace.jsonl` | 最终单会话 8 次成功调用 |
| `work/edm16.yeban` | MCP 创建并保存的工程 |
| `work/edm16.master.wav` | MCP 导出的 WAV |

⚠ 交付口径更正（ISS-MX2EZ43J-A91AE5）：上表 `work/edm16.yeban` 与 `work/trace.jsonl` 是本地工作路径，未随 hub submission `sub-wb-dev-003-9e8fc1d9153ade81` 入库（其 refs 仅 0001 patch、RECEIPT.md、报告 md 与 `edm16.master.wav`）。此处仅作证据路径记录，不代表已交付原件。

## 9. 交付判断

无代码修复补丁。3 个新缺口分别涉及混音设备落点规则、工具参数命名与构建工具链约束，均超出本单“顺手小修”的安全边界；已逐条立 issue，并以本报告 + WAV + 证据路径（§8 的本地 `work/` 路径）作为交付内容；工程与 trace 原件未入库，不计入交付物。
