# 夜半 (Yeban) 文档索引

本目录同时住着四类文档，读之前先分清它们的**效力等级**，否则会拿参考材料当硬规范用。

## 1. Normative —— 权威实现基准（不可协商）

| 文档 | 内容 | 版本 |
| :--- | :--- | :--- |
| [YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md](./YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md) | 线程拓扑、960 PPQ 数据模型、实时音频红线、PDC、`.yeban` 容器与锁、Ops Log / Commit DAG、双 MCP 拓扑。**桌面 UI/UX 规范不在此文件内**（2026-10-07 去重）：文末只保留指向 §2 那份唯一正文的指针 | `v1.0.0-rev2` |
| [YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md](./YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md) | 六阶段里程碑、9 个 Spike、`ROAD-*` 能力切片、`MUST-GATE-001..015`、`BASELINE-001..006`、`RSK-01..38` | `v1.0.0-rev2` |
| [YEBAN_INDUSTRY_BENCHMARK_AND_OPEN_SOURCE_STUDY.md](./YEBAN_INDUSTRY_BENCHMARK_AND_OPEN_SOURCE_STUDY.md) | 竞品解构、框架选型论证、Rust 音频生态盘点、许可矩阵 | `v1.0.0-rev2` |

`README.md`（仓库根）与 `AGENTS.md` 是**派生的执行契约**：README 给人类看，AGENTS.md 给 AI Agent 看。

## 2. Advisory / Reference —— 建议与参考（非绑定）

| 文档 | 内容 | 版本 |
| :--- | :--- | :--- |
| [YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md](./YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md) | 网格几何、Session/Arrangement 双视图、钢琴卷帘、快捷键与无障碍、无头视觉回归、`UI-*` 需求族。**2026-10-06 负责人裁决：自 Normative 降级为建议与参考；正文原样保留，但不再绑定**。**2026-10-07 负责人裁决「规范保留独立那份」：本文件是该规范的唯一正文**；架构文档 `YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` 里原先的内嵌副本已去重为指向本文件的指针（见该文件的「附：桌面 UI/UX 布局与交互重构设计规范（已去重）」一节） | `v1.0.0-rev2` |

## 3. 操作手册 —— 我们怎么干活

| 文档 | 回答什么问题 |
| :--- | :--- |
| [DEV_WORKFLOW.md](./DEV_WORKFLOW.md) | 一条工作线怎么开、怎么建 worktree、本机能跑什么不能跑什么、怎么才算"完成" |
| [HANDOFF_20261221_batch26-36.md](./HANDOFF_20261221_batch26-36.md) | 2026-12-21 夜间黑盒测试修复交接文档：batch26–36 已完成项与剩余问题清单 |
| [CI_CD.md](./CI_CD.md) | GitHub Actions 有哪些 workflow、何时触发、需要哪些 secret、判决怎么读回来 |
| [asset-resolution.md](./asset-resolution.md) | SFZ 采样资源解析规则：`sample=` 相对路径与 `default_path`、`#include` 沙箱、解码与失败记账、渲染时容器池优先于磁盘的候选顺序（逐条带代码出处） |
| [tool-availability.md](./tool-availability.md) | MCP 工具可用性：形态 A／B 的差异、`yeban-app` 的 feature 门控表、两个依赖宿主 provider 的工具与 `providerUnavailable` 契约、CLI 导出开关与 MCP 工具的对应表 |
| [cli-reference.md](./cli-reference.md) | **CLI 非导出族**开关的参考：采样切片（`--slice-audio` 族）、样本编辑（`--edit-samples` 族）、旧工程迁移、整曲概览口径、渲染线程、分轨选轨、采样器装载（`--track-sampler` / `--sampler-track` 族）、硬件 MIDI 输入（`--midi-in` 族）；含退出码与组合规则 |
| [UX-错误与提醒设计原则.md](./UX-错误与提醒设计原则.md) | 所有面向用户的报错 / 警告 / 提醒 / 状态行的**评审依据**：报错本身不产生价值，让用户点一下把问题解决掉才产生价值；新增一条提示时逐条对照（§1 必须给出「下一步动作」，§4 不许静默） |
| [DEAD-SLINT-FILES.md](./DEAD-SLINT-FILES.md) | 已死 `.slint` 文件清单与替换表：照着文档改 UI 前先查这里，避免改到不渲染的文件；含活树对应文件与陈旧引用口径 |
| [app-i18n-notes.md](./app-i18n-notes.md) | 九语 i18n 的设计与实施记录：语言清单、单一词表按中文原文精确匹配、运行时切换与持久化优先级；入口只剩系统主菜单「设置 → 语言」一处，走带栏入口已撤销 |
| [SFZ_SAMPLE_ACQUISITION.md](./SFZ_SAMPLE_ACQUISITION.md) | SFZ 采样**外取**一步到位：登记式素材清单（`repo` + `pin` / `archive.url` + `sha256`）怎么拉、怎么校验、缺件时 `optional=true` 门禁不因缺文件报错 |
| [skeuo-bitwig-palette-20261117.md](./skeuo-bitwig-palette-20261117.md) | 拟物主题对 Bitwig 色板的采样、映射、对比度复核与透叠清点记录（`line/ui-skeuo-palette`） |
| [./skills/yeban-dev-workflow/SKILL.md](./skills/yeban-dev-workflow/SKILL.md) | 十条用血换来的规则（测量优先、判据必须先能变红、绝不管道化门禁……） |
| [./skills/song-arrangement/SKILL.md](./skills/song-arrangement/SKILL.md) | 编曲方法论：先定角色、再定音区、最后写音符；改风格走参考学习法，写完用数据验收 |
| [./skills/instrumentation-craft/SKILL.md](./skills/instrumentation-craft/SKILL.md) | 配器与音源选型方法论：选库先审计、SFZ 入库先清洗、接引擎先小样验证 |
| [./skills/mix-mastering/SKILL.md](./skills/mix-mastering/SKILL.md) | 混音与母带方法论：增益结构、EQ 让位、效果器用法，导出后量化验收与故障排查 |
| [./skills/sound-design/SKILL.md](./skills/sound-design/SKILL.md) | 声音设计与音色塑造方法论：漂移与拍频、自发重复、参数耦合、分层解剖、可复现随机、空间与宽度、噪声用法，听感验收 |

> 归属说明：`manual/` 是应用内用户手册的源文（章节清单见 [manual/README.md](./manual/README.md)），按用户文档维护；`research/` 是外部格式/竞品研究材料，按参考研究归档。两者都不属于上面“操作手册”的流程约束，也不参与 Normative 效力裁决。 `manual-latex/` 是九语 LaTeX 出版手册的源树（[manual-latex/README.md](./manual-latex/README.md)），供排版出 PDF 用，与应用内手册源文 `manual/` 分工明确、互不冒充；九语同步进度以 [manual-latex/LANGUAGE-SYNC-STATUS.md](./manual-latex/LANGUAGE-SYNC-STATUS.md) 为唯一入口。

## 4. 判例与账本 —— 规范有缺口或冲突时我们怎么裁的

| 文档 | 内容 |
| :--- | :--- |
| [adr/](./adr) | Architecture Decision Record。规范之间冲突、或规范未定义时必须做的裁决，全部留痕 |
| [DEVELOPMENT_LEDGER.md](./DEVELOPMENT_LEDGER.md) | 测量账本：每个关键数字、它的测法、测量时刻；以及尚未验证的 `pending` 清单 |
| [ledger/legacy-reuse-audit.md](./ledger/legacy-reuse-audit.md) | 对 `groove` / `synth` 两个历史代码库的复用审计（结论 + 许可风险） |
| [ledger/gate-status.md](./ledger/gate-status.md) | **"现在到底什么算绿"的唯一去处**：`MUST-GATE-001..015` 与 `BASELINE-001..006` 逐条给出状态 + 可复跑证据 + 还差什么。由 `scripts/gates/check_gate_status.py` 机械守卫 |
| [ledger/phase-status.md](./ledger/phase-status.md) | **"每个阶段项做没做完"的唯一去处**：`ROAD-M-1-001..ROAD-M4-011`（47 项）逐条给出状态（已完成 / 部分 / PENDING）+ 可复跑证据 + 还缺哪一部分，并给逐阶段汇总计数。由 `scripts/gates/check_phase_status.py` 机械守卫 |
| [ledger/feature-alignment.md](./ledger/feature-alignment.md) | **"四方暴露对齐"的唯一去处**：129 行功能逐个给出「系统（实现/计划 + crate·文件·规范 ID）/ GUI（有/无 + 元素 ID·`.slint`·`ui/*` 方法）/ MCP（有/无 + 工具名·参数名）/ TUI（有/无 + 键位·命令·面板）/ 缺口（原因 / 计划 / 状态）」＋十类对齐汇总，以及建表时发现的**具体错位**（有能力零调用者、假阻塞、零消费者、回调未接线）。由 `scripts/gates/check_feature_alignment.py` 机械守卫 |
| [ledger/human-decisions.md](./ledger/human-decisions.md) | **需要人类裁决的唯一入口**：`HD-01..HD-74`，每项含选项 / 建议 / 不决定的后果（含"当前处置"，因此不构成单点阻塞）。由 `scripts/gates/check_decisions.py` 机械守卫 |
| [ledger/container-notes.md](./ledger/container-notes.md) | `.yeban` 归档容器工作线台账：最小 ZIP 子集、手写读写器、两条 MUST 防御（Zip-Slip / 解压炸弹）与判据清单 |
| [ledger/](./ledger) | 各工作线的实测台账（`*-notes.md`）：上游 API 核验、口径表、注入→变红记录、本机 vs CI 的分界、pending/needs；同目录另有非 notes 的登记/审计文档（如 `sfz-notation-registry.md` 口径文档、`*-audit.md` 审计报告），按历史报告归档 |

## 5. 其余目录与一次性报告 —— 登记口径

下面这些目录与根级文档不属于上面四类效力等级，登记在这里只为可发现性：
**不搬家、不改名**（避免断外部引用），新增同类文件必须同步登记到本节，
由 `scripts/gates/check_docs_index.py` 机械守卫（未登记即红）。

| 目录 | 内容 |
| :--- | :--- |
| [mcp/README.md](./mcp/README.md) | MCP 协议/工具文档树：由 `scripts/docs/mcp_tool_docs.py` 从 `tools.rs` 注册表生成的逐工具说明（生成物，不要手改） |
| [audits/](./audits) | 一次性审计报告归档（按任务号命名，dated record） |
| [audit-artifacts/](./audit-artifacts) | 审计产物归档（机器生成的覆盖/计数证据 txt/csv，如 `dsp/` 下的 arm 覆盖与硬断言表；非规范、非测试数据） |
| [design/](./design) | 单点设计稿与子单建议（非 Normative，裁决后以 `adr/` 为准） |
| [mcp-creation-lab/](./mcp-creation-lab) | MCP 创作实测的原始记录（calls.jsonl、问题单与实测报告） |
| [qa/](./qa) | 真人视角 QA 走查记录 |
| [research/](./research) | 外部格式/竞品研究材料（第三方归档原文只读，见 §3 归属说明） |
| [walkthroughs/](./walkthroughs) | 真人走查报告、问题清单与截图证据 |

根级一次性报告与专题（dated record / 单点专题，结论以活表与 `adr/` 为准）：

- 审计报告：[audit-audio-device-prompts-20261130.md](./audit-audio-device-prompts-20261130.md)、[audit-automation-envelope-20261130.md](./audit-automation-envelope-20261130.md)、[audit-docs-guides-inventory-20261130.md](./audit-docs-guides-inventory-20261130.md)、[audit-gitattributes-vs-file-types-20261130.md](./audit-gitattributes-vs-file-types-20261130.md)、[audit-help-map-instruments-20261130.md](./audit-help-map-instruments-20261130.md)、[audit-mixing-toc-consistency-20261203.md](./audit-mixing-toc-consistency-20261203.md)、[audit-module-doc-headers-20261130.md](./audit-module-doc-headers-20261130.md)、[audit-module1-gap-recheck-20261201.md](./audit-module1-gap-recheck-20261201.md)、[audit-settings-defaults-docs-20261130.md](./audit-settings-defaults-docs-20261130.md)
- 任务报告：[T-FIX-2005006-demo-sound-autodownload-report.md](./T-FIX-2005006-demo-sound-autodownload-report.md)、[T-FIX-911-pane-overlap-runtime-report.md](./T-FIX-911-pane-overlap-runtime-report.md)、[T-FIX-937-mcp-folk-guitar-report.md](./T-FIX-937-mcp-folk-guitar-report.md)、[T-FIX-938-mcp-edm-mix-report.md](./T-FIX-938-mcp-edm-mix-report.md)
- 专题：[CONTRACT-SURFACE-DEGRADATION.md](./CONTRACT-SURFACE-DEGRADATION.md)（契约面降级清单）、[export-failure-codes.md](./export-failure-codes.md)（导出失败码对照）、[sfz-support-matrix.md](./sfz-support-matrix.md)（SFZ 支持范围矩阵）、[transport-state.md](./transport-state.md)（走带状态档位）、[ui_shell_criteria_inventory.md](./ui_shell_criteria_inventory.md)（UI 空心判据清单）

## 效力顺序

规范之间冲突时，按此顺序裁决，并把裁决写进 `adr/`：

1. `AGENTS.md` 的绝对禁止项清单（红线）—— 任何情况下不得越过；
2. Normative 规范（见 §1）——建议与参考文档（见 §2）不在冲突裁决之列；
3. `adr/` 中已记录的判例；
4. 其余一切（含旧 Groove v3 时代的措辞）。
