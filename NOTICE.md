# 夜半 (Yeban) DAW 版权与归属声明 (Notice)

Copyright (C) 2026 The Yeban DAW Project Contributors.

This software was developed as part of the Yeban DAW project, dedicated to creating a modern, high-performance, deterministic desktop digital audio workstation powered by Rust and Slint.

This product includes software developed by third-party free and open-source projects. Entries are grouped by how they reach a user: unmarked entries are bundled in the default build; entries marked *optional* are fetched on demand; entries marked *external* are separate programs that are not distributed with this repository:
- Slint UI framework, developed by SixtyFPS GmbH (GPL-3.0-only / LicenseRef-Slint-Royalty-free-2.0 / LicenseRef-Slint-Software-3.0 (commercial))
- cpal cross-platform audio library, maintained by the RustAudio team (Apache-2.0)
- rtrb lock-free real-time ring buffer, developed by Stjepan Glavina and Matthias Geier (MIT / Apache-2.0)
- symphonia media decoding library, developed by Philip Deljanov (MPL-2.0)
- midly zero-allocation MIDI parser, developed by negamartin (Unlicense)
- rubato sample rate converter, developed by Henrik Enquist (MIT / Apache-2.0)
- signalsmith-stretch, developed by Geraint Luff (MIT)
- Basic Pitch audio-to-MIDI system, developed by Spotify (Apache-2.0; *optional* — model weights are fetched on demand)
- DeepFilterNet speech enhancement, developed by Hendrik Schröter / FAU Erlangen-Nürnberg (MIT / Apache-2.0; *external* — sidecar, not bundled)

For complete licensing details of all bundled and dynamically linked third-party components, please refer to `THIRD_PARTY_LICENSES.md`.
