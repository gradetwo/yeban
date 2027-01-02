//! T-FIX-2020995 / ISS-MYBJQYK2-F01B01: MusicXML note performance attributes
//! must either be adopted (`note@dynamics` percent -> velocity) or disclosed
//! as unsupported (`note@attack/release`, `sound@damper-pedal/soft-pedal/
//! pizzicato`), never silently dropped with an empty unsupported map.

use yeban_midi::musicxml::{parse_musicxml, parse_musicxml_with_report, score_to_parsed_midi};

const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions></attributes>
      <direction><direction-type><words>pedal</words></direction-type>
        <sound damper-pedal="yes" soft-pedal="yes" pizzicato="yes"/>
      </direction>
      <note dynamics="10"><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note>
      <note dynamics="200" attack="0.5" release="0.3"><pitch><step>D</step><octave>4</octave></pitch><duration>1</duration></note>
    </measure>
  </part>
</score-partwise>"#;

#[test]
fn note_dynamics_attribute_sets_velocity_and_pedal_attrs_are_disclosed() {
    let score = parse_musicxml(XML.as_bytes()).expect("parse musicxml");
    assert_eq!(score.parts.len(), 1);
    let notes = &score.parts[0].notes;
    assert_eq!(notes.len(), 2, "notes: {notes:?}");
    assert_eq!(notes[0].velocity, 13, "note dynamics=10 -> 13");
    assert_eq!(notes[1].velocity, 127, "note dynamics=200 clamps to 127");
    assert_ne!(notes[0].velocity, notes[1].velocity);

    let parsed = score_to_parsed_midi(&score);
    let velocities: Vec<u8> = parsed.notes.iter().map(|note| note.velocity).collect();
    assert_eq!(
        velocities,
        vec![13, 127],
        "imported MIDI velocities: {velocities:?}"
    );

    for name in [
        "sound-damper-pedal",
        "sound-soft-pedal",
        "sound-pizzicato",
        "note-attack",
        "note-release",
    ] {
        assert_eq!(
            score.unsupported_elements.get(name),
            Some(&1),
            "missing unsupported disclosure {name}: {:?}",
            score.unsupported_elements
        );
    }

    let (_, report) = parse_musicxml_with_report(XML.as_bytes()).expect("parse with report");
    for name in [
        "sound-damper-pedal",
        "sound-soft-pedal",
        "sound-pizzicato",
        "note-attack",
        "note-release",
    ] {
        assert!(
            report
                .unsupported
                .iter()
                .any(|item| item.name == name && item.count == 1),
            "missing report entry {name}: {:?}",
            report.unsupported
        );
    }
}
