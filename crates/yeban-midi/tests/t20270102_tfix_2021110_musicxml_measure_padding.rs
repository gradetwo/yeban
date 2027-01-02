//! Regression tests for T-FIX-2021110 / ISS-MYC3349N-07C743:
//! empty or short non-implicit measures must pad to the active meter so later
//! measures and parallel parts stay aligned instead of shifting earlier.

use yeban_midi::musicxml::parse_musicxml;

fn wrap(bass_m2: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list>
    <score-part id="P1"><part-name>Lead</part-name></score-part>
    <score-part id="P2"><part-name>Bass</part-name></score-part>
  </part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="2">
      <note><pitch><step>D</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="3">
      <note><pitch><step>E</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
  <part id="P2">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>2</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="2">{bass_m2}</measure>
    <measure number="3">
      <note><pitch><step>G</step><octave>2</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#
    )
}

fn note_ticks(xml: &str) -> Vec<(u8, u64, u64)> {
    let score = parse_musicxml(xml.as_bytes()).expect("parse musicxml");
    assert_eq!(score.parts.len(), 2);
    let lead: Vec<(u8, u64, u64)> = score.parts[0]
        .notes
        .iter()
        .map(|n| (n.key, n.start_tick, n.duration_ticks))
        .collect();
    assert_eq!(
        lead,
        vec![(60, 0, 3840), (62, 3840, 3840), (64, 7680, 3840)]
    );
    score.parts[1]
        .notes
        .iter()
        .map(|n| (n.key, n.start_tick, n.duration_ticks))
        .collect()
}

#[test]
fn empty_measure_pads_to_meter_and_aligns_later_measures_across_parts() {
    let bass = note_ticks(&wrap(""));
    assert_eq!(
        bass,
        vec![(36, 0, 3840), (43, 7680, 3840)],
        "empty Bass m2 must occupy full 4/4 bar so Bass m3 aligns with Lead m3 at 7680"
    );
}

#[test]
fn short_non_implicit_measure_pads_to_meter_and_aligns_later_measures() {
    let bass = note_ticks(&wrap(
        "<note><pitch><step>F</step><octave>2</octave></pitch><duration>1</duration><voice>1</voice></note>",
    ));
    assert_eq!(
        bass,
        vec![(36, 0, 3840), (41, 3840, 960), (43, 7680, 3840)],
        "short non-implicit Bass m2 (1 quarter) must pad to full 4/4 bar; Bass m3 stays at 7680"
    );
}

#[test]
fn whole_rest_control_and_implicit_pickup_keep_expected_timing() {
    let rest_control = note_ticks(&wrap(
        "<note><rest/><duration>4</duration><voice>1</voice></note>",
    ));
    assert_eq!(rest_control, vec![(36, 0, 3840), (43, 7680, 3840)]);

    let pickup = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1" implicit="yes">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
    </measure>
    <measure number="2">
      <note><pitch><step>D</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#;
    let score = parse_musicxml(pickup.as_bytes()).expect("parse pickup");
    let notes: Vec<(u8, u64, u64)> = score.parts[0]
        .notes
        .iter()
        .map(|n| (n.key, n.start_tick, n.duration_ticks))
        .collect();
    assert_eq!(
        notes,
        vec![(60, 0, 960), (62, 960, 3840)],
        "implicit pickup measure must not be padded to full bar"
    );
}

#[test]
fn meterless_score_pads_empty_later_part_measure_from_observed_full_bar() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list>
    <score-part id="P1"><part-name>Lead</part-name></score-part>
    <score-part id="P2"><part-name>Bass</part-name></score-part>
  </part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="2">
      <note><pitch><step>D</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
  <part id="P2">
    <measure number="1">
      <attributes><divisions>1</divisions></attributes>
      <note><pitch><step>C</step><octave>2</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="2"></measure>
    <measure number="3">
      <note><pitch><step>G</step><octave>2</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#;
    let score = parse_musicxml(xml.as_bytes()).expect("parse meterless score");
    let bass: Vec<(u8, u64, u64)> = score.parts[1]
        .notes
        .iter()
        .map(|n| (n.key, n.start_tick, n.duration_ticks))
        .collect();
    assert_eq!(bass, vec![(36, 0, 3840), (43, 7680, 3840)]);
}
