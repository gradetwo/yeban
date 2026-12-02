# Plugins

Plugins for Yeban. One subdirectory per plugin, with its own readme (features, install, usage) and assets.

Example directions: one-click publishing after a render, sharing to multiple platforms — extensions that live outside the main application.

Code is under the same license as the main repository (GPL-3.0-only) unless stated otherwise.

## VST3 curated catalog (phase 2)

- `plugins.json` — machine-readable catalog of free/open-source VST3 plugins.
  Format: `plugins.schema.json` (JSON Schema draft-07). The top level carries
  `version`, `updated` and the `plugins` array; every entry lists official
  download pages only — **no binaries are distributed from this repository**.
- `T-FIX-588-REPORT.md` — phase-1 candidate research (27 plugins, 10 categories).
- Rules: free or open source only; `downloads` may only contain platforms the
  vendor actually ships; `size_bytes`/`sha256` stay `null` unless measured or
  published — never invented.
