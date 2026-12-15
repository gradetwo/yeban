# 截图入库状态（T-FIX-1040）

基线：活尖端 `b3cc4119c52b0bd3b9c6e0eef9542c920a1da98c`（2026-12-15 复核，T-FIX-2019685；尺寸/哈希列沿用 T-FIX-2019473 在 `d4b4f0eb` 的逐张重读，本单只订正汇总口径）。

复核：`T-FIX-2004071` 在 `905f79a` 上按仓库内 PNG 逐行重读，修正全部入库尺寸与 SHA-256；`T-FIX-2019473` 在 `d4b4f0eb` 按 PNG IHDR + pHYs chunk 逐张重读，补齐逻辑窗口宽×高、系统缩放比、原始物理帧、pHYs/DPI 四列（见下「高 DPI 口径」）。

零图章节：22 个文件已补 22 个 `tikzpicture`（任务点名的传奇乐器 2 个文件 + 8 个曲风 ×2 + 曲风总览 2 + 混音进阶 2；后两者为相邻零图章节）。

## 汇总

| 册 | 图名需求 | 实图入库 | 阻塞/不可达 |
|---|---:|---|---:|---:|---:|---:|
| user-guide | 25 | 25 | 0 |
| instruments | 15 | 15 | 0 |
| music-theory | 9 | 9 | 0 |
| arrangement | 11 | 11 | 0 |
| mixing | 23 | 23 | 0 |

总计：83 个图名；83 张实图入库；0 项不可达。所有入库图按 SHA-256 去重，83 个哈希两两不同。

## 纯 TikZ 章（无截图需求，不计入上表）

- `instruments/09-iconic-instruments.tex`：纯 TikZ 章，正文无 `\screenshot`，不产生截图需求。
- `music-theory/ch10-blues-pentatonic-modal.tex`、`ch11-advanced-harmony.tex`、`ch12-rhythm-phrase-form.tex`：纯 TikZ 章，正文无 `\screenshot`。
- `arrangement/ch11-genres.tex` 与 `ch12-edm.tex`、`ch12-film.tex`、`ch12-folk.tex`、`ch12-guofeng.tex`、`ch12-hiphop.tex`、`ch12-jazz.tex`、`ch12-pop.tex`、`ch12-rock.tex`：纯 TikZ 章，正文无 `\screenshot`。

本表**尺寸与哈希均为入库物现读值**：尺寸取 PNG IHDR，哈希取 `sha256sum` 前 16 位；
采集阶段的原始尺寸（1920×1080 / 1200×410）不再作为入库尺寸登记，二者不混列。

## 高 DPI 口径（T-FIX-2019473）

手册断点（1440 / 1880 / 2200 等）都是**逻辑 px**：物理宽 = 逻辑宽 × 系统缩放比。
同一块 1920 物理宽的屏幕在 150% 缩放下只有 1280 逻辑宽，断点状态不同；
截图只登记入库尺寸（560×315）无法复现拍摄时的布局状态，故每图另登记四列：

- **逻辑窗口宽×高**：拍摄时窗口的逻辑尺寸（逻辑 px），决定断点状态。
- **系统缩放比**：拍摄机器的显示缩放（1.0 = 96 DPI，1.5 = 144 DPI）。
- **原始物理帧**：裁切/缩放前的原始帧物理像素。
- **pHYs/DPI**：入库 PNG 的 pHYs chunk 现读值；无 pHYs 标「未登记」，
  不得默认 96/144——入库缩放链不保证保留原始 DPI，pHYs 也不等于拍摄缩放比。

83 张实测：75 张无 pHYs（标未登记）、1 张 96 DPI
（`instruments/device-rack-plugin-instrument`）、7 张 144 DPI
（`instruments/sfz-load-report`、`mixing/bus-aux-send`、`mixing/send-aux-reverb`、
`user-guide/ch05-asset-pool`、`user-guide/ch07-sends`、`user-guide/ch10-mcp-modes`、
`user-guide/ch11-silence-checklist`）。逻辑窗口/缩放比/原始物理帧只有两例有
拍摄记录可考，已补齐：`sfz-load-report` 原始帧 2266×1085 @144 DPI，
逻辑约 1511×723；`device-rack-plugin-instrument` 原始帧 1920×1080 @96 DPI，
逻辑 1920×1080。其余各图四列中无记录者一律标「未登记」，不推测、不默认；
新拍截图须在拍摄时把四列一并登记。构建侧由
`scripts/gates/check_figures_png.py` 机械校验每张 figures PNG 为
560×315（16:9）并输出 pHYs 计数，错误尺寸响亮失败。

## 入库清单

### user-guide

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） | 逻辑窗口宽×高 | 系统缩放比 | 原始物理帧 | pHYs/DPI |
|---|---:|---|---:|---:|---:|---:|
| `ch01-export-dialog` | 560×315 | `75ca19e88b66046b…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch01-first-clip` | 560×315 | `bf183c24b0953bd0…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch01-main-window` | 560×315 | `8209b84f614fad7a…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch01-onboarding-tour` | 560×315 | `5c456da11a264d0a…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch02-file-menu` | 560×315 | `2b0d660da804e952…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch02-new-project-details` | 560×315 | `e85cfda9820517b3…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch02-startup-chooser` | 560×315 | `e1594d8632eb6b23…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch02-template-dialog` | 560×315 | `90f014ae8ad73d35…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch02-undo-tree` | 560×315 | `e3ea171b36f471a5…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch03-clip-matrix` | 560×315 | `e3d2303d4bbfda93…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch03-track-header` | 560×315 | `6e2d84912c4e022c…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch04-humanize-dialog` | 560×315 | `3c221fd18a99a17b…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch04-roll-overview` | 560×315 | `1796ee19d865e963…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch05-audio-clip-edges` | 560×315 | `82e94c88e50d4d73…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch05-asset-pool` | 560×315 | `e814470cc7439e8b…` | 未登记 | 未登记 | 未登记 | 144 DPI |
| `ch05-record-panel` | 560×315 | `c2cbca2f169f9d09…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch06-automation-lanes` | 560×315 | `76c4c1f136c972be…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch07-control-room` | 560×315 | `1597bb4b1881407c…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch07-mixer-console` | 560×315 | `8725d284e8375d1e…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch07-sends` | 560×315 | `6b3bff841b4bf133…` | 未登记 | 未登记 | 未登记 | 144 DPI |
| `ch08-export-wav-dialog` | 560×315 | `fbff715197f46418…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch08-stems-toast` | 560×315 | `b651180c156c2e5d…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch09-shortcuts-panel` | 560×315 | `32ba1ead6dd6e421…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `ch10-mcp-modes` | 560×315 | `564b41ddf8c45c7d…` | 未登记 | 未登记 | 未登记 | 144 DPI |
| `ch11-silence-checklist` | 560×315 | `ba93ea5be99b8405…` | 未登记 | 未登记 | 未登记 | 144 DPI |

### instruments

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） | 逻辑窗口宽×高 | 系统缩放比 | 原始物理帧 | pHYs/DPI |
|---|---:|---|---:|---:|---:|---:|
| `device-rack-plugin-instrument` | 560×315 | `addbaabb46231fe8…` | 1920×1080 | 1.0（96 DPI） | 1920×1080 | 96 DPI |
| `drum-clip-piano-roll` | 560×315 | `46f43ac53b410e86…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `drum-gen-dialog` | 560×315 | `f42e10027f5d2d2a…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `drum-track-device-rack` | 560×315 | `ad5df0e62c82b728…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `factory-preset-picker` | 560×315 | `1c1430d117bf9454…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `instrument-picker` | 560×315 | `b9e98227a875f1ae…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `instrument-rack-synth-presets` | 560×315 | `8647df46d712783c…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `plugin-panel-load` | 560×315 | `e161326f70fe2829…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `plugin-panel-scan` | 560×315 | `083653af68473752…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `sample-library-picker` | 560×315 | `5234b53acc02854c…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `sfz-load-report` | 560×315 | `5cd81b59de280794…` | ≈1511×723 | 1.5（144 DPI） | 2266×1085 | 144 DPI |
| `synth-bass-recipe` | 560×315 | `fbcddf18e40c5295…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `synth-device-params` | 560×315 | `f2161d3b72c2ee7f…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `synth-lead-recipe` | 560×315 | `812abfb449f53651…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `synth-pad-recipe` | 560×315 | `667c8cea146883ac…` | 未登记 | 未登记 | 未登记 | 未登记 |

### music-theory

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） | 逻辑窗口宽×高 | 系统缩放比 | 原始物理帧 | pHYs/DPI |
|---|---:|---|---:|---:|---:|---:|
| `arrangement-aaba-structure` | 560×315 | `4f4f877dc999aee2…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-c-major-triad` | 560×315 | `d18c6edbded3d63d…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-four-bar-question-answer` | 560×315 | `4eb8f9d462595212…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-ii-v-i` | 560×315 | `30f86ede95c658d1…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-interval-two-notes` | 560×315 | `080475fc84f28922…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-pitch-labels` | 560×315 | `f61cd625b60e26ef…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-rhythm-grid` | 560×315 | `40484cfad6ed91b4…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-scale-ladder` | 560×315 | `bebb981316057a05…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `piano-roll-staff-mapping` | 560×315 | `1c3c6b07499751d0…` | 未登记 | 未登记 | 未登记 | 未登记 |

### arrangement

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） | 逻辑窗口宽×高 | 系统缩放比 | 原始物理帧 | pHYs/DPI |
|---|---:|---|---:|---:|---:|---:|
| `arrangement-demo-six-tracks` | 560×315 | `da1a44d55b86fd9d…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-electronic-layers` | 560×315 | `750c76db17b3493b…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-harmony-layer-voicing` | 560×315 | `dde916f49da6483f…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-melody-counterpoint` | 560×315 | `c151b4dbb8167059…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-rhythm-section-groove` | 560×315 | `7ab5f1671b0ec856…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-song-structure-overview` | 560×315 | `ad8abf3a84b697a6…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-string-voicing` | 560×315 | `7d3a22e5b079460f…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-vocal-stack` | 560×315 | `68d9c4354900f478…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-walkthrough-folk` | 560×315 | `f4490ad39aff9484…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-walkthrough-pop` | 560×315 | `c3a1134218dc8b43…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `arrangement-winds-brass` | 560×315 | `3a82a29c59233077…` | 未登记 | 未登记 | 未登记 | 未登记 |

### mixing

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） | 逻辑窗口宽×高 | 系统缩放比 | 原始物理帧 | pHYs/DPI |
|---|---:|---|---:|---:|---:|---:|
| `automation-device-param` | 560×315 | `b77189cedcec67dc…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `automation-lane-overview` | 560×315 | `de056f1d24ac5969…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `automation-point-edit` | 560×315 | `8142d5c1962c0077…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `bus-aux-send` | 560×315 | `eff7589864fed24b…` | 未登记 | 未登记 | 未登记 | 144 DPI |
| `control-room-mono-side` | 560×315 | `ff056ee76e98fddf…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `control-room` | 560×315 | `1a656bedf7a899e9…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `device-rack-clipper-crusher` | 560×315 | `a86775e4dd158624…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `device-rack-compressor` | 560×315 | `e51cd3fa17966d8a…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `device-rack-eq-curve` | 560×315 | `9de52590b12831d7…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `device-rack-reverb-installed` | 560×315 | `e313a291b6754d14…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `device-rack-strip-width` | 560×315 | `95e1027f66929584…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `device-rack-tape` | 560×315 | `227c3cbb53f2bbf1…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `export-wav-dialog` | 560×315 | `f2456e0acb842caf…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `master-bus-chain` | 560×315 | `f8f40ad9a7a9ee24…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `mixer-channel-strip` | 560×315 | `a466fb340b7ce14b…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `mixer-console` | 560×315 | `6735e1781081135e…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `mixer-pan-strip` | 560×315 | `bd8b5977cddeda0b…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `send-aux-reverb` | 560×315 | `02b383041646b9ed…` | 未登记 | 未登记 | 未登记 | 144 DPI |
| `walkthrough-automation` | 560×315 | `358cd456c73efd7b…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `walkthrough-compressor` | 560×315 | `a0f2f1347bfd55eb…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `walkthrough-console` | 560×315 | `a52fab563b133b77…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `walkthrough-eq-low` | 560×315 | `9180fea26f6dd01b…` | 未登记 | 未登记 | 未登记 | 未登记 |
| `walkthrough-export` | 560×315 | `18a1bbf88e5c0f81…` | 未登记 | 未登记 | 未登记 | 未登记 |

## 不可达项

- 无。历史注记：`user-guide/main-window-overview` 曾登记为 blocked（待拍，T-FIX-2006452 跟踪）；原六语 `ch01-sample` 引用已随活尖端移除、正文无引用且文件不存在，T-FIX-2019685 起不再计入需求/阻塞（与 `user-guide/screenshot-list.md` 历史注记口径一致）。

> 2026-12-08 T-FIX-2014323：`instruments/sfz-load-report` 已由 blocked 改为 done——在活尖端 `3a06e8b2b` 的 Windows 真机（GNU host 工具链）重建 `yeban-app` 后重拍：装载 `probe.sfz`（1 个 region，`sample=tone.wav`）＋本地探测夹具 `tone.wav`，回执「装载音源 完成」，点「详情」展开「SFZ 装载详情」面板，面板读数逐项为 regions 数量 `1 个`、样本来源 `in-memory-sine(440Hz)`、缺失样本 `0 个`、`#include` `0 个`、probe `音 60 · 力度 100 · 帧数 23999 · 能量 1153.1987`（与原交付读数一致）。从真实窗口原帧（2266×1085，DPI 144）裁 960×540 面板区域并缩为 560×315 入库，SHA-256 `5cd81b59de280794…`（29 827 字节），与 `docs/manual-latex` 下既有 PNG 哈希逐一不同。instruments 阻塞 1→0、总计阻塞 2→1（82→83 张实图）。
>
> 同单复核九语引用：`de/es/fr/ja/ko/pt-BR/ru/zh` 八个语种的 `04-sampling-sfz.tex` 各引用该图 1 次；`en/chapters/04-sampling-sfz.tex` 在活尖端无该引用——2026-12-07 提交 `921212397` 已把缺失图的 `\screenshot{sfz-load-report}` 换成同义文字描述。任务前提「九语各 1 次（共 9 处）」在活尖端不成立（8/9），本单未改任何 `.tex`，是否在英文章恢复引用留管理侧裁定。

编译时 `\screenshot` 对缺失图输出 `!! yeban-manual: MISSING SCREENSHOT` 与 `PackageWarning`，并保留灰框占位；不复制其他图充数。

> 2026-12-03 T-FIX-2005132 落地面板；2026-12-06 T-FIX-2008067 用活尖端 `1ea67b3` 的 Nightly Windows 构建完成 `user-guide/ch10-mcp-modes` 重拍——诊断菜单 →「MCP 状态面板...」四格为「已连接 / 形态 A · 进程内 HTTP · 只读 / 监听中 · http://127.0.0.1:9755/mcp / 当前没有请求」，560×315，SHA-256 `564b41ddf8c45c7d…`。用户指南阻塞 4→3、总计 7→6。

> 2026-12-02 T-FIX-2004297：ch03 的「多选三片段」截图九语章节引用已全部移除（仍未拍到，未用假图），该图不再计入需求；需求 26→25、总计 84→83、阻塞 6→5 / 10→9。

> 2026-12-03 T-FIX-2005134：`instruments/device-rack-plugin-instrument` 已用真实 VST3 乐器拍到——TAL-NoiseMaker（官方 5.0.6，`https://tal-software.com/downloads/plugins/install_TAL-NoiseMaker.zip`，VST3 64bit，装进标准根 `C:\Program Files\Common Files\VST3`）。装到示例工程「铺底」轨后按 F9 打开设备机架拍摄：设备卡只显示插件名 `TAL-NoiseMaker` 与 `延迟 0 采样`（外置插件无参数行，无旋钮）。原始帧 1920×1080，入库按既有口径缩为 560×315。本单同时补了设备卡延迟投影与两处装载缺陷（v1/v2 类名别名匹配、`getState` 的 `kNotImplemented` 属合法缺省），否则该图在 main 尖端无法拍出。

> 2026-12-07 T-FIX-2006450：`user-guide/ch08-stems-toast` 已用活尖端 Nightly `gead98f0`（BUILD-INFO source `ead98f00`）在 Windows 真机重拍。真实执行「文件 → 导出分轨 (Stems)...」并完成导出，浮条逐字为「[导出] 分轨完成：3 条（跳过 6）→ …」，输出目录同屏；入库 560×315，SHA-256 `b651180c156c2e5d…`。该图与既有 24 张 PNG 哈希逐一不同；九语 `ch08-export-sharing.tex` 引用均可解析。用户指南阻塞 3→2、总计 6→5。

> 2026-12-07 T-FIX-2010702：在活尖端 `96b50323` 重数登记清单与 `*/figures/*.png` 实物。实测 25/14/9/11/23，总 82 张；订正前登记行 79 条，差分恰为 `user-guide/ch11-silence-checklist`、`mixing/bus-aux-send`、`mixing/send-aux-reverb` 三张已入库图。三行已按 PNG 实测尺寸与 SHA-256 前 16 位补入清单，原先标 done 的阻塞项移出不可达清单；保留 `user-guide/main-window-overview` 与 `instruments/sfz-load-report` 两项 blocked。总计改为 84 个图名 / 82 张实图 / 2 项不可达。
