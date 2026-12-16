//! cargo-fuzz 目标 `audio_decode` —— 音频解码器面对任意畸形字节流零崩溃。

#![no_main]

use libfuzzer_sys::fuzz_target;
use yeban_decode::{DecodeOptions, PcmBudget, decode_bytes};

fuzz_target!(|data: &[u8]| {
    let opts = DecodeOptions {
        budget: PcmBudget {
            max_frames: 48_000,
            max_bytes: 1024 * 1024,
        },
        ..DecodeOptions::default()
    };
    let _ = decode_bytes(data, &opts);
});
