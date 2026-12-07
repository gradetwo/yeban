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
- Writers deliver source only; management compiles PDFs on a TeX
  machine and reports missing packages instead of forking the style.
