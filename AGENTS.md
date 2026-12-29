# 夜半 (Yeban) 自主 AI Agent 研发执行规则与契约守则 (Agent Rules & DoD)

> **适用对象**：所有参与夜半 (Yeban DAW) 项目代码生成、重构、审查与测试的自主 AI Agent（如 Antigravity / Cursor / Claude Code 等）。  
> **核心原则**：纯 Rust 原生桌面 + Slint 响应式 GUI + 100% 自动化测试与质量门禁驱动 + 零人工人力评估。

---

## 1. 权威规范来源 (Mandatory Sources of Truth)

所有 Agent 在进行任何任务时，必须以以下文件为单一权威事实源：

1. **架构与系统设计核心 (Normative)**：[`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md`](docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md)
2. **工程重构路线图与门禁 (Normative)**：[`docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md`](docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md)
3. **桌面 UI/UX 交互设计规范 (Advisory / Reference Only —— 2026-10-06 经负责人裁决自 Normative 降级)**：[`docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md`](docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md)（*注：参考设计，**非绑定**，不得直接作为硬性实现规范*）
4. **法律合规与许可政策 (Mandatory Legal)**：[`LICENSE`](LICENSE), [`LEGAL.md`](LEGAL.md), [`TRADEMARK.md`](TRADEMARK.md)
5. **安全策略 (Mandatory Security)**：[`SECURITY.md`](SECURITY.md)
6. **行业调研与生态融合 (Informative / Research Only)**：[`docs/YEBAN_INDUSTRY_BENCHMARK_AND_OPEN_SOURCE_STUDY.md`](docs/YEBAN_INDUSTRY_BENCHMARK_AND_OPEN_SOURCE_STUDY.md)（*注：仅供选型与背景参考，不得直接作为硬性实现规范*）
7. **操作手册与判例 (Operational)**：[`docs/DEV_WORKFLOW.md`](docs/DEV_WORKFLOW.md)（怎么干活）、[`docs/CI_CD.md`](docs/CI_CD.md)（CI/CD 与判决怎么读）、[`docs/adr/`](docs/adr)（规范冲突时的裁决留痕）、[`docs/DEVELOPMENT_LEDGER.md`](docs/DEVELOPMENT_LEDGER.md)（测量账本与 pending 清单）

> 以上路径均为**仓库内相对路径**。历史文档曾用 `file:///home/crow/work/agy/review/GROOVE_V3_*` 这类绝对路径
> 指向已被重命名/移动的文件；本次已统一修正为 `docs/YEBAN_*`。

---

## 2. 绝对禁止项清单 (Forbidden Actions - Hard Redlines)

AI Agent 严禁执行以下操作，违者将被自动化 CI 与代码审查机制一票否决：

1. **法务文件红线**：严禁在未经人类责任人明确书面指示下修改 `LICENSE`、`LEGAL.md`、`SECURITY.md`、`TRADEMARK.md`、`GOVERNANCE.md` 与 `NOTICE.md`；
2. **依赖许可红线**：严禁引入未通过 `cargo deny check` 的依赖库，严禁引入任何带有非商业限制（如 CC-BY-NC）、专有不可再分发或不兼容 GPLv3 的第三方依赖；
3. **物理架构解耦红线**：严禁向 `yeban-model`、`yeban-dsp`、`yeban-theory`、`yeban-render`、`yeban-engine`、`yeban-sfz` 等引擎层 crate 引入任何 GUI（Slint/winit/OpenGL/Qt）相关依赖；
4. **确定性状态红线**：严禁在持久化 AST 核心实体集合中使用 `HashMap` 或 `HashSet`，必须强制使用 `BTreeMap` 以保障跨进程、跨重启迭代顺序的一致性；
5. **网络监听安全红线**：所有 MCP 及调试服务严禁绑定 `0.0.0.0`，必须且仅能绑定环回地址 `127.0.0.1`；
6. **发行特性安全红线**：官方默认 release 构建中严禁默认开启 `mcp-http`、`ui-mcp-http`（实际控制 UI-MCP HTTP 监听的产品特性名；机械防线同时拦截历史/潜在别名 `ui-mcp` 以防任一名字滑入 `default`，`ui-mcp` 并非与 `ui-mcp-http` 并列的实际产品特性）、`experimental-vst3`、`experimental-als-export`、`experimental-logic-export` 或 `experimental-logic-import`，上述特性仅限在特定开发或测试配置中按需开启；**唯一例外**（ADR-0072，2026-11-12 负责人裁决）：`in-process-mcp` 默认开，其转发的 `yeban-mcp/mcp-http` 监听代码编入默认发行物，但运行时第二道开关仍关 —— 不带 `--enable-mcp-http` / `YEBAN_MCP_HTTP=1` 不监听、且仅绑 `127.0.0.1`；`yeban-mcp` 二进制自身的 `mcp-http` 仍默认关。例外仅限该条转发边，不得扩大到其它特性；**`asio` 属另一类** —— 仓库内**绝不允许**出现 Steinberg ASIO SDK 头文件或专有代码（见 `crates/yeban-plugin-host` 的 `[MUST-GATE-013]`），即该特性**不定义、不引入**。
   > ⚠ **本条措辞于 2026-10-15 经人类裁决分写为两句**（原句把「永不定义」与「将来定义」写成同一句）：上述已定义特性均**默认关闭**（`mcp-http` 仅经 ADR-0072 例外边编入、运行时仍关，见上；`ui-mcp` 仅作历史/潜在别名一并拦截）；`asio` 是**永不定义**的禁止项。**`experimental-vst3` 属按名预防**：仓库内当前未在任何 `Cargo.toml` 定义该特性（2026-12-15 实测 `grep -rn experimental-vst3 --include=*.toml .` 零命中），机械防线按名拦截是为了将来若定义也不得默认开启，与 `asio` 的「永不定义」不同类，勿混写。裁决留痕见 `docs/adr/`。机械防线 `scripts/guards/policy_check.py` 的 `FORBIDDEN_DEFAULT_FEATURES`（共 8 项：`mcp-http`、`ui-mcp-http`、`ui-mcp`、`asio`、`experimental-vst3`、`experimental-als-export`、`experimental-logic-export`、`experimental-logic-import`）按名覆盖全部类别，G05 按默认 feature **传递闭包**检查（一旦定义即禁经 `default` 直接或传递开启），ADR-0072 转发边以显式具名例外登记。
7. **实时音频安全红线**：实时音频回调函数内严禁出现任何堆内存分配（`malloc`/`Box::new`/`Vec::push` 等）、堆释放（`drop`/`dealloc`）、互斥锁等待（`Mutex::lock`）或阻塞式系统调用（文件/网络 I/O、控制台打印等）；
8. **内存安全红线 (Safe-by-Default)**：在 `yeban-model`、`yeban-theory`、`yeban-dsp`、`yeban-render` 中强制启用 `#![forbid(unsafe_code)]`；`unsafe` 仅限出现在已审计的底层驱动与 FFI 边界中，且必须附带详尽的 `// SAFETY:` 注释证明；
9. **资产与权重合规红线**：严禁提交任何大于 10MB 的未注册二进制文件，严禁提交任何未在 `assets/manifest.json` 或 `assets/models/MANIFEST.json` 中登记许可证与 SHA-256 的音频样本或神经网络权重。

---

## 3. 完成的定义 (Definition of Done - DoD)

任何由 AI Agent 实施的能力切片（Capability Slice）或代码提交，只有在满足以下全部条件时方可判定为“完成”：

1. **编译无警告**：代码在 Rust stable 工具链下编译通过，`cargo clippy --workspace --all-targets -- -D warnings` 零告警，`cargo fmt --check` 格式化通过；
2. **自动化测试 100% 通过**：单元测试、属性测试（`proptest`）与集成测试全部绿灯；
3. **需求规范 ID 闭环**：本次代码变更必须明确对应并标注所实现的规范 ID（例如 `ARCH-RT-001`, `MODEL-002`），更新对应的测试映射用例；
4. **基准性能无衰退**：核心热路径基准测试（`crates/*/benches/`）打点波动在允许阈值内（衰退不得超过 3%），实时热路径零堆分配测试绿灯；
5. **开源合规审计通过**：`cargo deny check` 100% 通过，无未授权协议或已知漏洞报告；
6. **UI 变更双重验证**：涉及 UI 的修改必须包含稳定的自动化元素 ID，并通过无头控件树 JSON 断言与无头截图比对（动态区域已遮罩）。

---

## 4. 规范需求 ID 命名字典 (Requirement ID Dictionary)

> 本节原为架构文档的节选，已按 **实测** 补全四份规范中真实存在的全部 ID 族
> （测法：对 `docs/YEBAN_*.md` 全文正则提取 ID 前缀并计数，见 `docs/DEVELOPMENT_LEDGER.md`）。

### 4.1 架构与数据模型

- `ARCH-TOP-*`：进程与线程拓扑规范需求（001–003）
- `ARCH-SEC-*`：网络、权限与归档安全需求（`.yeban.lock`、MCP 安全默认、ZIP 容器安全、原子落盘）
- `ARCH-RT-*`：实时音频线程零分配、快照退役回收、FTZ/DAZ、声部抢占、A/B 预滚（001–005）
- `ARCH-TIME-*`：三份时间事实、实时走带恒用基准 BPM、离线与导出按速度图换算、小节线与走带时间码共用网格、张力与收敛方向（001–005）
- `ARCH-DET-*`：L1/L2 声学确定性契约需求（001–002）
- `ARCH-PDC-*`：内部插件延迟补偿与时延预算（001–002）
- `ARCH-DSP-*`：去爆音、重采样、冻结/分轨、弹性拉伸（001–004）
- `ARCH-QUANT-*`：量化与摇摆：网格档位与修饰、量化参数、摇摆落点、已贴格与微时值、作用范围与空展开（001–005）
- `ARCH-SNAP-*`：吸附落点：最近倍数平局取晚、网格为 0 即不吸附、编曲与卷帘共用音符值表、固定 240 tick 旧换算只留判据（001–004）
- `ARCH-UI-*`：局部脏矩形、电平 SPSC 解耦、无头配置、元素树内省安全、Testing Backend 使用约束（001–005）
- `ARCH-METER-*`：电平表只读观测面：峰值映射、阈值与过载锁存（001）
- `ARCH-SLINT-*`：Slint 上游能力核验与三层自研兜底（001）
- `ARCH-OPS-*`：领域操作日志与提交图谱（001–002）
- `ARCH-CLIP-*`：片段摆放级静音与无片段独奏（001–002）
- `ARCH-MARK-*`：播放标记模型、GUI 写面与导出边界（001–003）
- `ARCH-AUTO-*`：自动化泳道模型、唯一求值入口、六类目标与各面暴露边界（001–003）
- `ARCH-SC-*`：侧链路由端点矩阵与单键组、实时七道过滤与离线跳过点名、各面暴露与负边界（001–003）
- `ARCH-GRP-*`：轨道编组与文件夹折叠模型、删除改挂、复制语义与各面边界（001）
- `ARCH-RM-*`：路由矩阵、幻影端点处置与各面边界（001）
- `ARCH-PRESET-*`：原生预制管理面与负边界（001）
- `ARCH-TPL-*`：工程模板体系：工厂模板、我的模板、启动分类、扫描预检与快照自包含（001）
- `ARCH-FMT-*`：RF64/BW64 与实验性 DAW 互操作导出（`.als` / `.logicx`）（001–002）
- `ARCH-PLUG-*` / `ARCH-REC-*` / `ARCH-EXT-*` / `ARCH-SYS-*`：插件宿主 / 录音 / 外部协同 / 自动保存（ARCH-SYS 001–003）
- `ARCH-MASTER-CHAIN-*`：主总线设备链：入口与投影、插入/删除/旁通/移动/EQ（001）
- `MODEL-ISO-001`：持久化 / 会话运行态 / 本机配置三层状态物理隔离
- `MODEL-AST-001..005, 007`：960 PPQ 与 `EntityId`、`YebanProjectV1`、`BTreeMap` 确定性、`RoutingGraph`、`MidiNote`、CAS 哈希
  （**注意：`MODEL-AST-006` 在规范中缺号**，实现时不得凭空发明该编号）

### 4.2 服务与 UI

- `MCP-TOOL-001..010`：**文档化的**十个 `yeban_*` 工具。契约里另有 **52** 个扩展工具：45 个 `yeban_*` / `get_song_overview` / `compare_song_snapshots`（`yeban_undo` / `yeban_redo` / `yeban_edit_automation` / `yeban_query_engine_state` / `yeban_import_audio` / `yeban_export_diagnostics` / `yeban_export_midi` / `yeban_export_musicxml` / `yeban_import_midi` / `yeban_import_musicxml` / `yeban_load_sfz` / `yeban_render_sfz_wav` / `yeban_record_wav` / `yeban_midi_input_probe` / `yeban_list_proposals` / `yeban_launch_scene` / `yeban_export_stems` / `yeban_list_instruments` / `yeban_scan_plugins` / `yeban_load_plugin` / `yeban_ara_bind` / `yeban_ara_query` / `yeban_ara_render` / `yeban_ara_unbind` / `yeban_list_presets` / `yeban_apply_preset` / `yeban_save_preset` / `yeban_preset_bypass` / `get_song_overview` / `yeban_correct_pitch` / `yeban_correct_pitch_job` / `yeban_correct_pitch_notes` / `yeban_move_track` / `compare_song_snapshots` / `yeban_auto_align_tracks` / `yeban_generate_drum_pattern` / `yeban_export_logic` / `yeban_export_als` / `yeban_render_master_start` / `yeban_render_master_status` / `yeban_render_master_cancel` / `yeban_freeze_track` / `yeban_unfreeze_track` / `yeban_audition_proposal` / `yeban_cleanup_unused_assets` / `yeban_import_beats` / `yeban_genre_recipe`）＋ 伶人 SVS 2 条（`synthesize_singing` / `svs_job`）＋ 采样编辑 3 条（`slice_audio` / `polish_vocal` / `audio_to_midi`，T-FIX-2019866；实现下沉 `yeban-sample-edit`，MCP 只依赖该载体 crate），故 `schemas/mcp-tools.schema.json`（唯一权威定义）现共登记 **62** 个；`crates/yeban-mcp/src/tools.rs` 的 `TOOL_COUNT` 是这三者的机械读数（现为 `DOCUMENTED_TOOL_COUNT 10` + `EXTENSION_TOOL_COUNT 52` = `TOOL_COUNT 62`） ⚠ Wang 2026-11-24 裁决：VST3 只接 GUI、MCP 不接；`yeban_scan_plugins` / `yeban_load_plugin` 已在 MCP `plan()` 硬禁用（一律 `vst3GuiOnly`），工具条目保留只为契约与计数稳定，GUI 路径不变。
  ⚠ **本节数字曾两度陈旧**：原文写"另有 7 个扩展工具 / 现共登记 17 个"（**2026-10-11 由 `mod-mcp` 线实测并上报改正**为 14/24），`ADR-0030` 落地 `yeban_export_stems` 后又升到 15/25（**2026-10-27 现读 `tools.rs` 的三个 `*_TOOL_COUNT` 常量与 schema `definitions.ToolCall.properties.name` 的 enum 长度**核对；2026-10-31 复核仍为 10＋16＝26、schema enum 26 —— ⛔ 别写行号，行号会腐烂）。教训：**工具数这类数字必须从 `tools.rs` 与 schema 的 enum 现读，⛔ 不靠文档里的手抄值** —— 同一句警告在两周内被证明两次。**2026-11-02 伶人 SVS 线 +2（`synthesize_singing` / `svs_job`，不带 `yeban_` 前缀的规格名）⇒ 10＋18＝28、schema enum 28**（**2026-11-19 复核：10＋35＝45、schema enum 45** —— 又涨了 17，本句的数字再次被自己证伪；**2026-11-21 复核：T-FIX-25 新增 `yeban_ara_unbind` 后 10＋36＝46、schema enum 46；2026-11-29 T-FIX-1145 新增 Logic/ALS 导出后 10＋38＝48、schema enum 48；2026-12-04 T-FIX-2004726 新增异步母带渲染 2 条（`yeban_render_master_start` / `yeban_render_master_status`）后 10＋40＝50、schema enum 50；2026-12-06 T-FIX-2006436 复核：10＋44＝54、schema enum 54；2026-12-11 审计 B4 复核新增 `yeban_audition_proposal` 后 10＋45＝55、schema enum 55；2026-12-15 审计复核新增 `yeban_cleanup_unused_assets` / `yeban_import_beats` 后 10＋47＝57、schema enum 57；2026-12-15 T-FIX-2019866 新增采样编辑三工具后 10＋50＝60、schema enum 60；2026-12-29 T-FIX-2020270 新增 `yeban_genre_recipe` 后 10＋51＝61、schema enum 61；下同：**只信 `tools.rs` 与 schema enum 的现读**）。
- `MCP-DUAL-001`：双 MCP 自测闭环
- `UI-GRID-001..004`：Slint 视口、响应式断点与折叠、局部脏矩形、120 FPS
- `UI-NOTE-001..005`：卷帘视口裁剪、坐标双向映射、工具矩阵、编曲辅助、全键盘音符操控
- `UI-TEST-001..003`：语义 Element ID 寻址、事件注入、无头运行
- `UI-A11Y-001..004`：扫描码热键、IME `is_composing` 防护、无障碍树与焦点、色盲友好与 AAA 对比
- `UI-MCP-001..003`：三级权限分层、动态区域遮罩、分平台 Golden 与 SSIM ≥ 0.98

### 4.3 工程推进与验收

- `ROAD-M-1-001..006`：Phase -1 开源合规与仓库大扫除
- `ROAD-M0-001..009`：Phase 0 九大 Spike（目录见 `spikes/`）
- `ROAD-M1-001..006`：Phase 1 数据模型 / Ops Log / 容器 / 迁移 / 属性测试
- `ROAD-M2-001..008`：Phase 2 实时引擎 / PDC / SFZ / 声部池 / 电平表
- `ROAD-M3-001..007`：Phase 3 Slint 工作区 / 虚拟化卷帘 / A-B 盲听 / 无障碍 / 视觉回归
- `ROAD-M4-001..011`：Phase 4 MCP / 离线母带 / 实验性 DAW 互操作导出（`.als`、`.logicx`）/ 分发与门禁切流
- `MUST-GATE-001..015`：硬性发布门禁（一票否决）
- `BASELINE-001..006`：基准性能达标线
- `TEST-SPEC-001..006`：测试规范（属性幂等、模糊、跨架构对账、无头视觉回归、读屏用例、WCAG 对比度）
- `RSK-01..38`：风险登记册
- `T-AUDIT-20261204-*`：2026-12-04 审计任务引用：规范正文标注某结论经该审计复核（仅 010 号在规范中出现，撤销/重做文档审计）

---

## 5. 执行环境纪律 (Execution Environment Discipline)

用户的硬性要求：**开发测试过程中避免在本机跑高耗 CPU 任务**。本机是 Apple M2 开发/编辑环境。

1. **本机允许**：`cargo fmt`；**无重依赖** crate 的 `clippy` / `test`；全部守卫与 schema 脚本。
2. **本机禁止**：`--workspace` 全量构建、Slint / cpal / symphonia 等重依赖编译、基准测试、
   模糊测试、跨架构确定性对账。这些一律交给 GitHub Actions。
3. **纪律由脚本机械执行，不靠自觉**：`scripts/dev/cargo-local.sh` 直接拒绝 `--workspace` / `--all`；
   `scripts/gates/run-gates.sh crate <name>` 见到重依赖就跳过并指向 CI。
4. **CI/CD 双模式**：自动档 `ci.yml`（push/PR）+ 手动档 `gates-manual.yml`（`workflow_dispatch`）。
   详见 [`docs/CI_CD.md`](docs/CI_CD.md)。
5. **只有 CI 的判决算数**：本地绿是参考。判决必须用 `scripts/dev/ci-verdict.sh` 读回来，
   未读取的判决一律记为 `pending`，不得写成"通过"。
6. **多线并行**：一树一线（`scripts/dev/worktree.sh`），一个文件同一时刻只有一个写者。
   根级共享文件（`Cargo.toml`、`.github/**`、`scripts/**`、`docs/DEVELOPMENT_LEDGER.md`）
   由集成者独占。详见 [`docs/DEV_WORKFLOW.md`](docs/DEV_WORKFLOW.md)。
7. **规范缺口与冲突**：不得私自发明答案，也不得擅自改写 Normative 文档；把裁决写进
   [`docs/adr/`](docs/adr) 并标注 `Proposed`，由人类批准。
8. **app test 目标内存门槛 ≥ 8 GB**：`cargo test -p yeban-app --test <任意>` 的编译在 4 GB 内存
   的 Linux 主机上会被内核 OOM killer 以 SIGKILL 终止（约 35 分钟处，拿不到任何测试结果；
   T-FIX-142/160/173 三份回执各自独立复现）。承担 app 行为验证的节点须提供 ≥ 8 GB 内存；
   低于门槛时不得宣称 app test 判据已验证，按第 9 条的最小验证集执行并在回执里写明 not_run。
9. **内存不足时的最小验证集**：`cargo fmt --check`、`cargo check -p <crate> --all-targets`、
   `cargo clippy -p <crate> --all-targets -- -D warnings`。除这三项外的一律记为 not_run +
   原因，不得冒充通过；判绿仍以第 5 条为准，须用 `scripts/dev/ci-verdict.sh` 读回 CI 判决。

## 6. 测量纪律 (Measurement Discipline)

本节来自第 384-394 轮的实测教训。违反本节会产生"看起来有"的错误结论。

1. **先说指标，再跑命令。** 在运行测量命令**之前**，用一句话写出这个数字在数什么（对象 + 单位）。
   例："数 `cargo tree --prefix none` 里有几个**不同的 `name version` 行**"。
   只接受"单位已被你命名"的数字。**无单位的数字不许进结论。**
2. **删除与移动之前先核验目标路径。** 回退（`git checkout -- <path>`）的**基线**必须是你想回到的那个提交。
   用 `diff -q` 核对**正确的基线**，不要对你正要替换的东西核验（那是自我确认）。
   第 355 轮曾用"含缺陷的提交"当基线，于是"验证通过"了一个仍含缺陷的文件，代价是三轮。
3. **不要用词面判断交付。** 目标或台账里的**词**常与**交付形态**不同：
   `ui/*` 的 `dryRun` 在控制面而非 `.slint` 标记层；响度是 `yeban_query_engine_state` 的**字段**而非工具；
   `device` 是 `yeban_query_engine_state` 的**只读设备链**（宏工具 `yeban_set_macro` 承载的是 `track.macros[]`，不是设备对象），可写的只有 `yeban_edit_automation` 的 `DeviceParam` 目标，**工具面没有设备 CRUD**。**先 `grep` 交付，再下结论。**
4. **文件大小按字节量取（可用跨平台 `wc -c`，或分平台用 GNU/Linux `stat -c%s` / macOS·BSD `stat -f%z`），不要用 `du -h`。** `du` 报的是磁盘占用，与内容长度不同。
   第 390 轮因此把 5.4 MiB 报成 908 KB。
5. **数"条目"时不要用 `grep -c` 数"行"。** 条目与行不是一一对应。
   第 394 轮因此把 25 条损失登记报成 18。
6. **一次推送 = 一批改动**：tip run 的判决即整批的判决（L32）。
   **未读回的判决等于没有判决**：每个提交都必须读回 `conclusion`，并确认 `steps` 数不为 0。

### 6.3 "绿"的防伪规则（前三条由第 969-970 轮的两次真实误判换来；第 4 条由 2026-10-28 的 fail-fast 一轮换来）

1. **一次推送 ≠ 一个 run。每个提交各自有一个 run。** 所以"tip 绿"只覆盖 tip。判"某提交绿"必须读**该提交自己**的 run（`gh run list` 里的 `headSha`）。曾据 tip 绿声称整批绿，事后三个提交全是红的。
2. **跳过的作业不是绿。** 本仓库 CI 的规划步骤对纯文档改动返回 `{"crates": [], "workspace_wide": false}`，于是所有 rust 作业显示为 `-` 且耗时 `0s`，整体结论却是 success。这种绿是**空绿**，不构成任何验证。判绿必须确认**目标作业真的执行过**（耗时非 0，且日志里有 `test result:` 行）。
3. **"字节数相同"通常不蕴含任何东西。** 本仓库的 PNG 写入器用**存储式 deflate**，长度为 `raw + ceil(raw/65535)×5 + 63`，所以 1920×1080 恒为 6,222,418 字节。判据报"基准 N 字节 / 当前 N 字节"时，大小相等**不代表内容相同**。曾据此推断"偶发"，实为**确定性的基准过期**。要判内容，必须下载产物比**哈希**或**逐像素**，并给出差异包围盒与前几个差异像素的颜色。
4. **判据名没在日志里出现 ＝ 没跑到，⛔ 是"失败"也⛔ 是"通过"。** `cargo test` 默认 **fail-fast**：某个测试二进制一旦有判据 FAILED，`cargo` 立即退出，**字母序在它之后的二进制根本不执行**（实测：run `40642621197` 红在 `param_bounds_guard.rs`，日志里 `Running tests/` 止于第 20 个二进制，`grep -c section_drum_style` = **0** ⇒ 本票六条判据一条都没跑）。所以判"某批判据过没过"，必须**先数 `Running tests/` 的次数并确认目标二进制在其中**，再找 `test NAME ... ok`；只报"判据名缺失"或只报"整体 failure"都会把**顺序造成的空白**误读成**证据**。

### 6.4 参考文档的警告是证据（第 416 轮换来的）

参考文档里**明确警告某种做法会损坏文件**时，那条警告**就是证据**。

1. **不要实现被警告的做法。** 若仍要偏离，**在测量结果回来之前**写下偏离的理由。曾有一片读到"原地改写会留下陈旧字节并**损坏**文件，正确做法是**重设记录大小**"这条警告，却仍实现了原地改写；产出的文件**正好以文档描述的方式损坏**，表现为用户可见的缺陷（第二条轨道没有音符）。
2. **第一处侥幸成功不是成功。** 同一片里第一条轨道"能用"，只是因为改写的名字长度**恰好**对齐；第二条轨道名字长 6 字节就坏了。**同一个代码路径在两组输入上表现不同时，先怀疑运气，不要怀疑输入。**
3. **"缺件"假设要有字节证据。** 猜测"缺少某条记录"（摆放事件）是错的：那条记录**完好且与供体逐字节相同**。定位缺陷应当**逐记录对比一份构造上正确的参照**，而不是从症状推断缺了什么。
4. **未证的语义要登记，不要补齐。** 供体音符序列里的 `b0`/`b1` 头行编码每条音区的 MIDI 通道，未逆向出来 ⇒ 只登记 `NOTE_EVENT_SHAPE_CAVEAT`，**不发明**这些字节。

---

## 7. 普查／钉数类判据的运行分级（2026-11-19 负责人定）

> 制度为保质量与项目稳定而设，不得僵化死板执行。与单次改动无关的机械判据在每条分支上重跑，
> 只耗机器与时间，不产生质量。本节把这类判据的运行位置收回 main。

1. **定义**：普查／钉数类判据 = 期望值由全树机械导出、与单次功能改动无直接关系的判据。
   包括但不限于：R77 硬断言普查与 `count_register` 钉数、各 crate 的 `assertion_bounds_audit`、
   MCP census 与 `documented_arg_coverage`、`device_param` 拼写计数、`schema_ratchet`、
   `license_inventory`、i18n 词表目录同步、`size_of` 字节钉、元素注册表覆盖、
   以及文档与指南中的工具计数类文字。
2. **分支不跑**：这类判据不在分支／PR 上运行，不作合入门禁。分支只跑与改动直接相关的
   测试、所改 crate 的 clippy 与 fmt。
3. **main 上跑、在 main 上修**：这类判据只在 main 上运行；发现不一致时在 main 上以
   fix-on-main 提交修复，不回滚已合入内容、不拦后续合入（硬门仍是 main 能生成 nightly）。
4. **能推导就不要手钉**：期望值可由源数据机械推导的，必须由同一条重生成命令连证据一并
   写出（例：R77 重生成同时写 `count_register` 的钉数），禁止双份手维护。
   新增这类判据时优先写成推导式，而不是再添一处手抄数字。
5. **能自动生成的，连统计与检查都不要**：证据表、计数登记这类可由工具全量生成的产物，
   只许由生成命令产出，禁止手工编辑；也不为它们设计数与核对判据——生成即事实，
   统计与检查本身就是浪费。此类既有判据应删除或改为生成时自洽，不适用第 3 条的
   「main 上修」。
