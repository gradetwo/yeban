# 截图入库状态（T-FIX-1040）

基线：`line/incoming-doc-assemble-all` @ `c9d79ab147012a4ba4bfbdaf64854d5c199df4bd`。

复核：`T-FIX-2004071` 在 `905f79a` 上按仓库内 PNG 逐行重读，修正全部入库尺寸与 SHA-256。

零图章节：22 个文件已补 22 个 `tikzpicture`（任务点名的传奇乐器 2 个文件 + 8 个曲风 ×2 + 曲风总览 2 + 混音进阶 2；后两者为相邻零图章节）。

## 汇总

| 册 | 图名需求 | 实图入库 | 阻塞/不可达 |
|---|---:|---:|---:|
| user-guide | 25 | 20 | 5 |
| instruments | 15 | 13 | 2 |
| music-theory | 9 | 9 | 0 |
| arrangement | 11 | 11 | 0 |
| mixing | 23 | 21 | 2 |

总计：83 个图名；74 张实图入库；9 项不可达并逐项登记。所有入库图按 SHA-256 去重，74 个哈希两两不同。

本表**尺寸与哈希均为入库物现读值**：尺寸取 PNG IHDR，哈希取 `sha256sum` 前 16 位；
采集阶段的原始尺寸（1920×1080 / 1200×410）不再作为入库尺寸登记，二者不混列。

## 入库清单

### user-guide

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） |
|---|---:|---|
| `ch01-export-dialog` | 560×315 | `75ca19e88b66046b…` |
| `ch01-first-clip` | 560×315 | `bf183c24b0953bd0…` |
| `ch01-main-window` | 560×315 | `8209b84f614fad7a…` |
| `ch01-onboarding-tour` | 560×315 | `5c456da11a264d0a…` |
| `ch02-file-menu` | 560×315 | `2b0d660da804e952…` |
| `ch02-new-project-details` | 560×315 | `e85cfda9820517b3…` |
| `ch02-startup-chooser` | 560×315 | `e1594d8632eb6b23…` |
| `ch02-template-dialog` | 560×315 | `90f014ae8ad73d35…` |
| `ch02-undo-tree` | 560×315 | `e3ea171b36f471a5…` |
| `ch03-clip-matrix` | 560×315 | `e3d2303d4bbfda93…` |
| `ch03-track-header` | 560×191 | `13f0fbb7a3ffdd75…` |
| `ch04-humanize-dialog` | 560×315 | `3c221fd18a99a17b…` |
| `ch04-roll-overview` | 560×315 | `1796ee19d865e963…` |
| `ch05-audio-clip-edges` | 560×315 | `82e94c88e50d4d73…` |
| `ch05-record-panel` | 560×315 | `c2cbca2f169f9d09…` |
| `ch06-automation-lanes` | 560×315 | `76c4c1f136c972be…` |
| `ch07-control-room` | 560×315 | `1597bb4b1881407c…` |
| `ch07-mixer-console` | 560×315 | `8725d284e8375d1e…` |
| `ch08-export-wav-dialog` | 560×315 | `fbff715197f46418…` |
| `ch09-shortcuts-panel` | 560×315 | `32ba1ead6dd6e421…` |

### instruments

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） |
|---|---:|---|
| `drum-clip-piano-roll` | 560×315 | `46f43ac53b410e86…` |
| `drum-gen-dialog` | 560×315 | `f42e10027f5d2d2a…` |
| `drum-track-device-rack` | 560×315 | `ad5df0e62c82b728…` |
| `factory-preset-picker` | 560×315 | `1c1430d117bf9454…` |
| `instrument-picker` | 560×315 | `b9e98227a875f1ae…` |
| `instrument-rack-synth-presets` | 560×315 | `8647df46d712783c…` |
| `plugin-panel-load` | 560×315 | `e161326f70fe2829…` |
| `plugin-panel-scan` | 560×315 | `083653af68473752…` |
| `sample-library-picker` | 560×315 | `5234b53acc02854c…` |
| `synth-bass-recipe` | 560×315 | `fbcddf18e40c5295…` |
| `synth-device-params` | 560×315 | `f2161d3b72c2ee7f…` |
| `synth-lead-recipe` | 560×315 | `812abfb449f53651…` |
| `synth-pad-recipe` | 560×315 | `667c8cea146883ac…` |

### music-theory

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） |
|---|---:|---|
| `arrangement-aaba-structure` | 560×315 | `4f4f877dc999aee2…` |
| `piano-roll-c-major-triad` | 560×315 | `d18c6edbded3d63d…` |
| `piano-roll-four-bar-question-answer` | 560×315 | `4eb8f9d462595212…` |
| `piano-roll-ii-v-i` | 560×315 | `30f86ede95c658d1…` |
| `piano-roll-interval-two-notes` | 560×315 | `080475fc84f28922…` |
| `piano-roll-pitch-labels` | 560×315 | `f61cd625b60e26ef…` |
| `piano-roll-rhythm-grid` | 560×315 | `40484cfad6ed91b4…` |
| `piano-roll-scale-ladder` | 560×315 | `bebb981316057a05…` |
| `piano-roll-staff-mapping` | 560×315 | `1c3c6b07499751d0…` |

### arrangement

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） |
|---|---:|---|
| `arrangement-demo-six-tracks` | 560×315 | `da1a44d55b86fd9d…` |
| `arrangement-electronic-layers` | 560×315 | `750c76db17b3493b…` |
| `arrangement-harmony-layer-voicing` | 560×315 | `dde916f49da6483f…` |
| `arrangement-melody-counterpoint` | 560×315 | `c151b4dbb8167059…` |
| `arrangement-rhythm-section-groove` | 560×315 | `7ab5f1671b0ec856…` |
| `arrangement-song-structure-overview` | 560×315 | `ad8abf3a84b697a6…` |
| `arrangement-string-voicing` | 560×315 | `7d3a22e5b079460f…` |
| `arrangement-vocal-stack` | 560×315 | `68d9c4354900f478…` |
| `arrangement-walkthrough-folk` | 560×315 | `f4490ad39aff9484…` |
| `arrangement-walkthrough-pop` | 560×315 | `c3a1134218dc8b43…` |
| `arrangement-winds-brass` | 560×315 | `3a82a29c59233077…` |

### mixing

| 图名 | 入库尺寸（PNG 实测） | 入库 SHA-256（前 16） |
|---|---:|---|
| `automation-device-param` | 560×315 | `b77189cedcec67dc…` |
| `automation-lane-overview` | 560×315 | `de056f1d24ac5969…` |
| `automation-point-edit` | 560×315 | `8142d5c1962c0077…` |
| `control-room-mono-side` | 560×315 | `ff056ee76e98fddf…` |
| `control-room` | 560×315 | `1a656bedf7a899e9…` |
| `device-rack-clipper-crusher` | 560×315 | `a86775e4dd158624…` |
| `device-rack-compressor` | 560×315 | `e51cd3fa17966d8a…` |
| `device-rack-eq-curve` | 560×315 | `9de52590b12831d7…` |
| `device-rack-reverb-installed` | 560×315 | `e313a291b6754d14…` |
| `device-rack-strip-width` | 560×315 | `95e1027f66929584…` |
| `device-rack-tape` | 560×315 | `227c3cbb53f2bbf1…` |
| `export-wav-dialog` | 560×315 | `f2456e0acb842caf…` |
| `master-bus-chain` | 560×315 | `f8f40ad9a7a9ee24…` |
| `mixer-channel-strip` | 560×315 | `a466fb340b7ce14b…` |
| `mixer-console` | 560×315 | `6735e1781081135e…` |
| `mixer-pan-strip` | 560×315 | `bd8b5977cddeda0b…` |
| `walkthrough-automation` | 560×315 | `358cd456c73efd7b…` |
| `walkthrough-compressor` | 560×315 | `a0f2f1347bfd55eb…` |
| `walkthrough-console` | 560×315 | `a52fab563b133b77…` |
| `walkthrough-eq-low` | 560×315 | `9180fea26f6dd01b…` |
| `walkthrough-export` | 560×315 | `18a1bbf88e5c0f81…` |

## 不可达项

- `user-guide/ch05-asset-pool` — done：资产池面板活界面重拍（T-FIX-2005129）
- `user-guide/ch07-sends` — done：发送面板活界面重拍（T-FIX-2005129）
- `user-guide/ch08-stems-toast` — blocked：无可见 stems UI / 完成提示
- `user-guide/ch10-mcp-modes` — blocked：产品内无 MCP 模式面板
- `user-guide/ch11-silence-checklist` — blocked：无对应帮助章节/静音检查清单界面
- `instruments/device-rack-plugin-instrument` — blocked：`905f79a` 实机扫描标准 VST3 根 0 个候选、0 个可用；`Documents\tfix199-fake-common` 仅有 17 B 测试假件，不能装载出设备卡上的插件乐器名/延迟
- `instruments/sfz-load-report` — blocked：`905f79a` 的 `module-receipt-line` 只有单行人话摘要（装载音源 完成/没做成 + 缺样本/include），不显示 regions、样本来源与 probe 帧数/能量，也没有展开面板；完整字段仅在结构化 `module-status`/日志
<<<<<<< ours
- `mixing/bus-aux-send` — done：总线发送条活界面重拍（T-FIX-2005129）
- `mixing/send-aux-reverb` — done：发送混响活界面重拍（T-FIX-2005129）
=======
- `mixing/bus-aux-send` — blocked：旧理由（发送条在 if false 兼容块）已不成立——`4f4f31f04` 起「发送」区活在 `ui/lower_dock.slint`（devices/stacked 页首项，`dock_send_panel`）并经 `app.slint` 的 `UnifiedLowerDock` 实例化；nightly 实物件 `c2f84465` 早于该提交 124 个提交，故在该件上不可拍。原交付已在含该 UI 的开发构建上以 1920×1080 实拍到发送区，但图形证据只能留在 Windows 盒（跨环境无法入库），待含该提交的 nightly 重拍入库
- `mixing/send-aux-reverb` — blocked：同上——「+ 辅助返回」「新建发送」与发送行同在该活面板，源码可达、现有 nightly 不可拍；原交付在开发构建上已实拍「发送 → Aux 1」且 Aux 1 装 Reverb 的整窗帧，同样因跨环境无法入库，待含该提交的 nightly 重拍入库
>>>>>>> theirs

编译时 `\screenshot` 对缺失图输出 `!! yeban-manual: MISSING SCREENSHOT` 与 `PackageWarning`，并保留灰框占位；不复制其他图充数。

> 2026-12-03 T-FIX-2005132：`user-guide/ch10-mcp-modes` 的产品界面已落地——诊断菜单 →「MCP 状态面板...」显示连接/模式/监听/在途请求四格，读数来自真实 `InProcessMcp` 挂载与 `HttpServer::active_connections`。截图本身**仍未重拍**，本行不改上面的阻塞计数，重拍由管理侧另派。

> 2026-12-02 T-FIX-2004297：ch03 的「多选三片段」截图八语章节引用已全部移除（仍未拍到，未用假图），该图不再计入需求；需求 26→25、总计 84→83、阻塞 6→5 / 10→9。
