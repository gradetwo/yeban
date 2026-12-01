//! **SFZ 成对端点反向 → 空区间告警判据**（ISS-MX3393QV-EAABC0）。
//!
//! `lokey > hikey` / `lovel > hivel` / `lorand >= hirand` 在基线都能装载，
//! 但区间为空、region 永不匹配；判据要求装载回执里有 `EmptyRange` 告警，
//! 并点名 region 序号与段头行号。
//!
//! 修复前这些判据是红的：基线的 `warnings()` 为空。
//!
//! 注意 `lorand` / `hirand` 是**半开**区间 `[lorand, hirand)`，所以
//! `lorand == hirand` 也是空区间；`lokey == hikey`、`lovel == hivel` 是
//! 单点闭区间，合法、不得告警。

use yeban_sfz::{Instrument, ParseLimits, Warning, parse_text};

fn load(text: &str) -> Instrument<'_> {
    parse_text(text, &ParseLimits::default())
        .unwrap_or_else(|error| panic!("`{text}` 必须可装载：{error}"))
}

fn empty_range_notes(text: &str) -> Vec<Warning> {
    load(text)
        .warnings()
        .iter()
        .filter(|warning| warning.to_string().contains("empty "))
        .cloned()
        .collect()
}

#[test]
fn reversed_key_range_warns_and_region_cannot_match() {
    let text = "<region> sample=a.wav lokey=127 hikey=36";
    let instrument = load(text);
    let region = &instrument.regions()[0];
    assert!(
        !region.matches_key(60),
        "lokey=127 > hikey=36 必须是空键区间"
    );
    let notes = empty_range_notes(text);
    assert_eq!(notes.len(), 1, "必须恰有一条空区间告警，实得 {notes:?}");
    assert_eq!(
        notes[0].to_string(),
        "line 1: region 1 has empty key range: lokey=127 > hikey=36; the region can never match"
    );
}

#[test]
fn reversed_velocity_range_warns_and_region_cannot_match() {
    let text = "<region> sample=a.wav lovel=96 hivel=64";
    let instrument = load(text);
    let region = &instrument.regions()[0];
    assert!(
        !region.matches_velocity(80),
        "lovel=96 > hivel=64 必须是空力度区间"
    );
    let notes = empty_range_notes(text);
    assert_eq!(notes.len(), 1, "必须恰有一条空区间告警，实得 {notes:?}");
    assert_eq!(
        notes[0].to_string(),
        "line 1: region 1 has empty velocity range: lovel=96 > hivel=64; the region can never match"
    );
}

#[test]
fn reversed_and_equal_random_range_warns_and_region_cannot_accept() {
    for (low, high) in [("0.9", "0.1"), ("0.5", "0.5")] {
        let text = format!("<region> sample=a.wav lorand={low} hirand={high}");
        let instrument = load(&text);
        let region = &instrument.regions()[0];
        assert!(
            !region.accepts_rand(0.5),
            "lorand={low} >= hirand={high} 必须是空随机区间"
        );
        let notes = empty_range_notes(&text);
        assert_eq!(notes.len(), 1, "必须恰有一条空区间告警，实得 {notes:?}");
        assert!(
            notes[0].to_string().contains("empty random range"),
            "告警必须点名 random range，实得 {}",
            notes[0]
        );
    }
}

#[test]
fn valid_ranges_are_silent() {
    for text in [
        "<region> sample=a.wav lokey=36 hikey=36",
        "<region> sample=a.wav lovel=64 hivel=64",
        "<region> sample=a.wav lorand=0.25 hirand=0.5",
        "<region> sample=a.wav lokey=-1 hikey=-1",
    ] {
        let instrument = load(text);
        assert!(
            instrument.warnings().is_empty(),
            "`{text}` 是合法区间 / 无键哨兵，不得产生告警，实得 {:?}",
            instrument.warnings()
        );
    }
}

#[test]
fn empty_range_payload_names_region_line_and_detail() {
    let instrument = load("<region> sample=a.wav lokey=127 hikey=36");
    assert_eq!(
        instrument.warnings().to_vec(),
        vec![Warning::EmptyRange {
            line: 1,
            region: 1,
            detail: "key range: lokey=127 > hikey=36".to_string(),
        }]
    );
}

#[test]
fn one_region_reports_all_three_empty_dimensions() {
    let text = "<region> sample=a.wav lokey=127 hikey=36 lovel=96 hivel=64 lorand=0.9 hirand=0.1";
    let instrument = load(text);
    let notes = empty_range_notes(text);
    assert_eq!(
        notes.len(),
        3,
        "key / velocity / random 各一条，实得 {notes:?}"
    );
    assert_eq!(
        notes[0].to_string(),
        "line 1: region 1 has empty key range: lokey=127 > hikey=36; the region can never match"
    );
    assert_eq!(
        notes[1].to_string(),
        "line 1: region 1 has empty velocity range: lovel=96 > hivel=64; the region can never match"
    );
    assert_eq!(
        notes[2].to_string(),
        "line 1: region 1 has empty random range: lorand=0.9 >= hirand=0.1; the region can never match"
    );
    let region = &instrument.regions()[0];
    assert!(!region.matches_key(60));
    assert!(!region.matches_velocity(80));
    assert!(!region.accepts_rand(0.5));
}

#[test]
fn inherited_empty_range_names_each_region() {
    let text = "<global> lokey=127 hikey=36\n\
                <region> sample=a.wav\n\
                <region> sample=b.wav";
    let instrument = load(text);
    assert_eq!(
        instrument.regions().len(),
        2,
        "两个 region 都应继承反向 key range，空集合上的 .all() 恒真不算证据"
    );
    assert!(
        instrument
            .regions()
            .iter()
            .all(|region| !region.matches_key(60))
    );
    let notes = empty_range_notes(text);
    assert_eq!(
        notes.len(),
        2,
        "继承同一反向声明的每个 region 都要点名，实得 {notes:?}"
    );
    assert_eq!(
        notes[0].to_string(),
        "line 2: region 1 has empty key range: lokey=127 > hikey=36; the region can never match"
    );
    assert_eq!(
        notes[1].to_string(),
        "line 3: region 2 has empty key range: lokey=127 > hikey=36; the region can never match"
    );
}

#[test]
fn empty_ranges_name_each_region_and_header_line() {
    let text = "<region> sample=a.wav lokey=127 hikey=36\n\
                <region> sample=b.wav lovel=96 hivel=64";
    let notes = empty_range_notes(text);
    assert_eq!(notes.len(), 2, "两条 region 各点名一条，实得 {notes:?}");
    assert_eq!(
        notes[0].to_string(),
        "line 1: region 1 has empty key range: lokey=127 > hikey=36; the region can never match"
    );
    assert_eq!(
        notes[1].to_string(),
        "line 2: region 2 has empty velocity range: lovel=96 > hivel=64; the region can never match"
    );
}
