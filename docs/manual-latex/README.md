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
- The eight arrangement style chapters are numbered 12–19, but all eight
  files share the `ch12-*` prefix: the file name is not the chapter number.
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
- The user-guide `zh/outline.tex` and `en/outline.tex` are standalone
  reference outlines: no language's `main.tex` inputs them, and the other
  seven languages have no counterpart. Their title lists must be kept in
  sync with the chapter headings by hand. (The music-theory `outline.tex`
  files are different: every language's `main.tex` inputs them.)
- The German trees carry nine `*_wrap.tex` files (arrangement 4,
  instruments 1, mixing 2, music-theory 2): standalone single-chapter
  compile shells for debugging one chapter at a time. The other eight
  languages have no such shells, for historical reasons; this asymmetry
  does not affect the shipped tables of contents. Read this note before
  changing the single-chapter compile flow.
- Writers deliver source only; management compiles PDFs on a TeX
  machine and reports missing packages instead of forking the style.

## 术语表层级口径 (glossary heading levels)

Glossary heading levels differ by volume on purpose; do not unify them
into one form without reading this section first:

- `user-guide`: glossary opens with `\section*{...}` and enters the
  table of contents at section level.
- `instruments` and `mixing`: glossary opens with `\chapter*{...}` and
  enters the table of contents at chapter level.
- `music-theory`: `terminology.tex` opens with `\chapter{...}` after
  `\appendix` in every language `main.tex`, i.e. a numbered appendix
  chapter.

The three forms are intentional: each volume's glossary sits at a
different place and carries a different weight in its book (the user
guide glossary is a short reference list, while the instruments, mixing,
and music-theory glossaries are book-level appendices). Changing a
glossary heading level therefore also changes that volume's chapter
count and contents listing; check the volume's `main.tex` mounting
(`\appendix` / chapter vs section input) before touching it.
