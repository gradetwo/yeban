# CI/CD 说明（GitHub Actions）

用户要求：**自动触发 + 手动触发双模式**，并且**避免在本机跑高耗 CPU 的任务**。
本文件说明这些 workflow 各自干什么、什么时候跑、需要什么凭据、判决怎么读回来。

---

## 1. 七个 workflow

| 文件 | 触发 | 用途 |
| :--- | :--- | :--- |
| `.github/workflows/ci.yml` | **自动**：`push` 到 `main` / `line/**`；`pull_request` 到 `main`；另加 `workflow_dispatch`（可选 `force_full`，默认 `false`；`true` 时忽略受影响集合推导，强制跑全量门禁） | 主门禁：计划 → 格式/红线/schema → MCP stdio 端到端复跑（`e2e`，仅 `contains(crates,'yeban-mcp')`）→ 受影响 crate 的 clippy+test → 锁文件 → cargo-deny；`windows` / `macos` 另含分支前置与八个 crate（mcp/model/dsp/render/decode/app/sfz/engine） |
| `.github/workflows/gates-manual.yml` | **手动**：`workflow_dispatch`（下拉选择门禁）；另加 **自动**：每日 03:17 UTC（`cron: '17 3 * * *'`）定时跑 `inventory` 档 | 昂贵/专项门禁：`inventory`（门禁清单）、`all-features`（全 feature 组合编译）、`bench`、`fuzz`、`arm`、`goldens`、`fps`（共 7 档） |
| `.github/workflows/nightly.yml` | **自动**：`push` 到 `main` 且非纯文档变更（`paths-ignore: **/*.md` + `docs/**/*.{tex,sty,png}`：`.md` 与 `docs/` 下的纯手册源码/样式/截图都不重打包；`docs/` 里被 `include_str!` 编进二进制的输入（`docs/manual-latex/user-guide/HELP-MAP.tsv`，见 `crates/yeban-app/src/manual.rs:709`）**不在**忽略面，改它照常触发）；另加 `workflow_dispatch`；**无定时 schedule** | `main` 变更后打包：把 `main` 的树用**默认 feature** 真编译一次 → 打 DMG/MSI/DEB + 归档并自验 → 删后重建 nightly Release（不重跑 `release.yml` 的重门禁；`concurrency` 组只编最新） |
| `.github/workflows/release.yml` | **自动**：`push` 标签 `v*`；另加 `workflow_dispatch`（`version` / `dry_run`（默认开）/ `draft` / `target`） | 正式发布：MUST-GATE-009 三重证明 + 版本三处对账 + 打包自验 + **发布隐私门**（`dist/` 归档扫绝对路径/家目录/私钥/key/token，命中即不发）→ 默认自动公开发布（tag push 时 `DRAFT=false`；`workflow_dispatch` 的 `draft` 缺省也是 `false`），只有显式勾选 `draft` 才先建 draft Release、由负责人复核后手动 publish |
| `.github/workflows/docs-manual.yml` | **自动**：`push` / `pull_request` 命中 `docs/manual-latex/**`、`scripts/gates/check_manual_*.py` 或本文件自身；另加 `workflow_dispatch`（可选 `check_links`，默认开） | 手册门禁：XeLaTeX 编 5 卷 × 9 语 = 45 个构建目标（九语定案：`zh en fr de es pt-BR ja ko ru`，fr 已在默认 `LANGS`，见 `docs/manual-latex/common/build-all.sh:18`；缺字须为 0）→ 手册质量门禁（外链可达、术语表；截图/帮助映射默认只报告，`--strict-screenshots` / `--strict-help-map` 才阻断） |
| `.github/workflows/docs-manual-sync.yml` | **自动**：`push` 到 `main` 且命中 `docs/manual-latex/**` 或本文件自身；另加 `workflow_dispatch`（可选 `dry_run`，默认 `false`，只构建校验不推送） | 手册 → 网站 help 自动同步：XeLaTeX 编全部手册 PDF + 用 `website` 分支生成器生成 help HTML，校验计数/缺字后推 `website` 分支并显式 dispatch `site-deploy.yml`（详见 `docs/manual-latex/common/WEBSITE-HELP-SYNC.md`） |
| `.github/workflows/site-deploy.yml` | **自动**：`push` 到 `website` 且命中 `public/**`、`scripts/**`、`wrangler.toml`、`package.json`、`.github/workflows/site-deploy.yml` 五条 `paths`；另加 `workflow_dispatch`（可选 `ref`；`deploy` 默认 `true`，校验通过即部署） | 官网 `yeban.wangda.today`（`website` 分支）：站点静态契约检查 → Chromium 浏览器核验（含截图归档）→ `wrangler deploy` 到 Cloudflare Workers；`main` 上的同名文件只有 `check` 与 `deploy`，`visual` job 只在 `website` 分支那份里 |

### 为什么自动档只跑这些

自动档必须**够快**，否则多线并行会被它拖死。因此：

- 只跑受影响 crate（`scripts/dev/changed-crates.py` 推导，含下游闭包）；
- 不跑基准、不跑模糊测试（它们要么需要固定频率硬件，要么以小时计）；
- `concurrency.cancel-in-progress`：分支/PR 上新推送取消旧运行；main 上不取消在飞 run（见 §3 并发说明）。

### 手动档的用法

```bash
# 需要 gh CLI 或网页 Actions 界面 → 选择 "Gates (手动)" → Run workflow
#   gate = inventory      只渲染门禁清单表（最快，用来确认哪些还没接线）
#   gate = all-features   全 feature 组合 clippy（能拦住 feature 门后的编译错误）
#   gate = bench          基准目标编译 + 运行（若有）
```

定时档无需人手派发：`gates-manual.yml` 配了 `schedule`（`cron: '17 3 * * *'`），每天 03:17 UTC 自动触发一次；该触发**只跑 `inventory` 档**（`if: inputs.gate == 'inventory' || github.event_name == 'schedule'`），用来把「记得派发门禁清单」变成机器的事。`all-features` / `bench` 等重档仍需人手在 `workflow_dispatch` 里选择，`schedule` 不会跑到它们。

---

## 2. 需要配置的 secrets（仓库 Settings → Secrets and variables → Actions）

| Secret | 用途 | 未配置时的行为 |
| :--- | :--- | :--- |
| `CLOUDFLARE_API_TOKEN` | `wrangler deploy` 发布官网 | 部署步骤**优雅跳过**并写提示，不报红 |
| `CLOUDFLARE_ACCOUNT_ID` | 同上 | 同上 |

`CLOUDFLARE_API_TOKEN` 需要的权限：**Workers Scripts:Edit**（读取 account 需要 Account Settings:Read）。

`wrangler.toml` 里的自定义域（`yeban.wangda.today`）与 account 归属由管理员按需填写；
注意 `wrangler.toml` 设了 `workers_dev = false` 且 `routes`/`custom_domain` 全部注释——
未配置自定义域时不会发布到默认 `*.workers.dev`，需先在 Cloudflare 控制台接入自定义域并取消注释。

---

## 3. 判决怎么读回来（这是流程里最容易漏的一步）

```bash
scripts/dev/ci-verdict.sh                  # 当前分支最新一次 run
scripts/dev/ci-verdict.sh website          # 指定分支
scripts/dev/ci-verdict.sh --watch          # 轮询到 run 结束
GH_TOKEN=... scripts/dev/ci-verdict.sh --logs <run-id>   # 拉失败 job 的原始日志
```

仓库是**公开**的，所以匿名 REST API 就能读到 run / job / step 的状态与结论，不需要 `gh` CLI。
原始日志下载接口需要鉴权，因此可选的 `GH_TOKEN` 只在需要看编译错误细节时才用得上。

两个辅助手段保证"没有 token 也能定位问题"：

1. **部分**自动档 job 在 `failure()` 时把日志尾部写进 **job summary**，且行数不一（现为 80/120/100/100；rust-workspace 等并没有这一步）；
2. `scripts/gates/run-gates.sh` 与 `cargo-local.sh` 都在本机就能复现同一族检查，重依赖部分除外。

### 要**具体判据名**时怎么把日志拉回来（实测 2026-10-30，`gh run view --log-failed` 只给 1 行的解法）

`gh run view <run> --log-failed` 常常只回 1 行（它只贴 step 的退出摘要），而
`gh run view <run> --json jobs --jq '.jobs[].id'` 回的是 **`null`** —— 这个视图里的 job id
字段根本不是 API 的那个 id。要拿到能用的 job id，走 REST：

```bash
# ① 列 job 真 id 与**失败的 step 名**（step 名直接回答"红在哪一步"）
gh api repos/<owner>/<repo>/actions/runs/<run>/jobs \
  --jq '.jobs[] | select(.conclusion=="failure") | "\(.id) | \(.name) | steps=\([.steps[]? | select(.conclusion=="failure") | .name] | join(","))"'
# ② 按 job id 拉**全量**原始日志（`--allow-escape-sequences` 必需：日志里有 ANSI 码，
#    gh 默认拒绝输出，症状是"只回 1 行"的另一种误读来源），再剥色
gh api --allow-escape-sequences repos/<owner>/<repo>/actions/jobs/<job-id>/logs \
  | sed -e 's/\x1b\[[0-9;]*[a-zA-Z]//g' > /tmp/job.log
# ③ 先数**跑了几个二进制**，再找判据名（AGENTS §6.3 第 4 条：缺失既不是红也不是绿）
grep -c "Running tests/" /tmp/job.log
grep -nE "panicked at|^test result:|error: could not compile" /tmp/job.log
```

⚠ ①里的 `steps=` 就是"哪一步"的权威答案，⛔ 从整体 conclusion 猜。实测：一次
`rust (yeban-app)` 的 `clippy` 腿与另一次的 `test` 腿结论都是 `failure`，但一个是编译错、
一个是判据红 —— 只有 step 名能把两者分开。

**未读取的判决记为 `pending`，不得写成"通过"。**

---

## 3.1 官网门禁（`website` 分支）

官网有自己的两道门禁，都在 `site-deploy.yml` 里，且 `deploy` 依赖它们：

| job | 脚本 | 检查什么 |
| :--- | :--- | :--- |
| `check` | `scripts/check-site.mjs`（纯 Node，零依赖） | 5 组静态契约（C1..C5）：必备文件存在、站内引用真实存在、无明文 http、文档入口与区块锚点、title 含品牌名 |
| `visual` | `scripts/visual-check.mjs`（Playwright + Chromium） | 5 组浏览器断言（A1..A5）：无控制台错误与失败请求、关键区块锚点齐全、文档入口可达（200）、390px 无横向溢出、404 页面可访问；并把全页截图上传为 artifact（保留 30 天） |

截图 artifact 的意义：**"没在渲染器里看过"就是没验证过**。有了 artifact，任何人（包括下一个 Agent）
都能事后回看版面，而不是只能相信断言。

## 3.2 Linux runner 的系统前置依赖（Slint 相关）

引入 Slint 之后，**编译阶段**就需要系统库：`yeslogic-fontconfig-sys` 的 build script 用 pkg-config 找
fontconfig，缺了它会在"编译依赖"时直接红 —— 那不是代码错，而是 runner 缺系统库。

因此 `.github/workflows/ci.yml` 的 `rust` 矩阵腿与 `gates-manual.yml` 的 `all-features` 档位都会先执行：

```bash
sudo apt-get install -y --no-install-recommends \
  pkg-config libfontconfig1-dev libfreetype-dev \
  libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libgl1-mesa-dev \
  libasound2-dev clang libclang-dev \
  fonts-noto-cjk
```

- `libasound2-dev`：`yeban-engine` 经 `cpal` 链接 ALSA。
- `fonts-noto-cjk`：**运行时环境依赖，不是仓库资产**（见 ADR-0001 D24）。没有它，中文会渲染成豆腐块，
  而 Golden 会"稳定地"记录这个错误（比随机失败更危险）。实测：无字体时汉字区域墨迹 24 px，
  装上后 648 px，`cjk_ink >= 150` 已成为判据。
- `libxkbcommon-x11-0`：**运行时依赖**。winit 经 `xkbcommon-dl` 在打开 X11 窗口时动态加载 `libxkbcommon-x11.so.0`；`libxkbcommon-dev` 只依赖 `libxkbcommon0`，不带它。真桌面首启缺它会 panic；CI 用 `--headless` 从不开窗，此前从未暴露。

另外两处只有 Slint 才会触发的合规现实（都已在 main 上处理）：

| 现象 | 原因 | 处置 |
| :--- | :--- | :--- |
| `cargo deny` 报 `BSL-1.0` 被拒 | `clipboard-win` / `error-code`（← `arboard` ← winit/slint 剪贴板，Windows 目标） | BSL-1.0 是 OSI + FSF 认证的宽松许可、GPLv3 兼容，已加入 `deny.toml` 白名单并注明来源链路 |
| 依赖包数量从 62 增至当前 `Cargo.lock` 的 **772** 个包（历史读数 ~579，已过期；以 `grep -c '^\[\[package\]\]' Cargo.lock` 实时计数为准） | Slint + winit + fontique 的传递依赖 | 许可清单重新生成（`scripts/gates/license_inventory.py`），`--check` 会在漂移时变红 |

## 3.3 跨语言契约对账（`checks` 腿）

`checks` 腿里有一步把 **Rust 侧写出的字节** 与 **Python 侧读的契约** 对账：

```bash
cargo run -p yeban-model --example export_schema_samples -- --out target/schema-samples
cargo run -p yeban-mcp   --example export_mcp_samples   -- --out target/schema-samples
python3 scripts/gates/validate_schemas.py --repo-assets --samples-dir target/schema-samples
```

三条容易踩的规则（都付过学费）：

1. **新增一个带 JSON 契约的 crate，就要在这里加一行导出**，否则它的契约"只是定义了一堆没人引用的类型"。
2. **契约的根必须真的约束样本**。`mcp-tools.schema.json` 的根曾经不引用 `definitions`，
   于是 `{"anything":[1,2,3]}` 都能通过 —— 那是**空转的假绿**（ADR-0001 D25）。
   自查方式：**喂一个故意非法的样本，确认它被拒**。
3. **文档样本用 `.meta.json` 后缀**：注册表快照/缺口清单这类"统计"不是契约实例，
   用同一套 `oneOf` 根校验它们属于类型错误。校验器会跳过 `.meta.` 并**要求每个前缀至少 1 份真实例**
   （否则"全是 meta"= 该契约没有对账）。

`--repo-assets` 是另一件事：它读**仓库自己的** `assets/**/manifest.json`，校验结构并**逐项重算 SHA-256
与 `size_bytes` 和磁盘对账**。此前这些清单**从未被任何门禁读过**（红线 9 的"登记"没有机械保护）。
`optional: true` 的条目（例如 0.22 MB / 230444 B 的 ONNX 权重）在文件缺失时不算错，但会打印"未随仓库分发"的条数。

## 3.4 无头 UI 截图与基准读数（artifact / job summary）

- `rust` 矩阵腿与 `rust (workspace 全量)` 腿都会上传 `target/ui-test-port/` 作为 artifact
  （`ui-screenshots-*`，保留 30 天）。**没有它，"界面被渲染器看过"只能停在"断言通过"这一层。**
- 手动档 `bench` 会跑 `cargo run --release -p yeban-render --locked --example bench_render -- 32 30`，
  把 `BENCH …` 行写进 job summary。**托管 runner 的读数只能给数量级**，
  不能用来判定 `BASELINE-001` 的"≥100× 实时"是否达标；DoD 4 的"衰退 ≤3%"需要**可比固定硬件**，
  在本 CI 上**不可判定**（记为 pending）。不要把读数读成"通过"。

## 3.5 发布说明人工补声明清单（正式版必读）

正式版说明**不是**由 CI 写全的：`.github/workflows/release.yml` 只在 Release **不存在**时用
`gh release create --generate-notes` 生成一次；Release 已存在时走「只更新资产（不覆盖 notes）」
分支，所以任何一次改稿都必须在网页/GUI 侧人工补写。发布说明的**声明内容**来源固定为下表四处，
逐条核过后再转正式版。

| # | 声明落点（指针） | 必须写进发布说明的一句话 |
| --- | --- | --- |
| 1 | `docs/adr/ADR-0062-tape-saturation.md` §「实时监听与离线导出的差异」 | 实时执行磁带饱和但**不补 31 帧延迟**、离线执行且补偿；⛔ 不宣称「全链路延迟已对齐」。 |
| 2 | `docs/adr/ADR-0063-sidechain-key-input.md` 「行为变更声明」节 | 侧链键输入接通后，**有边且压缩器已武装的旧工程以前没压、现在真的压**，导出字节会变（有意行为变更，不是回归）。 |
| 3 | `docs/adr/ADR-0063-sidechain-key-input.md` §「后果」 | 该票在批准前是「已实施、待批的提议」；发布说明里的行为变更声明是**批准的附带条件**，措辞不得去掉。 |
| 4 | `docs/ledger/open-questions.md` 的 `BASELINE-003` 条目（对应 `docs/ledger/gate-status.md` 基线行） | 该门禁 **PENDING**、**不放松门限、不从表里移除**：正式口径是绘制回调耗时（不含呈现）p99 ≤ 2 ms，参考机实测 2.440–3.049 ms，**已量到读数且未达标**；⛔ 不得写成「等硬件」或「有意挂起」。 |
| 5 | `scripts/dev/package-windows-msi.sh` 头注释 | 工作区版本带预发布后缀时，**MSI 的 ProductVersion 与清单版本会分叉**，发布说明须注明（当前 `0.0.1` 无后缀，无需写）。 |

流程（正式版，`release.yml` 的 draft 档）：

1. 用 `draft=true` 发版 → Release 为 draft，notes 由 `--generate-notes` 生成（PR 标题汇总）。
2. 按上表逐条核：每条与源码/账本现状**核对后**再落笔；表中措辞是**下限**，可以更具体，不能更轻。
3. 转正式（去掉 draft）之前把 notes 定稿 —— 转正后 CI **不会**再改 notes。
4. 若某一项在本版确实不适用（例如该功能未进本版），在 notes 里写「不适用 + 理由」，**不允许静默省略**。

维护口径：本清单是**发布说明的声明来源清单**，不是 CHANGELOG；不新建 `CHANGELOG.md`、不搞逐版本维护。
新增「必须写进发布说明」的声明时，**在加声明的同一次提交里**往本表补一行（指针 + 一句话），
这样后来者能照着执行；本表暂不设自动守卫。

## 4. 已接线 vs PENDING

完整的 `MUST-GATE-001..015` 与 `BASELINE-001..006` 状态表的**唯一权威**是
[`docs/ledger/gate-status.md`](./ledger/gate-status.md)（由 `scripts/gates/check_gate_status.py` 守卫）；
`Gates (手动)` → `inventory` 门禁直接取自它渲染，本文件只给一句话版本。
一句话版本：

- **已接线**：fmt、clippy `-D warnings`、单元/属性测试、cargo-deny、确定性 `Cargo.lock`、
  20 条机械红线守卫（HashMap / GUI 依赖 / `0.0.0.0` / 大文件 / ASIO / 通配版本 / workspace 继承 / 工具缓存不入库 / workflow YAML 合法…）、
  JSON Schema 契约（含 `.meta.` 约定与承重根）、**资产清单 + 逐项 SHA-256 对账**、工具链漂移断言、
  无头 UI 截图 artifact、`BASELINE-001` 的数量级测量入口、**发布隐私门**（`release.yml` 打包后扫 `dist/` 归档：绝对路径/家目录/私钥/key/token，命中即不发）。
- **PENDING（21 条里只剩 2 条）**：`BASELINE-003`（界面渲染**绘制成本**）与 `BASELINE-006`（AI 交互效率的 token 口径）。两条的 PENDING 原因按 `docs/ledger/gate-status.md` 行内政策/`HD-48` 逐项读，不在本文件写死旧阈值。
  **2026-12-15 恢复（T-FIX-2019664）**：`MUST-GATE-010` 的判据已在 `crates/yeban-model/tests/must_gate_010_reverse_undo.rs` 重建并接回（本机 256 步 / CI 10,000 步），台账该行改记 `已接线`，现时 PENDING 为**两条**。
  **2026-10-07 更正**：本清单原把实时回调零分配（`MUST-GATE-001/012`）、L1 bit-exact（002）、
  L2 跨架构（003）、Zip-Slip 与解压炸弹（006/007）、`.yeban.lock` 并发（008）、MCP 默认安全（009）、
  10,000 步撤销守恒（010）、cargo-fuzz（011）、采样指纹（014）、Golden 图来源（015），以及
  **除 `BASELINE-001` 数量级读数之外**的全部 BASELINE 性能线都列为 PENDING；这些此后**逐条接线**，
  经 `docs/ledger/gate-status.md` 逐行核对后**全部已是 `已接线`**（含跨架构 L2 与采样指纹），
  故按该表改正。清单里剩余的两条都不构成开发阻塞。
  **2026-10-07 再更正（`HD-59` 口径裁决之后）**：上段把 `BASELINE-003` 的 PENDING 原因写成"托管
  runner 不是规范指定的参考硬件 / 有意挂起"**已过期**；同段"全部已是 `已接线`"也**不覆盖**它 ——
  `BASELINE-003` 与 `BASELINE-006` 至今仍是 PENDING。`BASELINE-003` 的正式口径曾为**绘制回调耗时
  （不含呈现）p99 ≤ 2 ms**（取规格 `[UI-NOTE-001]` 步骤 ④ 自己的预算），参考机 6 次实测 p99
  **2.440 / 2.441 / 2.504 / 2.551 / 2.956 / 3.049 ms**；`docs/ledger/gate-status.md` 行内 **2026-10-11
  政策落地**已把标准更新到实测水平并标注为**环境读数**（托管 runner 判不了本门禁）。⇒ 旧 2 ms 只是
  **历史口径**，不得再写成当前唯一门限/唯一 PENDING 理由；台账行首状态仍记 PENDING，具体判定以该行
  的 2026-10-11 政策为准。权威行见 `docs/ledger/gate-status.md` 的 `BASELINE-003` 行与 §C。
  **2026-12-15 现时注**：上两段 2026-10-07 的更正（含"全部已是 `已接线`"与"剩余的两条"）是当时的记录，**不改写**；
  其中 `MUST-GATE-010` 的判据已随 `1453fc952` 剪枝删除、当前未运行，台账该行已于 2026-12-15 改记 `PENDING`，
  故现时 PENDING 是**三条**（`MUST-GATE-010` / `BASELINE-003` / `BASELINE-006`），一律以 `docs/ledger/gate-status.md` 为准。

PENDING 的原因按台账逐项读：`MUST-GATE-010` 的 10,000 步 `proptest` 逆向守恒判据已随 `1453fc952`
剪枝删除、当前未运行（恢复须另立代码单），所以它记 PENDING 而不是用一个永远绿的假 job 冒充通过；
`BASELINE-006` 的 JSON 半已低于 4 KB，Token 半按 **`HD-48`** 用
`bytes/4` 显式近似、**不再等第三方 tokenizer**；但因近似值不能声称"Token 中位数 ≤600 已达标"，它仍记
PENDING。`BASELINE-003` 按 `docs/ledger/gate-status.md` 行内 **2026-10-11 政策**记为环境读数/PENDING，
**不再以"2 ms 正式门限未达标"作唯一表述**。在条件具备之前，这些门禁明确"不通过"，而不是用一个永远绿的假 job 冒充通过。

> **残余（响亮登记）**：`docs/ledger/gate-status.md` §C 第 1 条仍写着 `BASELINE-003` 的 `p99 ≤ 2 ms`、以及
> `BASELINE-006` "需要人类裁决用哪个 tokenizer"，与该行行内 2026-10-11 政策及 `HD-48` 相冲突。本单按任务要求订正
> `docs/CI_CD.md`，**不静默改写台账政策**；§C 旧句需另行订正。

## 读判决时最容易骗过自己的四个坑（实测，都是本项目踩过的）

1. **空心绿**：`plan` 判定受影响 crate 集合为空时（纯文档/资产改动），`rust` 腿会**静默跳过**。
   此时总 `conclusion=success` **不构成任何代码证据**。⇒ 读判决必须看**各腿**的 `conclusion` 与 `steps`，
   不只看总结果；必要时用 `python3 scripts/dev/changed-crates.py --base <A> --head <B>` 复核 `plan` 的理由。
2. **合并 commit 的判决要单独取**：merge commit 常只改受版本控制的文件而 `plan` 未命中 crate ⇒
   被合并的代码可能**从未被编译过**。落地一条线之后，务必确认"**该 tip 上真的跑过 code 腿**"；
   Windows 平台分支已由 `ci.yml` 的 `windows` 腿自动覆盖（原手动档为其子集，已删除）。
3. **"没判定" ≠ "判失败"**：门禁与脚本的退出码必须是三态（0 通过 / 1 失败 / **2 无法判定**），
   并把 2 显式判红而不是当成通过（`fetch-samples.py`、`audit-upstream-paths.py`、`check_release_defaults.sh` 都是这么写的）。
4. **缓存别落进仓库**：`gh run view --log` 会在 `XDG_CACHE_HOME` 下落 `gh/run-log-*.zip`；
   相对路径会把它们写进仓库，而 `G12` 扫**文件系统**会一票否决。⇒ 一律用**仓库外绝对路径**。

### 第五个坑：**"挂住的绿"（本仓已复现两次）**

**症状**：`gh run view <id> --json status,conclusion` 长时间返回 `in_progress` / 空 conclusion，
`updatedAt` **不再前进**，且某条腿停在 **`Post Run actions/checkout@v4 [pending]`**（post-job 清理）。
`gh run cancel` 会**长时间不响应**（post-cleanup 阶段收不到取消），最终才落为 `cancelled`。

**实测两次**（都不是失败，只是挂住）：
- `line/origin-contract` 的 `6f771a7` 轮：`rust (workspace 全量)` 与 `windows`；
- `line/engine-mirror-race` 的 `37281806141` 轮：**`rust (yeban-app)`**（同轮 `rust (yeban-engine)` 已 success）。

**判定**：**不是"慢"，是 post-job 清理被孤儿进程挡住** —— 某个测试**派生的子进程仍持有 stdout/stderr**，
Actions 的清理会一直等它 ⇒ 作业既不成功也不失败，判决要等**作业超时**（`rust` 作业 `timeout-minutes: 90`）。
（同一现象在日志里还会表现为 `Cleaning up orphan processes`。）

**处置（按序）**：
1. **不要**把它当成"还在跑"继续等；先看 `updatedAt` 与最后一步是不是 `Post Run …`；
2. `gh run cancel <id>`；若取消不落地，**推一个新提交**（`concurrency: cancel-in-progress` 会顺带收掉挂起那次）；
3. **根因修复**（已列为待办的独立任务）：找出**泄漏子进程的测试**（`yeban-app` 与 workspace 全量测试里
   凡是 `Command::spawn` / 线程 / Slint 事件循环处），判据必须是"**测试结束后没有存活子进程持有 stdout**"
   —— **不许**用 `#[ignore]` 或缩短超时来掩盖。

**为什么值得单列**：它直接吃掉本项目的**判决带宽**（一次挂起 = 最多 60 分钟没有判决），
而本项目的核心纪律是"**未读回的判决等于没有判决**"。

## 结构性纪律：别让"绿"里混进没有 crate 证据的 success（实测，2026-10 两个判决）

**背景**：`ci.yml` 的 `concurrency: cancel-in-progress: true`（按 ref）会让**新推送取消在飞的 run**。
实测 main 最近 40 条 run：`rust (workspace 全量)` 腿有 **10 条连续 `cancelled/steps=10`**；
而其余 `success` 几乎全是 **docs-only ⇒ crate 腿 `skipped steps=0`**；最近一次该腿真跑完且绿是更早的一条。
⇒ **"main 绿"这个集合长期混进大量零 crate 证据的 success** —— 这是"空心绿"的**系统性版本**。

**现行规则（2027-01-01 复修）**：`ci.yml` 改为
`cancel-in-progress: ${{ github.ref != 'refs/heads/main' }}` —— 分支/PR 上仍取消旧 run，
**main 上不掐在飞的 run**，让完整判决能跑完；同组只保留 1 条 running + 1 条 pending（GitHub 并发语义，
见下文"第九个坑"：后到的 pending 会顶掉旧 pending），不会积压多条在飞 run。
触发复修的实测：main 并行线每 5–15 分钟推一笔，完整 CI 需 ~24 分钟（clippy + 分块测试）；
`cancel-in-progress: true` 时连续 8 条 main run（`53176310921`→`53186049432`）都在
`clippy`/`test --workspace` 中途被取消（`The operation was canceled.`），main 拿不到判决。
`2026-11-12` 曾撤销过同一表达式（担心积压多条在飞 run）；该担心与 `cancel-in-progress: false`
的实际 GitHub 语义（只 1 running + 1 pending）不符，且"跑完的 main run 恒为全量"仍由
`plan` 的 `--force-full` 兜底。被取消的 run 仍不是判决，只有跑完的完整 run 才算 main 的绿。

**要确定性拿到"workspace 全量"判决，可靠路径**（实测：`rerun` **不是**可靠开关 —— 两次 rerun 一次 wide 一次 narrow）：
1. **推到 main** ⇒ `plan` 强制全量 ⇒ 跑 `rust (workspace 全量)`；
   分支上仍可推一个碰 `crates/**` 的提交（或根级触发器：`Cargo.toml`/`Cargo.lock`/`schemas/**`/`scripts/**`/`.github/**`/`deny.toml`/`rust-toolchain`）
   ⇒ `plan` 判 `workspace_wide` ⇒ 跑 `rust (workspace 全量)`；
2. **用 `gates-manual.yml`** 派一发（它的 `cancel-in-progress: false`，不会被别的推送掐掉）。

**读判决的铁律（合起来看）**：
- 看**各腿**的 `conclusion` **与 `steps` 数**，不只看整轮 `status/conclusion`（`steps=0` 的 success 不是证据）；
- **"挂住的绿"的可靠判据**是 job 的 `steps[].started_at` 是否还在前进 —— 只看 `updatedAt`、或看"最后一步是不是 `Post Run …`"都会误判
  （**未开始的步骤也会显示成 `Post Run …[pending]`**）；
- `gh run cancel` 在 post-job 阶段**长时间不响应**；取消挂起 run 后，同 ref 的新 run 会一直 `queued` 直到它真的被终止；
- **main 上等判决期间推送是预期行为** —— 新合入会取消在飞的完整 CI，最新头的 run 才是证据 run；
  分支上仍尽量不在等判决时推送（`cancel-in-progress` 会把证据 run 掐掉，本项目的实测代价：
  掐掉过**唯一**那条证据）；
- **`gh` 的日志缓存要落在仓库外**：`XDG_CACHE_HOME=/Users/crow/work/music/.cache gh run view --log`，
  否则 `.cache/gh/run-log-*.zip` 会落进仓库，被 `G12 [仓库卫生]` 一票否决（它扫**文件系统**，不是索引）。

**两个已确认的完成态判决**（可作为"全量绿"的基线）: `37283699896` @ `aac62e8`、`37284571290` @ `77d201f`
—— 两者的 `rust (workspace 全量)` 均 **success `steps=10`**、`windows` **success `steps=8`**。

## 两个新踩到的坑（本会话实测，已机械化其一）

### 第六个坑：**本地绿、却根本发不出去**（job id 非法）

我给手动档加 `goldens` 档时，把中文写成了 job 的**键**：
```yaml
  goldens (生成分平台基准图集):     # ← GitHub 直接拒绝整个 workflow
```
GitHub 的报错是
`The identifier 'goldens (生成分平台基准图集)' is invalid. IDs may only contain alphanumeric characters, '_', and '-'`。
而**本地一切正常**：`python3 -c "import yaml"` 能解析（它容忍非 ASCII 映射键）、`run-gates.sh light` 也全绿 ——
因为 G13 当时只校验"能解析 + 每个 job 有 `runs-on`"，**没校验 job 键的字符集**。

**修法（已做）**: G13 增加 `[A-Za-z_][A-Za-z0-9_-]{0,99}` 的 job 键判据，报错信息里直接写"中文请放进 `name:`"。
配了牙测：注入 `goldens 中文:` ⇒ `[FAIL] G13 ... job id 不合法`；还原 ⇒ 通过。

**教训**: "能解析"不等于"平台接受"。凡是要**交给外部系统**的配置（workflow、schema、清单），
本地判据必须校验**该外部系统的接受规则**，而不是"我这边没报错"。

### 第七个坑：失败**看不到原因**，是因为输出被重定向进了 step summary

`bench` 档连续两次失败、日志里**一行输出都没有**。我据此先后诊断为"进程在第一条 echo 前就死了"和"超时" ——
**两次都错**。真实原因是该步骤末尾写着
```yaml
} | tee /tmp/rss-summary.md >> "$GITHUB_STEP_SUMMARY"
```
于是整块 stdout 被重定向进 step summary 文件，而 `gh run view --log-failed` **不会**返回 summary 内容。

**修法（已做）**: 先 `} 2>&1 | tee "$LOG"`（进日志），再把 `$LOG` 追加进 summary。

**教训**: 一个"可能失败"的步骤**必须**把输出留在**日志**里。诊断"无输出"时，第一件事是问**它的 stdout 去哪了**，
而不是猜挂起/瞬时崩溃；另外，在 CI 日志里 grep 时要**排除被回显的脚本体**（它按构造就含有同样的词 ——
我曾用 `grep timeout` 命中脚本里字面的 `TIMEOUT=900`，把它当成"真的超时了"）。

### 第八个坑：**总是运行**的步骤把输出只送进 step summary ⇒ 日志里一无所见

第七个坑讲的是"某一步失败时看不到原因"；这一条是它的**系统性版本**：仓库里曾有多处步骤写成

```yaml
} >> "$GITHUB_STEP_SUMMARY"
```

于是**整块输出只进 job summary**，`gh run view --log` 只回显脚本体。实测撞到过两次：`pending` 档（列 PENDING 清单的那一步）
与 `inventory` 档（渲染门禁表的那一步）—— **它们的全部产物都在 summary 里**，日志里读不到任何东西。

**判据（已并入 G13，守卫数见 `scripts/guards/policy_check.py` 注册表）**: **总是运行**的步骤若 `run` 里含 `GITHUB_STEP_SUMMARY` 却**不含 `tee`** ⇒ 报警。
`if: failure()` 守卫的"失败摘要"步骤**豁免** —— 它们抄的是失败步骤**自己日志里已有**的内容。

**修法**: 先 `} 2>&1 | tee "$LOG"`，再把**同一份字节** `cat` 进 summary（summary 内容不变，日志从此可读）。

**这条判据第一次运行就抓到 4 处真站点**（bench/windows/determinism/site-deploy），修完复跑为 0 —— 牙测不是人造注入，
而是**真站点**。

### 方法教训（比坑本身更值钱）：**数命中不等于评估严重度**

我先用 grep 数出"13 处 summary 重定向"，然后**手工分类**得出"只有 3 处总是运行、其余是失败复制品"。
结果 G13 按 YAML 正确读取后指出：**我手工分类把两处判错了** —— 我向前回溯找最近一条 `if: failure()`，
于是把**前一个步骤**的守卫算到了它们头上。

⇒ 本会话第三次（第 92、100、126 轮）"手搓扫描把自己扫的东西描述错"。**写判据比读文件可靠**：
机械判据第一次跑就对了，而我的手读错了两次。凡是**可机械判定**的规则，就该落进 `scripts/guards/`，
而不是靠下一次仔细阅读。

### 第九个坑：连着推几次，**排队中**的 run 会被后一条顶掉（`cancel-in-progress: false` 也拦不住）

实测：短时间内连续推 `86c38fd`、`b73cab5`、`8eed2a0`，`gh run list` 显示

```
a5005b5 pending             37329677215
b73cab5 completed cancelled 37329482641
86c38fd completed cancelled 37329251252
264a5d6 in_progress         37329115946
```

**先排除了一个假说**：不是手动档踩自动档。`ci.yml` 的分组是 `ci-${{ github.workflow }}-${{ github.ref }}`，
`gates-manual.yml` 的分组自带档位键，两者**不同**，不会互相取消。

**真因**：GitHub 的 concurrency 在同一分组里**只允许一个排队中的 run**。`cancel-in-progress: false`
保护的是**已经开始跑**的那条（所以 `264a5d6` 能 `in_progress` 继续），但**前一条还在排队、后一条又进来**时，
排队的那条会被取消 —— 它从未开始，所以腿全是空的。

⇒ **操作后果**：连推几笔后，**只有最后一笔**会真正跑完。想拿到某一笔的判决时，别指望它的自动 run 还活着：
用 `workflow_dispatch` 在**当前 tip** 上派发一次（本会话已多次这样做，这也是为什么"派发"比"等推送触发"更可靠）。


### 第十个坑：同一句 `ld terminated with signal 7 [Bus error]` 有**两种成因**，把上一轮的解释直接套到这一轮就判错了

本仓库对这句话**已有**一份解释，写在 `ci.yml` 的盘回收步骤里（commit `5dd70785`，run `40923947268`）：
`No space left on device (os error 28)` ＋ `ld … [Bus error]` 同现 ⇒ **runner 爆盘**，
回收预装垃圾即可。那个因果链当时是**被证据撑着**的（同一次日志里两个签名都有，`df` 只剩 44G 而 target 43G）。

2026-10-30 又出现同一句 `Bus error`，四条腿各一次（run `41057489656`／`41058208805`），
但按同一份口径**现读**它，签名**不同**：

| 数什么（单位＝**行**，对象＝该 job 的全量原始日志） | 命令 | 读数 |
| --- | --- | --- |
| `No space left on device` 出现几行 | `grep -c 'No space left on device'` | **0** |
| `Bus error` 出现几行 | `grep -c 'Bus error'` | 4 |
| 该步**开跑前一行**的盘余量 | 日志里紧邻的 `df -h .` | `145G 99G 46G 69%`（46G 可用） |
| `Running tests/` 出现几次 | `grep -c "Running tests/"` | **0** ⇒ 该腿的判据一条都没跑 |

⇒ "爆盘"这一解释在这两次上**未被证明**。同时 `MemAvailable`/`SwapFree` 在读不到 ⇒
不能反过来断言"是内存"或"是 lld 自己崩"。**根因目前仍是 open**，本轮不给它编一个名字。

已落地的两件事（`381f8922`）：

1. 那条最重的链接腿之前，除 `incremental` 外**再跑一次 `scripts/dev/trim-target.sh`** ——
   它专删 `deps` 顶层无扩展名的已链接测试二进制（该脚本文件头实测：1264 个 = 55G，
   而 `.rlib` 只 4.7G），语义上惰性、有 cargo/锁就拒绝。这是把"贴边"压下去，⛔ 不声称是根因修法。
2. `scripts/dev/ci-resource-sampler.sh`：该步每 20 秒打一行
   `disk_avail / ram_avail(MemAvailable) / swap_avail(SwapFree) / ld_procs`。
   下次复现时三类成因能从**同一份日志**分开，⛔ 再花 30 分钟 rerun 去猜。

⇒ **口径教训**（比这条坑本身更通用）：**换一轮就要重测一遍签名。** 一句错误文本
配上"上次它是 X 引起的"只是**假设**；把它当结论用，就会把 A 类的修法套在 B 类上，
既治不好，还把 B 类的证据（这里指盘余量与 ENOSPC 计数）永久埋掉。
