//! ISS-MY56IJ33-630ADB：走向文本里的空 token（重复分隔符或首尾分隔符）
//! 曾静默丢弃；现在响亮拒绝，而合法的空白环绕单个分隔符仍然接受。

use yeban_theory::error::TheoryError;
use yeban_theory::progression::Progression;

#[test]
fn repeated_and_edge_separators_reject_loudly() {
    for text in [
        "I--V", "I||V", "I,,V", "II··V", "I–-V", "-I-V", "I-V-", "I|V|", "|I|V",
    ] {
        assert_eq!(
            Progression::parse(text).expect_err(text),
            TheoryError::EmptyProgressionToken,
            "{text}"
        );
    }
}

#[test]
fn whitespace_around_separators_remains_accepted() {
    for text in [
        "I - V",
        "ii V I",
        "I, VI, III, VII",
        "I | V | vi | IV",
        "I\t-\tV",
    ] {
        let parsed = Progression::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"));
        assert!(!parsed.degrees().is_empty(), "{text}");
    }
    assert_eq!(
        Progression::parse("   ").expect_err("blank progression"),
        TheoryError::EmptyProgression
    );
}

#[test]
fn canonical_progression_text_normalizes_separators_and_symbols() {
    use yeban_theory::progression::canonical_progression_text;
    for (input, expected) in [
        ("I - V", "I-V"),
        ("ii V I", "ii-V-I"),
        ("I, VI, III, VII", "I-VI-III-VII"),
        ("I | V | vi | IV", "I-V-vi-IV"),
        ("Dm7 - G7", "Dm7-G7"),
        ("F#m7b5 B7 Em", "F#m7b5-B7-Em"),
    ] {
        assert_eq!(
            canonical_progression_text(input).unwrap_or_else(|err| panic!("{input}: {err}")),
            expected,
            "{input}"
        );
    }
    assert_eq!(
        canonical_progression_text("I--V").expect_err("repeated separator"),
        TheoryError::EmptyProgressionToken
    );
}
