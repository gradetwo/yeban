# Yeban manuals (LaTeX)

Five volumes, shipped as nine language source trees: `zh`, `en`, `fr`,
`de`, `es`, `pt-BR`, `ja`, `ko`, `ru`.

## Layout

- `common/yeban-manual.sty` — shared style (XeLaTeX; zh uses ctex).
- `common/build.sh <volume> <language-dir>` — build one PDF for any
  shipped language directory (`zh`, `en`, `fr`, `de`, `es`, `pt-BR`,
  `ja`, `ko`, `ru`).
- `common/glossary-zh.tex`, `common/glossary-en.tex` — shared glossary seed.
- `<volume>/<language-dir>/` — `main.tex` plus `chapters/`; `<volume>/figures/`
  holds shared figures.

Volumes: `user-guide`, `instruments`, `music-theory`, `arrangement`,
`mixing`.

## Conventions

- Concept figures: TikZ, shipped with the source.
- UI screenshots: `\screenshot{name}{caption}` placeholder plus a shot
  list in the delivery receipt; management captures and fills
  `figures/` centrally.
- Every chapter ends with a help-topic mapping table (section → help
  anchor, lowercase hyphenated English) for embedding into the in-app
  help system.
- Product claims must match the live tip. Unimplemented features are
  omitted or marked as not yet available.
- Index: the tree already carries `\index{}` marks (1,648 lines in `.tex`
  sources at tip `2895d5873`). `common/yeban-manual.sty` issues `\makeindex`
  centrally, all 45/45 `main.tex` files keep `\printindex`, and the nine
  user-guide `main.tex` files additionally call `\makeindex` explicitly.
  There is no `INDEX-EMPTY-INTENTIONAL` marker in the `.tex` sources (gated by
  `scripts/gates/check_manual_quality.py`).
- `zh/outline.tex` and `en/outline.tex` are the full-book outlines: they must
  list every numbered section of their own chapters, with the same titles in
  the same order (gated as well).
- Writers deliver source only; management compiles PDFs on a TeX
  machine and reports missing packages instead of forking the style.
