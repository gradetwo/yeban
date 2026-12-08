# `tools-domain` 工作线台账：十工具领域落地、判据与未接线清单

- **台账类型**：交付映射 / 逐工具状态表 / 判据证据 / 未决项（**不是规范**）
- **工作线**：`line/tools-domain`（worktree `yeban/.worktrees/tools-domain`）
- **所有者目录**：`crates/yeban-mcp/**`（本文件是唯一新增的文档）
- **规范来源**：
  - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §7.1 / §7.2（`ARCH-SEC-002`、`MCP-TOOL-001..010`）、
    §6.1/§6.2（`ARCH-OPS-001/002`）、§5.3/§5.4（`ARCH-SEC-003/004` 原子落盘）、§0.2（`ARCH-SEC-001` `.yeban.lock`）
  - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` `ROAD-M4-003/004`、`MUST-GATE-010`
  - `schemas/mcp-tools.schema.json`（**承重**契约：工具名 / `dryRun` / `idempotencyKey` / 错误码联集 20）
  - `schemas/project.schema.json`（工程文件权威契约）、`schemas/ops.schema.json`（`Op` 信封）
  - `docs/adr/ADR-0001-workspace-topology-and-version-pinning.md`（D12 `Op` 补两变体、D13 `McpProposal`
    外部标签、D21 通配路径豁免、**D25 契约联集 20 值 + 承重根**）
  - 前置工作线台账：`docs/ledger/mcp-core-notes.md`（本线接手它的 **P1**：十工具领域实现未接线）

> 本文件回答四个问题：**十个工具各自到底做到哪一步**、**`dryRun`/幂等怎么被证明**、
> **哪些东西明确没做**、**需要谁裁决什么**。

> ## 追加（2026-10-05，`line/propose-section`）：`MCP-TOOL-005` 的**假阻塞已拆**
>
> 本文件下面关于 `yeban_propose_section` 的"表达不出来 / `unwired`"结论**已经过期**：
> `Op` 全集早在 `ADR-0001` **D27**（= `HD-12`，2026-10-04 追认）就从 23 扩到 **27**，
> `AddClip`/`RemoveClip`/`AddRoutingNode`/`RemoveRoutingNode` **四个变体都在**
> `crates/yeban-model/src/ops.rs`。`line/propose-section` 据此把"章节配器骨架 + 声部连接"
> **真的**生成出来（`AddClip` + `AddClipPlacement` + `AddRoutingNode` + `ConnectRouting`），
> 并把 `data.unwired` 从"写死的声明"改成"从真实 `opKinds` 推导"（代码真的做了 ⇒ 报空；
> 哪条相位被删掉 ⇒ 响应自己把键报回来）。**下面涉及 `MCP-TOOL-005` 的行已就地改写，其余行未动。**
> 详细账目（真实 JSON 增量、逆操作 sha256、3 次注入）：`docs/ledger/propose-section-notes.md`。

---

## 1. 落地清单（文件 ↔ 规范 ID）

| 文件 | 规范 ID | 说明 |
| :--- | :--- | :--- |
| `src/domain/mod.rs` | `MCP-TOOL-001..010`、`ARCH-OPS-001/002` | `Domain`（活跃工程 + 提交图谱 + 提案记录 + 注入时钟）、`Plan`（只读规划）、`plan`/`apply`/`execute`/`preview` |
| `src/domain/error.rs` | `MCP-TOOL-001..010`、ADR-0001 D25 | 领域失败 ↔ 契约错误码的**唯一**映射（`ModelError` 穷举、`io::ErrorKind`）；`Fault` 把"领域失败"与"实现级状况"分成两条出口 |
| `src/domain/store.rs` | `ARCH-SEC-004`、`ARCH-SEC-001` | 工程文件读取、**原子落盘**（同目录临时文件 + `sync_all` + `rename`）、`.yeban.lock` 原子创建/释放、SHA-256 摘要 |
| `src/domain/view.rs` | `MCP-TOOL-004` | 字段选择器白名单 + 分页（实体索引**不含音符**） |
| `src/domain/notes.rs` | `MCP-TOOL-006` | `NoteOp`（现 62 种 `kind`，见 `domain/notes.rs`）→ `Op` 编译、音域/发声数校验 |
| `src/domain/section.rs` | `MCP-TOOL-005` | **契约适配层**：`BuildFault` → `Fault`（7 个类别穷举映射进 D25 契约 enum）、`Op` → JSON（旧模块头的"表达不出来"断言与写死 `unwired` 的 `preview()` 已删，`ADR-0001` D43） |
| `src/domain/section_build.rs` | `MCP-TOOL-005`、`ARCH-OPS-001/002` | **零重依赖**骨架生成器：`AddClip` ×N + `AddTrack` ×N + `AddClipPlacement` ×N + `AddRoutingNode` ×N(+1) + `ConnectRouting` ×N → 单一 `Op::Batch`；**DFS 着色判环**（模型层不判环）；缺材料/缺主总线 ⇒ 明确错误。本机可用裸 `rustc --edition 2024 --test` 真跑（脚手架 `verify/section_pure.rs`） |
| `src/domain/macros.rs` | `MCP-TOOL-007` | 宏旋钮 + 按 `MacroMapping` 级联 S 曲线自动化点 |
| `src/domain/proposal.rs` | `MCP-TOOL-005/006/007/009/010`、`ARCH-OPS-002` | 提案记录（状态、基于哪个提交、op 清单、合并/拒绝留痕） |
| `src/domain/render.rs` | `MCP-TOOL-008` | 渲染参数校验（`format` 白名单 + 走模型层 `SampleRate::from_hz`）；**渲染本体已由 `line/mcp-render` 接线** |
| `src/domain/ids.rs` | `MODEL-AST-001` 精神 | 确定性夹具身份（FNV-1a 128 → Crockford Base32 ULID），让 `dryRun` 预览与真调用逐字节一致 |
| `src/domain/otcp.rs` | `MCP-TOOL-EXT-OTCP-CORRECT/JOB/NOTES`（ADR-0070） | OTCP 音高校正的 MCP 适配层：提交 / 轮询 / 音符表 + 19 个 reason → Fault 的唯一映射（`fault_for`）+ 提案交付（`Op::SetAsset` + `Op::SetClipAsset`） |
| `crates/yeban-otcp/` | `MCP-TOOL-EXT-OTCP-*`（ADR-0070） | OTCP 子进程驱动（client / discovery / supervisor / pipeline / recovery / measure / config / error）；依赖只有 `std` + `serde_json` |
| `src/dispatch.rs` | `MCP-TOOL-001..010` | `Dispatcher` 持有 `Domain`；`dryRun` 走只读 `domain::preview`；幂等缓存查询仍在执行之前 |
| `tests/tools_e2e.rs` | `MCP-TOOL-001..010`、`MUST-GATE-010` | **25 条端到端判据**（真实文件系统 + 真实 JSON-RPC 管线） |

**依赖图变化（集成者需要知道）**：`crates/yeban-mcp/Cargo.toml` 新增一条 `yeban-model.workspace = true`
（根 `[workspace.dependencies]` 早已登记，**未改根 `Cargo.toml`**）。连带：
`Cargo.lock`（1 条依赖边）与 `docs/ledger/dependency-licenses.md`（机器再生成，`Cargo.lock` 摘要变化）。
未引入任何新的第三方 crate ⇒ `deny.toml` 与许可政策不变。

---

## 2. 十个工具的实现状态表（**逐条如实**）

图例：**真做** = 领域语义完整；**半做** = 真的做了一部分，另一部分明确缩水；**未接线** = 只做校验/scope/dryRun。

| 规范 ID | 工具 | 状态 | 真做的部分 | 缩水/未接线的部分 |
| :--- | :--- | :--- | :--- | :--- |
| `MCP-TOOL-001` | `yeban_open_project` | **半做** | 真读盘 + 版本门 + `validate()`；`.yeban.lock` 原子创建（排他）；重复打开同一路径幂等（`alreadyOpen`）；打开别的工程 → `CONFLICT`；失败一律不改会话 | **没有** `fcntl(F_SETLK)`/`LockFileEx` OS 建议锁、**没有** `SHARED_READ` 多读者、**没有**心跳与陈旧锁抢占（探测 PID 需要 `libc`）。工程文件是**裸 JSON** 而不是 `ARCH-SEC-003` 的 ZIP 容器（见 §5 needs-3） |
| `MCP-TOOL-002` | `yeban_save_project` | **真做** | `ARCH-SEC-004` 三阶段原子落盘（同目录临时文件 + `File::sync_all` + `rename`）；失败**不破坏原文件**且清理临时文件；`ENOSPC`/`StorageFull`/`QuotaExceeded` → `DISK_FULL`；无改动默认跳过、`force: true` 强制落盘；只读会话拒绝落盘 | 未做"CAS 资产池"（裸 JSON 里没有资产字节）；`DISK_FULL` 只有**映射判据**（用合成 `io::Error` 钉住），没有真把磁盘写满（做不到，见 §5 boundary-2） |
| `MCP-TOOL-003` | `yeban_close_project` | **真做** | `saveFirst`（缺省 `true`）先原子保存再释放；`Drop` 释放 `.yeban.lock`；已关闭再关 → `NO_ACTIVE_PROJECT`；只读会话不尝试保存 | — |
| `MCP-TOOL-004` | `yeban_query_project` | **真做** | 字段选择器**白名单**（37 个；`clip_pool.full` 显式全量出口，默认 `clip_pool` 只给片段摘要；非法 → `INVALID_FIELD_SELECTOR` + 可选清单）；分页 `limit`/`offset`（默认 100 / 上限 1000 且夹紧上报）；实体索引只带 `{kind,id,name}` ⇒ 响应体积与音符数**解耦** | 选择器语法是白名单，不是自由 JSONPath（这是有意的，见 `view.rs` 模块头） |
| `MCP-TOOL-005` | `yeban_propose_section` | **真做**（`line/propose-section` 接线后） | 风格预设取自 `GenreLibrary::ids()`（现 182 个流派；未知 → `STYLE_NOT_FOUND`）；`bars` 1..=64（越界 → `OUT_OF_RANGE`）；调式写法校验（**且真的进输出**：等音类移调到主音，超界八度折叠）；段落起点接在最后一个段落之后；每个声部一条 MIDI 音轨 + **一条真实片段池条目**（`AddClip`，内容取自工程里已有的 MIDI 材料，按 `BTreeMap` 键序轮转）+ **一条覆盖整段的摆放**（`AddClipPlacement`）；**声部连接真的产出**（`AddRoutingNode` + `ConnectRouting`，`TrackToBus`，`gain_db: None`）；缺材料 → `CLIP_NOT_FOUND`（带 `missing`/`why`）；缺主总线 → `TRACK_NOT_FOUND`；现有路由图成环 → `CYCLE_DETECTED`；**整批 `Op::Batch` 在克隆体上模拟 + `validate()` 后才建提案**，逆操作逐字节可回退 | 已**不再**有"表达不出来"的缺口（`ADR-0001` D27）。剩下的**如实缩水**：① 调式语义已接线（`yeban-theory::scale`：`Scale::pitch_classes` / `Scale::contains`；判据 `dorian_and_minor_differ_exactly_by_the_sixth` 钉住 `D dorian` ≠ `D minor`，差异恰在第六级）；② 每条声部音轨各带一台发声设备（`Op::InsertDevice`，T-FIX-654；骨架能出声，缺的只是逐声部自由音色选择）；③ 材料装配算法（轮转 + 移调）是本地裁决；④ `clip_pool` 为空时仍报 `CLIP_NOT_FOUND`，但已有创建路径 —— `yeban_import_audio` / `yeban_import_midi` 以 `Op::AddClip` 建池条目，`yeban_edit_notes` 另有 `create: true` 创建路径（见 §5 needs-8 的 dated 更正）。详细账目：`docs/ledger/propose-section-notes.md` |
| `MCP-TOOL-006` | `yeban_edit_notes` | **真做** | 62 种 `NoteOp`（`add`/`delete`/`move`/`velocity` 等，见 `crates/yeban-mcp/src/domain/notes.rs` 的 `NoteOp` 枚举）→ `Op` 编译；`Delete` 的 `previous_note` 从当前文档读取；音域 `0..=127`（含平移后）→ `OUT_OF_RANGE`；**发声数峰值 > 32** → `OUT_OF_RANGE`（带 peak/limit）；音符不存在 → `ENTITY_NOT_FOUND`；产物是提案（可逆、可审查） | `NoteOp` 的 JSON 形状没有契约（§5 needs-2）；"发声数"上限 32 是本地常量 |
| `MCP-TOOL-007` | `yeban_set_macro` | **半做** | 音轨 → `TRACK_NOT_FOUND`；宏下标 → `INDEX_OUT_OF_BOUNDS`（带 `macroCount`）；值域 `0.0..=1.0` 且有限 → `OUT_OF_RANGE`；`Op::SetMacro` 的 `old_val` 从文档读；按每个 `MacroMapping` 展开 2 个 S 曲线自动化点（起点 → 一小节后） | **级联点的物理量纲**：`MacroMapping` 只有 `depth`，参数真实值域（dB/Hz/%）住在设备层 ⇒ 写的是**归一化值**，响应里 `normalized: true`（见 §5 needs-4） | ⚠ **2026-10-23 就地更正（`#297`）**：⭐ **`depth` 现在是**目标单位的振幅**、⭐ ⛔ 归一化**（`MacroMapping::validate` 放宽到"有限即可"）；⭐ **`set_macro` 物化 ＝ ⭐ 目标当前值 ＋ ⭐ `depth × macro_value`**；⭐ ⚠ **静态宏（⭐ 无 `Macro` 泳道）**继续不参与渲染**** ⇒ ⭐ 所以本行"⭐ 半做"⭐对"⭐ 静态宏"⭐仍然成立、⭐ 对"⭐ 有 `Macro` 泳道"⭐已不成立。
| `MCP-TOOL-008` | `yeban_render_master` | **真做（渲染本体已由 `line/mcp-render` 接线）** | `format` 白名单（`wav`/`rf64`/`bw64`/`mp3`/`ogg`；后两者为有损编码，不量化/不抖动、不接受 `contributions`，MP3 只接受九种 MPEG 采样率）；`sampleRate` 走**模型层** `SampleRate::from_hz` 允许集合；`normalize` 缺省 `false`；无活跃工程 → `NO_ACTIVE_PROJECT`；**真调用 `yeban-render`**：`track_latencies(DeviceDefinition::latency_samples)` → `RenderPlan::compile_with_latencies` → 逐源节点注入 MIDI 合成源 → `execute` → Master 增益/峰值归一化 → TPDF 抖动 → 24-bit → RIFF/RF64/BW64 + `bext` → **原子落盘**（同目录 tmp + `fsync` + rename）；响应给出实测 帧数/声道/采样率/字节数/SHA-256/块数/最长延迟路径；`dryRun` 走同一条**只读**渲染路径（不落盘、目录为空）| **能力边界**（只要工程里出现就进响应 `unsupported`）：设备链 DSP（`deviceChainDsp`，只有延迟进了 PDC）、外部插件、自动化曲线、循环重复、`ratchet`/`probability`/弯音/滑音/歌词；采样率 ≠ 工程采样率 ⇒ 由 `rubato` sinc 重采样（**已接线**，`line/audio-render`）；音频片段（`ClipContent::Audio`）**真渲染**（解码 → 延迟裁剪 → 重采样 → 落位 → 门控 → PDC），`audioClips` 只在"工程声明了资产而会话池里没有字节"时登记；当时 `sfzSampler` 登记为"本模型 `DeviceKind` 里没有变体"；⚠ **该键已在 `#221` 退役**（SFZ 采样器现已可用），现行全集以 `crates/yeban-mcp/src/domain/render.rs` 的 `KNOWN_UNSUPPORTED_KEYS` 为唯一事实源。`BUSY` 在当前单线程同步架构下**不可达**（登记，不是遗漏）。台账：`docs/ledger/mcp-render-notes.md`、`docs/ledger/audio-render-notes.md` |
| `MCP-TOOL-009` | `yeban_merge_proposal` | **真做** | 提案 op 包成**单一原子 `Op::Batch`** 施加；失败（含基线漂移）→ `CONFLICT`（带 `baseCommitMoved`）；合并后 `append` 一条主分支提交（`OpOrigin::McpProposal`）；幂等：已合并再合并 → `alreadyMerged` + `appliedOps = 0`；已拒绝的提案 → `CONFLICT` | `CommitGraph` **没有**"多父合并提交"的 API（`Commit.parents` 是 `Vec` 但 `append` 永远写单父），因此合并提交在主分支上只有一个父；提案分支与合并提交的对应关系由本线的 `Proposal` 记录承担（见 §5 needs-5） |
| `MCP-TOOL-010` | `yeban_reject_proposal` | **真做** | 未知提案 → `PROPOSAL_NOT_FOUND`（带 `proposalId`）；已拒绝再拒 → `alreadyRejected`（幂等）；已合并再拒 → `CONFLICT`；**记录保留**（`status`/`resolvedAt`/`resolution` = 拒绝原因）⇒"拒绝也必须可追溯"；拒绝**不改工程字节** | 未真正"释放无用内存快照"（`CommitGraph` 没有 GC API） |

**一句话**：**十个工具现在全部真的做事** —— 原来的 1 处未接线（`render_master` 的渲染本体）
已由 `line/mcp-render` 接线；`propose_section` 的"配器骨架 + 声部连接"已由 `line/propose-section`
接线（`Op` 侧的前提是 `ADR-0001` D27 把全集从 23 扩到 27）；剩下的缩水只有
`open_project` / `set_macro` 的各项（见上表那两行，逐条写了缩水在哪）。
上一线的 **P1**（"十工具一律 `-32005 NOT_IMPLEMENTED`"）**关闭**，且**本 crate 的工具路径上
不再有任何实现级 `-32005` 出口**（只剩"本平台没有 OS 建议锁"这一条，
见 `docs/ledger/lock-advisory-notes.md`）。`yeban_render_master` 的能力边界与实测数字见
`docs/ledger/mcp-render-notes.md`。

---

## 3. `dryRun` 与 `idempotencyKey` 的证据（不是"我实现了"，是"这个判据证明了它"）

### 3.1 `dryRun` 不改状态：两层保证

**结构性（编译期）**：`dryRun` 走的是 [`domain::plan`]，签名是

```rust
pub fn plan(domain: &Domain, call: &ToolCall) -> Result<Plan, Fault>   // &Domain, 不是 &mut
```

⇒ 借用检查器**不允许**它改动任何状态。这不是"我记得不要写"，而是"写不了"。

**运行期（判据）**：`tests/tools_e2e.rs::dry_run_leaves_the_project_bytes_and_commit_count_untouched`
对 7 个工具各做一次 `dryRun`，每次都断言**四个量**逐项不变：

| 判据 | 断言 |
| :--- | :--- |
| 工程内容 | 前后 `serde_json::to_string_pretty(YebanProjectV1)` **逐字节相同**（`assert_eq!(bytes_after, bytes_before)`） |
| 内容摘要 | SHA-256 前后相同 |
| 提交图谱 | `Domain::commit_count()` 前后相同（`CommitGraph` 一条提交都没多） |
| 提案表 | `Domain::proposal_count()` 前后相同 |
| 幂等缓存 | `Dispatcher::idempotency_len()` 仍为 0（`dryRun` 不写缓存） |

**注入证据**：把 `dryRun` 分支改成"先 `domain::execute` 再返回预览"（注入 A），
`dry_run_leaves_the_project_bytes_and_commit_count_untouched` **变红**
（`24 passed; 1 failed`）。还原后 25/25 全绿。

**语义诚实性**：`dryRun` 做**真**领域校验，因此"没有活跃工程"时它返回**带内**领域失败
（`NO_ACTIVE_PROJECT`）而不是伪造成功。判据
`dry_run_reports_why_it_would_fail_instead_of_pretending_success` 对 6 个工具钉住这一点；
判据 `dry_run_preview_matches_what_the_real_call_commits` 钉住"预览里的 op == 真调用提交的 op"（逐字节）。

### 3.2 `idempotencyKey` 真的幂等：两层保证

**结构性**：`dispatch.rs` 的管线顺序是 `⑤ dryRun 短路 → ⑥ 幂等缓存查询 → ⑦ domain::execute`。
命中缓存就**永远到不了第 ⑦ 步**，因此"不重复施加"是顺序保证的，不是靠函数内部自觉。

**运行期**：两条端到端判据各用**两种不同的可观测量**证明：

| 判据 | 用什么量证明"只施加一次" |
| :--- | :--- |
| `same_idempotency_key_applies_exactly_once` | `Domain::proposal_count()`（提案表条数）**与** `Domain::commit_count()`（提交数）在第二次调用后都不变；第二次响应 `replayed == true` 且主体与首次逐字节相同；**不同 key** 视为新请求（两条计数各 +1） |
| `idempotent_merge_does_not_apply_the_batch_twice` | 第二次同键合并后 `commit_count()` 不变**且** `project_bytes()`（工程逐字节文本）不变 ⇒ `Op::Batch` 没有被施加两次 |

另有一条领域层幂等（不走缓存也成立）：已合并的提案再合并返回 `alreadyMerged: true, appliedOps: 0`。

**注入证据**：把幂等查询改成永不命中（注入 B / B′），

- `--lib` 目标：`dispatch::tests::idempotency_replays_the_same_result_with_the_current_id`、`dispatch::tests::distinct_keys_do_not_collide_and_cache_is_ordered` 变红；
- `--test tools_e2e` 目标（**必须单独跑**：cargo 在 lib 目标红掉后不会继续跑集成目标，这是 L12/L15 那条"先确认你读的是什么"的纪律）：
  `same_idempotency_key_applies_exactly_once`、`idempotent_merge_does_not_apply_the_batch_twice` 变红。

还原后两侧全绿。

**重放响应的形状**（自 2026-10-07 起是契约的一部分）：命中缓存的 `result` **不是**裸
`ToolResponse`，而是 `{"replayed": true, "response": <用当前 id 重组的完整 JSON-RPC 响应>}`
（构造点 = `crates/yeban-mcp/src/dispatch.rs` 的 `replay_value`；内层 `response.result`
才是首次的 `ToolResponse`，逐字节相同）。契约的根因此是
`oneOf(ToolCall, ToolResponse, ReplayedToolResponse)`，并有**真实管线**产出的样本
`mcp-tools.response.replayed.json` 与 `tests/contract.rs` 的结构断言。
在这之前，这个信封**不在** `schemas/mcp-tools.schema.json` 里
（实测 `grep -c 'replayed' schemas/mcp-tools.schema.json` ⇒ `0`），会校验 schema 的客户端
会拒收重放响应。

### 3.3 原子保存的证据

`tests/tools_e2e.rs::save_into_a_read_only_directory_fails_with_io_error_and_keeps_the_original`：

1. 先造一份**原文件**并打开；
2. 真合并一条提案（把"未保存标记"变成真）；
3. `chmod 0555` 父目录（临时文件创建必然失败）；
4. 断言保存返回 `IO_ERROR`、**原文件逐字节不变**、目录里**没有 `.tmp-` 残留**；
5. 恢复权限后同一次保存成功，且**磁盘字节 == 内存工程**、未保存标记清掉。

`error::code_for_io` 的 `DISK_FULL` 分支用合成 `io::Error` 钉住
（`StorageFull` / `QuotaExceeded` / 裸 `ENOSPC=28`，Linux 与 macOS 同号）。

**注入证据**：在 `write_then_replace` 里加一句"先原地截断目标文件"（注入 C），
`save_into_a_read_only_directory_fails_with_io_error_and_keeps_the_original` **变红**
（返回了 `IO_ERROR`，但原文件已经被截断成 0 字节）。还原后全绿。

### 3.4 错误码纪律的证据

判据 ⑥ 分成两半：

- `implementation_error_code_catalog_equals_the_contract_enum_exactly`：`ErrorCode::SCHEMA_CONTRACT`
  与**直接读 `schemas/mcp-tools.schema.json`** 得到的 `enum` **集合完全相等**（双向包含 + 计数 20）；
- `every_emitted_error_code_is_inside_the_contract_enum`：跑一遍 60+ 次真实调用，
  收集**实际产出**的每一个 `ToolResponse.error.code`，断言每个都是契约 enum 的成员（实测覆盖 13 个不同的码）。

**注入证据**：把 `SCHEMA_CONTRACT` 里的 `DISK_FULL` 换成重复的 `BUSY`（模拟契约/实现漂移，注入 D/D′），
`--lib` 变红 `tools::tests::error_code_catalog_covers_the_union_contract_exactly` 与
`samples::tests::dry_run_response_sample_is_a_contract_valid_tool_response`；
`--test tools_e2e` 变红 `implementation_error_code_catalog_equals_the_contract_enum_exactly`。还原后全绿。

### 3.5 提案可逆的证据（复用模型层，不写第二套）

`proposal_ops_are_reversible_through_the_model_inverse`：合并一条提案 → 工程真的变了
（`assert_ne!(after, before)`）→ 对 `Proposal::ops` 逐条调用 **`StampedOp::apply_inverse`**
（即 `Op::invert` 的落点）→ 序列化字节回到合并前（`assert_eq!` 逐字节）。

本 crate 的 `src/` 里**没有任何**自定义 `invert`：`grep -rn "fn invert" crates/yeban-mcp/src`
**零命中**。这条判据因此同时钉住"逆操作只有一份事实源"。

---

## 4. 本机验证 vs 交给 CI

### 4.1 本机（Apple M2，全部真跑过）

```bash
bash scripts/gates/run-gates.sh crate yeban-mcp        # exit 0
bash scripts/gates/run-gates.sh light                  # exit 0
bash scripts/dev/cargo-local.sh test -p yeban-mcp      # 192 = lib 152 + bin 0 + contract 15 + tools_e2e 25 + doc 0
bash scripts/dev/cargo-local.sh test -p yeban-mcp --features mcp-http   # 192 条（同上）
bash scripts/dev/cargo-local.sh clippy -p yeban-mcp --all-targets -- -D warnings            # exit 0
bash scripts/dev/cargo-local.sh clippy -p yeban-mcp --all-targets --features mcp-http -- -D warnings  # exit 0
bash scripts/dev/cargo-local.sh fmt --all --check      # exit 0
bash scripts/dev/cargo-local.sh run -p yeban-mcp --example export_mcp_samples -- --out target/schema-samples
python3 scripts/gates/validate_schemas.py --samples-dir target/schema-samples   # exit 0（11 份实例全过 + 2 份 .meta. 显式 skip）
```

`crate yeban-mcp` **没有被 SKIP**：`yeban-model` 不在 `run-gates.sh` 的重依赖正则名单里，
而它依赖表里确实只有 `serde`/`serde_json`/`sha2`/`thiserror`/`ulid`（纯 Rust）。
因此本线的 `clippy -D warnings` 与全部测试都是**本机实测**，不是"留给 CI"。

> ⚠ **2026-10-05（`line/propose-section`）读数更新**：本节上一段的"没有被 SKIP"**已经过期**。
> `yeban-mcp` 现在还有一个 `line/mcp-render` 接进来的 `yeban-render`（rayon/hound/midly）
> 与 `yeban-decode`（symphonia/rubato）⇒ 本机执行
> `bash scripts/gates/run-gates.sh crate yeban-mcp` 得到的是
> `SKIP yeban-mcp 含重依赖, 本机不编译 (交给 GitHub CI)`。
> `line/propose-section` 因此把"骨架生成"抽成 **零重依赖模块** `src/domain/section_build.rs`，
> 在本机用裸 rustc 真跑（`bash scripts/dev/cargo-local.sh build -p yeban-model` +
> `rustc --edition 2024 --test -D warnings crates/yeban-mcp/verify/section_pure.rs
> --extern yeban_model=… --extern serde_json=… -L dependency=target/debug/deps`
> ⇒ **25 passed; 0 failed**，另跑 `clippy-driver -D clippy::all` ⇒ exit 0）。
> `crate yeban-mcp` 的 clippy 与端到端判据**只有 CI 判决算数**
> （严格区分见 `docs/ledger/propose-section-notes.md` §7）。

### 4.2 注入 → 变红 → 还原（**每条都真做过，退出码为准**）

方法：把 `dispatch.rs` / `store.rs` / `tools.rs` 备份到 `/tmp/td-drill/`，
用 Python 精确替换（`assert t.count(old) == 1`，防止注入无效 —— 即 L3 的纪律），
跑 `cargo-local.sh test`，`grep -E "^test .* FAILED"` 记录红掉的判据名，再从备份还原并跑一遍全绿。

| # | 注入 | 变红的判据（实测） | 还原 |
| :--- | :--- | :--- | :--- |
| **A** | `dryRun` 分支先执行 `domain::execute` | `dry_run_leaves_the_project_bytes_and_commit_count_untouched`（e2e：`24 passed; 1 failed`） | ✅ 25/25 |
| **B / B′** | 幂等缓存查询改成永不命中 | **lib**：`idempotency_replays_the_same_result_with_the_current_id`、`distinct_keys_do_not_collide_and_cache_is_ordered`；**e2e（单独跑）**：`same_idempotency_key_applies_exactly_once`、`idempotent_merge_does_not_apply_the_batch_twice` | ✅ 全绿 |
| **C** | `write_then_replace` 先原地截断目标文件 | `save_into_a_read_only_directory_fails_with_io_error_and_keeps_the_original`（e2e：`24 passed; 1 failed`） | ✅ 25/25 |
| **D / D′** | `SCHEMA_CONTRACT` 的 `DISK_FULL` 换成重复的 `BUSY` | **lib**：`error_code_catalog_covers_the_union_contract_exactly`、`dry_run_response_sample_is_a_contract_valid_tool_response`；**e2e（单独跑）**：`implementation_error_code_catalog_equals_the_contract_enum_exactly` | ✅ 全绿 |

**这一轮本身的方法论收获**（值得写进账本）：第一遍跑注入 B/D 时**只看到 lib 目标红**——
`cargo test` 在第一个失败的目标之后就停了，因此集成目标**根本没跑**。
如果就此写成"e2e 判据也红了"，那就是 L12/L15 同族的假读数。第二遍显式 `--test tools_e2e` 才拿到真结论。

> **2026-10-05 追加（`line/propose-section`，3 条）**：本机编不动 `yeban-mcp` 整个 crate，
> 因此注入取在**零重依赖**的 `section_build.rs` 上，用裸 rustc 脚手架取证
> （备份 → Python 精确替换 → 重编译重跑 → 还原后 **sha256 比对**确认逐字节回到原状）。
>
> | # | 注入 | 变红的判据（实测） | 还原 |
> | :--- | :--- | :--- | :--- |
> | **E** | 骨架生成改成**空操作**（不加 `AddClip`） | `10 passed; 15 failed` —— `skeleton_and_voice_routing_really_exist_after_applying`、`unwired_is_derived_from_the_real_ops`（`unwired` **自己**报回 `clipPoolEntries`）、`op_summary_matches_the_real_delta`、`skeleton_ids_are_never_nil_and_are_distinct` … | ✅ `25 passed; 0 failed`（sha256 `e00772…` 与备份一致） |
> | **F** | **连接生成整段删掉**（不加路由节点、不加路由边） | `20 passed; 5 failed` —— `skeleton_and_voice_routing_really_exist_after_applying`、`unwired_is_derived_from_the_real_ops`（报回 `routingEdges`）、`routing_edges_are_never_cyclic`、`a_master_bus_missing_from_the_node_table_is_added_once`、`an_existing_master_bus_node_is_not_added_twice` | ✅ 同上 |
> | **G** | 把 `unwired` **加回来**（恒返回两个旧键） | `24 passed; 1 failed` —— 精确红一条：`unwired_is_derived_from_the_real_ops` | ✅ 同上 |
>
> **诚实区分**：E/F/G 变红的是**本机**判据；CI 侧对应的机械保护是
> `tests/tools_e2e.rs::propose_section_creates_a_real_section_and_is_deterministic` 里的
> `assert_eq!(first["data"]["unwired"], json!([]))`（本机跑不了，由 CI 判）。


### 4.3 交给 CI 的部分

- `rust (workspace)` 全量腿：本机**不能**跑（`--workspace` 被 `cargo-local.sh` 直接拒绝）。
- `checks` 腿的 `jsonschema` 对账：本机**能**跑（上面 4.1 已跑，`exit 0`），CI 上是同一命令。
- 跨架构/基准/fuzz：本线**没有**新增打点，不涉及。

---

## 5. 边界 / needs / pending / TODO(hoist)

### 已知边界（**不是**缺陷，是本线明确没证明的事）

| # | 边界 | 说明 |
| :--- | :--- | :--- |
| boundary-1 | ~~`Op` 全集的**表达力缺口**已实测，但只在本线内部规避~~ ⇒ **已关闭**（2026-10-05，`line/propose-section`） | 缺口本身由 `ADR-0001` **D27**（`Op` 23 → 27）关闭；`line/propose-section` 完成**下游接线**：`AddClip` + `AddClipPlacement` + `AddRoutingNode` + `ConnectRouting` 真的产出骨架与声部连接，`unwired` 改为推导（见 needs-1） |
| boundary-2 | `DISK_FULL` 只有**映射判据** | 真把磁盘写满需要 root 挂 tmpfs；本机与 CI 都不做。判据用合成 `io::Error`（`StorageFull`/`QuotaExceeded`/`ENOSPC`）钉住映射函数 |
| boundary-3 | `.yeban.lock` 只有"原子创建 + 存在即拒" | 没有 `fcntl`/`LockFileEx` 建议锁、没有心跳/陈旧锁抢占。**崩溃会留下永久锁**（规范允许 CLI `--force-unlock`，本线未实现） |
| boundary-4 | 工程文件是**裸 JSON** | `ARCH-SEC-003` 要求 ZIP 容器（`project.json` + `history.dag` + `assets/{sha256}`，含 Zip-Slip 与解压炸弹防御）。任务书指定用 `YebanProjectV1` JSON；容器属于别的所有者 |
| boundary-5 | `CommitGraph` 只有**单父** `append` | 提案分支由 `genesis` 建成孤立根提交；合并提交在主分支上单父。`Commit.parents` 是 `Vec` 但无 API 可写多父 |
| boundary-6 | `yeban_render_master` 的 `BUSY` 不可达 | 领域状态单线程同步 ⇒ 没有"已有渲染在跑"的窗口。接线到真正异步渲染管线时才可达 |
| boundary-7 | 表格里给 `yeban_render_master` 的声明错误码之外，本线会多产几个**契约内**的码 | 例：`yeban_save_project` 无活跃工程 → `NO_ACTIVE_PROJECT`（§7.2 那一行没列它）。这些码**全在** D25 的 20 值联集内，逐条有判据（§3.4） |

### needs（需要裁决 / 需要别的所有者接线）

| # | 项 | 性质 | 建议 |
| :--- | :--- | :--- | :--- |
| ~~**needs-1**~~ | ~~`ARCH-OPS-001` 的 `Op` 全集缺 **`AddClip`/`RemoveClip`** 与 **`AddRoutingNode`/`RemoveRoutingNode`**~~ ⇒ **已关闭**（2026-10-05） | **规范缺口已裁决并落地**：`ADR-0001` **D27**（= `HD-12`，2026-10-04 追认）把全集扩到 **27** 并同步了 `schemas/ops.schema.json`；本线（`line/propose-section`）把 `yeban_propose_section` 的骨架与声部连接**真的**接上，`unwired` 改为**从真实 `opKinds` 推导**（代码做了 ⇒ 报空）。真实 JSON 增量 / 逆操作 sha256 / 3 次注入见 `docs/ledger/propose-section-notes.md` |
| **needs-8** | `clip_pool` 的**材料创建**没有任何工具 | 真实能力缺口（`line/propose-section` 实测） | `yeban_propose_section` 现在要求 `clip_pool` 里至少有一条"MIDI 且至少一个音符"的材料，否则如实报 `CLIP_NOT_FOUND`（`data.missing = "usableClipPoolEntries"`）。但 `Op::AddClip` 虽然存在，**没有任何 MCP 工具**能让 Agent 把片段放进池子（`yeban_edit_notes` 需要已存在的 `clipId`）⇒ 空池工程做不了配器。建议：在 §7.2 层面给"创建片段"一个工具形状，或明确"配器前必须由导入/人工路径准备材料" ⭐ **更正（2026-10-09）：本条已被 `f1098e2` 关闭** —— `yeban_edit_notes` 现在有创建路径（`arguments.create: true`，实现 `crates/yeban-mcp/src/domain/notes.rs` 的 `compile_create`）：`clipId` 是**将要新建的**片段身份，`ops` 的 `add` 折成**一条** `Op::AddClip` 的初始内容（`crates/yeban-mcp/src/domain/notes.rs:425`），因此**既有**工程能创建 MIDI 片段池条目，空池工程做不了配器这个死角被打开。四条响亮失败：池里已有该身份 ⇒ `CONFLICT`（`reason = clipAlreadyExists`）／`ops` 里有 `add` 之外的操作 ⇒ `INVALID_PARAMETER_RANGE`（`reason = createRequiresAddOps`）／两个 `add` 抢同一音符身份 ⇒ `INVALID_PARAMETER_RANGE`（`reason = duplicateNoteId`）／`add` 为空 ⇒ `INVALID_PARAMETER_RANGE`。`f1098e2` 新增 **8** 个 `#[test]` 函数（量法 `git show f1098e2 -- <文件> | grep -c '^+.*#\[test\]'`：`crates/yeban-mcp/src/domain/notes.rs` **6** 个 ＋ `crates/yeban-mcp/tests/tools_e2e.rs` **2** 个；⚠️ 该提交的正文写"5 单元 ＋ 3 端到端"，与逐字读数不符，此处按实测记）；端到端的关闭判据是 `crates/yeban-mcp/tests/tools_e2e.rs` 的 `needs_8_create_true_supplies_the_midi_material_arranging_requires`，它把同一份工程走两遍（先证 `CLIP_NOT_FOUND`，再证 `yeban_propose_section` 成功）。⚠️ 原句保留不改（它是 `line/propose-section` 当日的真话）；本次是**加带日期的更正**，不是改写引文。 ⭐ **更正（2026-11-26，T-FIX-650 `bd8d2430`）**：上面「`ops` 里有 `add` 之外的操作 ⇒ `INVALID_PARAMETER_RANGE`（`reason = createRequiresAddOps`）」一句已过期 —— `create: true` 现在还放行纯音轨元数据（`setTrackName` / `setTrackColor`），与 `add` 同批原子施加（对照表见 `crates/yeban-mcp/src/domain/notes.rs` 模块头三条响亮失败口径表及 `compile_create` 文档）；只有 `add` / `setTrackName` / `setTrackColor` 之外的形态（`delete` / `move` / `velocity` / `transposeClip` / 设备级 / 自动化级 / `removeClip`…）仍以 `createRequiresAddOps` 拒绝，指向不存在的音轨则整批不建片段（`ENTITY_NOT_FOUND`）。原句保留不改。 |
| **needs-9** | 风格/声部表与**调式语义**是否应从 `yeban-theory` 取 | 集成者要求登记（本线**未接线**） | 现状：风格/声部仍是本地 4 行表；`scale` 只用**主音音级**做移调（`D dorian` ≡ `D minor`）。`yeban-theory` 里有真语义：`GenreLibrary::{get,ids,search}`、`GenreRule::{primary_scale,sketch,chords}`、`scale::{Scale::parse,ScaleKind,Scale::pitch_classes,Scale::contains,Scale::degree_of,Scale::diatonic_triads}`、`progression::{Progression::parse,expand}`、`voice_leading::*`。接线会改 `crates/yeban-mcp/Cargo.toml` 的依赖边并动 `Cargo.lock`（本线禁改，且 `yeban-theory` 目前**零消费者**）。留给集成者排期 ✅ **已关闭 2026-10-05（`line/theory-wiring`，`ADR-0001 D49`）**：风格清单与调式语义已改为从 `yeban-theory` 取（`GenreLibrary::ids()`；`ScaleKind`/`Scale::contains`），`STYLE_PRESETS`(4 行) 与 `MODES`(12 行) **已删除**；实测 `D dorian ⇒ [62,65,69,71,74]` vs `D minor ⇒ [62,65,70,70,74]`（差异恰在第六级）⇒ 此前如实登记的「`scale` 只用主音音级」这一**缩水已消除**。CI run 37254805472 = success。**注意**：`stylePreset` 的合法取值**变了**（旧的 `cinematic-orchestral`/`lofi-beats`/`acoustic-folk` 不再存在，改为 theory 的 182 条流派 ID）—— 见 `theory-wiring-notes.md` §6 的 needs-shape-3。 |
| **needs-2** | `NoteOp` 的 JSON 形状**没有契约** | 规范缺口（`schemas/mcp-tools.schema.json` 把 `ops` 声明为无约束数组；§7.2 只写 `Vec<NoteOp>`） | 本线定义了 `add`/`delete`/`move`/`velocity` 四种 `kind`（见 `domain/notes.rs` 模块头）。建议集成者把它固化成 schema `$defs`，否则第二个实现会漂移 |
| **needs-3** | `.yeban` **ZIP 容器**（`ARCH-SEC-003`）归谁 | 分工不清 | 容器 = `project.json` + `history.dag` + CAS 资产。本线只做 `project.json` 那半。建议明确给 `yeban-model` 或 `yeban-app` 所有，并把 MCP 层的读写换成容器 API |
| **needs-4** | 宏级联的**物理量纲** | 跨层缺口 | `MacroMapping.depth` 是归一化的；参数 min/max 住在设备/参数层而 `ParameterValue` 不携带它们。本线写归一化值并标 `normalized: true`；设备层提供值域解析后必须改成 `false` | ⚠ **2026-10-23 就地更正（`#297`）**：⭐ 本条**已落地**（⭐ 只针对离线渲染与 ⭐ `set_macro` 物化）—— ⭐ `MacroMapping.depth` 改**目标单位**、⭐ `set_macro` 写 **基线 ＋ ⭐ `depth × value`**、⭐ 而 ⭐ **离线渲染在**存在 `Macro` 泳道**时按映射级联**（⭐ 目标为 `Macro`／⭐ 成环／⭐ 空 mappings ⇒ ⭐ 仍报 `macro`）★ ⭐ ⚠ **仍未做**：⭐ **实时监听**（⭐ `engine_host` 的 `macro_lanes` 仍如实统计）＋ ⭐ **`DeviceParam` 的**设备默认值**（⭐ 模型无该字段 ⇒ ⭐ 现用**当前值**）** ＋ ⭐ **同一宏既有泳道又被物化时的去重**（⭐ 代码注释已登记）✓
| **needs-5** | `CommitGraph` 缺 **`create_branch(parent)`** 与 **多父合并提交** API | 模型层 API 缺口 | 现状：`fork_anonymous` 强制 `anon-` 前缀；`append` 永远单父。建议补两个 API，让"Musical PR"的 DAG 关系由 `CommitGraph` 而不是 MCP 层的 `Proposal` 记录承担 |
| ~~**needs-6**~~ | ~~风格预设表 / 音阶表 / 发声数上限 32 / `bars` 上限 64~~ ⇒ **已接线**（run **37254805472** = ✅ success，tip `dba2b19`，2026-10-05，`line/theory-wiring`，`ADR-0001` **D49**） | 本地决策（规范未给） | **当时**：机制是承重的（未知 → `STYLE_NOT_FOUND` / `OUT_OF_RANGE`），表的内容可替换：接线 `yeban-theory`/`yeban-services` 的预设库时只改 `domain/section_build.rs` 的常量（**2026-10-05 注**：常量随生成器从 `section.rs` 搬到 `section_build.rs`；可行性见 needs-9）。**现在（已接线）**：本地的 `STYLE_PRESETS`（4 行）与 `MODES`（12 行）**已删除**，改成按需消费 `yeban-theory` —— 风格合法集合 = `GenreLibrary::ids()`（182 条，未知仍由 `GenreLibrary::get` 判成 `STYLE_NOT_FOUND`，错误语义**未**放松，判据钉住）、调式 = `ScaleKind`（16 变体穷尽表，名字取自 `ScaleKind::name()`）、声部数 = 该流派全部典型走向里**和弦构成音数**的最大值 ⇒ `D dorian` ≢ `D minor`（逐音断言）。依赖边 `yeban-mcp → yeban-theory` **只加一行**（`Cargo.lock` 只多 `"yeban-theory"` 一行）。CI 判决见 `docs/ledger/theory-wiring-notes.md` §7.1（`rust (workspace 全量)` 腿跑了 `yeban-mcp` 的 clippy + 全部判据）。仍未接线的另一半见该文件 §6 的 needs-shape-1/2：theory **没有**乐器/声部命名规则，声部名（`Bass/Alto/Soprano`、`Bass/Tenor/Alto/Soprano`）仍是本层的角色词表。`bars` 上限 64、声部数护栏仍是本地决策 |
| **needs-7** | 工程文件的**扩展名/锁文件命名** | 本地决策 | 锁文件 = `<工程文件名>.lock`（`demo.yeban` → `demo.yeban.lock`）。规范 §0.2 只写 `.yeban.lock` 这个后缀 |

### pending

| # | 项 | 状态 |
| :--- | :--- | :--- |
| P1（承接 `mcp-core` 台账） | 十工具领域实现未接线 | **本轮关闭**（唯一残留 = 渲染器本体，见 `MCP-TOOL-008`）—— 该残留已由 `line/mcp-render` 关闭：见 `docs/ledger/mcp-render-notes.md` |
| P2（承接） | 冷启动 ≤ 20ms | **已实测（2026-11-22，debug）**：p50 3.32ms / p95 4.91ms（60 次，`scripts/gates/measure_mcp_cold_start.py`）；release/冷盘仍 pending |
| P4 / P5 / P10（承接） | ADR-0001 D25 的两处取舍（联集 20 值、4 个 schema 原有码是否全留）待人类追认 | **仍 pending** |
| P6（承接） | `.yeban.lock` 的 OS 建议锁 / 心跳 / 陈旧锁抢占 | **仍 pending**（本线把"原子创建 + 存在即拒"做实了，见 boundary-3） |
| P7（承接） | 形态 A 内嵌进 `yeban-app` | **能力已就绪、仍未接线**：本线新增 `Dispatcher::domain_mut()` 与 `Domain::open_in_memory()`，app 侧只要注入自己的 `YebanProjectV1` 即可（含 `Domain::set_now_ms` 注入时钟） |

### TODO(hoist)

**没有。** 本线**没有**新增任何第三方依赖：只用根 `[workspace.dependencies]` 里早已登记的
`yeban-model`（它自己用 `serde`/`serde_json`/`sha2`/`thiserror`/`ulid`）。
`tempfile` 也**没有**引入 —— 端到端判据用 `std::env::temp_dir()` 下的唯一子目录 + `Drop` 清理。

---

## 6. 一句话总结

> 上一线留下的 **P1** 关闭：十个工具现在**真的做事**。`dryRun` 不改状态由**借用检查器**
> （`plan(&Domain)`）保证、由**逐字节 + 提交数**判据证明；幂等由**管线顺序**
> （缓存查询在执行之前）保证、由"提案数/提交数/工程字节只前进一次"证明；
> 原子保存由"只读目录下失败且原文件逐字节不变"证明；逆操作**只有一份事实源**
> （`yeban-model` 的 `Op::invert`）。四条注入各自让对应的判据变红，还原后全绿。
> 当时明确没做的一半只有一处 —— `yeban_render_master` 的渲染本体（`line/mcp-render` 已接线，
> 见 `docs/ledger/mcp-render-notes.md`）。实测出的三处**规范/模型层缺口**（`Op` 全集缺 4 个变体、`NoteOp` 无契约、
> `CommitGraph` 缺分支/多父 API）已登记为 needs，本线**不改**规范与 schema。

---

## 7. 本轮 CI 判决（读到什么写什么）

读取方式：`bash scripts/dev/ci-verdict.sh --watch line/tools-domain`

| 轮次 | run id | 头部 | 结论 |
| :--- | ---: | :--- | :--- |
| 第 1 轮（领域实现 + 判据 + 注入演练） | `37228916707` | `ebccd5a` | **全绿**：`plan` 5s / `checks`（fmt / 红线守卫 / schema）35s / `deny`（cargo-deny 开源合规）42s / `lockfile` 18s / `rust (workspace 全量)` 4m26s 全部 ✓；`rust (${{ matrix.crate }})` 0s 跳过（本改动是 workspace 宽，走全量腿） |

**这一轮的读数细节**（避免把"看起来绿"当成"真的绿"）：

- `rust (workspace 全量)` 在 **4m26s** 内跑完了全量 clippy + 全量测试 —— 也就是本线新增的
  `src/domain/**` 与 `tests/tools_e2e.rs` 在 **Linux/CI** 上也真的编译并执行了
  （本机跑过的那 192 条不是"只在 macOS 上成立"）；
- `checks` 腿真的做了跨语言 schema 对账（11 份实例 + 4 份 schema），并且由于本线把
  `mcp-tools.response.dry-run.json` 从"`save_project` 的 dryRun"换成了"`query_project` 的 dryRun"，
  这一轮同时验证了**新样本形状**仍被承重的根 `oneOf` 接受；
- `lockfile` 与 `deny` 绿 ⇒ 新增的 `yeban-model` 依赖边没有破坏确定性锁文件与许可政策。

> 本文件自身是**文档改动**：记录判决的这一次提交会再前进一格。
> 它只改 `docs/ledger/tools-domain-notes.md`，不触碰任何 `crates/**`，
> 因此不影响 §4 的任何判据；但按纪律仍然读回判决（见下表）。

| 轮次 | run id | 头部 | 结论 |
| :--- | ---: | :--- | :--- |
| 第 1 轮补记（本文件 + §7） | 见提交信息 / `ci-verdict.sh` 读数 | — | 见该次运行的 `checks` 腿 |

> **2026-10-05 追加（`line/propose-section`）：`MCP-TOOL-005` 接线后的判决**
> （`bash scripts/dev/ci-verdict.sh --watch line/propose-section`）
>
> | 轮次 | run id | 头部 | 结论 |
> | :--- | ---: | :--- | :--- |
> | 第 1 轮 | `37252440015` | `4a29c9c` | **X**：`rust (yeban-mcp)` / `windows (yeban-mcp …)` 的 `clippy (-D warnings)` 红 —— `error[E0432]: unresolved import super::section_build`（本线把 `mod tests` 里的相对路径写错）；`checks` / `deny` / `lockfile` / `plan` / `rust (yeban-ui-mcp)` ✓ |
> | 第 2 轮 | `37252843215` | `39bfce0` | **X**：clippy 全绿；`tools_e2e` **30 passed; 1 failed** —— 本线判据 ⑦ 的**断言口径写反**（`D minor` 相对 `C minor` 是 +2 半音，我却断言"音级相同"）。同轮 `lib 204 passed`、`contract 18 passed`、其余 4 个测试二进制全绿 |
> | 第 3 轮 | **`37253125714`** | **`05b1a94`** | ✅ **全绿**：`checks` / `deny` / `lockfile` / `plan` / `rust (yeban-mcp)` 1m2s / `windows (yeban-mcp …)` 2m6s / `rust (yeban-ui-mcp)` 2m4s 全部 ✓；`rust (workspace 全量)` 按受影响集合跳过 |
>
> ① 两次红都是**本线自己**的编译/断言错误（不是别人台账的锅），逐条留痕在
> `docs/ledger/propose-section-notes.md` §10；② "本机不可编译 ⇒ 只能靠 CI" 这段代价是
> **如实的**：`run-gates.sh crate yeban-mcp` 在本机 SKIP，两次自伤都发生在
> **本机编不到**的那两个文件里（`section.rs` 的测试模块、`tools_e2e.rs` 的断言）。

---

## 追加（集成者代记）：`boundary-3` 与 `P6` 已被 `line/lock-advisory` 关闭

本线当时如实登记的两处边界**已经过时**，现由 `line/lock-advisory`（CI run 37232643213 绿）关闭：

- **boundary-3 / P6「`.yeban.lock` 无 OS 建议锁 / 没有 SHARED_READ 多读者」** → **已实现**：
  `crates/yeban-mcp/src/domain/lock.rs` 用 `std::fs::File::try_lock`（1.89.0 稳定，**零新增依赖**；
  Unix 底层是 `flock(2)`，因为实测 `fcntl` 的锁在同进程多 fd 之间**不冲突**，拦不住"同进程开两次"）。
  只读打开现在持**共享锁**；`SIGKILL` 后锁文件仍在磁盘上但**立即可接管**（"文件存在 = 被占用"是错的，有判据钉住）。
  跨进程互斥用 `Command` 重跑测试二进制 + **文件握手**验证，不是 sleep 猜时间。
- ⇒ 本线那条 `MCP-TOOL-001` 的"**没有** OS 建议锁"描述不再成立；读 `MCP-TOOL-001` 的实现状态时请以
  `docs/ledger/lock-advisory-notes.md` 为准。
- 仍未闭环的（转记自该线）：**Windows 分支从未编译过**；非 Unix/非 Windows 只有 `UnsupportedPlatform` 映射判据。


---

## 8. 扩展工具：OTCP 音高校正（ADR-0070，`line/yeban-otcp-driver`）

图例同 §2：**真做** = 领域语义完整；**半做** = 真的做了一部分，另一部分明确缩水。

| 规范 ID | 工具 | 状态 | 真做的部分 | 缩水/未接线的部分 |
| :--- | :--- | :--- | :--- | :--- |
| `MCP-TOOL-EXT-OTCP-CORRECT` | `yeban_correct_pitch` | **真做**（提交侧） | 实参关（`keyRoot` 0–11、`scale` 8 值词表、`mode` 只接受 `snapNotes`——其余模式响亮拒绝）；片段解析（音频片段才接、许可证缺失响亮失败）；双重校正拒绝（轨道已挂 OpenTune 外部效果 ⇒ `otcpDoubleCorrection`，**未派生任何进程**）；源制备（`yeban-decode` 解码 → 立体声响亮拒绝 → 重采样到工程采样率 → PCM16 单声道 WAV 落任务目录）；后台线程跑完整流水线（自测 → 导入 → F0 等待 → snap → 导出 → 量测门）；`dryRun` 只预览（不派生线程、不写任务目录）；`predictOnly` 真跑预测（导入→F0→snap→重读音符表），不导出、不交付 | `regenerate` / `notesOnly` 未开放（设计稿 §9 待办：须先无头探查）；`noteOps` 透传 `editNotes`（干跑预测可用），但颤音/漂移参数的往返存活未量测（设计稿 §9 待办）；多 clip / 整轨校正不在 v1；音符表只含 OpenTune **检测**到的音符（过切分，22 音符对 16 音符乐句），不是乐谱音符 |
| `MCP-TOOL-EXT-OTCP-JOB` | `yeban_correct_pitch_job` | **真做** | 读任务收据（运行中 / 成功 / 失败 / 取消四态）；成功任务经提案交付：默认只出提案（工程一位不变，`pendingMerge: true`）；`autoMerge: true` 当场合并（`Op::SetAsset` + `Op::SetClipAsset` 同一批次模拟后建提案再合并；片段资产换新、旧资产索引保留）；重复轮询不重复建提案（收据记 `delivered_proposal_id`，上一轮收据补记失败时按标题找回补记）；失败任务把 §6.2 结构化错误（`block` + `note_gap` + 自测记录）原样带回，**不写任何资产** | 交付要求活跃工程在场（无工程时只回 `delivery.pending`，等工程打开再轮询）；MCP 进程死亡会带走工作线程（子进程 pid 记在收据里，事后可手工回收；见 ADR-0070） |
| `MCP-TOOL-EXT-OTCP-NOTES` | `yeban_correct_pitch_notes` | **半做** | 读收据里的检测音符表（片段寻址走片段→任务索引，内容寻址扫任务目录；无收据 ⇒ `otcpNotesUnavailable`）；返回 `contentId` / `tuningHz` / `totalCount` / 全量音符（`detectedMidi` / `targetMidi` / `offsetCents` / `corrected` / 参数） | **不派生服务端、不做实时检测**：音符只在一次校正任务之后才存在；从未跑过任务的片段查不到音符表（这是 v1 的有意限制，见 ADR-0070） |

**本节的判据**：`crates/yeban-mcp/tests/otcp_tools.rs`（11 组：坏实参 / dryRun 预览 / 二进制未配置 /
立体声拒绝 / 双重校正拒绝 / 未知任务 / 无音符表 / 提案交付 / autoMerge 当场合并 / 收据音符表 /
19 个 reason → Fault 映射）；`crates/yeban-otcp/tests/mock_server.rs`（9 组，mock 服务端）；
`crates/yeban-otcp/tests/real_binary.rs`（13 组 `#[ignore]`，T1–T13，需真二进制，
见 `crates/yeban-otcp/tests/REAL_BINARY_HANDOVER.md`）。
