//! cargo-fuzz 目标 `sfz_parse` —— `MUST-GATE-011`「格式解析零崩溃」。

#![no_main]

use libfuzzer_sys::fuzz_target;
use yeban_sfz::{ParseLimits, SfzSource, parse_sources, parse_text};

fuzz_target!(|data: &[u8]| {
    let limits = ParseLimits::default();

    let text = String::from_utf8_lossy(data);
    let _ = parse_text(&text, &limits);

    let owned = text.into_owned();
    let sources: Vec<SfzSource> = owned
        .split_inclusive('\n')
        .enumerate()
        .map(|(index, line)| SfzSource {
            path: "fuzz.sfz".to_string(),
            text: line.to_string(),
            first_line: index + 1,
        })
        .collect();
    let _ = parse_sources(&sources, &limits);

    let tight = ParseLimits {
        max_line_bytes: 16,
        max_regions: 4,
        max_opcodes_per_header: 4,
        max_defines: 2,
        max_macro_expansions_per_line: 2,
        ..ParseLimits::default()
    };
    let _ = parse_text(&owned, &tight);
});
