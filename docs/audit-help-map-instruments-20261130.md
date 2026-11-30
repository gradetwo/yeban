base: 41860a34effeffab41004d2b1bf15b8627e64bf2
branch: work-T-FIX-2002340
commit: 777fb6703b410b77db0e9b072b9fc153166c478c
box: none — read-only text audit on the local VM only; no box used
fmt: not-run — read-only audit; no code changes
clippy: not-run — read-only audit; no code changes
tests: not-run — read-only audit; no code changes (counts verified by text scans over the baseline tree; see logs)
logs: ~/workspace/synapse-work/deliver-T-FIX-2002340/logs/verify.log
flags: read-only audit; no code changes; no push to GitHub

# T-FIX-2002340 审计报告：HELP-MAP 与手册标题对照——乐器与合成器

- 任务：T-FIX-2002340（只读核查，不改代码）
- 基线：`origin/main` `41860a34effeffab41004d2b1bf15b8627e64bf2`
  （`fix(ci): close criteria registry, schema contract and tools-list budget gaps`；
  开工时 `git ls-remote origin main` 复核为活尖端）
- 核查对象：`docs/manual-latex/instruments/HELP-MAP.tsv`（20 行：表头 + 19 条数据行）
  对照 `docs/manual-latex/instruments/{en,zh}/chapters/01-*.tex … 09-iconic-instruments.tex`
  各章正文标题与章末“帮助主题映射”表（Help-topic mapping table）。
- 前提复核：2026-11-30 上午 blocked 盘点时 `HELP-MAP.tsv` 尚不在 main 里
  （T-FIX-1781 / T-FIX-1475 因此卡住）。**本尖端已合入，前提成立**——
  `docs/manual-latex/` 五册 HELP-MAP 均已存在。核查正常进行。

## 结论总览

| 类别 | 数量 |
|---|---|
| 无标题对应的锚点（HELP-MAP 行内） | **0** |
| 重复锚点 | **0** |
| 列数异常 | **0** |
| 覆盖缺口：章末映射表有、HELP-MAP 无的行 | **47 行（第 01–08 章整章缺失）** |
| HELP-MAP 锚点在应用内帮助注册表未登记 | **19 / 19（全部）** |
| HELP-MAP 多出章末表没有的行 | **1 行（`iconic-sources`）** |

一句话：HELP-MAP 自身 19 行全部干净（无孤锚、无重复、无列数问题），
但它只覆盖了第 09 章——第 01–08 章的 47 个映射行整章缺失；
而且它仅有的 19 个锚点在应用内帮助系统里一个都查不到。

## 方法与命令

```sh
cd ~/workspace/yeban && git fetch origin
git rev-parse origin/main   # 41860a34effeffab41004d2b1bf15b8627e64bf2
git ls-tree -r --name-only origin/main | grep -i "help-map"
# docs/manual-latex/{user-guide,instruments,music-theory,arrangement,mixing}/HELP-MAP.tsv

# 列数 / 重复 / 空字段（python3，见 logs/verify.log）
python3 -c "rows=[l.split('\t') for l in open('docs/manual-latex/instruments/HELP-MAP.tsv').read().splitlines()[1:]]; ..."
# 章末映射表提取：对 en/zh 各章，取 \section{Help-topic mapping...} /
# \section{...映射...} 后的第一个 longtable/tabular，取 “小节 & \texttt{anchor}” 行
# 应用内注册表：crates/yeban-app/src/manual.rs HELP_ANCHORS（anchor: "..." 与 status）
# 对照夹具：crates/yeban-app/tests/fixtures/manual_anchors_349.txt（349 行）
```

判定口径：

- “标题对应”以各章章末映射表为准（仓库约定，见
  `docs/manual-latex/README.md`：“Every chapter ends with a help-topic mapping
  table (section → help anchor, lowercase hyphenated English)”）。
  HELP-MAP 的 `section` 列与章末表的小节名逐字一致即算对应；
  另用 zh 正文 `\section` / `\subsection` 标题复核（全称或前缀匹配）。
- 锚点是否“应用内可达”以 `manual::resolve_help_anchor` 的注册表
  `HELP_ANCHORS`（`crates/yeban-app/src/manual.rs:123` 起）为准：
  未登记 → `None` → 运行时按 Unknown 处理（`help.rs:90-95`，不做模糊匹配）。

## 逐类结果

### 1. 无标题对应的锚点：0 条

19 行锚点全部能在第 09 章章末映射表找到，且小节名与 HELP-MAP `section`
列逐字一致（en 表 `en/chapters/09-iconic-instruments.tex:670-698`；
zh 表 `zh/chapters/09-iconic-instruments.tex:542-570`，18 行锚点与 en 完全相同）。

与 zh 正文标题的对照（`zh/chapters/09-iconic-instruments.tex`）：

- 5 行与 `\section` 标题逐字相同：
  `听传奇乐器的四个维度`（:17）、`六个“为什么”`（:398）、
  `夜半映射总表`（:482）、`听辨练习`（:512）、`资料边界与延伸阅读`（:571）。
- 14 行是 `\subsection` 全称标题的前缀（与章末表小节名一致的简称），例如：
  - `TR-808` → 正文 `TR-808：失败的鼓机，成功的低音`（:52）
  - `TB-303` → 正文 `TB-303：为贝斯手设计，却被舞池改写`（:179）
  - `Rhodes` → 正文 `Rhodes：音叉、钟声与立体颤音`（:330）
  - 其余 11 行同理（TR-909 / TR-707 / LinnDrum / MPC / Minimoog / DX7 /
    Juno / Prophet-5 / Mellotron / Wurlitzer / Hammond）。
  简称写法是章末表本身的约定，不是 HELP-MAP 独有的偏差，不算缺陷。

### 2. 重复锚点：0 条

19 个 anchor 全部唯一；19 组 `(chapter, section)` 全部唯一。

### 3. 列数异常：0 条

表头恰为 `chapter \t section \t anchor`；19 条数据行全部恰好 3 个
Tab 分隔字段，无空字段、无行尾空白、无 CRLF。`chapter` 列全部为 `09`。

## 发现 F1（主要）：HELP-MAP 只覆盖第 09 章，第 01–08 章 47 行整章缺失

`docs/manual-latex/instruments/` 全册 9 章的章末映射表共定义 **65 行**，
HELP-MAP 只有其中第 09 章的 18 行（另加 1 行见 F3）。
第 01–08 章的 **47 行**在 HELP-MAP 里一行都没有：

| 章 | 章末表行数 | 缺失锚点 |
|---|---|---|
| 01-overview | 4 | `instrument-signal-flow`、`track-instrument-routing`、`factory-synth-presets`、`preset-save-load` |
| 02-synth-basics | 3 | `synth-signal-chain`、`synth-parameters`、`synth-factory-presets` |
| 03-factory-voices | 9 | `voice-common-base`、`voice-parameter-tables`、`voice-hollow-lead`、`voice-warm-organ`、`voice-choir-pad`、`voice-fm-bell`、`voice-glass-pluck`、`voice-sub-bass`、`voice-preset-boundary` |
| 04-sampling-sfz | 6 | `sfz-what-it-is`、`sfz-entry-points`、`sfz-zones-velocity`、`sfz-file-fallback`、`sfz-library-management`、`sfz-troubleshooting` |
| 05-physical-modeling | 6 | `modal-basics`、`modal-four-models`、`modal-shared-params`、`modal-excitation-voices`、`modal-current-status`、`modal-use-cases` |
| 06-drum-machine | 6 | `drum-families`、`drum-voice-synthesis`、`drum-step-sequencing`、`drum-presets-generation`、`drum-dialog`、`drum-current-limits` |
| 07-plugin-instruments | 7 | `plugin-formats`、`plugin-scan`、`plugin-load-contract`、`plugin-execution`、`plugin-workflow`、`plugin-ara-boundary`、`plugin-limits` |
| 08-sound-design-exercises | 6 | `exercise-common-base`、`exercise-pad`、`exercise-lead`、`exercise-bass`、`exercise-three-tracks`、`exercise-troubleshooting` |

证据：

- 章末表行数命令：对 `en/chapters/0{1..9}-*.tex` 逐章解析
  `\section{Help-topic mapping...}` 后首个表格，共 65 行（4+3+9+6+6+6+7+6+18）。
- zh 各章章末表锚点与 en 逐章完全一致（ch01–08 解析比对全等；
  ch09 zh 帮助表与 en 相同，另见 F3 说明）。
- 横向对照：其余四册 HELP-MAP 覆盖全册章节——user-guide 73 行（01–11 章）、
  music-theory 87 行（01–12 章）、arrangement 151 行（00–19 章）、
  mixing 77 行有效（01–12 章，另见附注）。只有 instruments 是单章表。

影响：HELP-MAP 是该册机器可读的映射总表；任何按 HELP-MAP 消费映射的
流程（应用内帮助跳转、一致性门禁）都看不到第 01–08 章的主题。

建议立项标题：`补齐乐器与合成器册 HELP-MAP：第 01–08 章 47 行缺失`
（补行内容以各章章末表为准，`section` 列用章末表小节名）。

## 发现 F2（主要）：HELP-MAP 的 19 个锚点在应用内注册表里一个都没有

- `crates/yeban-app/src/manual.rs` 的 `HELP_ANCHORS`（358 条）中，
  19 个 `iconic-*` 锚点**命中 0 条**；
  对照夹具 `crates/yeban-app/tests/fixtures/manual_anchors_349.txt`
  （349 行）同样命中 0 条。
- 反向对照：F1 缺失的 47 个锚点在注册表里**全部存在**（47/47，
  状态均为 `HelpTopicStatus::External`；夹具 47/47）。
  也就是说，应用内系统认得第 01–08 章的锚点（登记为“应用外”），
  却不认得 HELP-MAP 仅有的第 09 章锚点——`resolve_help_anchor` 对它们
  返回 `None`，运行时按 Unknown 处理（`help.rs:90-95`，不猜测）。
- 横向对照：其余四册 HELP-MAP 锚点在注册表的缺失数——user-guide 5/73、
  music-theory 18/87、arrangement 62/151、mixing 6/77。
  instruments 是唯一一册缺失率 100%（19/19）的。

影响：即使 F1 补齐 HELP-MAP，第 09 章的 19 个锚点从应用内帮助入口
点击仍会落到 Unknown；需同步登记注册表（至少 `External`，或补 `Present` 正文）。

建议立项标题：`登记乐器册第 09 章 19 个 iconic-* 帮助锚点到应用内注册表`

## 发现 F3（次要）：HELP-MAP 多出 1 行，章末表与他册都没有

- HELP-MAP 第 20 行：`09 \t 资料边界与延伸阅读 \t iconic-sources`。
- 该行对应的正文小节真实存在（zh `:571` / en `:699`
  `\section{Source boundaries and further reading}`，标签
  `\label{sec:iconic-sources}` 亦存在），标题对应本身没问题。
- 但第 09 章章末映射表只有 18 行，**不含这一行**；
  其余四册 HELP-MAP 也没有任何 `*-sources` / “资料边界”类行。
- 两种读法只能取其一：要么章末表漏了这一行，要么 HELP-MAP 多了这一行；
  现状是两处口径不一致。

建议立项标题：`统一 iconic-sources 行：章末映射表与 HELP-MAP 口径不一致`
（低优先级；定口径后二选一）。

## 观察 O1（信息性，不算缺陷）：14 个锚点与 LaTeX 标签名不一致

- 19 个锚点中只有 5 个与正文 `\label{sec:...}` 同名：
  `iconic-listening`、`iconic-why`、`iconic-yeban-map`、`iconic-exercises`、
  `iconic-sources`。
- 其余 14 个锚点与标签名不同，例如 HELP-MAP `iconic-drum-808` 对应
  `\label{sec:iconic-808}`（en `:71`），`iconic-synth-303` 对应
  `\label{sec:iconic-303}`（en `:238`），`iconic-electric-rhodes` 对应
  `\label{sec:iconic-rhodes}`（en `:412`），余同。
- 锚点是应用内帮助命名空间，标签是 LaTeX 交叉引用命名空间，
  仓库没有“两者必须同名”的规则；章末映射表本身就是锚点的权威来源。
  仅提醒：任何按 `\label{sec:<anchor>}` 解析锚点的自动化检查会对这 14 行
  误报，不宜那样写检查。

## 覆盖范围与未覆盖范围

- 已覆盖：HELP-MAP 全表（19 行）的列数/重复/空字段/标题对应；
  en + zh 全部 9 章章末映射表（65 行）与 HELP-MAP 的双向比对；
  zh/en 章末表锚点逐章一致性；应用内注册表与夹具的锚点覆盖；
  其余四册 HELP-MAP 的章节覆盖面与注册表缺失数（横向对照）。
- 未覆盖：es / ja / ko / pt-BR / ru 各章正文标题（HELP-MAP 的锚点与
  `section` 列是语言无关/中文的，不依赖这些译本；仅确认 ch09 的 .tex
  在 es/ja/ko/pt-BR/ru 均存在，de 缺 ch05 与 ch09 的 .tex——de 全册
  只有 7 章，属翻译进度问题，不在本核查范围内）；
  未跑任何构建与测试（只读核查）；未核对 PDF 成品（管理侧编译）。
- 附注（超出本册范围，顺带发现，不立项）：`docs/manual-latex/mixing/HELP-MAP.tsv`
  第 79–81 行各有 4 个字段（chapter / anchor / 中文小节 / 英文小节，
  如 `12 \t mixing-hiphop-808-kick \t 808 低频与底鼓的两种主流做法 \t Two mainstream
  ways to separate kick and 808`），与三列约定不符；建议 mixing 册另行核查。

## 未处理 / 越界

无。本轮未遇到无法处理的情况；未修改任何代码与正文；未创建 issue
（按任务要求，缺陷只写成上文 F1–F3 的可立项条目）。
