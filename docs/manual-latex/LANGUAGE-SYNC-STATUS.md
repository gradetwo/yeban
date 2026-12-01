# 手册多语同步状态（T-FIX-2002245）

判定口径：五册（user-guide、instruments、music-theory、arrangement、mixing）源目录齐全，且逐册实编译后 `Missing character: 0`，才进入网站同步。手册源语言为 `zh,en,de,es,pt-BR,ja,ko,ru`；网站 i18n 里的 `fr` 不属于手册源语言，不在本单范围。

## 可同步（已实编译）

| 语言 | 五册源 | 构建入口 | 结果 |
| --- | --- | --- | --- |
| zh | 齐全 | `common/build.sh <volume> zh` | 5/5 PDF，Missing character: 0 |
| en | 齐全 | `common/build.sh <volume> en` | 5/5 PDF，Missing character: 0 |
| es | 齐全 | `common/build.sh <volume> es` | 5/5 PDF，Missing character: 0 |
| pt-BR | 齐全 | `common/build.sh <volume> pt-BR` | 5/5 PDF，Missing character: 0 |
| ru | 齐全 | `common/build.sh <volume> ru` | 5/5 PDF，Missing character: 0 |

构建路径已从只接受 `zh|en` 扩展为任意语言目录：`common/build.sh <volume> <language-dir>`；`common/build-all.sh` 默认遍历八语，无 `main.tex` 的目录记为 `BLOCKED`，不当作编译失败。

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

- 五册共 84 个截图名需求；74 张实图入库；10 项不可达（见 `SCREENSHOT-STATUS.md`）。
- 网站每语五册章节页共引用 74 张图，`figures/` 中 74 张图全部被引用；10 项不可达保留占位，不复制其他图充数。
- 逐册计数：user-guide 20、instruments 13、music-theory 9、arrangement 11、mixing 21。
