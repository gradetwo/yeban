//! MusicXML/MXL 夹具的最小消费者（T-FIX-2019717）。
//!
//! 原读者 `musicxml_contract.rs` 已随测试剪枝删除，12 件夹具一度零消费者。
//! 本判据逐文件解析，并核对 `fixtures/README.md` 登记的字节数与 SHA-256，
//! 使夹具漂移或登记漂移任一方向都变红。语义深度断言不在本判据范围。

use sha2::{Digest, Sha256};
use yeban_midi::musicxml::parse_musicxml;
use yeban_midi::mxl::parse_mxl;

const README: &str = include_str!("fixtures/README.md");

/// (文件名, 字节) —— `.musicxml` 走纯文本解析，`.mxl` 走容器解析。
const FIXTURES: &[(&str, &[u8])] = &[
    (
        "handmade_mvp_partwise.musicxml",
        include_bytes!("fixtures/handmade_mvp_partwise.musicxml"),
    ),
    (
        "handmade_tolerance.musicxml",
        include_bytes!("fixtures/handmade_tolerance.musicxml"),
    ),
    (
        "w3c_03e_no_divisions.musicxml",
        include_bytes!("fixtures/w3c_03e_no_divisions.musicxml"),
    ),
    (
        "w3c_21a_chord_basic.musicxml",
        include_bytes!("fixtures/w3c_21a_chord_basic.musicxml"),
    ),
    (
        "w3c_33b_spanners_tie.musicxml",
        include_bytes!("fixtures/w3c_33b_spanners_tie.musicxml"),
    ),
    (
        "w3c_41h_multi_part.musicxml",
        include_bytes!("fixtures/w3c_41h_multi_part.musicxml"),
    ),
    (
        "w3c_43a_piano_staff.musicxml",
        include_bytes!("fixtures/w3c_43a_piano_staff.musicxml"),
    ),
    (
        "handmade_mvp_partwise.mxl",
        include_bytes!("fixtures/handmade_mvp_partwise.mxl"),
    ),
    (
        "handmade_mvp_partwise_data_descriptor.mxl",
        include_bytes!("fixtures/handmade_mvp_partwise_data_descriptor.mxl"),
    ),
    (
        "handmade_mvp_partwise_deflate_fixed.mxl",
        include_bytes!("fixtures/handmade_mvp_partwise_deflate_fixed.mxl"),
    ),
    (
        "handmade_mvp_partwise_long_match.mxl",
        include_bytes!("fixtures/handmade_mvp_partwise_long_match.mxl"),
    ),
    (
        "handmade_mvp_partwise_multiblock.mxl",
        include_bytes!("fixtures/handmade_mvp_partwise_multiblock.mxl"),
    ),
];

#[test]
fn every_musicxml_fixture_parses_and_matches_readme_registration() {
    assert_eq!(FIXTURES.len(), 12, "fixture census changed; update README");
    for (name, bytes) in FIXTURES {
        let score = if name.ends_with(".mxl") {
            parse_mxl(bytes).unwrap_or_else(|err| panic!("{name} must parse as MXL: {err:?}"))
        } else {
            parse_musicxml(bytes)
                .unwrap_or_else(|err| panic!("{name} must parse as MusicXML: {err:?}"))
        };
        assert!(!score.parts.is_empty(), "{name} parsed to zero parts");

        let digest: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let row = README
            .lines()
            .find(|line| line.contains(name) && line.contains(&digest))
            .unwrap_or_else(|| panic!("{name} SHA-256 {digest} not registered in README"));
        assert!(
            row.contains(&format!("| {} |", bytes.len())),
            "{name} byte count {} not registered in README row: {row}",
            bytes.len()
        );
    }
}
