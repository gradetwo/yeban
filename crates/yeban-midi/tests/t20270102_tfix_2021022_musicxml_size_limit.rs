//! T-FIX-2021022: plain MusicXML over 32 MiB must be rejected before
//! parsing (ISS-MYBOSQ0J-C30580), and overlong text fields (part-name
//! etc.) must not become giant track names.

use yeban_midi::musicxml::{
    MAX_MUSICXML_BYTES, MAX_MUSICXML_TEXT_BYTES, MusicXmlError, parse_musicxml,
    parse_musicxml_with_report,
};

fn score_with_part_name(name: &str) -> String {
    format!(
        "<score-partwise><part-list><score-part id=\"P1\">\
         <part-name>{name}</part-name></score-part></part-list>\
         <part id=\"P1\"><measure number=\"1\"><note><pitch><step>C</step>\
         <octave>4</octave></pitch><duration>1</duration></note>\
         </measure></part></score-partwise>"
    )
}

#[test]
fn plain_musicxml_over_32mib_is_rejected_before_parsing() {
    // A valid score padded with a huge XML comment past the limit.
    let mut xml = String::from("<score-partwise><!--");
    xml.push_str(&"A".repeat(MAX_MUSICXML_BYTES));
    xml.push_str("--></score-partwise>");
    assert!(xml.len() > MAX_MUSICXML_BYTES);
    let err = parse_musicxml(xml.as_bytes()).expect_err("over-limit input must be rejected");
    assert_eq!(
        err,
        MusicXmlError::InputTooLarge {
            len: xml.len(),
            max: MAX_MUSICXML_BYTES,
        }
    );
    let err = parse_musicxml_with_report(xml.as_bytes())
        .expect_err("with_report must enforce the same limit");
    assert!(matches!(err, MusicXmlError::InputTooLarge { .. }));
    assert!(
        err.to_string().contains("33554432"),
        "error names the limit: {err}"
    );
}

#[test]
fn huge_part_name_within_file_limit_is_rejected() {
    let name = "A".repeat(MAX_MUSICXML_TEXT_BYTES + 1);
    let xml = score_with_part_name(&name);
    assert!(xml.len() < MAX_MUSICXML_BYTES);
    let err = parse_musicxml(xml.as_bytes()).expect_err("overlong part-name must be rejected");
    assert_eq!(
        err,
        MusicXmlError::TextTooLong {
            element: "part-name",
            len: MAX_MUSICXML_TEXT_BYTES + 1,
            max: MAX_MUSICXML_TEXT_BYTES,
        }
    );
}

#[test]
fn normal_score_still_parses() {
    let xml = score_with_part_name("Piano");
    let score = parse_musicxml(xml.as_bytes()).expect("normal score parses");
    assert_eq!(score.parts[0].name, "Piano");
    assert_eq!(score.note_count(), 1);
}
