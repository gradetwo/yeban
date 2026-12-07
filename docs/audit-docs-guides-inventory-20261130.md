# docs/ 用户指南与教程文档清单（纯文本盘点）

```
base: 41860a34effeffab41004d2b1bf15b8627e64bf2
branch: work-T-FIX-2002366
commit: d5f49900c2a36e296ec0eb090cc653b7c21b8430
box: local-vm
fmt: not-run
clippy: not-run
tests: not-run
logs: inventory-commands.log
```

> 任务 T-FIX-2002366（reclaim 自 doubao-dev-003）。纯文本盘点：只读核查，不改代码、不编译、不跑测试；fmt/clippy/tests 因此均为 not-run。
> 实际盘点尖端：`41860a34effeffab41004d2b1bf15b8627e64bf2`（origin/main，2026-11-30）。
> 简报基线 `512b0d4b75cdf76f11713ee05f6f6abed7375755` 是该尖端的直接父提交；
> `git diff --stat 512b0d4b7 41860a34e` 共 12 个文件，全部位于 `crates/` 与 `schemas/`，
> **docs/ 在基线与尖端之间零变化**，因此本清单对简报基线同样成立。

> **历史快照（2026-11-30）**：本清单盘点的是 2026-11-30 尖端 `41860a34` 的现状；自该日期起仓库大改，清单作为现状盘点已大面积过期（见审计 T-AUDIT-20261206-478 的 F-01–F-18），**不可再作为现状依据**，仅可作为 2026-11-30 的历史快照引用。文中计数均为 2026-11-30 的原数，未按现状重写。

## 0. 分类口径与方法

**在册（用户指南与教程类）**——同时满足：面向最终用户/创作者、教人用 Yeban 而非讲实现：

| 类 | 位置 | 判定 |
| --- | --- | --- |
| A. Markdown 用户手册 | `docs/manual/` | 6 章 + README，中文入门手册 |
| B. LaTeX 手册五卷 | `docs/manual-latex/`（user-guide / instruments / music-theory / arrangement / mixing） | 五卷用户手册源码，8 语种；CI 只构建 zh/en 共 10 份 PDF |
| C. 真人走查 | `docs/walkthroughs/` | T-FIX-1000 真人 UI 走查报告 + 证据截图 |
| D. 创作技能教程 | `docs/skills/`（instrumentation-craft / mix-mastering / song-arrangement / sound-design） | 面向创作者的技能文档 |
| E. 用户向参考 | `docs/cli-reference.md`、`docs/SFZ_SAMPLE_ACQUISITION.md` | CLI 非导出族开关参考、SFZ 采样外取指南 |

**未覆盖（明确排除）**：`docs/adr/`（80 个架构决策）、`docs/ledger/`（100 个台账文件）、
`docs/audits/`、`docs/design/`、`docs/qa/`、`docs/research/`、`docs/mcp-creation-lab/`、
顶层开发文档（`DEV_WORKFLOW.md`、`DEVELOPMENT_LEDGER.md`、`CI_CD.md`、`YEBAN_*.md` 设计文档、
`app-i18n-notes.md`、`asset-resolution.md` 等）、`docs/skills/yeban-dev-workflow/`（开发工作流技能）、
审计报告类（`audit-*.md`、`T-FIX-93*-report.md`）、`docs/tool-availability.md`（MCP 工具可用性，面向 agent/开发）。

**过期核查方法（只认证据）**：引用对象在当前尖端实查不存在/已改名才算过期。
实查手段：仓库路径存在性（`test -e`）、LaTeX `\input` 解析、`\screenshot{}` 引用名与
`figures/*.png` 存在性比对、CLI 开关名与 `crates/yeban-app/src/cli.rs` 字段名比对、
UI 菜单项与 `crates/yeban-app/ui/*.slint` 比对。未跑应用、无头环境无法做的真人验证一律标注为
“静态无法判定”，不计入过期。

**总量**：`docs/` 共 869 个文件；在册 654 个文件（A 7 + B 633 + C 8 + D 4 + E 2）；未覆盖 215 个。

## 1. 清单

### A. `docs/manual/` —— Markdown 用户手册（7 文件，331 行）

| 文件 | 行数 | 标题/主题 | 现状 |
| --- | --- | --- | --- |
| `docs/manual/README.md` | 24 | 夜半 Yeban 用户手册（总纲） | 现行；自述“只写应用里真实存在的功能” |
| `docs/manual/01-overview.md` | 59 | 界面总览 | 现行；:42 自注“和弦识别（当前版本无读数）”，与现状一致的诚实标注 |
| `docs/manual/02-projects.md` | 29 | 新建与保存工程；“撤销就是版本” | 现行；“编曲版本时光机”菜单经查存在（`crates/yeban-app/ui/app.slint:1459`） |
| `docs/manual/03-tracks-clips.md` | 37 | 轨道与片段 | 现行；无仓库路径引用 |
| `docs/manual/04-piano-roll.md` | 38 | 钢琴卷帘编辑 | 现行；无仓库路径引用 |
| `docs/manual/05-mixer-effects.md` | 85 | 混音台与效果 | 现行；提及混响/压缩/均衡/延迟，与效果体系一致 |
| `docs/manual/06-export.md` | 59 | 导出音频 | 现行；无仓库路径引用 |

### B. `docs/manual-latex/` —— 五卷手册（633 文件，531 个 .tex，107,653 行）

构建口径：`docs/manual-latex/common/build-all.sh` 构建 5 卷 × zh/en = **10 份 PDF**
（`.github/workflows/docs-manual.yml` 同）；de/es/ja/ko/pt-BR/ru 六语种只有源码，不进 CI。

| 卷 | 内容 | 语种 | 文件数 | .tex 行数（8 语种合计） | 章节对齐（以 zh 为准） |
| --- | --- | --- | --- | --- | --- |
| user-guide | 用户指南 | zh en de es ja ko pt-BR ru | 97 | 12,493 | 全对齐（非 zh/en 各多 1 个 `ch01-sample.tex` 样章） |
| instruments | 乐器卷 | 同上 | 74 | 15,261 | de 缺 2 章（见 F2） |
| music-theory | 乐理卷 | 同上 | 101 | 19,999 | de 缺 1 章，ja 缺 5 章（见 F2） |
| arrangement | 编曲卷 | 同上 | 157 | 35,247 | de 缺 7 章，ja 缺 1 章，ko 缺 2 章（见 F2） |
| mixing | 混音卷 | 同上 | 100 | 22,659 | de 缺 1 章（见 F2） |

附属文件：每卷 1 个 `HELP-MAP.tsv`（user-guide 74 行、instruments 20 行、music-theory 88 行、
arrangement 152 行、mixing 81 行；表头均为 `chapter / section / anchor`）；
`figures/` 共 74 张 PNG（user-guide 20、instruments 13、music-theory 9、arrangement 11、mixing 21，
全部为真实截图文件，无 0 字节/占位小文件）；`common/` 8 文件（`build.sh`、`build-all.sh`、
`yeban-manual.sty`、中英术语表、引文台账与两份审计）。

### C. `docs/walkthroughs/` —— 真人走查（8 文件）

| 文件 | 规模 | 主题 | 现状 |
| --- | --- | --- | --- |
| `T-FIX-1000-human-walkthrough.md` | 42 行 | 新建 → 加轨 → 写音符 → 加效果 → 保存 → 重开 → 导出，全程真人走查 | 现行；复现环境 `be45e8d3c`、1920×1080 活窗口 |
| `T-FIX-1000-issues.md` | 18 行 | 走查问题清单（3 条 issue，均标 open） | **部分过期，见 F4** |
| `t1000-evidence/*.jpg` | 6 张，共 193,257 字节 | 步骤截图证据（新建/加轨/写音符/加效果/保存/导出缺口） | 现行；文件均存在 |

### D. `docs/skills/` —— 创作技能教程（4 文件，410 行）

| 文件 | 行数 | 主题 | 现状 |
| --- | --- | --- | --- |
| `instrumentation-craft/SKILL.md` | 66 | 配器技艺 | 现行；无仓库路径引用 |
| `mix-mastering/SKILL.md` | 78 | 混音母带 | 现行；无仓库路径引用 |
| `song-arrangement/SKILL.md` | 75 | 歌曲编曲 | 现行；无仓库路径引用 |
| `sound-design/SKILL.md` | 191 | 声音设计 | 现行；无仓库路径引用 |

### E. 用户向参考（2 文件，238 行）

| 文件 | 行数 | 主题 | 现状 |
| --- | --- | --- | --- |
| `docs/cli-reference.md` | 146 | CLI 参考：非导出族开关（`yeban-app`） | **现行**：所列 27 个开关逐一核对，全部在 `crates/yeban-app/src/cli.rs` 有对应字段或显式解析分支（含 `--render-threads`，`cli.rs:568` / `:3604`） |
| `docs/SFZ_SAMPLE_ACQUISITION.md` | 92 | SFZ 采样外取一步到位（登记式素材） | 现行；4 处仓库路径引用全部存在 |

## 2. 过期核查结论

**判定过期/缺口共 4 组（F1–F4），另 1 组已知在途（F3 不计新发现）；其余在册文档当时未发现过期证据——该结论仅对 2026-11-30 快照有效，后续审计（T-AUDIT-20261206-478）已在基线与尖端复核出 18 项过期，本清单不可再作现状依据。**

### F1. 已过期：建成 PDF 里 12 处截图是占位框（证据确凿）

手册用 `\screenshot{<名>}` 宏引用截图（`common/yeban-manual.sty:107` 起：文件存在则嵌图，
不存在则印 “Screenshot placeholder” 占位框并报 `MISSING SCREENSHOT` 警告）。
全库共 669 处 `\screenshot{}` 调用；zh/en 两建成语种 87 个 distinct 引用名中，**12 个在
`figures/` 里没有对应 PNG**，即 10 份建成 PDF 里这 12 处是占位框：

| 卷 | 缺失截图名（zh/en 建成版） |
| --- | --- |
| user-guide（6） | `ch03-multi-select`、`ch05-asset-pool`、`ch07-sends`、`ch08-stems-toast`、`ch10-mcp-modes`、`ch11-silence-checklist` |
| instruments（2） | `device-rack-plugin-instrument`、`sfz-load-report` |
| arrangement（2） | `name`、`图名`（“图名”是一个从未被替换掉的字面占位名） |
| mixing（2） | `bus-aux-send`、`send-aux-reverb` |
| music-theory（0） | 全部 9 处引用均有图 |

核查命令：`grep -rho '\\screenshot{[^}]*}' docs/manual-latex/*/*/chapters/*.tex` 汇总引用名，
与 `docs/manual-latex/<卷>/figures/*.png` 文件名集合做差集。反向核查：74 张 PNG **全部被引用**，
无闲置截图。

### F2. 缺口：非建成语种章节不全（7 个语种版本，17 个缺失章节文件）

以各卷 zh 章节为基准比对 `chapters/*.tex` 文件名集合：

| 卷 / 语种 | 缺失章节 |
| --- | --- |
| instruments/de | `05-physical-modeling.tex`、`09-iconic-instruments.tex`（缺 2） |
| music-theory/de | `ch01-sound-and-pitch.tex`（缺 1） |
| music-theory/ja | `ch01-sound-and-pitch.tex`、`ch02-rhythm-and-meter.tex`、`ch04-scales-and-modes.tex`、`ch06-harmonic-progression.tex`、`ch09-reading-notation.tex`（缺 5） |
| arrangement/de | `ch00-plan.tex`、`ch01-overview.tex`、`ch02-structure.tex`、`ch04-harmony.tex`、`ch06-strings.tex`、`ch08-electronic.tex`、`ch12-guofeng.tex`（缺 7） |
| arrangement/ja | `ch12-jazz.tex`（缺 1） |
| arrangement/ko | `ch10-walkthrough.tex`、`ch12-edm.tex`（缺 2） |
| mixing/de | `01-overview.tex`（缺 1） |

其余 33 个语种版本与 zh 章节完全对齐。注：这些语种不进 CI 构建，影响限于源码完整性；
但 `main.tex` 的 `\input` 均只引用已存在章节（zh/en 全卷核查 76 个 input 全部解析通过），
缺失章节不会导致构建失败，只会导致译本内容缺章。

### F3. 已知在途，不计新发现：10 份建成手册 8 份无修订日期

`docs/manual-latex/<卷>/zh|en/main.tex` 的 `\date{}`：仅 music-theory 两语种有日期
（zh `2026 年 11 月`，en `November 2026`）；其余 4 卷 × 2 语种共 8 份全部是空 `\date{}`。
此为 T-FIX-1993 的已知前提（该任务已 release blocked，`prerequisite_unmerged`），本盘点复核属实，
不作为新发现上报。

### F4. 部分过期：走查问题清单 3 条中 1 条仍成立、2 条需活体验收

`docs/walkthroughs/T-FIX-1000-issues.md`（复现环境 `be45e8d3c`）所列 3 条均标 open：

- **仍成立 —— ISS-MX0BVDX8-E5816A（主界面没有可见导出 WAV 入口）**：
  证据 `module_actions.slint` 定义 vs `app.slint` 无 import。尖端复核：`ModuleActions` 在全部
  `crates/` 的 `.slint`/`.rs` 里除自身定义文件外**零实例化**（`grep -rn "ModuleActions {" crates/` 无结果），
  `crates/yeban-app/ui/app.slint` 也无 `module_actions` 引用。该问题在尖端依然成立。
- **静态无法判定 —— ISS-MX0BVCEW-436AA5（空工程「Click to Add A Track」死控件）**：
  空工程加轨回调存在（`app.slint:2237` 的 `add-track()`、`arrangement.slint:652-654` 的点击处理），
  但 “Click to Add A Track” 字面文本在代码库中查无此文；死控件与否需活窗口验证，本轮不下结论。
- **疑似已修复，需活体验收 —— ISS-MX0BXFAL-552ADC（主工作区没有可见“打开工程”入口）**：
  `crates/yeban-app/src/elements.rs:357` 注明旧 `module-open-project-button`“仍留在控制台/混音面”，
  `main.rs:986` 亦以控制台/混音面的该按钮为入口；与清单“未挂载”的描述不符，疑似已修复，
  建议活体验收后更新清单状态。

### F5. 附带发现（CI 文件自身，非在册文档）：截图占位数描述过期

`.github/workflows/docs-manual.yml` 注释称 “Currently all 170 screenshot sites are placeholders”。
实测：全库 `\screenshot{}` 调用 669 处、zh/en distinct 引用名 87 个、缺图 12 个；
“170” 与任一口径均对不上，该注释本身已过期。建议随 F1 修订时一并更新（本任务不改代码，
仅记录）。

### 核查通过（未发现过期证据）

- `docs/cli-reference.md` 全部 27 个开关在 `cli.rs` 有对应实现（见 §1-E）。
- `docs/manual/` 6 章引用的全部仓库路径均存在；`02-projects.md` 的“编曲版本时光机”
  菜单项存在（`app.slint:1459`）。
- 五卷 zh/en `main.tex` 的 76 个 `\input`/`\include` 全部解析到已存在文件。
- `docs/SFZ_SAMPLE_ACQUISITION.md` 4 处仓库路径引用全部存在；`docs/skills/` 4 教程无仓库路径引用；
  `docs/walkthroughs/` 2 处引用（证据图、走查报告）全部存在。
- `docs/manual-latex/` 各卷 `HELP-MAP.tsv` 表头齐全（行数见 §1-B）；其 anchor 指向的章节文件均在 F2
  之外未发现额外缺失（HELP-MAP 的逐行 anchor 校验属于深核查，未在本轮做——见 §4）。

## 3. 结构观察（非过期，仅供后续参考）

- **双源用户指南**：Markdown 手册（`docs/manual/`，331 行）与 LaTeX 用户指南卷
  （`docs/manual-latex/user-guide/`，8 语种、约 12,493 行）并存，前者远短于后者；两源之间
  无自动一致性检查，存在漂移风险。本轮未逐句比对两源内容。
- **语种覆盖不均**：8 语种中仅 zh/en 进入 CI 构建；其余 6 语种既无构建门禁也无章节完整性门禁，
  F2 的缺章在 CI 里是静默的。

## 4. 建议后续（本任务仅盘点，未新建 issue/task）

1. 补 12 张缺失截图（F1），其中 `arrangement` 的 `图名` 需先在源码里正名；
   完成后把 `docs-manual.yml` 的 “170 sites” 注释一并更新（F5）。
2. 补齐 F2 的 17 个缺失译文章节，或在各卷 README/构建脚本中明确标注译本覆盖范围。
3. 活体验收 T-FIX-1000 其余 2 条（ISS-MX0BVCEW、ISS-MX0BXFAL），按结果更新
   `docs/walkthroughs/T-FIX-1000-issues.md` 的状态列。
4. HELP-MAP.tsv 逐行 anchor 校验（本轮未做）：核对每行 `chapter/section/anchor` 是否真实对应
   目标章节内的 `\label`/`\section`。
