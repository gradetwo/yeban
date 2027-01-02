//! T-FIX-2021030 / ISS-MYBQ4BAG-40F636: `<display-step>` + `<display-octave>`
//! inside a `<rest>` only position the rest glyph on the staff; they must
//! never turn the rest into a sounding note, for ordinary rests and
//! measure rests alike. `<unpitched>` display pitch still imports as before,
//! and malformed display positioning remains a loud parse error.

use yeban_midi::musicxml::{MusicXmlError, parse_musicxml, score_to_parsed_midi};

fn wrap(notes: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>4</divisions></attributes>
      {notes}
    </measure>
  </part>
</score-partwise>"#
    )
}

type NoteTuple = (u8, u64, u64);

fn notes_of(xml: &str) -> (Vec<NoteTuple>, std::collections::BTreeMap<String, u64>) {
    let score = parse_musicxml(xml.as_bytes()).expect("parse musicxml");
    let parsed = score_to_parsed_midi(&score);
    let notes = parsed
        .notes
        .iter()
        .map(|note| (note.key, note.start_tick, note.duration_ticks()))
        .collect();
    (notes, score.unsupported_elements)
}

#[test]
fn positioned_quarter_rest_stays_silent() {
    let quarter_rest = wrap(
        r#"<note><rest><display-step>B</display-step><display-octave>3</display-octave></rest><duration>4</duration></note>
        <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>"#,
    );
    let (notes, unsupported) = notes_of(&quarter_rest);
    assert_eq!(notes, vec![(60, 960, 960)]);
    assert!(unsupported.is_empty(), "unexpected losses: {unsupported:?}");
}

#[test]
fn positioned_measure_rest_stays_silent() {
    let measure_rest = wrap(
        r#"<note><rest measure="yes"><display-step>D</display-step><display-octave>4</display-octave></rest><duration>16</duration></note>
        <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>"#,
    );
    let (notes, unsupported) = notes_of(&measure_rest);
    assert_eq!(notes, vec![(60, 3840, 960)]);
    assert!(unsupported.is_empty(), "unexpected losses: {unsupported:?}");
}

#[test]
fn plain_and_half_positioned_rest_controls_stay_silent() {
    for rest in [
        "<rest/>",
        "<rest><display-step>B</display-step></rest>",
        "<rest><display-octave>3</display-octave></rest>",
    ] {
        let xml = wrap(&format!(
            "<note>{rest}<duration>4</duration></note>\
             <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>"
        ));
        let (notes, unsupported) = notes_of(&xml);
        assert_eq!(notes, vec![(60, 960, 960)], "control rest {rest}");
        assert!(
            unsupported.is_empty(),
            "control rest {rest}: {unsupported:?}"
        );
    }
}

#[test]
fn unpitched_display_pitch_still_imports() {
    let xml = wrap(
        r#"<note><unpitched><display-step>B</display-step><display-octave>3</display-octave></unpitched><duration>4</duration></note>
        <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>"#,
    );
    let (notes, unsupported) = notes_of(&xml);
    assert_eq!(notes, vec![(59, 0, 960), (60, 960, 960)]);
    assert!(unsupported.is_empty(), "unexpected losses: {unsupported:?}");
}

#[test]
fn malformed_rest_display_position_is_rejected_loudly() {
    let bad_step = wrap(
        r#"<note><rest><display-step>H</display-step><display-octave>3</display-octave></rest><duration>4</duration></note>"#,
    );
    assert!(matches!(
        parse_musicxml(bad_step.as_bytes()),
        Err(MusicXmlError::InvalidNumber {
            element: "display-step",
            ..
        })
    ));
    let bad_octave = wrap(
        r#"<note><rest><display-step>B</display-step><display-octave>oops</display-octave></rest><duration>4</duration></note>"#,
    );
    assert!(matches!(
        parse_musicxml(bad_octave.as_bytes()),
        Err(MusicXmlError::InvalidNumber {
            element: "display-octave",
            ..
        })
    ));
}
