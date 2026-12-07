# Audit: `.gitattributes` rules vs actual file types

- **Task:** T-FIX-2078
- **Repo:** https://github.com/gradetwo/yeban, branch `main`
- **Baseline:** `ec7ee7dc675ff80dead2bb36288c4e164d867898` (`origin/main` tip at audit time, 2026-11-30; "Drop mixer mute/solo from roleless clickable census")
- **Scope:** every rule in the repo's `.gitattributes` checked against the actual
  content type of the files it matches, plus a full-tree scan for the same file
  types the rules do (and do not) cover.
- **Method:** `git ls-files` + `git check-attr` for every matched file, `file(1)`
  classification, byte-level checks (NUL in first 8000 bytes = git's own
  binary detection, CRLF/LF counts, sizes, CRC-32), and `include_bytes!`
  inventory for byte-exact consumers. No cargo, no build, no test run
  (doc-only audit).

## Current status — 2026-12-07 (live tip `96b50323b`, T-FIX-2012906)

> The body below (from `## Verdict` onward) is the 2026-11-30 audit
> verbatim, measured at baseline `ec7ee7dc`. Its readings are historical,
> not current. This section states the current readings, measured at live
> tip `96b50323b` on 2026-12-07. Where a number below differs from the
> audit text, the number below governs.

### Finding 1 — FIXED

Finding 1 (§2) is fixed. Commit `21f16245f` ("Pin logic-donor byte-exact
fixtures with per-file -text rules") added 11 per-file `-text` rules to
`.gitattributes`, one per fixture file — deliberately per-file, not a
directory wildcard, because the same directories also hold text files
(`PROVENANCE.md`, `LICENSE`, `README.md`) that must not be pinned:

- `crates/yeban-render/assets/logic-donor-owner/furelise-1track/ProjectData -text`
- `crates/yeban-render/assets/logic-donor-owner/furelise-1track/export.mid -text`
- `crates/yeban-render/assets/logic-donor-owner/furelise-2tracks/ProjectData -text`
- `crates/yeban-render/assets/logic-donor-owner/furelise-2tracks/export.mid -text`
- `crates/yeban-render/assets/logic-donor-owner/track3-3tracks/MetaData.plist -text`
- `crates/yeban-render/assets/logic-donor-owner/track3-3tracks/ProjectData -text`
- `crates/yeban-render/assets/logic-donor-owner/track3-3tracks/ProjectInformation.plist -text`
- `crates/yeban-render/assets/logic-donor-owner/track3-3tracks/export.mid -text`
- `crates/yeban-render/assets/logic-donor/Alternatives/000/MetaData.plist -text`
- `crates/yeban-render/assets/logic-donor/Alternatives/000/ProjectData -text`
- `crates/yeban-render/assets/logic-donor/Resources/ProjectInformation.plist -text`

### Current counts (measured at live tip `96b50323b`)

| Item | 2026-11-30 audit | Now (2026-12-07) | How measured |
|---|---|---|---|
| Rules in `.gitattributes` | 4 | 15 | `grep -vc '^\s*\(#\|$\)' .gitattributes` |
| Files matched by rules | 17 (2 `.json` + 7 `.musicxml` + 5 `.mxl` + 3 `.mid`) | 28 (2 `.json` + 7 `.musicxml` + 5 `.mxl` + 6 `.mid` + 8 extensionless/`.plist` donor files) | `git ls-files \| git check-attr --stdin text \| grep -vc ': unspecified'` |
| Tracked files | 3417 | 4732 | `git ls-files \| wc -l` |
| Same-type files (`.json`/`.musicxml`/`.mxl`/`.mid`/`.midi`) | 57 (17 covered + 40 not) | 72 (54 `.json` + 7 `.musicxml` + 5 `.mxl` + 6 `.mid` + 0 `.midi`; 20 covered + 52 not) | `git ls-files \| grep -E '\.(json\|musicxml\|mxl\|mid\|midi)$'` |
| Same-type files outside the rules | 40 (37 `.json` text + 3 `.mid` binary — Finding 1) | 52, all `.json` | Same-type list piped to `git check-attr --stdin text`, count `: unspecified` |
| `.mid` files | 6 total, 3 covered | 6 total, all 6 `text: unset` | `git ls-files '*.mid' \| git check-attr --stdin text` |
| `.gitattributes` files in tree | 1 (root only) | 1 (root only) | `git ls-files '.gitattributes' '**/.gitattributes'` |

### `logic.rs` `include_bytes!` lines re-pinned (live tip)

| File | Audit line (2026-11-30) | Live-tip line |
|---|---|---|
| `logic-donor/Alternatives/000/ProjectData` | — (not cited) | `logic.rs:1887` |
| `logic-donor-owner/furelise-1track/ProjectData` | :2107 | :2125 |
| `logic-donor-owner/furelise-2tracks/ProjectData` | :2111 | :2129 |
| `logic-donor-owner/furelise-1track/export.mid` | :2115 | :2133 |
| `logic-donor-owner/furelise-2tracks/export.mid` | :2119 | :2137 |
| `logic-donor-owner/track3-3tracks/ProjectData` | :2338 | :2356 |
| `logic-donor-owner/track3-3tracks/export.mid` | :2342 | :2360 |
| `logic-donor-owner/track3-3tracks/MetaData.plist` | :2350 | :2368 |
| `logic-donor-owner/track3-3tracks/ProjectInformation.plist` | :2365 | :2383 |

Consumption form, stated precisely: 9 of the 11 pinned files are
`include_bytes!`-embedded at the lines above. The other two —
`logic-donor/Alternatives/000/MetaData.plist` and
`logic-donor/Resources/ProjectInformation.plist` — are read from the bundle
at runtime (`read_bplist` on `bundle.files[...]`, `logic.rs:6382, 6471,
6533`; path listed at `logic.rs:1859`), not `include_bytes!`-embedded.
The `-text` rules still protect their checkout bytes either way; the
audit's "also `include_bytes!`-consumed" phrasing for those two was
imprecise.

§1 spot checks re-verified unchanged at live tip:
`l1_digest_parity.rs:897` still asserts `raw.ends_with("}\n")` (same line);
the JSON fixtures are still 1330 B / 1213 B with 0 CRLF;
`handmade_mvp_partwise.musicxml` is still 2716 B.

## Verdict

**1 inconsistency found (low severity, no live corruption), 2 observations.
All 4 rules are correct for the 17 files they cover; no rule is dead, and no
rule mislabels the files it matches.**

## 1. Rule-by-rule verification — all consistent

The repo has exactly one `.gitattributes` (root, 1610 bytes, LF-only:
22 LF, 0 CRLF). It holds 4 rules matching 17 tracked files. No nested
`.gitattributes` exists anywhere in the tree.

| # | Rule (`.gitattributes` line) | Files matched | Actual type (verified) | `check-attr` | Result |
|---|---|---|---|---|---|
| 1 | `crates/yeban-render/tests/data/*.json -text` | 2 | JSON text, valid JSON, LF-only, both end `}\n` | `text: unset` | ✅ consistent |
| 2 | `crates/yeban-midi/tests/fixtures/*.musicxml text eol=lf` | 7 | XML text (UTF-8/ASCII), LF-only | `text: set`, `eol: lf` | ✅ consistent |
| 3 | `crates/yeban-midi/tests/fixtures/*.mxl -text` | 5 | ZIP archive data | `text: unset` | ✅ consistent |
| 4 | `crates/yeban-midi/tests/fixtures/*.mid -text` | 3 | Standard MIDI data (format 0/1) | `text: unset` | ✅ consistent |

Details per rule:

- **Rule 1 — the two JSON fixtures are text content declared binary.**
  This is a deliberate, documented deviation, not a mislabel: the header
  comment states the fixtures are byte-exact inputs to `yeban-render`'s
  digest parity, and `crates/yeban-render/tests/l1_digest_parity.rs:897`
  asserts `raw.ends_with("}\n")`. Verified: both files are valid JSON,
  contain 0 CRLF, and end with `}\n`
  (`l1-digest-reference.json` 1330 B, `l1-digest-reference-linux.json`
  1213 B). `-text` pins their bytes on Windows checkouts exactly as the
  comment intends.
- **Rule 2 — the 2716-byte claim in the header comment is exact.**
  `handmade_mvp_partwise.musicxml` is 2716 bytes, CRC-32 `0xcbb005a0`,
  81 LF, 0 CRLF. 2716 + 81 = 2797, matching the comment's "2716 → 2797"
  if LF were converted to CRLF. All 7 `.musicxml` files are LF-only.
- **Rules 3–4 — genuine binary.** All 5 `.mxl` files are ZIP archives and
  all 3 `.mid` files are Standard MIDI data; `-text` is correct.
- **No dead rules:** every pattern matches ≥ 1 file (2 / 7 / 5 / 3).
  The `*` patterns are directory-scoped, but neither fixture directory has
  subdirectories, so nothing inside them escapes the patterns. The only
  file in either directory not covered by a rule is
  `crates/yeban-midi/tests/fixtures/README.md` (a text doc) — correctly
  uncovered.

## 2. Inconsistency — same file types, byte-exactly consumed, but unpinned

**Finding (1): `.mid` / binary fixture files outside the two pinned
directories have no `-text` rule, although they are consumed byte-exactly
just like the pinned ones.**

Evidence:

- `crates/yeban-render/assets/logic-donor-owner/furelise-1track/export.mid`
  (3822 B), `furelise-2tracks/export.mid` (6687 B),
  `track3-3tracks/export.mid` (6788 B) — all Standard MIDI data, all read
  via `include_bytes!` in `crates/yeban-render/src/logic.rs:2115, 2119, 2342`.
  `git check-attr text` → `unspecified` (no rule).
- `crates/yeban-render/assets/logic-donor-owner/*/ProjectData` (3 files,
  e.g. 181105 B) and `track3-3tracks/MetaData.plist` (1806 B) /
  `ProjectInformation.plist` (258 B) — extensionless/binary Apple property
  lists, also read via `include_bytes!` (`logic.rs:2107, 2111, 2338, 2350,
  2365`) with pinned byte counts and sha256 in the module docs. No rule.
- The same pattern repeats in `crates/yeban-render/assets/logic-donor/Alternatives/000/`
  (`ProjectData`, `MetaData.plist`, also `include_bytes!`-consumed).

Why it is low severity, not live corruption: every one of these files
contains NUL bytes within its first 8000 bytes, so git's content-based
binary detection already treats them as binary and Windows
`core.autocrlf=true` will not convert them. Verified by a full-tree scan:
of 3417 tracked files, **0** files with a binary extension lack a NUL byte
in the first 8000 bytes. The gap is therefore a robustness/consistency
issue — protection rests on git heuristics instead of an explicit
declaration, unlike the pinned fixtures — not an active byte-corruption
risk. Suggested follow-up: extend the `.gitattributes` rules to
`crates/yeban-render/assets/logic-donor*/**/*.mid`, `**/ProjectData`, and
`**/*.plist` (or at least the `.mid` files), so the byte-exact contract
does not depend on auto-detection.

For completeness: 57 tracked files carry the extensions
`.json` / `.musicxml` / `.mxl` / `.mid` / `.midi`; 17 are covered by the
rules and 40 are not. Of the 40, 37 are `.json` (asset manifests, presets,
`drum_styles`, schemas) — plain text data files, not byte-exact fixtures,
so leaving them unpinned is consistent with the file's stated "no global
rule" decision. Only the 3 `.mid` files above are the same type as a
pinned rule and byte-exactly consumed.

## 3. Observations (not inconsistencies)

- **Observation (1): 120 text files are stored with CRLF in the repo.**
  All live under `assets/samples/` (third-party sample libraries, not
  repo-authored): 102 `.sfz`, 17 `.txt` (16 Salamander `vel_*.txt` +
  Karoryfer `changelog.txt`), 1 `.md` (Karoryfer `readme.md`). No
  `.gitattributes` rule governs them — consistent with the file's deliberate
  choice not to add a global `* text=auto` rule — so this is not a rule
  violation. It is recorded here because these are the *only* CRLF-stored
  text files in the tree, and any future global normalization rule would
  rewrite all 120.
- **Observation (2): the two JSON fixtures are text declared binary.**
  Covered in §1: deliberate and documented, verified consistent with the
  consuming test. No action needed.

## 4. Checklist (counts)

| Check | Count |
|---|---|
| Tracked files in repo | 3417 |
| `.gitattributes` files in tree | 1 (root only) |
| Rules in `.gitattributes` | 4 |
| Files matched by rules | 17 (2 `.json` + 7 `.musicxml` + 5 `.mxl` + 3 `.mid`) |
| Rules with zero matches (dead) | 0 |
| Rule/file type mismatches among matched files | 0 |
| Same-type files (`.json`/`.musicxml`/`.mxl`/`.mid`/`.midi`) outside the rules | 40 (37 `.json` text — fine; 3 `.mid` binary — Finding 1) |
| Binary-extension files git would treat as text (no NUL in first 8000 B) | 0 |
| Text files stored with CRLF in repo | 120 (all `assets/samples/`, third-party) |
| Header-claim spot checks | 2716 B / CRC-32 `0xcbb005a0` / 0 CRLF / 81 LF ✅; JSON fixtures CRLF=0 ✅; `}\n` endings ✅ |

## 5. Recommendation

No file needs to be moved, re-encoded, or relinked. The single follow-up
worth filing is Finding 1: pin the byte-exact Logic donor fixtures
(`logic-donor-owner` and `logic-donor` `export.mid`, `ProjectData`,
binary `.plist`) with `-text` rules, so their byte-exact contract does not
rest on git's NUL-byte heuristic alone.
