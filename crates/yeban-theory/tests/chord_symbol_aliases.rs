//! 回归判据：theory 解析必须接受 `AbMaj7` / `Fm11` / `G7#9` / `Cm11`，
//! 且与 host 侧（`crates/yeban-app/src/host.rs` 的 `parse_chord_quality`）口径一致
//! ——同一符号在两侧给出的音级集合必须相同 [T-FIX-2016142 / ISS-MXG1TMHU-D02DFC]。

use yeban_theory::progression::expand_chord_symbols;
use yeban_theory::{Chord, ChordKind, Meter, PitchClass, Tonality};

/// 和弦构成音的升序去重音级（0..12）。
fn classes(chord: &Chord) -> Vec<u8> {
    let mut out: Vec<u8> = chord
        .pitch_classes()
        .into_iter()
        .map(|pc| pc.semitones())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// 根音 pc + 叠置公式 ⇒ 升序去重音级，与 [`classes`] 同口径。
fn expected(root: u8, intervals: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = intervals.iter().map(|&iv| (root + iv) % 12).collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[test]
fn major_seventh_alias_maj7_is_accepted_like_host() {
    let chord = Chord::from_symbol("AbMaj7").expect("AbMaj7 必须被 theory 接受");
    assert_eq!(chord.kind, ChordKind::Major7);
    assert_eq!(chord.root.semitones(), 8);
    // host: Ab + [0,4,7,11]
    assert_eq!(classes(&chord), expected(8, &[0, 4, 7, 11]));
    // 规范输出为 `Abmaj7`，且必须能解析回同一和弦。
    assert_eq!(chord.symbol(), "Abmaj7");
    assert_eq!(
        Chord::from_symbol("Abmaj7").unwrap().kind,
        ChordKind::Major7
    );
}

#[test]
fn minor_eleventh_is_accepted_like_host() {
    for (symbol, root) in [("Fm11", 5u8), ("Cm11", 0u8)] {
        let chord = Chord::from_symbol(symbol).unwrap_or_else(|e| panic!("{symbol} 被拒: {e}"));
        assert_eq!(chord.kind, ChordKind::Minor11, "{symbol}");
        assert_eq!(chord.root.semitones(), root, "{symbol}");
        assert_eq!(chord.pitch_classes().len(), 6, "{symbol}");
        // host: 根 + [0,3,7,10,14,17]
        assert_eq!(
            classes(&chord),
            expected(root, &[0, 3, 7, 10, 14, 17]),
            "{symbol}"
        );
        assert_eq!(chord.symbol(), symbol);
    }
}

#[test]
fn dominant_seventh_sharp_ninth_is_accepted_like_host() {
    let chord = Chord::from_symbol("G7#9").expect("G7#9 必须被 theory 接受");
    assert_eq!(chord.kind, ChordKind::Dominant7Sharp9);
    // host: G + [0,4,7,10,15]
    assert_eq!(classes(&chord), expected(7, &[0, 4, 7, 10, 15]));
    assert_eq!(chord.symbol(), "G7#9");
}

#[test]
fn full_mixed_progression_expands_through_symbol_path() {
    let spans = expand_chord_symbols("AbMaj7-Fm11-G7#9-Cm11", Meter::COMMON, 4)
        .expect("整串必须经和弦符号走向展开成功");
    assert_eq!(spans.len(), 4);
    let kinds: Vec<ChordKind> = spans.iter().map(|s| s.chord.kind).collect();
    assert_eq!(
        kinds,
        vec![
            ChordKind::Major7,
            ChordKind::Minor11,
            ChordKind::Dominant7Sharp9,
            ChordKind::Minor11,
        ]
    );
    let last = &spans[3];
    assert_eq!(
        last.start_tick + last.duration_ticks,
        4 * Meter::COMMON.ticks_per_bar()
    );
}

#[test]
fn control_cmaj7_is_not_regressed() {
    let chord = Chord::from_symbol("Cmaj7").expect("对照 Cmaj7 不得回归");
    assert_eq!(chord.kind, ChordKind::Major7);
    assert_eq!(classes(&chord), expected(0, &[0, 4, 7, 11]));
    assert_eq!(chord.symbol(), "Cmaj7");
    // 大七的既有别名一起守住。
    for alias in ["CM7", "CΔ7", "Cmaj7"] {
        assert_eq!(
            Chord::from_symbol(alias).unwrap().kind,
            ChordKind::Major7,
            "{alias}"
        );
    }
}

#[test]
fn new_kinds_round_trip_in_flat_tonality() {
    for kind in [ChordKind::Minor11, ChordKind::Dominant7Sharp9] {
        let chord = Chord::with_tonality(PitchClass::new(8).unwrap(), kind, Tonality::FlatMajor);
        let text = chord.symbol();
        let parsed = Chord::from_symbol(&text).expect(&text);
        assert_eq!(parsed.kind, kind, "{text}");
        assert_eq!(parsed.symbol(), text);
    }
}
