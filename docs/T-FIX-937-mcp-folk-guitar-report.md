# T-FIX-937 MCP 创作实测报告：8 小节民谣吉他伴奏

<!-- task_id: T-FIX-937 -->

## 1. 结论

只用 MCP 工具完成了 8 小节民谣吉他伴奏创作与 WAV 导出：单会话内 7 次 `tools/call` 全部成功，工程与 WAV 时长对账一致（20.0 秒）。实测发现 4 个可复现缺口，已逐条立项；其中 3 个属于 MCP 接口/错误恢复/音频默认值问题，1 个属于会话作用域文档问题。没有附带代码修复补丁：这些缺口分别触及响应协议、错误恢复模板和渲染增益策略，超出“顺手小修”的安全边界；本报告作为交付证据提交。

## 2. 基线与运行环境

| 项 | 值 |
| :--- | :--- |
| 任务 | T-FIX-937「MCP 创作：用 MCP 做一段 8 小节民谣吉他伴奏并导出」 |
| 代理 | wb-dev-003 |
| 仓库 / 分支 | `yeban` / `tfix937-mcp-folk-guitar` |
| 开工基线 | `bb773031a2ec3806a337a3d91fe3f56e6951a3a1`（`fix(mcp): always emit schema-declared addedNotes in edit_notes receipts`） |
| MCP 服务 | `target/debug/yeban-mcp --stdio`，协议 `2024-11-05`，工具 46 个（分页 5/页） |
| 创作参数 | 4/4、96 BPM、8 小节、`stylePreset:"folk"`、`materialSource:"theory"` |
| 输出 | `/workspace/tfix937_delivery/work/folk8b.yeban`、`/workspace/tfix937_delivery/work/folk8b.master.wav` |

## 3. 完整创作调用统计

最终单会话流程见 `flow_full.py`，原始 JSON-RPC 记录见 `trace.jsonl`（1 次 `initialize` + 7 次 `tools/call`，共 8 条记录）。

| # | tag | 工具 | 关键参数 | 结果 |
| ---: | :--- | :--- | :--- | :--- |
| 1 | `full-create` | `yeban_open_project` | `create:true`、`bpm:96`、`timeSignature:"4/4"`、指定输出路径 | `created=true`、`opened=true` |
| 2 | `full-propose` | `yeban_propose_section` | `folk`、`theory`、8 小节、`includeMelody:true`、`autoMerge:true` | proposal `status=merged`；生成 Melody/Bass/Alto/Soprano 等片段 |
| 3 | `full-add-vocal-track` | `yeban_edit_notes` | `addTrack`：`Vocal Placeholder` / MIDI | 成功 |
| 4 | `full-add-vocal-melody` | `yeban_edit_notes` | `create:true` + 8 条 `add` 音符 op | `created=true`，片段 `noteCount=8` |
| 5 | `full-save` | `yeban_save_project` | 无额外参数 | `saved=true` |
| 6 | `full-render` | `yeban_render_master` | `format:"wav"`、`threads:2`、指定路径 | 960000 frames / 20.0s / 24-bit；`truePeakDbfs=1.7516`、`clippedSamples=206` |
| 7 | `full-query` | `yeban_query_project` | 无额外参数 | section `start_tick=0`、`end_tick=30720`；6 个片段 |

**统计**：`tools/call` 7 次，成功 7 次，失败 0 次；工具频次：`yeban_edit_notes` ×2，`yeban_open_project` / `yeban_propose_section` / `yeban_save_project` / `yeban_render_master` / `yeban_query_project` 各 ×1。

## 4. 参数写错处与错误信息引导评价

探测脚本与错误原始记录：`probe_issues.py`、`trace_param_errors.jsonl`、`trace_addnotes.jsonl`。

| # | 错误参数 | 错误码 / reason | 错误信息是否能引导修正 |
| ---: | :--- | :--- | :--- |
| 1 | `create:true` + `sample:"empty"` | `INVALID_PARAMETER_RANGE` / `createAndSample` | `detail` 明确说二者矛盾，但 `nextStep.arguments` 仍回带 `sample:"empty"`，照做会再错。部分可用。 |
| 2 | `bpm:5` | `INVALID_PARAMETER_RANGE` / `invalidParameterRange` | `detail` 给出合法区间 `20..=999`，但 `nextStep.arguments` 仍为 `bpm:5`。部分可用。 |
| 3 | `create:true` + `ops:[{kind:"addNotes"}]` | `INVALID_PARAMETER_RANGE` / `createRequiresAddOps` | `detail` 与 `supportedKindsWhenCreating` 清楚列出只允许 `add`/`setTrackName`/`setTrackColor`，但 `nextStep.arguments.ops` 仍是 `addNotes`。部分可用。 |
| 4 | 新 stdio 进程直接 `query_project`/`edit_notes` | `NO_ACTIVE_PROJECT` / `noActiveProject` | `nextStep` 正确指向 `yeban_open_project` 并给 `path` 占位，引导有效；缺口在文档未说明会话作用域。可用。 |

## 5. WAV 与谱面对账

- 谱面：4/4、96 BPM、8 小节 ⇒ `8 × 4 × 60 / 96 = 20.0s`。
- WAV：`frames=960000`、`sampleRate=48000` ⇒ `960000 / 48000 = 20.0s`；Python `wave` 复验一致。
- 编码：RIFF / 2 channels / 24-bit / TPDF dither；`bytes=5760694`。
- sha256：`299ad574566947d6b999513ece7f9cca2c0d95618e84464a7ba6dd74f561e92c`。
- 音频质量缺口：`truePeakDbfs=+1.7516`、`clippedSamples=206`，默认导出削波，见 issue `ISS-MX05G64W-8F1E67`。

## 6. 已立 issue 清单

| issue | seq | 优先级 | 标题 |
| :--- | ---: | :--- | :--- |
| `ISS-MX05G3M8-F389B2` | 22152 | normal | MCP tools/call 成功响应把结构化值放在非标准 `data`，`content` 只有字段名摘要 |
| `ISS-MX05G4U6-4401B8` | 22153 | normal | MCP 错误 `nextStep.arguments` 原样回带坏参数，按提示重试会再次失败 |
| `ISS-MX05G64W-8F1E67` | 22154 | high | MCP `render_master` 默认导出削波：truePeak +1.75 dBFS / clippedSamples=206 |
| `ISS-MX05G7HA-1A0D1D` | 22155 | low | MCP stdio 活跃工程状态不跨进程，工具描述需写明会话作用域 |

issue 正文分别见 `/workspace/tfix937_delivery/issue_*.md`，创建回执见 `/workspace/tfix937_delivery/issues_created.json`。

## 7. 证据文件

| 文件 | 说明 |
| :--- | :--- |
| `work/driver.py` | MCP stdio JSON-RPC 驱动，逐行记录 trace |
| `work/flow_full.py` | 最终单会话完整创作流程 |
| `work/trace.jsonl` | 最终 7 次成功 `tools/call` 原始记录 |
| `work/probe_issues.py` | 错误与响应形态探测脚本 |
| `work/trace_param_errors.jsonl` | `createAndSample` / `bpm=5` 原始错误记录 |
| `work/trace_addnotes.jsonl` | `createRequiresAddOps` 原始错误记录 |
| `work/folk8b.yeban` | MCP 创建并保存的工程 |
| `work/folk8b.master.wav` | MCP 导出的 WAV |
| `work/flow2.py`、`flow3.py` | 跨会话 `NO_ACTIVE_PROJECT` 复现流程 |

## 8. 交付判断

无代码修复补丁。原因是 4 个缺口分别要求：重构 MCP 响应协议以补 `structuredContent`、统一错误恢复模板的参数净化、改变默认渲染增益/限幅策略、补充工具描述与文档；这些都不是可安全顺手修的局部改动。已按要求逐条立 issue，并把实测报告、调用统计、错误引导评价、WAV 对账与证据路径完整交付。
