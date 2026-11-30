# Decision-comparison audit — five-volume set

Base: `line/incoming-doc-assemble-all` at
`8b9f248913cb9959cf04ab0e7c559ef0a33f29bf` (the management check-time tip
`c9d79ab` has since advanced; screenshots from T-FIX-1040 are included).

## Coverage: three explicit blocks per volume

Each block has a five-column table: approach, upside, cost/limit, industry
preference and basis, Yeban entry. Every table has three approaches, so each
volume has nine approach rows per language.

| Volume | Chapter | Decision block |
|---|---|---|
| arrangement | ch02 | loop first vs structure first vs hybrid |
| arrangement | ch06 | live vs sampled vs synth strings |
| arrangement | ch12-hiphop | sample chop vs handwritten MIDI vs hybrid |
| instruments | ch01 | sampling vs synthesis vs physical modelling |
| instruments | ch02 | subtractive vs FM vs wavetable |
| instruments | ch04 | one-shot vs looped multisample vs multi-mic |
| mixing | ch03 | corrective EQ first vs compression first vs two EQ stages |
| mixing | ch04 | one serial stage vs multiple serial stages vs parallel |
| mixing | ch05 | insert space vs send space vs insert-plus-send |
| music-theory | ch04 | major/minor vs modal vs pentatonic |
| music-theory | ch06 | functional progression vs modal loop vs hybrid |
| music-theory | ch11 | diatonic substitution vs modal interchange vs voice-leading reharm |
| user-guide | ch08 | WAV vs stems vs project archive |
| user-guide | ch08 | audio only vs project+audio vs project+audio+manifest |
| user-guide | ch08 | MIDI vs Logic vs ALS |

Counts: **15 blocks**, **45 approach rows per language**, 30 tables across
ZH/EN (15 each).

## Before / after counts

| Phrase family (Chinese) | Before | After |
|---|---:|---:|
| `决策对比` sections/blocks | 0 | 15 |
| `业界偏好` / `行业偏好` / `主流做法` | 0 | 15 |
| `利弊` / `优缺点` / `不同做法` / `取舍` | 15 | 30 |

Volume detail for the trade-off family:

| Volume | Before | After |
|---|---:|---:|
| arrangement | 13 | 16 |
| instruments | 1 | 4 |
| mixing | 1 | 4 |
| music-theory | 0 | 3 |
| user-guide | 0 | 3 |

English parity: each Chinese block has an English counterpart with the same
three approaches and an explicit “Industry preference and basis” cell
(`Decision comparison` count: 15 EN vs 0 before).

## Basis discipline

The “industry preference and basis” cells cite **common production practice**
(for example: subtractive synthesis as the classic synth path; sends/returns for
shared spaces; stems for mixing handoff; MIDI as cross-DAW interchange). They
do not invent survey percentages, engineer quotations or chart data. Where
Yeban lacks a feature, the entry cell says so (no FM/wavetable engine, no
dedicated parallel-compression button, Logic/ALS export as experimental CLI
features). The block therefore compares practice without pretending the
product already implements every route.

## Build verification

All ten volumes built with `common/build.sh` (XeLaTeX three passes + makeindex):

| Volume | ZH pages / missing chars | EN pages / missing chars |
|---|---:|---:|
| arrangement | 182 / 0 | 157 / 0 |
| instruments | 70 / 0 | 62 / 0 |
| mixing | 98 / 0 | 85 / 0 |
| music-theory | 86 / 0 | 78 / 0 |
| user-guide | 60 / 0 | 55 / 0 |

Visual checks: arrangement EN p.30, mixing ZH p.28 and user-guide ZH p.46 were
rendered and inspected at 1:1; table headers, five columns, row text and
takeaways are legible, and no column runs into its neighbour.

## Scope boundaries

- No existing section was deleted or renumbered except adding new numbered
  sections; user-guide adds three decision blocks inside chapter 8.
- Music-theory inserts use `\subsection*` to avoid deepening the existing
  heading-level problem tracked by T-FIX-1038.
- No manual text claims a Yeban feature that is not present; experimental
  Logic/ALS export and absent FM/wavetable/parallel-compression entries are
  stated as limits.
