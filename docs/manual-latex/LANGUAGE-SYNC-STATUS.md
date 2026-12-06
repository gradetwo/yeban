# 手册多语同步状态（T-FIX-2002245）

判定口径：五册（user-guide、instruments、music-theory、arrangement、mixing）源目录齐全，且逐册实编译后 `Missing character: 0`，才进入网站同步。手册源语言为 `zh,en,fr,de,es,pt-BR,ja,ko,ru`。

## 可同步（已实编译）

| 语言 | 五册源 | 构建入口 | 结果 |
| --- | --- | --- | --- |
| zh | 齐全 | `common/build.sh <volume> zh` | 5/5 PDF，Missing character: 0 |
| en | 齐全 | `common/build.sh <volume> en` | 5/5 PDF，Missing character: 0 |
| es | 齐全 | `common/build.sh <volume> es` | 5/5 PDF，Missing character: 0 |
| pt-BR | 齐全 | `common/build.sh <volume> pt-BR` | 5/5 PDF，Missing character: 0 |
| ru | 齐全 | `common/build.sh <volume> ru` | 5/5 PDF，Missing character: 0 |
| fr | 齐全 | `common/build.sh <volume> fr` | 5/5 PDF，Missing character: 0 |

构建路径已从只接受 `zh|en` 扩展为任意语言目录：`common/build.sh <volume> <language-dir>`；`common/build-all.sh` 默认遍历九语，无 `main.tex` 的目录记为 `BLOCKED`，不当作编译失败。

- fr 五册于 2026-12-06 在尖端 `841cd4349` 实编译通过：user-guide 110 页、instruments 73 页、music-theory 86 页、arrangement 166 页、mixing 101 页，逐册 `Missing character: 0`。网站法语版同日同步：五册 HTML 与 5 份法语 PDF 已上线，网站 PDF 总数 45 份。

- es 原模板使用 `babel` 的 `spanish.ldf`，本机 TeX Live 未安装该语言包；改用已安装的 `polyglossia`，正文内容不变。
- pt-BR / ru 新增语言 `main.tex`，使用 `polyglossia`；本机缺葡萄牙语/俄语断词表，`\l@portugues`/`\l@portuges`/`\l@russian` 以 `\l@nohyphenation` 兜底，只影响断词，不影响字形。
- ru 的拉丁默认字体不含西里尔字形，显式定义 `\cyrillicfont`（DejaVu Serif/Sans/Mono）。
- pt-BR / ru 的 music-theory 补了 `outline.tex` 与 `terminology.tex` 的本地化版本；否则 `\input` 缺文件会中止编译。
- 逐册检查 `Missing character`，五语 25 份 PDF 均为 0。

## 不可同步（逐语阻塞原因）

### de

五册均无 `main.tex`，且四册缺章，无法在不重译正文的前提下补全：

- instruments 缺 2 章：`05-physical-modeling.tex`、`09-iconic-instruments.tex`
- music-theory 缺 1 章：`ch01-sound-and-pitch.tex`
- arrangement 缺 7 章：`ch00-plan.tex`、`ch01-overview.tex`、`ch02-structure.tex`、`ch04-harmony.tex`、`ch06-strings.tex`、`ch08-electronic.tex`、`ch12-guofeng.tex`
- mixing 缺 1 章：`01-overview.tex`
- user-guide 章节齐全，但同样没有 `main.tex`。

### ja

五册均无 `main.tex`，且两册缺章：

- music-theory 缺 5 章：`ch01-sound-and-pitch.tex`、`ch02-rhythm-and-meter.tex`、`ch04-scales-and-modes.tex`、`ch06-harmonic-progression.tex`、`ch09-reading-notation.tex`
- arrangement 缺 1 章：`ch12-jazz.tex`
- user-guide、instruments、mixing 章节齐全，但同样没有 `main.tex`。

### ko

五册均无 `main.tex`，且 arrangement 缺 2 章：

- arrangement 缺 `ch10-walkthrough.tex`、`ch12-edm.tex`
- 其余四册章节齐全，但同样没有 `main.tex`。

上述语言未创建占位 `main.tex`，未用其他语言正文冒充，也未把缺章册当作可同步。`build.sh` 对这些目录直接输出 `BLOCKED: <volume>/<lang> has no main.tex`，见 `logs/blocked-languages.log`。

## 截图口径

- `figures/` 实测 80 张 PNG，逐册计数：user-guide 23、instruments 14、music-theory 9、arrangement 11、mixing 23。
- 网站九语五册章节页共引用 80 张图，与 `figures/` 文件逐册一致（`check-help` H4）；不可达项保留占位，不复制其他图充数。
- `SCREENSHOT-STATUS.md` 登记为 77 张实图入库，与实测 80 张不一致，待对账。

## 已知内容缺口：user-guide 插件与 ARA 小节（2026-12-05 登记）

以下语言已有 `user-guide/*/chapters/ch03-tracks-clips.tex`，但**没有** VST3/ARA 的扫描、装载、绑定小节；这些语言目前只能通过 `SFZ 与采样库管理` 节了解音源，无法从手册看到插件登记、验证加载、实时播放不执行插件、离线导出执行插件链与 ARA 会话上限：

- de `ch03-tracks-clips.tex`：插件/VST3/ARA 关键词 0 命中（`SFZ` 节存在）。
- es 同文件：0 命中。
- ja 同文件：0 命中。
- ko 同文件：0 命中。
- pt-BR 同文件：0 命中。
- ru 同文件：0 命中。

已覆盖的语言：en、zh、fr 的 `ch03-tracks-clips.tex` 有 `Plugins, SFZ and the Sample Library` / `插件、SFZ 与采样库` / `Plugins, SFZ et bibliothèque d'échantillons` 小节，已按 `plugin_panel.rs` 的 `PLUGIN_REGISTRATION_NOTE` 统一口径（实时不执行、离线执行每轨一台乐器 + 全部效果器的插件链）。

补写这六语种时以 en 小节为结构母本，不要另造第二套行为描述；插件宿主现状与 v2.0.0 边界见 `docs/ledger/feature-alignment.md` 第 157/216 行与 `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §9.1。
