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

## de/ja/ko 源已齐全（待逐册实编译确认同步）

旧述订正（审计 090，裁决 3765）：此前本节称 de/ja/ko「五册均无
`main.tex`」且多册缺章、标为不可同步；该表述已过期，不得再按现状引用。
按活尖端 `2895d587387af12c84383f26243f6b5bf7f91ec3` 实测：

- 九语五册共 45/45 个 `main.tex` 全部存在；de、ja、ko 各自五册
  （user-guide、instruments、music-theory、arrangement、mixing）均有
  `main.tex`。
- `chapters/*.tex` 共 585/585 个，逐册九语文件集合完全一致，de/ja/ko
  无缺章。

因此 de/ja/ko 不再因缺 `main.tex` 或缺章而阻塞。是否进入网站同步仍按
本文判定口径：须逐册实编译且 `Missing character: 0` 后，再移入上方
「可同步（已实编译）」表；在完成该实编译确认前，不在此声称三语已实编译
通过。

## 截图口径

- `figures/` 实测 83 张 PNG（2026-12-14 活尖端 `d4b4f0eb` 重数，T-FIX-2019473），逐册计数：user-guide 25、instruments 15、music-theory 9、arrangement 11、mixing 23；83 张全部 560×315。
- 网站九语五册章节页共引用 83 张图，与 `figures/` 文件逐册一致（`check-help` H4）；不可达项保留占位，不复制其他图充数。例外：`instruments/sfz-load-report` 只有 de/es/fr/ja/ko/pt-BR/ru/zh 八语 `04-sampling-sfz.tex` 引用，en 章已换成同义文字描述（2026-12-07 提交 `921212397`），英文章无该引用——是否恢复留管理侧裁定，登记见 `SCREENSHOT-STATUS.md` 不可达项注记。
- `SCREENSHOT-STATUS.md` 登记为 83 张实图入库（84 个图名、1 项不可达），与实测一致；旧数 80 张 / 77 张为历史值，已订正，不得再按现状引用。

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
