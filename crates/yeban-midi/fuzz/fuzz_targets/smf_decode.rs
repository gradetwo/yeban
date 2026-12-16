//! cargo-fuzz 目标 `smf_decode` —— SMF 标准 MIDI 解析与 chunk 切分零崩溃。

#![no_main]

use libfuzzer_sys::fuzz_target;
use yeban_midi::midi::{parse_smf, track_chunks};

fuzz_target!(|data: &[u8]| {
    let _ = track_chunks(data);
    let _ = parse_smf(data);
});
