# 品牌资产 (Brand assets)

夜半标识为书法「夜半」二字（2026-12-03 换新，取代旧月牙标识）。

## 目录内容

| 文件 | 说明 |
| :--- | :--- |
| `yeban.svg` | **主标识**。书法 lockup 深色版（「夜半」+ YEBAN，深色背景用） |
| `yeban-lockup-{dark,light}.svg` | 组合标识：「夜半」书法 + YEBAN 字距排印 |
| `yeban-wordmark-{dark,light}.svg` | 横式字标：仅「夜半」二字 |
| `yeban-seal-{dark,light}.svg` | 竖式印章：「夜」上「半」下，透明底 |
| `yeban-seal-boxed-{dark,light}.svg` | 带框印章 |
| `yeban-seal-solid-{dark,light}.svg` | 小尺寸实心印章（24/32 px 用） |
| `yeban-icon-{dark,light}.svg` | 应用图标：圆角方底 + 竖式「夜半」 |
| `yeban-ye-light.svg` / `yeban-ban-light.svg` | 单字「夜」/「半」（浅色） |
| `yeban-{dark,light}-{512,256,128,64,32}.svg` | 图标变体的尺寸拆分件（由 icon 变体改宽高生成） |
| `png/yeban-{dark,light}-{512,256,128,64,32}.png` | 光栅化产物，供 favicon / 触屏图标 / 文档插图 |
| `png/yeban-lockup-{dark,light}.png` | 组合标识（`yeban-lockup-{dark,light}.svg`）的光栅化产物，供需要 PNG 的场合（商店页 / 文档 / 第三方展示） |

`dark` = 深色背景用（纸色字 `#FBFBF9`），`light` = 浅色背景用（墨色字 `#0a0a0a`）。
图标变体自带圆角底（深色 `#0a0a0a` / 浅色 `#FBFBF9`）。

## 重新生成

```bash
bash scripts/brand/render-logo.sh      # 需要 rsvg-convert (brew install librsvg)
```

脚本把十个尺寸拆分件光栅化为 `png/` 下的同名 PNG。拆分件由 icon 变体改宽高生成，
改图标时先改 `yeban-icon-{dark,light}.svg`，再同步拆分件并重跑脚本。

## Windows 应用图标

`resources/windows/yeban.ico` 由 `png/yeban-dark-512.png` 直接导出多尺寸帧
（16/24/32/48/64/128/256），不含另行排版的文字；`crates/yeban-app/build.rs`
在 Windows 目标用 `winres` 把它编进 `yeban-app.exe` 的资源节。改 Logo 后重跑
`scripts/brand/render-logo.sh`，再用 Pillow 以同样尺寸集合重导 `.ico`。

## 品牌色

标识本身为单色书法（墨 `#0a0a0a` / 纸 `#FBFBF9`）。界面与官网的品牌色板沿用既有定值：

| 用途 | 深色模式 | 浅色模式 |
| :--- | :--- | :--- |
| 背景 | 径向渐变 `#151D38` → `#060A14` | `#FDFCFA` / `#F0EBE3` |
| 主金 | 线性渐变 `#F7E6B0` → `#E2C77E` → `#B8933E` | 同左 |
| 文字/墨色 | `#F0EBE3` | `#1A2340` / `#2A3A5C` |
| 次级灰蓝 | `#5A6B8A` | `#8A7E6E` |

## 许可

品牌标识为夜半项目所有，使用规则见仓库根目录 [`TRADEMARK.md`](../../TRADEMARK.md)。
`TRADEMARK.md` 属于治理文件，Agent 不得修改（`AGENTS.md` §2 红线 1）。
