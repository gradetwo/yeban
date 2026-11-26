# T-DOC-003-SUPP-001 补遗文件说明

本目录只新增补遗章，不修改 `main.tex`，不修改 CH01–CH09 既有章节文件。

## 文件

- `zh/chapters/10-supplement.tex`
- `en/chapters/10-supplement.tex`

## 采用方式

管理侧若接受本补遗，在 `docs/manual-latex/music-theory/{zh,en}/main.tex` 的 CH09 之后、`\appendix` 之前加入：

```tex
\input{chapters/10-supplement}
```

两版结构一致：4 个 `\section`，11 个帮助锚点，2 幅 TikZ，1 张自检表。

## 边界

- 补遗只讲织体、节奏组/鼓点读法、综合练习与自检；不重写既有九章。
- 鼓机生成对话框与风格预置归乐器/编曲册，本补遗不复制其入口或参数。
- 自动和弦识别、自动旋律/走向生成按现有章节口径标“尚未提供”。
- 未编译 PDF；不跑 cargo。
