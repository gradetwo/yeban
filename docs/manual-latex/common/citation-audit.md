# Citation audit — five-volume manual set

Base: `line/incoming-doc-assemble-all` at `bd23b43a94c7619656fd4f3de3741c5632f51b34`
(management check-time tip was `c9d79ab`; the assembly branch advanced to `bd23b43`).

## Coverage

| Volume | Quoted chapters | ZH/EN calls |
|---|---:|---:|
| arrangement | 19 | 38 |
| instruments | 9 | 18 |
| mixing | 11 | 22 |
| music-theory (ch01–ch09) | 9 | 18 |
| user-guide | 11 | 22 |
| **Total** | **59** | **118** |

Every quoted chapter is registered in `citation-ledger.tsv`. The ledger records the
Chinese original, Chinese source (book + chapter), English source, English translation,
and review status. `music-theory/ch10`–`ch12` are registered as
`pending:T-FIX-1038`; those chapters receive their first quotes in that task and must be
added to this ledger then.

## Duplicate check

Normalisation for comparison: strip whitespace, Chinese/ASCII punctuation and quotation
marks. A pair is a conflict when the two quote bodies share a contiguous 6-character
(or longer) run. This catches both exact repeats and truncated/expanded variants of the
same classical line.

- Before: 59 chapters, 47 distinct quote bodies, **38 conflicting chapter pairs**.
- After: 59 chapters, 59 distinct quote bodies, **0 conflicting chapter pairs**.
- Quote call count stays 118 (one per chapter, ZH + EN).

Named high-frequency lines:

| Line | Before (chapters) | After (chapters) |
|---|---:|---:|
| 凡音之起，由人心生也 | 6 | 1 |
| 不积跬步，无以至千里 | 4 | 1 |
| 八音克谐，无相夺伦 | 4 | 1 |
| 大音希声 | 2 | 1 |
| 以无厚入有间 | 2 | 1 |
| 穷则变，变则通，通则久 | 3 | 1 |
| 审一以定和 | 2 | 1 |
| 方以类聚 | 2 | 1 |
| 情发于声 | 2 | 1 |
| 九层之台，起于累土 | 2 | 1 |

## Layout change

`\classquote` now accepts an optional fourth argument:
`\classquote{original}{source}{gloss}[translation]`.

The right-aligned chapter-opening block contains the Chinese original, the source, and
the English translation (small italic). The left-aligned gloss remains a separate
paragraph with the existing blank gap. All 59 English calls carry an explicit
translation; the Chinese calls stay three-argument. Sample checks: arrangement EN p.17
and ZH p.21 were rendered at 1:1 and enlarged to confirm translation-in-block and the
separate gloss.

## Build result

All ten books compiled with XeLaTeX (three passes, `makeindex`):

`arrangement/{zh,en}`, `instruments/{zh,en}`, `mixing/{zh,en}`,
`music-theory/{zh,en}`, `user-guide/{zh,en}` — **Missing character: 0** in every log.
