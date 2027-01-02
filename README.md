<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/png/yeban-lockup-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/png/yeban-lockup-light.png">
    <img src="assets/brand/png/yeban-lockup-light.png" alt="Yeban" width="220">
  </picture>
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
  &nbsp;|&nbsp;
  <a href="https://yeban.wangda.today">Website</a> ·
  <a href="https://yeban.wangda.today/help/">Help &amp; manuals</a> ·
  <a href="docs/README.md">Documentation index</a>
</p>

---

# 夜半 (Yeban) — a professional desktop DAW

Yeban is an open-source digital audio workstation written in Rust: a Slint native GUI on top of a pure-Rust, low-latency real-time audio engine. It ships with a complete MCP tool surface, so AI agents can compose, arrange and mix through it, side by side with the human at the desktop GUI.

**Licence**: GNU General Public License v3.0 (GPLv3), with the GPLv3 §7 additional permission for loading proprietary CLAP plug-ins. See [Legal](#legal).

## Download

Installers from the rolling **nightly** build (tracks the `main` branch; unsigned — the macOS app is ad-hoc signed, not notarized):

Because the packages are unsigned, SmartScreen, Microsoft Defender or other antivirus software may show an unknown-publisher or false-positive warning and block them. First verify the downloaded file's hash against `SHA256SUMS` on the release page, and only allow it through the system prompt once the hash matches; do not disable your antivirus as a routine step, and if the hash does not match, do not allow the file through — download it again instead.

<!-- Version sync: the five download URLs below pin the version from the root Cargo.toml (and the same five in README.zh-CN.md). Bump all ten together. -->

| Platform | Installer |
| :--- | :--- |
| Windows (x86_64) | [MSI installer](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-x86_64-pc-windows-msvc.msi) |
| macOS (Apple Silicon) | [DMG image](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-aarch64-apple-darwin.dmg) |
| macOS (Intel) | [DMG image](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-x86_64-apple-darwin.dmg) |
| Linux (x86_64) | [DEB package](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-x86_64-unknown-linux-gnu.deb) |
| Linux (arm64) | [DEB package](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-aarch64-unknown-linux-gnu.deb) |

## Help and manuals

The five manuals (user guide, instruments and synthesizers, music theory, arrangement and orchestration, mixing) are on the website in nine languages (Chinese, English, French, Spanish, Portuguese, Japanese, Korean, Russian and German): read them online at [yeban.wangda.today/help](https://yeban.wangda.today/help/), or download the PDFs directly:

| Manual | 中文 PDF | English PDF | Français PDF | Español PDF | Português PDF | 日本語 PDF | 한국어 PDF | Русский PDF | Deutsch PDF |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| User guide | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-en.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-fr.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-es.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-pt-BR.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-ja.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-ko.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-ru.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-de.pdf) |
| Instruments and synthesizers | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-en.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-fr.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-es.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-pt-BR.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-ja.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-ko.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-ru.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-de.pdf) |
| Music theory | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-en.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-fr.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-es.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-pt-BR.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-ja.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-ko.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-ru.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-de.pdf) |
| Arrangement and orchestration | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-en.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-fr.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-es.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-pt-BR.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-ja.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-ko.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-ru.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-de.pdf) |
| Mixing | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-en.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-fr.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-es.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-pt-BR.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-ja.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-ko.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-ru.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-de.pdf) |

Source-level entry points: the [21-crate index](crates/README.md) lists each crate with its entry test command; the terminal UI component doc is [crates/yeban-tui/README.md](crates/yeban-tui/README.md).

Portable `.tar.gz` archives and `SHA256SUMS` are on the [nightly release page](https://github.com/gradetwo/yeban/releases/tag/nightly); all releases are listed under [Releases](https://github.com/gradetwo/yeban/releases).

## Screenshots

The arrangement view after opening a project:

[![Slideshow: arrangement view (flat theme), the same arrangement in the physical theme, the mixer console, and the terminal UI](assets/screenshots/slideshow.gif)](https://yeban.wangda.today/#interface)

## What Yeban can do

- **Songmap — whole-song overview** (`get_song_overview` MCP tool, or `--export-song-overview` on the CLI): one bar-level diagnostic in four layers — energy, frequency, density and emotion — with an automatic anomaly summary, expected-level envelope bands, three genre presets (`default` / `orchestral` / `electronic`), a score-dynamics ghost line, an A/B snapshot diff (`compare_song_snapshots` MCP tool) and a within-song self-similarity check.
- **Mastering from the command line**: `--loudness-target` with `--true-peak-ceiling` applies the loudness target on `--export-wav`; an unreachable target fails loudly instead of silently degrading.
- **Batch edits and stems**: `--apply-ops` commits a file of edit operations as one batch; `--export-stems` renders stems with the same backend as the MCP tool.
- **Sample-library editor**: `--edit-samples` corrects each sample's pitch to within ±0.5 cents (FFT fundamental), synthesises mf/f velocity layers and normalises RMS.
- **Audio slicer**: `--slice-audio` detects onsets, cuts audio into syllables, shifts / stretches / tape-varispeeds them and writes SFZ sampler regions.
- **Lyrics track**: `--export-lyrics` reads the project's lyrics timeline and exports it as LRC (read-only; lyrics enter a project via the MCP `setLyrics` op or MIDI syllables).
- **Projects carry what they use**: used samples and their SFZ definitions are embedded in the `.yeban` container; rendering checks the embedded pool first, disk second; old projects render unchanged.
- **Native presets**: four MCP tools (`yeban_list_presets`, `yeban_apply_preset`, `yeban_save_preset`, `yeban_preset_bypass`) and **215 factory presets** (acoustic, orchestral, world/Chinese, electronic, synth, and mixing chains) that load with tuned processing instead of a dry sound.
  - Sample-backed factory presets are bound to the sample library: the installer does **not** ship the registered 9.168 GiB sample library (`assets/samples/`, 20,593 files; see `docs/SFZ_SAMPLE_ACQUISITION.md`). When the library is missing, the preset panel shows one "sample library not installed" notice plus a **Download sample library** button instead of per-preset `FileNotFound` rows (`yeban_list_presets` reports the same structured `sampleLibraryMissing` / `downloadSize` at the top level), and refreshes in place once the download finishes.
- **Singing synthesis, via the external SVS service**: `synthesize_singing` submits a score and `svs_job` polls it back — Yeban is the MCP client; synthesis itself runs in the Lingren SVS service.
- **62 MCP tools** (Intent API v2) and a **VST3/CLAP plug-in host** (in-process; cross-process isolation is phase 2).

## Optional components and model weights

The three-state guidance and one-click downloader follow the missing-dependency UX approach of `Naiteiy/music-cover` (MIT); the Rust implementation and download framework here are original (method borrowed, no code copied).

Yeban uses one shared **optional-components download framework** (`yeban-services::optional_components`) for on-demand model weights and third-party interfaces (for example the external SVS service and vocoder weights). It does not bundle large weights in the installer. Open **Settings → Optional Components and Weights...** (or the top missing-dependency banner) to see the three states (Ready / Missing / Downloading or Failed-retryable), the three-step guide, and the one-click download button that shows the download size; optional items can also be downloaded individually.

The first user is **Stem Fission** (`facebook/stem-fission`):

| Item | Components (files) | Size | Required? |
| :--- | :--- | ---: | :--- |
| Stem Fission Small weights | encoder + separator | 1,774,401,470 bytes (~1.8 GB) | Yes — counted in the missing badge and gates the Stem Fission entry |
| Stem Fission Large weights | encoder + bass + drums + vocals | 4,136,593,336 bytes (~4.1 GB) | No — optional, never counted as missing |

- **Licence and attribution**: the Stem Fission code and weights are MIT-licensed by Meta / `facebook/stem-fission` (upstream `LICENSE`: <https://huggingface.co/facebook/stem-fission/blob/main/LICENSE>). The PupuM2D encoder has an additional licence in `LICENSE_PupuM2D` (<https://huggingface.co/facebook/stem-fission/blob/main/LICENSE_PupuM2D>); keep both notices when redistributing the weights. Source model card: <https://huggingface.co/facebook/stem-fission>.
- **Mirrors and integrity**: every artifact is pinned by byte size and SHA-256. The downloader tries `hf-mirror.com` first, then `modelscope.cn`, then `huggingface.co`; it retries with backoff, resumes with HTTP Range, checks available disk space before writing, keeps `.part` on cancellation/interruption, and only renames a file into place after size and SHA-256 verification. Failed artifacts are reported with a reason and a retry action; a single failed artifact does not stop the rest of the batch.
- **Storage**: weights live under the platform data directory (`~/.local/share/yeban/optional-components` on Linux, `Application Support` on macOS, `%APPDATA%` on Windows), overridable with `YEBAN_OPTIONAL_COMPONENTS_DIR`. An external JSON registry can be supplied with `YEBAN_OPTIONAL_MANIFEST`.
- **Scope**: the framework and the Stem Fission weights downloader are implemented here; wiring the Stem Fission inference pipeline itself is out of scope for this change.

## Status and platform support

Yeban is in active development. The engine renders audio deterministically; when launched without `--open`, the app opens the startup project chooser (new, recent, demo, or template), and live MIDI input supports 3-axis MPE expression (per-channel pitch bend, channel pressure, and CC 74 slide). See [Projects](docs/manual/02-projects.md) for the startup and project workflow. The roadmap is in [docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md](docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md).

Download official demo projects from the startup chooser after installation. To list local demo archives as well, set `YEBAN_DEMOS_DIR` to the folder containing your `.yeban` files.

macOS, Linux and Windows are all fully tested. The UI layer is still being refined.

## Build from source

You need Rust 1.100.1 (pinned by [`rust-toolchain.toml`](rust-toolchain.toml); `rustup` installs it automatically), a C++ compiler, and `libclang` (the vendored `signalsmith-stretch` dependency generates C++ bindings with `bindgen`).

**Linux (Debian/Ubuntu)**

```bash
sudo apt-get install -y clang libclang-dev pkg-config libfontconfig1-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libgl1-mesa-dev libasound2-dev
git clone https://github.com/gradetwo/yeban.git
cd yeban
cargo build --release -p yeban-app
```

**macOS**

```bash
xcode-select --install
git clone https://github.com/gradetwo/yeban.git
cd yeban
cargo build --release -p yeban-app
```

**Windows**

Install LLVM and set `LIBCLANG_PATH` to the directory that contains `libclang.dll`, then:

```bat
git clone https://github.com/gradetwo/yeban.git
cd yeban
cargo build --release -p yeban-app
```

Run it with `cargo run --release -p yeban-app` (add `-- --headless` on a machine without a display). On a memory-tight machine, build with `cargo build --profile release-small -p yeban-app` instead. The full command-line reference (`--help` lists every switch and exit code), the MCP server modes and the development workflow are in the [documentation index](docs/README.md).

## Made with Yeban

**[《慢性崩溃环 THE CHRONIC MOBIUS》](https://trilogy.wangda.today)** — a trilogy created with Yeban. Three chapters — I. 雨声太吵 (The Rain Is Too Loud), II. 失语呢喃， III. 潮·失 — in one immersive visual experience: click the topology nodes to jump between emotional phases.

▶ Listen to 《雨声太吵》 (4:24, [direct audio](https://trilogy.wangda.today/assets/05-yushengtaichao.mp3)) — the full experience, visuals synced to the music, is on [the trilogy site](https://trilogy.wangda.today).

## Legal

| File | Contents |
| :--- | :--- |
| [`LICENSE`](LICENSE) | GNU GPLv3 full text with the GPLv3 §7 CLAP plug-in exception |
| [`LEGAL.md`](LEGAL.md) | Third-party trademark disclaimers, Slint dual-licensing, VST3 SDK MIT path, asset policy |
| [`TRADEMARK.md`](TRADEMARK.md) | "夜半 / Yeban" trademark usage guidelines |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | How to contribute (DCO 1.1, code style, GPLv3 source-distribution rules) |
| [`SECURITY.md`](SECURITY.md) | Vulnerability reporting |
| [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) | Dependency and asset licence audit, plus source-level port attribution |

Forking and shipping closed source requires a commercial Slint licence from SixtyFPS GmbH (see [`LEGAL.md`](LEGAL.md)).

## Credits and reuse

Yeban does not reinvent what already exists. The largest concrete reuse is ~8,000 lines of dependency-free, allocation-free, unit-tested MIT Rust DSP from an earlier local project (`synth-core`), ported into `yeban-dsp` with per-file provenance in [`docs/ledger/dsp-core-provenance.md`](docs/ledger/dsp-core-provenance.md) and attribution in [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) §3.

The native modal-resonator core (`yeban-dsp::modal`) follows the algorithm of [RipplerX](https://github.com/tiagolr/ripplerx) by tiagolr (GPL-3.0, same licence as Yeban; no JUCE framework code transplanted), whose lineage runs through Rippler2 and [Saike's Partials](https://github.com/JoepVanlier/JSFX) (MIT). Its dual-resonator stage uses the normal-mode frequencies of two spring-coupled oscillators in a parallel topology; its formulas were cross-checked against the math section of [MechanOdd](https://github.com/odoare/MechanOdd) (math only — code licence undeclared, no code taken). Per-model provenance, parameters, acceptance criteria and the full selection audit are in [`docs/ledger/modal-synth.md`](docs/ledger/modal-synth.md).

The full reuse audit is in [`docs/ledger/legacy-reuse-audit.md`](docs/ledger/legacy-reuse-audit.md).

---

<p align="center">
  <sub>夜半 (Yeban) — GPLv3 · <a href="https://yeban.wangda.today">yeban.wangda.today</a> · <a href="mailto:yeban@wangda.today">yeban@wangda.today</a></sub>
</p>
