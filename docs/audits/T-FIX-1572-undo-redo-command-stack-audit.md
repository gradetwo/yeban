# T-FIX-1572 撤销/重做命令栈实现与 docs 一致性审计

- 审计基线：`main` = `495f9102a9b147e8a13491ba856740e61cd60730`（2026-11-29）
- 工作树：`/home/user/yeban-audit1572`（审计时 detached；交付分支 `task/T-FIX-1572`，无未提交改动）
- 任务约束：**只审计、不改代码、不编译**；本报告全部结论来自静态读码、`git grep`、`git blame`、`git log` 和 Python 结构计数。未运行 `cargo`，未跑测试，未生成二进制。
- 审计范围：`Op` 命令类型、`CommitGraph` / `UndoCursor`、`undo_session`、UI `UndoPort` 与时光机、MCP `yeban_undo` / `yeban_redo`、以及所有点名撤销/重做的 docs 与账本条目。
- 结论口径：本报告把“文档说缺失、代码已有”和“文档承诺、代码没有”分开列；历史账本条目按 `AGENTS.md` 的纪律**只建议加注，不建议改写原文**。

---

## 0. 结论先行

1. **命令类型层面是全覆盖的**：`Op` 有 **68 个顶层变体**，`Op::structural_inverse` 有 **68 个一一对应的逆操作臂**，机械核对 `missing=[] / extra=[]`；`schemas/ops.schema.json` 的 `properties.op.oneOf` 也是 **68**。因此“哪些命令可撤销”的答案是 **68/68 可逆**，不是“部分可逆”。
2. **但“可逆”不等于“可安全恢复游标”**：唯一相对型命令 `MoveNote` 让“保存撤销后的工程 → 重开 → 继续撤销/重做”这条路径失去可判定性。`align_with` 用 `invert(doc).is_ok()` 猜“这一 op 是否已应用”，对 `MoveNote` 恒为真；现有判据只用 `ModifyNoteVelocity`，没有覆盖 `MoveNote`。这是本轮最严重的实现缺口（AUD-01）。
3. **栈深度存在两套互相打架的口径**：代码只有 `MAX_STEPS = 10_000` 的**单次调用夹取**，`CommitGraph.commits` 没有任何总量裁剪、Squash 或 100 MB 告警；路线图 `RSK-23` 却承诺“默认保留最近 10,000 步、支持压缩冷分支”。`undo-wiring-notes` 甚至把容量问题推到“无限撤销历史”那一层。这是文档承诺与实现不一致（AUD-05）。
4. **合并规则在“提交”侧是原子的，在“多步撤销/重做”侧不是**：一次会话提交固定包成一条 `Op::Batch`，在克隆体上整批试跑，失败不落盘；但 `undo_with` / `redo` 的多步循环每成功一步就推进游标，后续失败不回滚，工程会停在中间态。`ActionOutcome::Refused` 注释却承诺“工程与游标一位不动”。（AUD-02）
5. **文档有三处大面积陈旧**：`DEVELOPMENT_LEDGER` 的“零调用者”旧审计、`feature-alignment` 第 82 行仍写 `MCP 无/待接线`、`undo-wiring-notes` 的行号与 needs 表；其中不少“未实现”已被当前 main 实现。另有行号漂移数百到数千行，已经不能作为可复核证据（AUD-03 / AUD-04）。
6. **仍有三个已登记但未实现的能力**：10,000 步历史保留 / Squash / 内存阈值（AUD-05）、真正的分支/合并 DAG 视图（AUD-06）、OS 物理扫描码键盘事件源（AUD-08）。这三项不应被“撤销已接线”的结论掩盖。

严重度汇总：P1 = 3 项（AUD-01、AUD-02、AUD-03）；P2 = 4 项（AUD-04、AUD-05、AUD-06、AUD-07）；P3 = 2 项（AUD-08、AUD-09）。总计 9 条可立线规格。

---

## 1. 命令类型：68/68 可逆，但有一类相对命令

### 1.1 机械计数

| 检查 | 结果 | 证据 |
| :--- | :--- | :--- |
| `pub enum Op` 顶层变体 | **68** | `crates/yeban-model/src/ops.rs` 的 `pub enum Op {` 花括号配对；本审计用 Python 逐行提取，非目测 |
| `structural_inverse` 的 `Self::<Variant>` 臂 | **68 个唯一变体** | 同文件 `fn structural_inverse` 完整花括号体；`missing=[] / extra=[]` |
| `schemas/ops.schema.json` | **68** | `properties.op.oneOf` 的长度 |
| 相对型命令 | **1 个：`MoveNote`** | `ops.rs:180-200`；其余都是绝对值或成对旧/新载荷 |
| 已知边界 | `MoveNote` 的 `i64::MIN` 反取 | `ops.rs:8726-8750` 的 `inverting_a_min_delta_move_note_is_rejected_not_wrapped` 明确拒绝，不 wrapping |

### 1.2 按族统计

| 族 | 数量 | 变体 |
| :--- | ---: | :--- |
| 音符级 | 8 | `AddNote`、`DeleteNote`、`MoveNote`、`ModifyNoteVelocity`、`SetNoteTiming`、`SetNoteExpression`、`SetNotePitchShape`、`SetNotePitchBendPoint` |
| 片段 / 片段池 / 摆放 | 14 | `AddClipPlacement`、`RemoveClipPlacement`、`AddClip`、`RemoveClip`、`SetClipName`、`SetClipGain`、`SetClipAsset`、`SetClipPlacementDuration`、`SetClipPlacementMuted`、`SetClipPlacementOffset`、`SetClipPlacementLoop`、`SetClipPlacementFade`、`MoveClipPlacement`、`MoveClipPlacementToTrack` |
| 音轨 | 13 | `AddTrack`、`RemoveTrack`、`MoveTrack`、`SetTrackMute`、`SetTrackColor`、`SetTrackSampler`、`SetTrackLaneChains`、`SetTrackPreset`、`SetTrackName`、`SetTrackSolo`、`SetTrackDelay`、`SetTrackTune`、`SetTrackPolarity` |
| 路由 | 5 | `ConnectRouting`、`DisconnectRouting`、`AddRoutingNode`、`RemoveRoutingNode`、`SetRoutingGain` |
| 设备 / 宏 | 8 | `SetDeviceBypassed`、`SetDeviceName`、`InsertDevice`、`RemoveDevice`、`MoveDevice`、`SetParam`、`SetMacro`、`SetMacroMappings` |
| 文档级 / 资产 | 11 | `SetTransportConfig`、`SetTempo`、`SetAuthor`、`SetTitle`、`SetLyrics`、`SetTimeSignature`、`SetTempoPoint`、`SetTimeSignaturePoint`、`SetKeySignature`、`SetAsset`、`RemoveAsset` |
| 自动化 | 4 | `SetAutomationPoint`、`RemoveAutomationPoint`、`SetAutomationLane`、`RemoveAutomationLane` |
| 段落 / 场景 | 4 | `SetSection`、`RemoveSection`、`SetScene`、`RemoveScene` |
| 批处理 | 1 | `Batch` |
| **合计** | **68** | 与附录 A 全表逐项对应；族表按不重复口径计数 |

### 1.3 各命令的可撤销性结论

- **66 个“绝对 / 成对”命令**：逆操作是“交换旧值/新值”或“用 `previous_*` 完整载荷把删除的实体放回”，不依赖当前值猜测，均可逐字节恢复（前提是前置条件成立）。
- **1 个相对命令 `MoveNote`**：逆操作是把 `delta_tick` / `delta_pitch` 取反；除 `i64::MIN` 被明确拒绝外，可逆，但**不可判定“当前处于移动前还是移动后”**。这是 AUD-01 的根因。
- **1 个批处理 `Batch`**：逆操作是**逆序**对子 op 逐个取逆；嵌套 `Batch` 也按递归处理，算一步撤销。
- **`MoveDevice` 不是相对命令**：当前模型字段是 `from_slot` / `to_slot` 绝对值（`ops.rs:891-898`），逆操作交换槽位。但 `ops.rs:180-183` 的注释仍写“另一条是 `Op::MoveDevice` 的增量”，这是陈旧代码注释，见 AUD-09。
- **`SetAsset` / `RemoveAsset`**：模型状态可逆；但撤销 `RemoveAsset` 只恢复条目引用，不承诺重新落盘 CAS 字节。这是资产层边界，不是撤销栈缺失。

### 1.4 不进入撤销栈的命令（按设计）

| 命令 | 原因 | 证据 |
| :--- | :--- | :--- |
| `UiAction::OpenUndoTree` / `CloseUndoTree` / `ToggleUndoTree` | 只改界面运行态 | `undo.rs:125-130`，`ActionOutcome::DisplayOnly` |
| `UiAction::SelectTool` | 视图状态，不动工程 | `undo.rs:109-112`；`host::wire_tool_select` |
| `UiAction::ExportDiagnostics` | 导出诊断包，工程状态不变 | `undo.rs:107-108`；D56 |
| 选择、滚动、缩放、轨道高度 | 视图状态，不在 `Op` 词汇内 | `HostAction` / view state；`undo.rs` 注释 |
| `yeban_open_project` / `save_project` / `close_project` / `query_project` / `render_master` / 诊断导出 | IO / 只读 / 外部副作用，不是模型 `Op` | `tools.rs` 对应 `SideEffect`；不作为撤销栈成员 |
| `yeban_merge_proposal` | 合并动作本身是一个 `Op::Batch`，可被一步撤销；提案分支的创建/拒绝不是“编辑工程”的同一语义 | `undo_session::commit_merge`；`yeban-mcp` proposal 路径 |

---

## 2. 栈深度：单次 10,000 步，历史总量无上限

### 2.1 实际读数

| 维度 | 实测 | 证据 |
| :--- | :--- | :--- |
| 单次 `yeban_undo` / `yeban_redo` 的最大步数 | **10,000** | `MAX_STEPS = 10_000`，`undo_session.rs:89-90`；`plan_undo_ops` 的 `steps.clamp(1, MAX_STEPS)`，`:597-609` |
| MCP 契约的 `steps` 上限 | **10,000** | `schemas/mcp-tools.schema.json:1338`、`:1360` 的 `maximum: 10000` |
| 提交历史总量 | **无上限**：`CommitGraph.commits: BTreeMap` 全量保留 | `crates/yeban-model/src/commit.rs` 的 `CommitGraph` 字段；全仓 `prune/squash_history/MAX_HISTORY` 在撤销路径 0 命中；`encode_history_dag` 写全图 |
| 快照间隔 | **每 256 次提交**一个快照引用 | `SNAPSHOT_INTERVAL = 256`，`commit.rs:50`；`snapshot_due_at_depth` |
| 时光机可见节点 | **最多 6 个**（活跃 first-parent 链） | `UNDO_TREE_MAX_NODES = 6`，`host.rs:23989`；`undo_tree_projection` 取 `ancestry` 前 6 个，`hidden = len - 6`，`host.rs:24004-24024` |
| Redo 栈 | **不是独立栈**：`UndoCursor.skip` 记录“已撤销步数”，重做 = 正向重放 | `UndoCursor`，`commit.rs:206-240`；`redo`，`undo_session.rs:738-795` |
| 游标持久化 | **不落盘**；保存重开时由 `(文档, 图谱)` 推导 | `UndoCursor` 刻意不实现 `Serialize`；`align_with`，`undo_session.rs:252-277`；`open_with_graph_from_shared`，`:939-950` |
| 历史内存阈值 / 告警 | **没有实现** | 全仓无 `>100 MB` 告警、无历史字节计量；`RSK-23` 只在路线图里 |

### 2.2 关键结论

- **“10,000 步”在两个地方含义不同**：`MAX_STEPS` 是**一次调用**最多撤/重做多少步，不是“历史只保留最近 10,000 步”。历史仍可累积到 >10,000，用户重复调用仍能继续撤。
- `RSK-23` 的“默认保留最近 10,000 步操作历史；支持制作人手动或自动压缩（Squash）冷分支；撤销树内存占用 >100 MB 告警”**三条都没有对应实现**。`undo-wiring-notes` 的“容量/裁剪策略在无限撤销历史那一层”与路线图直接冲突。
- `SNAPSHOT_INTERVAL=256` 只决定“哪些 Commit 带快照点占位引用”，不是历史裁剪；`CommitGraph.commits` 仍然全量存在。
- 6 个节点只是**画布上限**，不是撤销深度；`hidden` 会如实报“更早的 N 个版本未画出”，这是诚实的，但不能替代历史裁剪。

---

## 3. 合并规则：提交原子，多步不原子，合并父集合有静默降级

### 3.1 实际规则

| 规则 | 实测 | 证据 |
| :--- | :--- | :--- |
| 一次会话提交 = 一条 `StampedOp` = 一条 `Op::Batch` | `commit_with` 无条件把 `request.ops` 包成 `Op::Batch`，再包成单元素 `vec![StampedOp]` | `undo_session.rs:526-541` |
| 提交的原子性 | 先在 `project.clone()` 上 `batch.apply`，成功才写提交、替换权威工程 | `undo_session.rs:542-589` |
| `Op::Batch` 的逆 | 逆序对子 op 取逆；嵌套批递归 | `ops.rs` 的 `structural_inverse` `Batch` 臂 |
| 多步撤销的原子性 | **不原子**：`undo_with` 每成功一步 `cursor.skip += 1`；后续失败直接返回，已应用步骤不回滚 | `commit.rs:892-918` |
| 多步重做的原子性 | **不原子**：`redo` 每成功一步 `state.cursor.skip -= 1`；后续失败直接返回 | `undo_session.rs:738-795` |
| 多父合并 | `append_merge` 父集合 = `[当前分支头] ++ merge_parents`，第一父恒为当前分支头；仍算一个提交/一步撤销 | `commit_merge`，`undo_session.rs:493-523` |
| 合并时已有撤销步 | `cursor.skip > 0` 时走 `fork_anonymous`，`merge_parents` 被**忽略**，写出单父提交；调用方必须从图谱读回真实父集合 | `undo_session.rs:502-506`、`:546-580` |
| 命令合并 / 同一手势多 op | 没有通用“合并窗口”或时间窗 coalescing；每个调用方自己决定一次提交的 ops 集合。UI 的 `commit_ops` 生产调用点有 89 处文本命中，分布在 8 个 app 源文件 | `grep -RIn -F 'commit_ops(' crates/yeban-app/src` |
| 相对命令的重复施加 | `MoveNote` 不能判定重复施加；第二次会把增量再加一次。工具面靠 `idempotencyKey` 缓存挡住 | `ops.rs:180-195` 注释；`undo_session.rs:425-438` |

### 3.2 合并规则的具体风险

1. **多步撤销/重做中途失败会留下“半截”工程**。`UndoOutcome` 只在全部成功后返回；一旦中途失败，调用方只能拿到错误，但 `project` 已经变了，`cursor.skip` 也已前进/后退了若干步。`ActionOutcome::Refused` 的注释“工程与游标一位不动”（`undo.rs:216-217`）在这个路径上不成立。AUD-02。
2. **合并提案后撤销再合并，会静默丢失额外父**。`commit_merge` 的文档明确说“调用方必须读回真实父集合”，`yeban_merge_proposal` 也这么做了；但 `undo-wiring-notes` 没有把这条规则写给后续维护者，且没有专门的回归判据。建议补一条“撤销一步后合并提案”的测试，至少钉住 `isMerge=false` 与提案分支仍存活。
3. **“一次提交 = 一步”是写入侧约定，不是图谱不变量**。`Commit.ops` 是 `Vec<StampedOp>`，`CommitGraph::validate` 只校验 ID / 深度 / 父提交 / 分支头，不校验 `ops.len()`；`commit_with` 自己写一条，但 `history.dag` 可以来自第三方/手改。见 AUD-07。

---

## 4. docs 一致性矩阵

### 4.1 文档说“缺失 / 零调用者”，代码已经有

| 文档位置 | 文档原话（摘要） | 当前代码事实 | 结论 |
| :--- | :--- | :--- | :--- |
| `docs/DEVELOPMENT_LEDGER.md:1864-1878` | “撤销/重做：有能力、有判据、**零调用者**”；`UndoCursor` 只在 model 内；UI 唯一 callback 是 `close`；MCP `undo|redo` 0 命中；`Cmd+Z` 不动作 | `host::wire_undo` 有 7 组回调（toggle/close/export/undo/redo/node/revert），`host.rs:24049-24137`；MCP `yeban_undo`/`yeban_redo` 在 `tools.rs:1479/1496`，分派 `domain/mod.rs:3264/3265`；UI `undo.rs:768` 的 `perform`；`main.rs:1204/1281` 接线 | 历史原文已过时；需加注“已被 D45 落地取代”，见 AUD-03 |
| `docs/ledger/feature-alignment.md:82` | UI 列“部分…`wire_callbacks` 只打 stderr”；MCP 列“**无**…没有撤销/重做面”；状态“待接线” | 同一文件的 `:90`、`:114` 已写“有/有/有/四方齐全”；代码同左 | **同文件自相矛盾**；第 82 行是当前对齐表的主行，必须修，见 AUD-03 |
| `docs/ledger/undo-wiring-notes.md` §5 | “新增回调 `undo-step()`…6 节点 DAG 图形仍是硬编码骨架” | `host::wire_undo` 有 `redo-step`、`node-selected`、`revert-to-last-commit`；`undo_tree_projection` 用真实 `Commit::message`，`UNDO_TREE_MAX_NODES=6` + 截断报数 | 部分过时；见 AUD-04 |
| `docs/ledger/undo-wiring-notes.md` §9 needs-2 | “`yeban-app` 没有 `serde_json` 依赖…不能从容器恢复提交图谱” | `yeban-app/Cargo.toml:169` 有 `serde_json`；`commit.rs` 有 `encode_history_dag` / `decode_history_dag`；app 在 `host.rs:11537`、`open.rs:783`、`undo.rs:296` 使用 | needs-2 已完成；需改表，见 AUD-04 |
| `docs/ledger/undo-wiring-notes.md` §9 “生产侧编辑入口” | “本线只接撤销…生产会话的初始撤销深度是 0” | `commit_ops(` 在 `crates/yeban-app/src` 有 89 处文本命中，分布 8 个源文件；host/open/save/recovery/live_surface 都有生产提交路径 | 已过时；见 AUD-04 |
| `docs/ledger/undo-wiring-notes.md` §9 “多步撤销 UI” | “本线只做了 `UndoMany(steps)` 这一层动作与判据” | `undo_node_selected` → `UndoMany`/`RedoMany`，`host.rs:24120-24133`；`tests/undo_tree_navigation.rs` 覆盖节点点击 | 已过时；见 AUD-04 |
| `docs/DEVELOPMENT_LEDGER.md:163` | `MUST-GATE-010 10,000 步撤销守恒 | Op 全变体未实现` | 68/68 逆操作臂；`gate-status.md:27` 已写“已接线”；测试 `state_tree_is_conserved_under_reverse_undo` 在 `ops.rs:8891` | 早期 PENDING 表的历史行；需加注/更新时间，见 AUD-09 |
| `docs/ledger/undo-wiring-notes.md` §8 判据条数 | `undo_session.rs` 的 `#[cfg(test)]` **17 条** | 实际 `#[test]` **21 条** | 计数过时；见 AUD-04 |

### 4.2 文档承诺 / 登记，代码没有

| 文档位置 | 承诺 | 当前状态 | 结论 |
| :--- | :--- | :--- | :--- |
| `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:323`（RSK-23） | “默认保留最近 10,000 步操作历史；支持制作人手动或自动压缩（Squash）冷分支；撤销树内存占用 >100 MB 告警” | 只有单次 `MAX_STEPS`；无总量裁剪、无 Squash、无内存计量/告警 | **未实现**，AUD-05 |
| `docs/ledger/undo-wiring-notes.md` §9 “时光机 DAG 图形” | 真实版本树要画匿名分支/合并（`ARCH-OPS-002`）；6 节点只是硬编码示意 | 代码已真实标签 + 6 节点上限 + 线性边；仍无分支/合并边、无分支切换 | 一半已完成、一半仍缺；AUD-04/AUD-06 |
| `docs/ledger/undo-wiring-notes.md` §9 needs-3 | OS 物理扫描码事件源；Slint 不暴露物理码 | `wire_keys` 只把 `text` 映射成 `LogicalKey`，`perform_key` 的 `PhysicalKey` 只在测试里用 | **仍缺**，AUD-08 |
| `docs/ledger/undo-wiring-notes.md` §9 “redo 栈容量策略” | 本线不需要 redo 栈；容量/裁剪在“无限撤销历史”层 | 无 redo 栈属实，但“无限撤销历史”与 RSK-23 的 10,000 步保留冲突 | 术语冲突，随 AUD-05 一并裁决 |

### 4.3 行号漂移（代表性证据）

`undo-wiring-notes.md` 的 §1 写于基线 `b1d783b`，当前 main 是 `495f9102`。下表只取入口表中的一部分；全部行号都应按符号重取，而不是继续“就地加注”。

| 文档写的 | 文档位置 | 当前实测 | 漂移量 |
| :--- | :--- | :--- | ---: |
| `tools.rs:605` / `:622` | `undo-wiring-notes.md:22` | `1479` / `1496` | +874 / +874 |
| `TOOL_COUNT` 在 `tools.rs:61` | `:22` | `pub const TOOL_COUNT` 在 `124` | +63 |
| `domain/mod.rs:1064` / `:1065` | `:23` | `3264` / `3265` | +2200 / +2200 |
| `plan_undo` / `plan_redo` 在 `:1100` / `:1118` | `:24` | `3370` / `3388` | +2270 |
| `apply_undo` / `apply_redo` 在 `:1480` / `:1516` | `:25` | `8644` / `8687` | +7164 |
| `undo_session.rs:624` / `:634` | `:27` | `undo` 在 `712`；`redo` 在 `738` | +88 / +104 |
| `host.rs:325` / `:295` | `:34` | `24049` / `23954` | +23724 |
| `main.rs:164` / `:180` / `:182` | `:35` | `open_undo_session` 在 `1386`；`wire_undo` 在 `1204`；`apply_undo` 在 `1281` | +1222 / +1024 / +1099 |
| `elements.rs:851` | `:36` | `2607` | +1756 |
| `feature-alignment.md` 的 `commit.rs:750/768`、`host.rs:7908` | `:90` | `commit.rs:871/892`、`host.rs:24049` | +121 / +124 / +16141 |

**结论**：这些不是“个别数字写错”，而是文档把行号当作证据的机制已经失效。AUD-04 的核心验收应是“把行号引用改成 `file::symbol` 锚点”，不是再补一轮数字。

### 4.4 文档内部矛盾

1. `feature-alignment.md:82` 的主行三侧标记 vs 同文件 `:90` / `:114` 的“四方齐全”。前者是汇总行，后者是执行行；阅读者会得到两个相反结论。
2. `DEVELOPMENT_LEDGER.md:163` 的 `MUST-GATE-010 = Op 全变体未实现` vs `gate-status.md:27` 的“已接线”，且 `ops.rs` 的 68/68 逆操作臂是机械可复核的。
3. `undo-wiring-notes.md` 的“无限撤销历史”表述 vs `RSK-23` 的“默认保留最近 10,000 步”。两者不是同义词。
4. `ops.rs:180-183` 说 `MoveDevice` 是相对增量；实际是 `from_slot` / `to_slot` 绝对值（`:891-898`）。代码注释与代码事实不符。

---

## 5. 可立线 issue 规格

以下每条都可以直接拆成一条 issue；验收标准写成“可回红的测试/机械检查”，不写具体实现补丁。本轮不修。

### AUD-01 [P1][bug] 保存撤销后的工程再打开，含 `MoveNote` 的提交无法推导游标，可能重复反向位移

**现状**
`open_with_graph_from_shared` 调 `UndoState::align_with`（`undo_session.rs:939-950`）从 `(文档, 图谱)` 推导 `cursor.skip`。`align_with` 从分支头往回遍历，遇到第一个 `op_is_applied(&stamped.op, project) == true` 就停（`:252-277`）。`op_is_applied` 对非 `Batch` 的定义是 `other.invert(doc).is_ok()`（`:418-422`）。`MoveNote` 的逆操作前置条件只检查“当前音符位置 + 取反增量后仍在合法 tick/pitch 范围内”，不检查当前位置是否等于移动前或移动后的唯一位置（`ops.rs:1648-1663`）。因此无论音符已经移动还是已经撤销，`invert(doc)` 通常都成功，`op_is_applied` 恒为真。

代码自己已经在 `op_applied_state_is_indeterminate` 中承认 `MoveNote` 不可判定（`undo_session.rs:425-438`），但该函数只被 `redo` 的“已应用”预检使用；`align_with` 没有使用它。现有判据 `the_cursor_is_derivable_from_the_document_and_the_graph`（`undo_session.rs:1734-1758`）只用 `velocity_op`（`ModifyNoteVelocity`），没有 `MoveNote` 形态。

**影响**
- 用户移动音符 → `Cmd+Z` 撤销 → 保存 → 重新打开：`align_with` 看到最新提交的 `MoveNote`“已应用”，推出 `skip=0`，但文档其实在移动前。
- 此时 `Cmd+Z` 会把 `MoveNote` 的逆操作**再施加一次**（从移动前位置再减一次增量），造成错误的音符位置；`Cmd+Shift+Z` 则可能因为“已应用”预检直接拒绝。工程字节不再等于保存前的撤销态。
- 只要一条 `Op::Batch` 内含 `MoveNote`（如转调/批量移动），整个批都会落入同一路径；`op_applied_state_is_indeterminate` 的 Batch 分支正是为此存在，却没有被 `align_with` 使用。
- 与 docs 的 `saved_after_an_undo_reopens_to_the_same_bytes` / `the_cursor_is_derivable_from_the_document_and_the_graph` 承诺冲突。

**验收标准**
1. 新判据：真实 `MoveNote` → `undo_steps(1)` → `project_bytes()` → `decode_history_dag`/`open_with_graph` → 断言 `undone == 1`。
2. 同一判据继续断言：`redo_steps(1)` 的字节 == 移动后字节；`undo_steps(1)` 的字节 == 原始字节。
3. `Op::Batch { ops: [MoveNote, ...] }` 版本同样通过；至少覆盖一个“批内相对 op”的用例。
4. 若修复方案选择“无法判定就拒绝打开”，必须返回类型化 `UndoRefusal`，且**工程字节不变**；不能静默按 `skip=0` 继续。
5. 修复方向（供实现者裁决，不在本单做）：
   - 方案 A：`align_with` 对含 `MoveNote` 的提交用**候选 skip 的字节级重放**（在克隆体上逆放到候选位置，和真实文档指纹比较），不依赖 `invert` 的弱前置条件；
   - 方案 B：在 `history.dag` / 会话侧持久化可选的 `cursor` 或每提交文档指纹（会触及 `MODEL-ISO-001` 的“游标不落盘”边界，需要单独裁决）；
   - 方案 C：对无法判定的图拒绝恢复撤销会话，只允许新会话打开（最保守，但用户体验差）。
   推荐 A：不改变“游标不落盘”的类型约束，且可用现有字节指纹判据。

**落点**：`crates/yeban-mcp/src/undo_session.rs`、`crates/yeban-model/src/ops.rs`（只读参考）、`crates/yeban-mcp/tests/undo_wiring.rs` 或 `undo_session.rs` 的 `#[cfg(test)]`。
**类型**：bug / data correctness；**依赖**：无；**风险**：`align_with` 的 O(n²) 重放需评估打开长历史的耗时，建议加字节指纹短路。

---

### AUD-02 [P1][bug/contract] 多步撤销/重做中途失败会留下半截工程，`Refused` 的“工程与游标一位不动”不成立

**现状**
`undo_session::undo` 先 `plan_undo_ops` 取最多 `MAX_STEPS` 的预览，然后 `graph.undo_with(..., preview.len())`（`:712-725`）。`CommitGraph::undo_with` 逐步 `op.apply_inverse(doc)`，每成功一步 `cursor.skip += 1`；任一步失败就 `return Err(error)`，已成功的步骤不回滚（`commit.rs:892-918`）。`redo` 同样是循环 `stamped.op.apply(project)` + `state.cursor.skip -= 1`，中途失败不回滚（`:738-795`）。

`ActionOutcome::Refused` 的注释写“被拒绝（工程与游标一位不动）”（`undo.rs:216-217`），但 `UndoPort::perform` 对 `UndoMany` / `RedoMany` 直接调 `undo_steps` / `redo_steps`；中途失败会得到 `Err` → `ActionOutcome::Refused`，而工程已经变了。`UiAction::UndoMany` / `RedoMany` 正是时光机节点点击的落点（`host.rs:24120-24133`）。

**影响**
- 用户点时光机节点回到第 N 版：如果第 K 步（K<N）的逆操作失败，工程停在第 K 版的半截状态，界面却收到“拒绝”提示；下一次撤销/重做基于错位的 `cursor.skip` 继续，可能越走越偏。
- `dryRun` 预览与真实执行共用 `plan_*`，但真实执行没有原子回滚；在“保存/打开后游标推导偏一步”这种场景（AUD-01 同族）会放大为可见的数据变化。
- 现有判据 `a_refusal_leaves_the_session_usable` 只覆盖“无历史/边界”拒绝，不覆盖“多步中途失败”。

**验收标准**
1. 新判据：两次提交，构造第二步逆操作必失败（例如 `MoveNote` 在 `u64::MAX` 位置 + `i64::MIN` 增量，使逆操作被 `checked_neg` 拒绝；或等价的可控夹具），调 `undo_steps(2)`：
   - 断言返回 `Err`；
   - 断言 `project_bytes()` 与调用前**逐字节相同**；
   - 断言 `state.cursor.skip` 不变。
2. 同一判据覆盖 `redo_steps(2)` 中途失败。
3. `UiAction::UndoMany` / `RedoMany` 的 `ActionOutcome::Refused` 必须与上述断言一致；若选择“允许部分应用”，则必须改 `ActionOutcome` 的契约与 UI 文案，不能继续声称“工程与游标一位不动”。
4. 修复方向（供实现者裁决）：
   - 方案 A：`undo` / `redo` 在克隆工程 + 克隆游标上跑完全部步骤，成功才 `swap` 回权威工程；失败丢弃克隆；
   - 方案 B：`undo_with` 返回 `Applied(n)`，调用方把部分结果作为 `Changed{steps:n}` 而非 `Refused`，并明确 UI 语义；不推荐，因为节点点击的“回到第 N 版”会变成“回到第 K 版”。
   推荐 A。

**落点**：`crates/yeban-mcp/src/undo_session.rs`、`crates/yeban-model/src/commit.rs`、`crates/yeban-app/src/undo.rs`、`crates/yeban-mcp/tests/undo_wiring.rs`。
**类型**：bug / API 契约；**依赖**：AUD-01 的游标修复可同时降低触发率，但不能替代原子性修复。

---

### AUD-03 [P1][docs] “零调用者 / MCP 无 / 待接线”仍写在两处主台账，和当前 main 及同文件执行行互斥

**现状**
- `docs/DEVELOPMENT_LEDGER.md:1864-1878` 是一段带日期的旧审计，原文说“撤销/重做：有能力、有判据、零调用者”，并说 UI 唯一 callback 是 `close`、`main.rs:146` 未接线、MCP `undo|redo` 0 命中、用户按 `Cmd+Z` 不动作。当前代码：`host::wire_undo` 的 7 组回调（`host.rs:24049-24137`）、MCP 两条工具（`tools.rs:1479/1496`）、UI `UndoPort::perform`（`undo.rs:768`）、`main.rs:1204/1281` 接线。
- `docs/ledger/feature-alignment.md:82` 的汇总行仍写 UI“部分”、MCP“无”、状态“待接线”；同文件 `:90`、`:114` 已经写 UI/ MCP/ TUI“有/有/有/四方齐全”。这是同一张对齐表的两个相反结论。
- 第 82 行内还有 2026-10-22 的“就地加注：图谱节点 = 真数据；不新增数据行、不改三侧标记与状态词”，说明作者知道主行标记已经过时，但选择了保留旧标记。对读者来说，汇总行仍然是“待接线”。

**影响**
- 后续规划者会按第 82 行认为“MCP 没有撤销/重做”，重复开线；也可能按 `DEVELOPMENT_LEDGER` 的“零调用者”重新设计第二份实现，违反 `no_second_undo_implementation_exists_in_the_workspace`。
- 门禁/对齐脚本读到的是第 82 行的旧标记，而不是第 90/114 行的真实状态。

**验收标准**
1. `feature-alignment.md` 第 82 行按当前事实改写，或拆成两行：
   - 行 A：`CommitGraph` + `Op` 日志 + 撤销/重做核心（`Op` 68、`undo/undo_with`、`yeban_undo/yeban_redo`、UI `UndoPort`、`Cmd+Z`、时光机）→ 四方齐全；
   - 行 B：`commit` / `branch` 两个走带区按钮仍为空壳（`transport-commit` / `transport-branch` 无 `clicked` / 无 callback；`transport-revert` 已接到 `UiAction::Undo`）→ 仍空壳。
2. `DEVELOPMENT_LEDGER.md:1864` 段落**只加注、不改原文**：新增一条带日期（2026-11-29）的更正注，指向 `feature-alignment:90/114` 与 `undo-wiring-notes`，明确“零调用者是 2026-10-09 的当时真话，已被 ADR-0001 D45 落地取代”。
3. 更新 `feature-alignment` §1 汇总计数后，跑 `python3 scripts/gates/check_feature_alignment.py`（或仓库当前的等价门禁），必须通过；不需要 cargo 编译。
4. 不新增第二份撤销实现，不把“有”写成“部分”来规避门禁。

**落点**：`docs/ledger/feature-alignment.md`、`docs/DEVELOPMENT_LEDGER.md`（只加注）、`scripts/gates/check_feature_alignment.py`（跑门禁，不改脚本）。
**类型**：docs / matrix 一致性；**依赖**：无。

---

### AUD-04 [P2][docs] `undo-wiring-notes` 的行号、§5 UI 面、§9 needs 表和判据条数已与 main 脱节

**现状**
`docs/ledger/undo-wiring-notes.md` 是 2026-11-27 的接线记录，基线 `b1d783b`；当前 main 是 `495f9102`。已核实的漂移：
- §1 入口表 10 处行号漂移 63 到 23,724 行（见 4.3 表）；`tools.rs:605` → `1479`、`host.rs:325` → `24049`、`main.rs:164` → `1386`、`elements.rs:851` → `2607`。
- §5 只写 `can-undo` + `undo-step`、6 节点硬编码；代码已有 `can-redo`、`redo-step`、`node-selected`、`revert-to-last-commit`，节点标签来自真实 `Commit::message`，`UNDO_TREE_MAX_NODES=6` 只是绘制上限，且有 `undo-tree-truncation-note` 如实报数。
- §9 needs-2 写“app 没有 serde_json / 不能恢复 history.dag”；代码已有 `serde_json`、`encode_history_dag` / `decode_history_dag`、`host.rs:11537`、`open.rs:783`、`undo.rs:296`。
- §9 “生产侧编辑入口”写“初始撤销深度 0”；代码 `commit_ops(` 在 `crates/yeban-app/src` 有 89 处文本命中、8 个源文件。
- §9 “多步 UI”写“只做了 `UndoMany(steps)` 这一层动作”；代码 `node-selected` 已接 `UndoMany` / `RedoMany`，`tests/undo_tree_navigation.rs` 覆盖。
- §9 “时光机 DAG 图形”写“6 个节点硬编码示意”；代码已真实标签 + 空态 + 截断计数；**仍缺**的是分支/合并边与分支切换（AUD-06），不是“硬编码标签”。
- §8 写 `undo_session` 的 `#[cfg(test)]` 17 条；实际 21 条。
- §9 `redo 栈容量策略` 写“容量/裁剪在无限撤销历史那一层”；这与 `RSK-23` 的 10,000 步保留冲突。

**影响**
- 后续维护者按这张表找代码会找错位置；按 needs 表会重复做已完成的 history.dag / 生产编辑入口。
- “行号作为证据”的机制已经失效；继续“就地加注”会让同一行出现多轮过时数字。

**验收标准**
1. 文档头部加“历史快照 @ `b1d783b`；当前实现以 `495f9102` 为基线”或整体重写为当前基线；若保留历史原文，必须把当前状态独立成“2026-11-29 现状”节。
2. 所有入口引用改成 `crate::module::symbol` / `file::symbol`（如 `yeban_mcp::undo_session::undo`、`yeban_app::host::wire_undo`），不再写纯行号；至少把 §1 的 10 处行号全部替换。
3. §5 补齐 `redo-step` / `node-selected` / `revert-to-last-commit` / 真实标签 / 空态 / 截断的当前行为；把“6 节点 DAG 硬编码”改成“真实 first-parent 链最多画 6 个 + 截断计数；分支/合并边仍缺”。
4. §9 needs-2 标记“已完成（2026-11-29）”；生产编辑入口标记“已接线，当前 8 个源文件有 `commit_ops` 调用”；多步 UI 标记“已接线”；只保留仍真实的 DAG 边 / OS 键 / 历史容量三项。
5. §8 的 17 改为 21，或删除硬编码条数改由判据读回。
6. 运行 `scripts/gates/run-gates.sh light` 的文档检查（不编译）；若该档在本机不可跑，至少跑文档链接/对齐检查并记录。

**落点**：`docs/ledger/undo-wiring-notes.md`、必要时 `docs/ledger/feature-alignment.md`。
**类型**：docs / 可维护性；**依赖**：AUD-03 同批改对齐表更省事。

---

### AUD-05 [P2][gap] `RSK-23` 的 10,000 步历史保留 / Squash / 100 MB 告警没有实现，`MAX_STEPS` 只是单次夹取

**现状**
- `MAX_STEPS = 10_000`（`undo_session.rs:89-90`）只在 `plan_undo_ops` / `plan_redo` 里 `clamp(1, MAX_STEPS)`（`:597-609`），语义是“一次调用最多多少步”。
- `CommitGraph` 的 `commits: BTreeMap<EntityId, Commit>` 全量保留；`encode_history_dag` 写全图；全仓撤销路径没有 `prune` / `squash_history` / `MAX_HISTORY` / 历史字节计量 / 100 MB 告警。
- `SNAPSHOT_INTERVAL=256`（`commit.rs:50`）只是快照引用节奏，不是历史裁剪。
- `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:323` 的 `RSK-23` 明确承诺三条：保留最近 10,000 步、支持手动/自动 Squash 冷分支、撤销树内存 >100 MB 告警。三项都未实现。
- `undo-wiring-notes` §9 的“无限撤销历史”措辞与上述承诺冲突。

**影响**
- 长时间高频编辑的会话历史无限增长；`history.dag` 随每次保存整份写入，内存与 I/O 都会膨胀。路线图把这条标为“中/中”风险，但没有落地。
- 没有 >100 MB 的读数，就无法知道何时触发用户可见的压缩/告警；Squash 冷分支也未定义安全边界（哪些分支可压、压缩后 redo 是否仍可达）。
- 用户看到的“可撤销 N 步”可能远大于 10,000，但单次调用又被夹到 10,000；语义上应明确“历史容量”和“单次步数”是两件事。

**验收标准**
1. 先裁决：是“实现 RSK-23”还是“修改路线图承认不做”。不允许维持“文档承诺 10k、代码无限”的现状。
2. 若实现：
   - `CommitGraph` 增加可达性/历史保留策略，保留最近 10,000 个**可达 op**（或明确按 commit 计数），冷分支可配置 Squash；
   - 提供历史字节/条数读数，超过 100 MB 或阈值时产生可观测告警；
   - Squash 后 `undo`/`redo`/`history.dag` 保存重开仍逐字节守恒；被压缩的冷分支要么不可达、要么明确只读保留，不能静默丢。
3. 判据：构造 >10,000 个提交（或 >10,000 op）的图，断言保留窗口、`undoable` 读数、Squash 后最近窗口仍可撤销；保存/重开一致；内存读数可复跑。
4. 若不做：把 `RSK-23` 状态改成“未实现/延后”，在 `undo-wiring-notes` 删除“无限撤销历史”措辞，并新增一条已知限制；不得把它写成已满足。

**落点**：`crates/yeban-model/src/commit.rs`、`crates/yeban-mcp/src/undo_session.rs`、`docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:323`、`docs/ledger/undo-wiring-notes.md`。
**类型**：feature / risk；**依赖**：需要产品裁决“10k 是硬上限还是仅单次步数”。

---

### AUD-06 [P2][feature] 时光机仍是 first-parent 的 6 节点线性摘要，不是 `ARCH-OPS-002` 的分支/合并 DAG

**现状**
- `undo_tree_projection` 只调 `CommitGraph::ancestry(head)`（`commit.rs:710-719`，内部只走 `first_parent()`），取前 6 个 `Commit::message`，`hidden = len - 6`（`host.rs:24004-24024`）。
- `undo_tree_modal.slint` 只有 6 个节点和 6 条**线性**边（`for edge_index in 6`，`:267-270`），没有分支选择、没有合并父边；`branch-name` 只是文本显示（`:176`）。
- `CommitGraph` 实际支持多父 `append_merge` 和 `branches`（`commit.rs`），但 UI 投影不读 `branches`，也不读 `commit.parents[1..]`；`ancestry` 明确只走第一父。
- `undo-wiring-notes` §9 说“真实版本树要画匿名分支/合并（`ARCH-OPS-002`）”，这是**已知未实现**；`feature-alignment` 第 82 行也提到命名分支/每 256 快照。代码的 6 节点不是“硬编码假数据”（那点已修），但也不是 DAG。

**影响**
- 用户看不到 `Cmd+Z` 后派生出的匿名分支，也看不到 AI 提案合并的第二父；时光机名不副实。
- 合并提案的 `isMerge=true` 在图谱里存在，但 UI 只显示主干链；用户无法从时光机跳到提案分支进行比对。
- 节点点击只能回到 first-parent 链上的版本；如果后续把分支纳入 UI，现有 `UndoMany/RedoMany` 步数映射需要重新定义。

**验收标准**
1. 明确 UI 合同：至少显示活跃分支 + 匿名分支入口；合并提交显示双父/多父边；节点数超过 6 时仍如实截断。
2. 判据：构造 `Cmd+Z` 后继续编辑产生匿名分支，再构造一个 `commit_merge` 的 `isMerge=true` 提交；断言时光机节点集合包含分支/合并信息，点击节点回到对应版本字节，`UndoMany/RedoMany` 不越界。
3. 若短期不做：把 `undo-wiring-notes` / `feature-alignment` 的“撤销树/DAG”措辞降级为“线性版本列表 + 6 节点摘要”，并登记 `ARCH-OPS-002` 的剩余差距；不能继续声称“撤销树”已完整。
4. 不新增第二份图数据源：仍从 `UndoPort::graph()` / `CommitGraph` 投影。

**落点**：`crates/yeban-app/src/host.rs`、`crates/yeban-app/ui/dialogs/undo_tree_modal.slint`、`crates/yeban-app/ui/app.slint`、`crates/yeban-model/src/commit.rs`（只读）、`docs/ledger/undo-wiring-notes.md`。
**类型**：feature / UI；**依赖**：AUD-04 文档先分清“已实现/未实现”。

---

### AUD-07 [P2][invariant] “一次提交 = 一步”只是写入侧约定，`CommitGraph::validate` 不校验 `Commit.ops` 数量；节点点击的 op 步数与 commit 节点数可能错位

**现状**
- `Commit.ops` 是 `Vec<StampedOp>`（`commit.rs`），`CommitGraph::validate`（`:385-455`）只校验提交 ID、深度、父提交、分支头，不校验 `ops.len()`。
- 会话写入路径 `commit_with` 固定写 `vec![StampedOp::new(..., Op::Batch...)]`（`undo_session.rs:526-541`），所以**本应用写出的**图谱满足“一个提交一条 Batch”；但 `history.dag` 是外部输入，`decode_history_dag` 接受任意自洽图，第三方/手改/旧版本可以带多个 `StampedOp`。
- `UndoState::undoable` 用 `reachable_ops` 对 `commit.ops.len()` 求和（`undo_session.rs:286-305`）；`UndoDisplay.commit_count` 用 `graph.commit_count()`。
- `undo_tree_projection` 的节点下标是 `ancestry` 的 **commit** 下标；`host` 节点点击把 `node_index` 当成“从活跃分支头往回数的版本号”，再用 `display.undone + display.undoable` 做 op 步数目标（`host.rs:24114-24122`）。若某提交有 2 条 `StampedOp`，`undoable` 与 `commit_count` 不再相等，节点点击的步数会偏。

**影响**
- 本应用正常保存/打开不受影响（写入侧总是一条 Batch）；但 `history.dag` 的“自洽图”并不保证这条不变量，旧版本/导入工具/人工修复可能破坏它。
- 一旦破坏，时光机节点点击会回到错误的中间版本；`undo` 的“一步”也可能只撤了某个提交的一半，违反文档“一提交一步”的承诺。
- 现有 `CommitGraph::validate` 不把这条写成错误，问题会到 UI 层才暴露。

**验收标准**
1. 明确不变量：根提交 `ops` 为空；非根提交恰好一条 `StampedOp`（且通常是 `Op::Batch`）。要么在 `CommitGraph::validate` 拒绝其他形状，要么在 `decode_history_dag` / `open_with_graph` 时拒绝并给出类型化错误。
2. 若允许旧格式多 op 提交：`UndoDisplay` / 时光机必须改用**提交**映射而不是 op 步数（或显式返回“节点到 op 步数”的映射表），不能继续用 `undone + undoable` 混算。
3. 判据：构造一个非根提交含 2 条 `StampedOp` 的图，断言 `validate`（或打开）响亮拒绝；再构造一个合法的根 + 单 op 链，断言节点点击仍逐字节回到对应版本。
4. 文档 `undo-wiring-notes` 的“一次提交 = 一条 `Op::Batch` = 一步”要标注“写入侧不变量”；若模型层不强制，必须写明外部图谱的边界。

**落点**：`crates/yeban-model/src/commit.rs`（`validate` / `decode_history_dag`）、`crates/yeban-mcp/src/undo_session.rs`（`open_with_graph` / `reachable_ops`）、`crates/yeban-app/src/host.rs`（节点映射）、`docs/ledger/undo-wiring-notes.md`。
**类型**：invariant / bug boundary；**依赖**：AUD-04 文档同步；**风险**：强制单 op 可能拒绝旧格式，需要迁移策略。

---

### AUD-08 [P3][gap] OS 物理扫描码事件源仍缺，GUI 撤销/重做只走逻辑键

**现状**
`undo::perform_key` 接受 `PhysicalKey`（`undo.rs:177-184`），但 GUI 路径 `host::wire_keys` 只从 Slint 的 `on_key_action(text, shift, ctrl, alt, meta)` 取字符，再用 `LogicalKey::from_text` 映射（`host.rs:11172` 起），最后走 `dispatch_key` / `perform_logical_key`（`undo.rs:192-201`）。`PhysicalKey` 目前只在测试/注入路径使用（`host.rs` 的 `perform_key(... PhysicalKey::KeyZ ...)` 测试）。`undo-wiring-notes` §9 needs-3 明确说“Slint 不暴露物理扫描码；`[UI-A11Y-001]` 要求扫描码绑定”。

**影响**
- 快捷键依赖键盘布局与 IME 状态；在非 QWERTY、输入法组合态或 Slint 逻辑键映射不全时，`Cmd+Z` / `Cmd+Shift+Z` 可能不进撤销端口。
- 与 `[UI-A11Y-001]` 的物理扫描码要求不一致；这不是本线引入的缺陷，但撤销/重做的可用性会受它影响。

**验收标准**
1. 要么接入 OS 级物理键事件源（winit/raw key 等），把 `PhysicalKey` 喂给 `perform_key`；要么由负责人明确豁免 `[UI-A11Y-001]` 的扫描码要求，并在 `undo-wiring-notes` 删除 needs-3 或标记 waiver。
2. 判据：同一物理键在 QWERTY / AZERTY（或等价映射）下都触发同一个 `UiAction::Undo`；文本框聚焦 + `Cmd+Z` 仍 PassThrough；IME 组合态不误触。
3. 若短期不做：在用户可见的帮助/快捷键说明中标注“逻辑键绑定”，不要把“物理键已支持”写成事实。

**落点**：`crates/yeban-app/src/host.rs`（`wire_keys`）、`crates/yeban-app/src/undo.rs`（`perform_key`）、`crates/yeban-app/src/input.rs`、`docs/ledger/undo-wiring-notes.md`。
**类型**：gap / accessibility；**依赖**：OS 事件源选型（winit 已在依赖图里，需确认不与 Slint 后端冲突）。

---

### AUD-09 [P3][docs] 两处局部文档/注释与代码事实相反：`MUST-GATE-010` 旧 PENDING 行、`MoveDevice` “相对增量”注释

**现状**
1. `docs/DEVELOPMENT_LEDGER.md:163` 的 5.1 PENDING 表仍写 `MUST-GATE-010 | 10,000 步撤销守恒 | Op 全变体未实现`。但 `docs/ledger/gate-status.md:27` 写“已接线”，代码 `ops.rs` 68/68 逆操作臂、`state_tree_is_conserved_under_reverse_undo`（`ops.rs:8891`）存在。该表是早期快照，但没有“2026-11-29 已解决”的指向。
2. `crates/yeban-model/src/ops.rs:180-183` 的 `MoveNote` 注释写“另一条是 `Op::MoveDevice` 的增量（`delta_*`）”；实际 `MoveDevice` 是 `from_slot` / `to_slot` 绝对值（`:891-898`），逆操作交换槽位，不是增量。该注释会误导调用方以为 `MoveDevice` 也不能判重复施加。

**影响**
- 前者让读者以为 `MUST-GATE-010` 还没实现，和门禁表冲突；后者让 `MoveNote` 的“唯一相对命令”这一重要边界失真（实际只有 `MoveNote` 是相对）。
- 都是小改动，但都是“文档/注释作为证据”的典型失真。

**验收标准**
1. `DEVELOPMENT_LEDGER.md:163` 只加注（不改原文）：`2026-11-29 更正：MUST-GATE-010 已接线，见 gate-status.md:27 与 ops.rs 的 state_tree_is_conserved_under_reverse_undo；本行是 2026-10 的 PENDING 快照`。
2. `ops.rs:180-183` 把“另一条是 `Op::MoveDevice` 的增量”改成“`MoveDevice` 已是绝对槽位（`from_slot`/`to_slot`），唯一相对命令是 `MoveNote`”；并保留 `MoveNote` 不可盲目重试的警告。
3. 静态判据：`grep` 不再出现“MoveDevice … delta_*”的旧句；`gate-status` 与账本注记能互相指向。
4. 不改任何 Rust 行为；只改注释/文档。

**落点**：`docs/DEVELOPMENT_LEDGER.md`、`crates/yeban-model/src/ops.rs`（注释）。
**类型**：docs / code comment；**依赖**：无；**风险**：无行为变化。

---

## 6. 已核实通过 / 不应误伤的部分

| 检查 | 结论 | 证据 |
| :--- | :--- | :--- |
| 68 个 `Op` 全部有逆操作臂 | 通过 | Python 花括号配对 + `Self::` 集合 `missing=[] / extra=[]`；无遗漏变体 |
| `Op::Batch` 逆序、嵌套批处理 | 通过 | `structural_inverse` 的 `Batch` 臂；`apply_inverse` 逐条逆序 |
| 会话提交的原子性 | 通过 | `commit_with` 的 `project.clone()` + `batch.apply` + 成功后才替换（`undo_session.rs:542-589`） |
| 一次会话提交 = 一条 `Op::Batch` | 写入侧通过 | `commit_with` 无条件包 Batch；但图谱层未强制，见 AUD-07 |
| UI 与 MCP 共用同一实现 | 通过 | `crates/yeban-app/src/undo.rs` 用 `#[path = "../../yeban-mcp/src/undo_session.rs"]`；`host::wire_undo` 的 7 个回调都汇到 `UndoPort::perform` |
| `UndoCursor` 不落盘 | 通过 | 类型刻意不实现 `Serialize`/`Deserialize`（`commit.rs:206-240`）；保存重开靠 `align_with` 推导（但 AUD-01 暴露相对 op 边界） |
| `history.dag` 编解码 | 已实现 | `commit.rs` 的 `encode_history_dag` / `decode_history_dag`；app 在 `host.rs:11537`、`open.rs:783`、`undo.rs:296` 使用 |
| 时光机真实节点标签 / 空态 / 截断 | 已实现 | `undo_tree_projection`（`host.rs:24004-24024`）；`UNDO_TREE_MAX_NODES=6`；`hidden` 计数；测试 `undo_tree_honesty.rs` / `live_ui_mcp.rs` |
| 节点点击多步撤销/重做 | 已实现 | `host::wire_undo` 的 `on_undo_node_selected` → `UndoMany/RedoMany`（`host.rs:24120-24133`）；`tests/undo_tree_navigation.rs` |
| 重做按钮 | 已实现 | `redo-step` 回调、`can-redo` 读数、`UiAction::Redo`；`tests/round5_ui_wiring.rs` |
| 回滚到上一个 Commit | 已实现 | `revert-to-last-commit` → `UiAction::Undo`（`host.rs:24135-24137`）；每次提交一条 Batch |
| 68/68 与 schema 68 一致 | 通过 | `properties.op.oneOf` = 68 |
| `MAX_STEPS` 有契约上限 | 通过 | schema `maximum: 10000`；但历史总量无上限（AUD-05） |

---

## 7. 建议的落地顺序（仅建议，不在本单执行）

1. **先修 AUD-01**（数据正确性）：加 `MoveNote` 回归判据 + `align_with` 的字节级候选推导/拒绝策略。
2. **再修 AUD-02**（部分应用）：多步撤销/重做在克隆体上事务化；否则 UI 节点点击的错误会被 AUD-01 放大。
3. **同批修 AUD-03/AUD-04/AUD-09**（文档）：先让读者看到真实状态，避免后续又按旧表开线。
4. **裁决 AUD-05**（历史容量）：要么实现 10k/Squash/100MB，要么改路线图并写限制；不要让“无限历史”和“10k 保留”同时存在。
5. **AUD-06/AUD-07/AUD-08** 作为后续线：DAG 视图、图谱不变量、物理键事件源，分别有独立验收面，不宜混进一个补丁。

---

## 附录 A：68 个 `Op` 变体逐条可撤销性

> 说明：`逆操作形态` 是结构分类，不逐条复制 `structural_inverse` 的字段。所有 68 条都在 `structural_inverse` 中有匹配臂；`可撤销` 一栏的“是”指模型层存在逆操作且能通过前置条件时恢复状态，不代表“任意损坏文档都能恢复”。

| # | `Op` 变体 | 可撤销 | 逆操作形态 |
| ---: | :--- | :--- | :--- |
| 1 | `AddNote` | 是 | 删除该音符，携带 `previous_note` 完整载荷 |
| 2 | `DeleteNote` | 是 | 用 `previous_note` 重新加回 |
| 3 | `MoveNote` | 是（相对） | `delta_tick` / `delta_pitch` 取反；`i64::MIN` 明确拒绝，且“是否已应用”不可判定（AUD-01） |
| 4 | `ModifyNoteVelocity` | 是 | 交换 `old_vel` / `new_vel` |
| 5 | `SetNoteTiming` | 是 | 交换旧/新 timing 载荷 |
| 6 | `SetNoteExpression` | 是 | 交换旧/新 expression 载荷 |
| 7 | `SetNotePitchShape` | 是 | 交换旧/新 shape 载荷 |
| 8 | `SetNotePitchBendPoint` | 是 | 交换 `old_cents` / `new_cents`（均为 `Option<i16>`；`None` ↔ `Some` 也逐字交换） |
| 9 | `AddClipPlacement` | 是 | 删除该 placement，携带 `previous_placement` |
| 10 | `RemoveClipPlacement` | 是 | 用 `previous_placement` 重新加回 |
| 11 | `AddClip` | 是 | 删除池条目，携带 `previous_clip` 完整内容 |
| 12 | `RemoveClip` | 是 | 用 `previous_clip` 重新加回 |
| 13 | `SetClipName` | 是 | 交换旧/新名称 |
| 14 | `SetClipGain` | 是 | 交换旧/新增益 |
| 15 | `SetClipAsset` | 是 | 交换旧/新资产引用 |
| 16 | `SetDeviceBypassed` | 是 | 交换旧/新布尔 |
| 17 | `SetDeviceName` | 是 | 交换旧/新名称 |
| 18 | `SetClipPlacementDuration` | 是 | 交换旧/新时长 |
| 19 | `SetClipPlacementMuted` | 是 | 交换旧/新布尔 |
| 20 | `SetClipPlacementOffset` | 是 | 交换旧/新偏移 |
| 21 | `SetClipPlacementLoop` | 是 | 交换旧/新循环参数 |
| 22 | `SetClipPlacementFade` | 是 | 交换旧/新淡入淡出 |
| 23 | `MoveClipPlacement` | 是 | 交换旧/新起始 tick（绝对） |
| 24 | `MoveClipPlacementToTrack` | 是 | 交换旧/新轨道与位置（绝对） |
| 25 | `AddTrack` | 是 | 删除该音轨，携带 `previous_track` |
| 26 | `RemoveTrack` | 是 | 用 `previous_track` 重新加回 |
| 27 | `MoveTrack` | 是 | 交换旧/新下标（绝对） |
| 28 | `ConnectRouting` | 是 | 删除该边，携带 `previous_edge` |
| 29 | `DisconnectRouting` | 是 | 用 `previous_edge` 重新连回 |
| 30 | `AddRoutingNode` | 是 | 删除该节点，携带完整节点 |
| 31 | `RemoveRoutingNode` | 是 | 用完整节点重新加回 |
| 32 | `SetRoutingGain` | 是 | 交换 `old_gain_db` / `new_gain_db`（`Option<f32>`） |
| 33 | `InsertDevice` | 是 | 删除该设备，携带完整设备 |
| 34 | `RemoveDevice` | 是 | 用完整设备重新插入 |
| 35 | `MoveDevice` | 是 | 交换 `from_slot` / `to_slot`（绝对槽位） |
| 36 | `SetParam` | 是 | 交换 `old_val` / `new_val` |
| 37 | `SetTrackMute` | 是 | 交换旧/新布尔 |
| 38 | `SetTransportConfig` | 是 | 交换旧/新 transport 配置 |
| 39 | `SetTempo` | 是 | 交换旧/新 tempo |
| 40 | `SetAuthor` | 是 | 交换旧/新作者 |
| 41 | `SetTitle` | 是 | 交换旧/新标题 |
| 42 | `SetLyrics` | 是 | 交换旧/新歌词 |
| 43 | `SetTimeSignature` | 是 | 交换旧/新拍号 |
| 44 | `SetTempoPoint` | 是 | 交换旧/新 tempo 点 |
| 45 | `SetTimeSignaturePoint` | 是 | 交换旧/新拍号点 |
| 46 | `SetKeySignature` | 是 | 交换旧/新调号 |
| 47 | `SetAsset` | 是 | 交换旧/新资产；旧值为空时删除新增资产 |
| 48 | `RemoveAsset` | 是 | 用 `previous_asset` 重新加回 |
| 49 | `SetTrackColor` | 是 | 交换旧/新颜色 |
| 50 | `SetTrackSampler` | 是 | 交换旧/新采样器配置 |
| 51 | `SetTrackLaneChains` | 是 | 交换旧/新 lane 链声明 |
| 52 | `SetTrackPreset` | 是 | 交换旧/新预设 |
| 53 | `SetTrackName` | 是 | 交换旧/新名称 |
| 54 | `SetTrackSolo` | 是 | 交换旧/新布尔 |
| 55 | `SetTrackDelay` | 是 | 交换旧/新延迟 |
| 56 | `SetTrackTune` | 是 | 交换旧/新 tune |
| 57 | `SetTrackPolarity` | 是 | 交换旧/新极性 |
| 58 | `SetMacro` | 是 | 交换旧/新宏值 |
| 59 | `SetMacroMappings` | 是 | 交换旧/新映射 |
| 60 | `SetAutomationPoint` | 是 | 交换旧/新点；旧值为空时删除新增点 |
| 61 | `RemoveAutomationPoint` | 是 | 用 `previous_point` 重新加回 |
| 62 | `SetAutomationLane` | 是 | 交换旧/新泳道；旧值为空时删除新增泳道 |
| 63 | `RemoveAutomationLane` | 是 | 用 `previous_lane` 重新加回 |
| 64 | `SetSection` | 是 | 交换旧/新段落；旧值为空时删除新增段落 |
| 65 | `RemoveSection` | 是 | 用 `previous_section` 重新加回 |
| 66 | `SetScene` | 是 | 交换旧/新场景；旧值为空时删除新增场景 |
| 67 | `RemoveScene` | 是 | 用 `previous_scene` 重新加回 |
| 68 | `Batch` | 是 | 逆序递归对子 op 取逆；嵌套批同样递归 |

---

## 附录 B：审计可复现命令（只读）

```text
# 1) 68 个 Op 与 68 个逆操作臂
python3 - <<'PY'
... 花括号配对 pub enum Op / fn structural_inverse，集合比对 ...
PY

# 2) 行号与入口
git grep -n 'name: "yeban_undo"' crates/yeban-mcp/src/tools.rs
git grep -n 'fn plan_undo|fn apply_undo' crates/yeban-mcp/src/domain/mod.rs
git grep -n 'pub fn undo|pub fn redo' crates/yeban-mcp/src/undo_session.rs
git grep -n 'pub fn wire_undo|pub fn apply_undo' crates/yeban-app/src/host.rs

# 3) 文档/测试条数
grep -c '#[test]' crates/yeban-mcp/src/undo_session.rs
grep -c '#[test]' crates/yeban-mcp/tests/undo_wiring.rs
grep -c '#[test]' crates/yeban-app/tests/undo_wiring_ui.rs
```

（完整脚本逻辑见本报告 1.1；本报告不附带可执行脚本文件，避免改变仓库内容。）
