# 混音册各语种章节标题与目录一致性核对（T-FIX-2005314）

- 基线：远端 main 活尖端 `bdccf1ed75c28eca33b2e63d41fe8411a0e70ccc`（2026-12-03 实测；简报无固定 SHA）
- 范围：`docs/manual-latex/mixing/`，8 个语种（zh/en/de/es/ja/ko/pt-BR/ru），每语 12 章
- 口径：每章标题、章节编号、目录装配（各语 `main.tex` 的 `\tableofcontents` + `\input` 顺序）、索引入口（`HELP-MAP.tsv` ↔ 各章末「帮助主题映射」表）、章标签与引用
- 方法：脚本提取（`\chapter` / `\section` / `\subsection` / `\label` / `\ref` / 帮助表锚点全量计数）+ 逐项人工读数；全部行号均在基线实测
- 结论：**章节集合、编号、目录装配全部一致；发现 4 项内容缺口（F1–F4）+ 2 项册内文档过期（F5–F6）+ 3 项低严重度小不一致（F7–F9）**。只做核对盘点，未改任何源文件；本报告是唯一新增文件。

## §0 计数总览

| 核对项 | zh | en | de/es/ja/ko/pt-BR/ru（每语） | 结论 |
|---|---|---|---|---|
| 章节文件 | 12 | 12 | 12 | 文件名、章序全同 |
| `\chapter`（每文件恰 1 个，第 1 行） | 12 | 12 | 12 | 无缺失、无重复、无错位 |
| `\chapter*` / `\setcounter{chapter}` | 0 | 0 | 0 | 编号纯按 `\input` 顺序 1–12 |
| `\tableofcontents`（每语 `main.tex`） | 1 | 1 | 1 | 均在 12 条 `\input` 之前 |
| `\input{chapters/…}`（01→12 顺序） | 12 | 12 | 12 | 顺序全同 |
| `\section` 总数 | 110 | 110 | 107 | 差 3，见 F1 |
| `\subsection` 总数 | 17 | 17 | 15 | 差 2，见 F2 |
| `\section*`（延伸阅读） | 12 | 12 | 12 | 每章 1 个，全同 |
| `\label` 总数 | 78 | 78 | 72 | 差 6，见 F1+F2；每语内 0 重复 |
| `\ref` / `\pageref` | 1 | 1 | 0 | 均解析，0 悬空，见 §3 |
| 帮助表锚点（各章末表合计） | 82 | 82 | 82 | 11 章与 TSV 全同，见 F3 |

## §1 章节标题对照表（12 章 × 8 语，逐章 1:1 对应）

| 章 | zh | en | de | es | ja | ko | pt-BR | ru |
|---|---|---|---|---|---|---|---|---|
| 1 | 混音总览 | Mixing Overview | Überblick über das Mixing | Panorama general de la mezcla | ミックスの概要 | 믹싱 개요 | Visão Geral da Mixagem | Обзор микширования |
| 2 | 增益结构 | Gain Structure | Aussteuerung (Gain Structure) | Estructura de ganancia | ゲインストラクチャー | 게인 구조 | Estrutura de Ganho | Структура усиления |
| 3 | 均衡（EQ） | Equalization (EQ) | Entzerrung (EQ) | Ecualización (EQ) | イコライゼーション（EQ） | 이퀄라이제이션(EQ) | Equalização (EQ) | Эквализация (EQ) |
| 4 | 动态处理 | Dynamics Processing | Dynamikbearbeitung | Procesamiento de dinámica | ダイナミクス処理 | 다이내믹 프로세싱 | Processamento de Dinâmica | Обработка динамики |
| 5 | 空间效果 | Space Effects | Raumeffekte | Efectos de espacio | 空間エフェクト | 공간 효과 | Efeitos de Espaço | Пространственные эффекты |
| 6 | 调制与染色效果 | Modulation and Coloration | Modulation und Kolorierung | Modulación y coloración | モジュレーションと音色付け | 모듈레이션과 컬러레이션 | Modulação e Coloração | Модуляция и окраска |
| 7 | 声像与立体声 | Stereo Image and Panning | Stereobild und Panning | Imagen estéreo y panorama | ステレオイメージとパンニング | 스테레오 이미지와 패닝 | Imagem Estéreo e Pan | Стереообраз и панорамирование |
| 8 | 自动化混音 | Automation Mixing | Automations-Mixing | Mezcla con automatización | オートメーションミックス | 자동화 믹싱 | Mixagem com Automação | Автоматизация в микшировании |
| 9 | 总线与母带入门 | Introduction to Buses and Mastering | Einführung in Busse und Mastering | Introducción a los buses y la masterización | バスとマスタリング入門 | 버스와 마스터링 입문 | Introdução a buses e masterização | Введение в шины и мастеринг |
| 10 | 实作：从粗混到成品 | From Rough Mix to Finished: A Full Song Walkthrough | Vom Roughmix zum fertigen Song: Ein kompletter Song-Durchlauf | De la mezcla preliminar al acabado: un recorrido completo por una canción | ラフミックスから完成品まで：1 曲通しウォークスルー | 러프 믹스에서 완성본까지: 한 곡 전체 워크스루 | Do Rough Mix ao Acabamento: Um Percurso Completo de uma Música | От чернового микса до готового: разбор целой песни |
| 11 | 混音进阶实验 | Advanced Mixing Lab | Fortgeschrittenes Mixing-Labor | Laboratorio avanzado de mezcla | 上級ミキシング実験室 | 고급 믹싱 실험실 | Laboratório Avançado de Mixagem | Лаборатория продвинутого сведения |
| 12 | 说唱与嘻哈混音 | Hip-Hop and Rap Mixing | Hip-Hop- und Rap-Mixing | Mezcla de hip-hop y rap | ヒップホップとラップのミックス | 힙합과 랩 믹싱 | Mixagem de Hip-Hop e Rap | Сведение хип-хопа и рэпа |

每语内 12 个标题互不相同；`\label{chap:…}` 12 个在 8 语间逐字相同（`chap:mixing-overview`、`chap:gain-structure`、`chap:eq`、`chap:dynamics`、`chap:space-effects`、`chap:modulation-coloration`、`chap:stereo-image`、`chap:automation`、`chap:bus-mastering`、`chap:rough-to-finished`、`chap:advanced-lab`、`chap:hiphop-rap-mixing`）。

`main.tex` 标题：zh《混音手册》、en《Mixing》、de《Mixing》、es《Mezcla》、ja《夜半 ミキシング》、ko《믹싱》、pt-BR《Mixagem》、ru《Микширование》，各 1 个 `\title`，作者均为 Yeban（ko 为 `예반`，见 F9）。

## §2 各章 `\section` 计数（zh/en 与其余 6 语的差值只在 3 章）

| 章 | zh/en | de/es/ja/ko/pt-BR/ru | 差 |
|---|---|---|---|
| 01-overview | 7 | 7 | 0 |
| 02-gain-structure | 7 | 7 | 0 |
| 03-eq | 10 | 9 | +1（F1） |
| 04-dynamics | 9 | 8 | +1（F1） |
| 05-space-effects | 12 | 11 | +1（F1） |
| 06-modulation-coloration | 10 | 10 | 0 |
| 07-stereo-image | 11 | 11 | 0 |
| 08-automation | 10 | 10 | 0 |
| 09-bus-mastering | 10 | 10 | 0 |
| 10-from-rough-mix-to-finished | 9 | 9 | 0 |
| 11-advanced-workflow | 8 | 8 | 0 |
| 12-hiphop-rap-mixing | 7 | 7 | 0 |

除 F1 的 3 节外，其余各节标题按位置逐一对应（已逐章比对标题清单，顺序与含义一致；pt-BR 各节行号整体后移是前置篇幅不同所致，节数与顺序不变）。`\subsection` 计数：ch02、ch06 各差 1（F2），ch07（2）、ch08（5）、ch09（2）、ch11（6）全语一致，其余章均为 0。

## §3 一致项（已证实）

- **章节集合与编号**：8 语 × 12 章，文件名与 `\input` 顺序全同；每文件恰 1 个 `\chapter`（第 1 行），无 `\chapter*`、无 `\setcounter{chapter}`，编号纯按装配顺序 1–12，不存在缺失、重复或错位章节。
- **目录装配**：每语 `main.tex` 恰 1 个 `\tableofcontents`，位于 12 条 `\input{chapters/01…12…}` 之前（zh:8–20 行、en:9–21 行、de:11–23 行、es:11–23 行、ja:13–25 行、ko:17–29 行、pt-BR:15–27 行、ru:18–30 行）。
- **章标签**：`\label{chap:…}` 12 个逐字相同；每语内 0 重复标签。
- **引用**：zh/en 各 1 处 `\ref`，均为 `zh/chapters/09-bus-mastering.tex:144` 与 `en/chapters/09-bus-mastering.tex:146` 的 `\ref{tab:limiters}`，目标标签存在，解析无悬空；其余 6 语 0 处 `\ref`。正文其余交叉引用均不走 `\ref`（与册内 `CROSSREF-AUDIT.md` 的“正文没有使用 `\ref`”在当时基线成立，现 zh/en 各增 1 处，见 F2）。
- **帮助主题映射**：`HELP-MAP.tsv` 共 80 行锚点（+1 表头）；除第 10 章外，其余 11 章的 TSV 行集合与 8 语各章末帮助表锚点集合逐字相同（ch01:5、ch02:5、ch03:6、ch04:5、ch05:8、ch06:8、ch07:8、ch08:11、ch09:8、ch11:6、ch12:3）；8 语间各章帮助表锚点集合全同。
- **延伸阅读**：每章末恰 1 个 `\section*`（延伸阅读 / Further Reading / Weiterführende Literatur 等），96 处全语一致（zh 第 12 章措辞见 F9）。
- **OUTLINE.md 第 1–11 章标题**与 zh 各章 `\chapter` 标题逐字一致（第 12 章缺失见 F5）。

## §4 发现

### F1（中）：「决策对比」小节只在 zh/en 存在，第 3/4/5 章的其余 6 语缺失

| 章 | zh（行号） | en（行号） | 附带表格标签 |
|---|---|---|---|
| 03-eq | `zh/chapters/03-eq.tex:113` `\section{决策对比：EQ 与压缩的先后}` | `en/chapters/03-eq.tex:113` `Decision comparison: EQ before or after compression` | zh `tab:mix-eq-order`（:131）；en 为 `tab:mix-eq-order-en`（见 F7） |
| 04-dynamics | `zh/chapters/04-dynamics.tex:107` `\section{决策对比：串行压缩与并行压缩}` | `en/chapters/04-dynamics.tex:107` `Decision comparison: serial versus parallel compression` | zh `tab:mix-serial-parallel`（:125）；en 为 `tab:mix-serial-parallel-en` |
| 05-space-effects | `zh/chapters/05-space-effects.tex:158` `\section{决策对比：插入式空间与发送式空间}` | `en/chapters/05-space-effects.tex:158` `Decision comparison: insert versus send space` | zh `tab:mix-insert-send`（:176）；en 为 `tab:mix-insert-send-en` |

de/es/ja/ko/pt-BR/ru 三章均无对应小节（已用 `Entscheidungsvergleich` / `Comparación de decisiones` / `意思決定の比較` / `결정 비교` / `Comparação de decisões` / `Сравнение решений` 全库检索，0 命中）。
根因（已证实）：三节均由提交 `118c044b3`（2026-11-30《add decision comparisons and industry-practice tradeoffs to five volumes》）加入 zh/en；第 3 章 6 语翻译提交（de `fc3fc1b8d`、es `c262d405a`、ja `a6592fed8`、ko `049b6d693`、pt-BR `960b4c260`、ru `ab8d36a20`，均为 2026-11-30）经 `git merge-base --is-ancestor` 检查**均不含 `118c044b3`**——译本分支自该提交之前的快照，尚未承接这批新增小节。影响：6 语第 3/4/5 章各少 1 节，节号自该节起全部错位一位（后续「练习」「帮助主题映射」节在 6 语中比 zh/en 少 1 号）。

### F2（中）：`d58319c43` 的参数契约内容只在 zh/en 存在，6 语缺失 3 表 + 2 小节

提交 `d58319c43`（2026-11-29《add complete device-parameter contracts》）在 zh/en 增加的内容，de/es/ja/ko/pt-BR/ru 均无：

| 位置 | zh/en 内容 | 证据行号（zh） |
|---|---|---|
| ch02 | `\subsection{通道条器件的完整参数契约}` + 表 `tab:channel-strip-device-params` | `zh/chapters/02-gain-structure.tex:82`、`:114` |
| ch06 | `\subsection{噪声源的参数契约}` + 表 `tab:noise-params` | `zh/chapters/06-modulation-coloration.tex:140`、`:157` |
| ch09 | 表 `tab:limiter-params`（设备链限制器参数契约）+ 配套正文与 `\ref{tab:limiters}` | `zh/chapters/09-bus-mastering.tex:141`、`:144` |

de 第 2 章翻译分支点在 `d58319c43` 之前（祖先检查证实）；de 第 6 章历史中虽含有 `d58319c43`，该小节仍未被译入——无论分支点先后，6 语译本均未承接这批契约内容。de 第 9 章正文以文字叙述了同一组限制器参数（`de/chapters/09-bus-mastering.tex:101`），但无参数契约表、无 `\ref`。
注：6 语缺失的 6 个标签恰为 `tab:channel-strip-device-params`、`tab:limiter-params`、`tab:mix-eq-order`、`tab:mix-insert-send`、`tab:mix-serial-parallel`、`tab:noise-params`（§0 标签差 78−72=6 的全部构成）。

### F3（中）：第 10 章 `HELP-MAP.tsv` 与各章末帮助表锚点集合不一致

- `HELP-MAP.tsv` 第 10 章 7 行（文件第 66–72 行）：`walkthrough-prep`、`walkthrough-balance-gain`、`walkthrough-processing`、`walkthrough-automation`、`walkthrough-bus-export`、`walkthrough-export-check`、`walkthrough-boundaries`。
- 8 语 `10-from-rough-mix-to-finished.tex` 章末帮助表（zh 表在约第 300–333 行，表题 `zh/chapters/10-from-rough-mix-to-finished.tex:333`「第十章帮助主题映射」）为 9 个锚点：上述 7 个中**缺 `walkthrough-automation`**，另有 `walkthrough-console`（:306）、`walkthrough-eq-low`（:307）、`walkthrough-export`（:310）。
- `walkthrough-automation` 在正文中只作为 `\screenshot` 名出现（各语 `chapters/10-from-rough-mix-to-finished.tex:173`），不是帮助表锚点；反之 3 个 TEX 独有锚点对应正文中的截图步骤（zh :91、:101、:205）。其余 11 章 TSV 与帮助表逐字相同（§3）。影响：按 TSV 查第 10 章「自动化」节锚点会落到一个只在截图名中出现的标识；按帮助表查则 3 个截图步骤锚点在 TSV 中无行。

### F4（低–中）：法语（fr）语种在 main 中完全缺失

- `docs/manual-latex/mixing/fr/` 不存在；8 个现存语种为 zh/en/de/es/ja/ko/pt-BR/ru。
- fr 源文件只存在于分支 `line/lang-src-fr`（提交 `bd1b677a0`《manual: add fr source files for integration》）；main 历史中从未出现过、也从未删除过该目录——即尚未合入，并非丢失。
- 简报原文为「如有」，故记为覆盖缺口而非既有文件缺陷；与编曲册法语 ch12 集成（T-FIX-2005188 已交付）是不同册的另一项待合入工作。

### F5（低）：册内大纲 `OUTLINE.md` 已过期

`docs/manual-latex/mixing/OUTLINE.md`（首包基线 `6be5d66`）的「全册章节」表只列第 1–11 章（无第 12 章「说唱与嘻哈混音」），§1 只写 zh/en 两种语言；活尖端为 12 章 × 8 语。其第 1–11 章标题与 zh 各章标题逐字一致，过期的是章数与语种覆盖，不是标题本身。另：§5「全册已汇总 23 个唯一图名」为旧基线口径，本次未核截图数，不作结论。

### F6（低）：册内装配审计 `CROSSREF-AUDIT.md` 已过期

`docs/manual-latex/mixing/CROSSREF-AUDIT.md`（基线 `line/incoming-doc-infra` `2d59bbf`）称「章节：10 章，中英各 10 个章节文件」「帮助锚点 71」「`HELP-MAP.tsv` 行数 71」；活尖端为 12 章 × 8 语、锚点 80 行。该文件在其自身基线时结论成立，现已过期；本次核对是首个 12 章 × 8 语的标题/目录口径审计，此前无同口径交付（已查 `deliver-*/` 无同类报告）。

### F7（低）：英文决策对比表的标签带 `-en` 后缀，与其余共享表命名不一致

en 三张决策对比表标签为 `tab:mix-eq-order-en`、`tab:mix-serial-parallel-en`、`tab:mix-insert-send-en`，而 zh 为无后缀的同名标签；其余所有共享表（如 `tab:channel-strip-readings`）在 8 语间标签逐字相同。目前无任何 `\ref` 指向这三张表，不产生悬空引用，仅命名不一致。

### F8（低）：德语独有的两个单章封装文件未被任何 `main.tex` 引用

`de/06_wrap.tex`、`de/09_wrap.tex` 是只含 `\input{chapters/06-…}` / `\input{chapters/09-…}` 的独立文档封装，其余 7 语无对应文件；全库检索无任何文件引用这两个封装。单独编译时章号会编为第 1 章而非第 6/9 章；不影响 `de/main.tex` 的目录装配（`de/main.tex:12–23` 直接引用 12 章）。

### F9（信息）：三处 front-matter / 措辞小不一致

- zh 第 12 章末 `\section*{扩展阅读}`（`zh/chapters/12-hiphop-rap-mixing.tex:95`），zh 第 1–11 章均为 `\section*{延伸阅读}`。
- ja `main.tex:10` 为 `\date{2026 年 12 月}`，其余 7 语均为 `\date{}`。
- ko `main.tex:13` 为 `\author{예반}`，其余 7 语均为 `\author{Yeban}`。

## §5 建议后续

1. F1+F2：6 语补译第 3/4/5 章「决策对比」小节与 `d58319c43` 参数契约内容（或由管理侧确认 zh/en 专属，届时关闭本项）；补译后节号自动归位。
2. F3：统一第 10 章两处索引——或在 `HELP-MAP.tsv` 补 3 行（console/eq-low/export），或在各章末帮助表补 `walkthrough-automation` 行，并明确 TSV 行的口径是「节」还是「截图步骤」。
3. F4：fr 混音册合入（`line/lang-src-fr` → main），合入后复核本报告口径。
4. F5+F6：`OUTLINE.md` 与 `CROSSREF-AUDIT.md` 按 12 章 × 8 语刷新，或注明其基线已过期。

## §6 未做

- 未编译 PDF（本机无 TeX 工具链，且任务明确无需编译）；目录页码、分页未实测。
- 未核对节标题的翻译质量（只核数量、顺序与对应关系）；未核术语表与截图清单（`TERMS.tsv` / `SCREENSHOTS.tsv` 不在口径内）。
- 未核 `figures/` 与各章图片引用。
- 未改任何源文件；未跑 cargo（纯文本审计）。
