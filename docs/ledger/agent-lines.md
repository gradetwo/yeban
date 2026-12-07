# 模块工作线登记（**历史快照** — 常驻 subagent 派单模型已废止）

> **状态：历史快照（2026-12-07 复核）。** 本文件记录的是 2026-10-13 的“常驻 subagent 句柄 + 集成者转发”模型；
> 该模型已不再由仓库工具承载。现行派单走 **Synapse 任务队列**：管理侧创建任务，agent 按任务响应里的
> `task_id` / `claim_id` / `owner` 认领、执行、交付并接续 `next_task`。**不再使用已废止的常驻 agent 句柄派单**，
> 也不在仓库里维护长期 agent 句柄。
>
> 原始负责人指令（2026-10-13）：「按模块多线异步推进开发，多利用 GitHub 的 CI/CD 来跑耗时和耗 CPU 的事情，
> 容易出错的操作或者多次出错的操作，你要想办法自己造工具简化操作和避免错误」及「每个模块的 subagent 要复用，
> 不要用一次就不用」。这段动机保留；其下的句柄与在办状态**不保留**。
>
> 现行入口：[`docs/DEV_WORKFLOW.md`](../DEV_WORKFLOW.md)（工作树与落地）、[`AGENTS.md`](../../AGENTS.md) §5.6（执行环境纪律）、
> [`docs/CI_CD.md`](../CI_CD.md)（CI 判决）。

## 1. 边界（按 `AGENTS.md` §5.6 与 `scripts/dev/worktree.sh` 现状）

| 项 | 规矩 |
| :--- | :--- |
| **写者** | 一个文件同一时刻只有一个写者。写者由**任务正文的落点授权**决定，⛔ 不按旧“模块目录”粗粒度封死。 |
| **根级共享文件** | `Cargo.toml`、`.github/**`、`scripts/**`、`docs/DEVELOPMENT_LEDGER.md` 由**集成者独占**；任务正文逐字授权除外。`Cargo.lock` 与 `docs/ledger/dependency-licenses.md` 是生成物，冲突时重新生成，不手工合并。 |
| **台账** | `docs/ledger/**` 只在任务正文**点名该文件**时改；否则只报告判决与读数，由集成者入册。 |
| **工作树** | 一条线 = 一棵树 = 一个分支。`scripts/dev/worktree.sh add <line> [base]` 建出 `.worktrees/<line>` 与 `line/<line>`；两条线⛔ 不共用一棵树。 |
| **上游与推送** | 工作线分支的上游是**自己的** `origin/line/<line>`（脚本用 `--no-track` 建分支后再显式设置，避免裸 push 误推 main）。裸 `git push` 只推本线；⛔ 不推 `main`。 |
| **落地** | 先 `scripts/dev/ci-verdict.sh line/<line>` 读回判决；线已报告完成、树干净、无未读判决，才可 `scripts/dev/worktree.sh land <line>`（`--no-ff` 保留线史，并自动跑 `cargo metadata --locked` 与许可清单自检）。 |
| **判决** | 只有 CI 判决算绿；本地绿只是参考。按提交判绿用 `scripts/dev/verdict-by-sha.sh <sha>`，按线读回用 `scripts/dev/ci-verdict.sh <branch>`；未读回 = `pending`。 |
| **红要取真红** | 判据必须**注入实测变红**；⛔ 编译不过不算行为红，⛔ skipped 不算绿。 |

## 2. 常驻 subagent 表（已废止，仅留历史）

2026-10-13 的四行在办状态已全部过期；旧的常驻 agent 派单机制当前不存在，旧 id 不得再当派单句柄。
当前模块归属、任务状态与 owner **只以 Synapse 任务响应为准**，本表不冒充现状：

| 历史线 | 2026-10-13 记录（只作历史） | 2026-12-07 复核 |
| :--- | :--- | :--- |
| `mod-app` | #1 已并入；#2 = 录音按钮 + 字节级判据 | 历史快照；无现行句柄 |
| `mod-engine` | #1 度量已交（3 片／≈810 行）；#2 = 片 1（待补集成目标编译） | 历史快照；无现行句柄 |
| `mod-mcp` | #1 已并入；#2 = `addTrack`（形状按 A：必填 trackId/name/kind） | 历史快照；无现行句柄 |
| `mod-model` | #2 集合差 = **空**；#4 = `Op::SetTempo`（`HD-63` 自行裁决） | 历史快照；无现行句柄 |

## 3. 工具（自造，避免重复出错）

| 工具 | 治哪个反复出错的操作 |
| :--- | :--- |
| `scripts/dev/ci-verdict.sh <branch>` | 读回一条工作线最新 CI 判决；未读回不得写“通过”。 |
| `scripts/dev/verdict-by-sha.sh <sha>` | 读回**某个提交自己**的判决，逐条列出被跳过的腿；⛔ 不把 skipped 当绿。 |
| `scripts/dev/worktree.sh {add,rm,land,list,path}` | 工作树生命周期：建 `line/<line>`（`--no-track`，上游指本线）、`land` 以 `--no-ff` 合并并做生成物自检、`rm --purge` 先归档标签再删。 |
| `scripts/gates/run-gates.sh light` | **零编译轻量档**：fmt + 机械红线守卫 `policy_check.py` + 文档契约组（链接 / 规范 ID / 决策清单 / 门禁与阶段状态 / 三方对齐 / CI 文档覆盖 / LaTeX 表格 / clippy-changed / handoff / 诊断单一实现 / 视口 / 模态几何 / golden 清单 / MCP 依赖方向 / 判据存在性 / UI 空心判据 / 纪律清单 / light-CI 对齐）+ 依赖许可清单。⛔ 它**不是**全量门禁：不含 schema、`cargo-deny`、workspace clippy/test；也不构成 CI 判决。 |

## 4. 当前派单与交付的固定形状

1. **接单**：读 Synapse 任务的 `task_id`、`claim_id`、正文、活尖端与验收判据；先核前提，不成立就响亮报 `blocked` 并写明哪一项。
2. **开树**：按任务落点用 `scripts/dev/worktree.sh add <line> [base]`；一树一线，一个文件一个写者。
3. **执行**：改代码/文档并跑任务要求的本地判据；重活、全量矩阵和只有 CI 能跑的腿交给 CI，未跑就如实写 `not_run`。
4. **交付**：按任务格式提交补丁 + 回执；`logs/`、`evidence/` 必须同相对路径在 bundle 内；提交身份 `Bigboy <yeban@wangda.today>`，提交信息英文。默认**不推 GitHub**。
5. **接续**：交付响应里的 `next_task` 非空就立即开工；⛔ 不只回“收到”、不空转、不重复认领。
