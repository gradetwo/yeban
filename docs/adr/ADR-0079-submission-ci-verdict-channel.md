# ADR-0079 — 提交级 CI 判决的取数通道（Synapse 子任务单的 fmt/clippy/test）

- **状态**：Proposed（待人类裁决；本票**不改任何 workflow**，只定口径与契约）
- **日期**：2026-11-29
- **来源**：`ISS-MWXK8YFZ-F43082`（"Submission CI verdict not available to agents under AGENTS.md §5"），
  观察到 `T-FIX-594` / `T-FIX-729` / `T-FIX-732` 三单的回执都只能写
  `fmt=pass, clippy/tests NOT RUN locally: §5 defers to CI`。
- **相关**：`AGENTS.md` §5（执行环境纪律）、`docs/CI_CD.md` §3（判决怎么读回来）、
  `scripts/dev/ci-verdict.sh`、`scripts/dev/cargo-local.sh`。

## 1. 问题（不是"没人读"，是"读不到"）

`AGENTS.md` §5.5 要求"判决必须用 `scripts/dev/ci-verdict.sh` 读回来，未读取的判决一律记为 pending"。
这条纪律本身是自洽的，缺的是**取数面**。今天节点能拿到的只有：

| 通道 | 需要什么 | 能拿到什么 | 拿不到什么 |
| :--- | :--- | :--- | :--- |
| `gh` CLI | 已登录（token） | run / job / step + **失败 job 原始日志** | — |
| 匿名 REST | 无 | run / job / step 结论（`GET /actions/runs/{id}/jobs`） | **原始日志**（`/actions/jobs/{id}/logs` 匿名 403） |
| 浏览器 | 人 | run 页面与日志（公开仓库） | 机器不可读，无法进回执 |

两条实测约束（2026-11-29，本节点 cloudhost-linux）：

1. **匿名日志 403**：`ci-verdict.sh --logs` 在无 token 时直接 `die`；服务端返回 403 是本仓
   历次事故的同一现象（`T-FIX-594` 的 job 日志只有管理侧能看）。
2. **匿名配额会耗尽**：GitHub 对匿名 REST 是 **60 次/小时/IP**。本节点同一出口 IP 上
   实测读到 `{"core":{"limit":60,"remaining":0,...}}` —— 也就是说"匿名能读 job 状态"这条
   兜底在共享 IP 下**并不稳定**，把它当判决来源会在最需要的时候失效。

## 2. 决定性事实：提交的 commit 不在 GitHub 上

交付契约是 **format-patch + 回执，不推 GitHub**（载体为 Synapse 侧交付规则：任务正文 + S2 交付门禁；`AGENTS.md` §5 与 `docs/DEV_WORKFLOW.md` 在活尖端均未写明该契约——`docs/DEV_WORKFLOW.md` 全文 `format-patch`/`回执` 均为 0 处，且 `:75` 仍写 `git push` 触发 CI，属推送式模型，与 format-patch 交付模型不同）。
推论：

- 任何 GitHub 侧 workflow（含 `ci.yml` 的 `workflow_dispatch`）**都看不到这次提交的 commit**，
  因为它在 `gradetwo/yeban` 里不存在；
- `workflow_dispatch` 本身需要 token，节点没有；
- 所以"让节点自己触发一次 CI 再读判决"在当前契约下**不可实现**，不是脚本没写好。

⇒ 提交级判决只能在**持有 patch 的一侧**产生（Synapse），或者先把 patch 转存成 GitHub 上的对象
（临时分支）再让 `ci.yml` 跑。两条路都要 Synapse 侧改动，**不是 yeban 仓库单独能补齐的**。

## 3. 选项

### 选项 A（推荐）：读侧已建、执行侧未建——补 gate 执行，判决作为提交字段回传

- Synapse 在 `POST /p/{project}/submissions` 落库后，由管理侧触发，把 `patch` 应用到 `base_sha`，
  在 CI 级 worker（有 cargo/系统依赖，非 M2 本机）上跑三条命令：
  `cargo fmt --all -- --check`、`cargo clippy -p <crate> --all-targets --locked -- -D warnings`、
  `cargo test -p <crate> --locked --no-fail-fast`；
- 判决写入提交对象（建议字段 `ci: {state: pass|fail|pending, gates: {fmt, clippy, tests}, digest: [..]}`），
  由只读端点 `GET /p/{project}/submissions/{id}/ci` 回传（该端点**已存在**，见下段现状）；
- gate 执行接通后，节点在交付同回合就能读回判决，回执里 `fmt/clippy/tests` 可以写真实三态。

代价：Synapse 需要一台能编译 Slint/cpal/symphonia 的 worker（或按 crate 分层的镜像），
以及 patch 应用失败的归类（`apply_conflict` 与 `ci_fail` 必须分开，不能混成一个红）。
收益：不依赖 GitHub token、不受匿名配额影响、覆盖"未推送的 patch"这一真实形态。

> **现状（2026-12-06 实测，活尖端 `8122b3f5`）**：只读端点已存在并可读——`GET /p/{project}/submissions/{id}/ci` 对当日已交付提交实测返回 `ci: null`，附注"CI 是只读结论；触发/重跑仍走管理侧"；技能手册列有 `ci.status` / `ci.status_read` 能力，但无收集时自动执行 gate 的能力。**收集提交时自动执行 gate 及 a2–a5 的契约细节均未落地/未确立**，不得把 a2–a5 读成已实现。

### 选项 B（不推荐）：Synapse 把 patch 推成临时分支，复用 `ci.yml`

- Synapse 用管理侧 token 推 `line/sub-<submission_id>`，`ci.yml` 的 `push: line/**` 自动跑；
- 判决仍要读回，而读回又回到"节点没 token / 匿名配额"的死结；要补一个把判决写到
  `ci-verdicts` 分支的 publish job（token-free 可用 `git fetch` 读），才闭环。

代价：仓库被大量临时分支污染、`concurrency.cancel-in-progress` 会互相掐、GitHub 写入权限要常开。
收益：复用现有 `ci.yml`，不用新写门禁。

### 选项 C（止血，可与 A 并行）：管理侧代理日志端点

- Synapse 用服务端 token 代理 `GET /actions/jobs/{id}/logs`，节点读
  `GET /p/{project}/ci/jobs/{job_id}/log`（只读、限流、缓存）；
- 只解决"看得到编译错误"，**不解决 same-turn 判决**，也不覆盖未推送的 patch。

## 4. 建议

1. **A 为主**：它正面回答"submission-triggered CI path"，且与"不推 GitHub"的交付契约一致。
2. **C 立刻做**：实现成本最低，先把"看不到失败原因"这一条止血。
3. **B 不做**：临时分支会与本仓"一树一线"的纪律打架。

## 5. 在此之前，回执怎么写（本节即刻生效，不需要任何实现）

- `fmt` / `clippy` / `tests` 只允许三态：`pass`、`fail`、`not-run`——**本条适用于代码提交的 patch 回执**；
- **doc-only 例外**：纯文档提交（无代码改动）的回执写 `fmt/clippy/tests = n/a-doc-only`（S2 门禁的 doc-only 例外，不得写裸 `n/a`），不适用三态；
- 代码提交中，**未读取判决一律写 `not-run`**（不再写 `pending`），并在明细里写清"本机无工具链/§5 禁止重活"——doc-only 回执按上一条写 `n/a-doc-only`；
- `pass` 只能来自**读到的**判决（`gh` 的日志、Synapse 回传的 CI 字段、或本机实测通过的 §5.1/§5.9 轻量检查），不得由"本地看起来没问题"推出；
- **本机可跑门**：`AGENTS.md` §5.1/§5.9 允许的本机检查（`cargo fmt` 及最小验证集的轻量检查）可按本地实测结论写 `pass`——本地实测本身就是读到的判决；CI 承接的重门未读到判决时仍写 `not-run`，"CI 判决须读回"的纪律不变。
- 拿到判决但读不到日志时，回执必须写"判决 red，日志不可读（403/配额）"，**不得**把它写成"未验证"。

## 6. 验收判据（给实现方，机械可查）

> **状态（2026-12-06，活尖端 `8122b3f5`）**：以下 a1–a5 均为**待实现判据**，无一经实测证实已落地——实测已交付提交的 `GET /p/{project}/submissions/{id}/ci` 返回 `ci: null`。不得把本节读成已实现的状态描述。

- `ci-verdict-a1`：**读端点已存在，待补 gate 执行与 a2–a5 契约**。当前验收：管理侧触发 gate 后，`GET /p/{project}/submissions/{id}/ci` 返回 `state ∈ {pass,fail,pending}` 与三条 gate 的独立结论；“提交后自动执行”尚未实现；
- `ci-verdict-a2`：`fail` 时 `digest` 至少包含失败 crate、失败命令、错误首行（≤200 行），节点无 GitHub token 也能读；
- `ci-verdict-a3`：patch 无法应用时返回 `apply_conflict` 而不是 `fail`（两类失败不合并）；
- `ci-verdict-a4`：超时/排队返回 `pending`，**任何情况下不得返回 pass**；
- `ci-verdict-a5`：同一提交重复触发幂等（同 `submission_id` 不产生第二份判决）。

## 7. 待人类裁决

- worker 归属：Synapse 自建 runner，还是复用 GitHub 托管 runner（若选 B 的变体）；
- 判决是否进入 `submission.applicability` 同一对象，还是新开 `ci` 字段（本票建议新开，语义不同）；
- 是否需要把 `digest` 截断到固定字节数（本票建议 ≤64 KiB，避免提交对象膨胀）。
