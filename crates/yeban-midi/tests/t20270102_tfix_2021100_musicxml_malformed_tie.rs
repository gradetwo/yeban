//! T-FIX-2021100 / ISS-MYC0TP5H-6BBBE5: malformed or dangling MusicXML ties
//! (pitch mismatch, stop-only, rest-interrupted, double start, dangling
//! start) must not be silently dropped. Each tie marker that cannot be
//! honored counts once as unsupported `malformed-tie`, so the import
//! receipt's lossTotal is truthfully positive; legal ties merge exactly
//! as before and count nothing.

use yeban_midi::musicxml::{parse_musicxml, parse_musicxml_with_report, score_to_parsed_midi};

fn wrap(notes: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions></attributes>
      {notes}
    </measure>
  </part>
</score-partwise>"#
    )
}

fn note(step: &str, duration: u32, tie: &str) -> String {
    format!(
        "<note><pitch><step>{step}</step><octave>4</octave></pitch>\
         <duration>{duration}</duration>{tie}</note>"
    )
}

fn start() -> &'static str {
    r#"<tie type="start"/>"#
}

fn stop() -> &'static str {
    r#"<tie type="stop"/>"#
}

type NoteTuple = (u8, u64, u64);

fn parse(notes: &str) -> (Vec<NoteTuple>, u64) {
    let score = parse_musicxml(wrap(notes).as_bytes()).expect("parse musicxml");
    let parsed = score_to_parsed_midi(&score);
    let notes = parsed
        .notes
        .iter()
        .map(|note| (note.key, note.start_tick, note.duration_ticks()))
        .collect();
    let malformed = score
        .unsupported_elements
        .get("malformed-tie")
        .copied()
        .unwrap_or(0);
    assert!(
        score.ignored_elements.is_empty(),
        "unexpected ignored elements: {:?}",
        score.ignored_elements
    );
    (notes, malformed)
}

#[test]
fn pitch_mismatched_tie_counts_both_unhonored_markers() {
    // C4 tie-start, D4 tie-stop: neither marker can be honored, the two
    // notes stay unmerged, and both markers are disclosed.
    let (notes, malformed) = parse(&format!(
        "{}{}",
        note("C", 2, start()),
        note("D", 2, stop())
    ));
    assert_eq!(notes, vec![(60, 0, 1920), (62, 1920, 1920)]);
    assert_eq!(malformed, 2);
}

#[test]
fn stop_only_tie_is_disclosed() {
    let (notes, malformed) = parse(&note("C", 2, stop()));
    assert_eq!(notes, vec![(60, 0, 1920)]);
    assert_eq!(malformed, 1);
}

#[test]
fn stop_only_tie_matching_previous_note_still_merges_but_is_disclosed() {
    // No start marker anywhere: the merge itself is unchanged from the
    // old behavior, but the unbacked stop must not pass as clean.
    let (notes, malformed) = parse(&format!("{}{}", note("C", 2, ""), note("C", 2, stop())));
    assert_eq!(notes, vec![(60, 0, 3840)]);
    assert_eq!(malformed, 1);
}

#[test]
fn rest_interrupted_tie_counts_both_unhonored_markers() {
    let rest = "<note><rest/><duration>1</duration></note>";
    let (notes, malformed) = parse(&format!(
        "{}{}{}",
        note("C", 2, start()),
        rest,
        note("C", 2, stop())
    ));
    assert_eq!(notes, vec![(60, 0, 1920), (60, 2880, 1920)]);
    assert_eq!(malformed, 2);
}

#[test]
fn double_start_leaves_first_start_unhonored() {
    // start -> start -> stop: the second pair merges; the first start
    // never receives its stop.
    let (notes, malformed) = parse(&format!(
        "{}{}{}",
        note("C", 1, start()),
        note("C", 1, start()),
        note("C", 1, stop())
    ));
    assert_eq!(notes, vec![(60, 0, 960), (60, 960, 1920)]);
    assert_eq!(malformed, 1);
}

#[test]
fn dangling_start_is_disclosed() {
    let (notes, malformed) = parse(&format!("{}{}", note("C", 2, start()), note("D", 2, "")));
    assert_eq!(notes, vec![(60, 0, 1920), (62, 1920, 1920)]);
    assert_eq!(malformed, 1);
}

#[test]
fn start_followed_by_plain_same_pitch_is_disclosed() {
    let (notes, malformed) = parse(&format!("{}{}", note("C", 2, start()), note("C", 2, "")));
    assert_eq!(notes, vec![(60, 0, 1920), (60, 1920, 1920)]);
    assert_eq!(malformed, 1);
}

#[test]
fn tied_only_malformed_tie_is_disclosed() {
    // Notation-only ties follow the same accounting when no <tie> exists.
    let tied_stop = r#"<notations><tied type="stop"/></notations>"#;
    let (notes, malformed) = parse(&note("C", 2, tied_stop));
    assert_eq!(notes, vec![(60, 0, 1920)]);
    assert_eq!(malformed, 1);
}

#[test]
fn invalid_tie_type_and_tie_on_rest_are_disclosed() {
    let (notes, malformed) = parse(&note("C", 2, r#"<tie type="bogus"/>"#));
    assert_eq!(notes, vec![(60, 0, 1920)]);
    assert_eq!(malformed, 1);

    let rest_tie = format!(
        "<note><rest/><duration>1</duration>{}</note>{}",
        start(),
        note("C", 1, "")
    );
    let (notes, malformed) = parse(&rest_tie);
    assert_eq!(notes, vec![(60, 960, 960)]);
    assert_eq!(malformed, 1);
}

#[test]
fn legal_tie_pair_merges_and_counts_nothing() {
    let (notes, malformed) = parse(&format!(
        "{}{}",
        note("C", 2, start()),
        note("C", 2, stop())
    ));
    assert_eq!(notes, vec![(60, 0, 3840)]);
    assert_eq!(malformed, 0);
}

#[test]
fn legal_tied_only_pair_and_chain_merge_and_count_nothing() {
    let tied_start = r#"<notations><tied type="start"/></notations>"#;
    let tied_stop = r#"<notations><tied type="stop"/></notations>"#;
    let (notes, malformed) = parse(&format!(
        "{}{}",
        note("C", 2, tied_start),
        note("C", 2, tied_stop)
    ));
    assert_eq!(notes, vec![(60, 0, 3840)]);
    assert_eq!(malformed, 0);

    // Three-note chain: middle note carries stop+start.
    let both = format!("{}{}", stop(), start());
    let (notes, malformed) = parse(&format!(
        "{}{}{}",
        note("C", 1, start()),
        note("C", 1, &both),
        note("C", 1, stop())
    ));
    assert_eq!(notes, vec![(60, 0, 2880)]);
    assert_eq!(malformed, 0);
}

#[test]
fn legal_chord_ties_merge_and_count_nothing() {
    let chord_note = |step: &str, tie: &str| {
        format!(
            "<note><chord/><pitch><step>{step}</step><octave>4</octave></pitch>\
             <duration>2</duration>{tie}</note>"
        )
    };
    let (notes, malformed) = parse(&format!(
        "{}{}{}{}",
        note("C", 2, start()),
        chord_note("E", start()),
        note("C", 2, stop()),
        chord_note("E", stop())
    ));
    assert_eq!(notes, vec![(60, 0, 3840), (64, 0, 3840)]);
    assert_eq!(malformed, 0);
}

#[test]
fn report_detail_names_malformed_tie_with_measure() {
    let xml = wrap(&note("C", 2, stop()));
    let (_score, report) = parse_musicxml_with_report(xml.as_bytes()).expect("parse with report");
    assert_eq!(report.unsupported_occurrences(), 1);
    let detail = report.unsupported_detail();
    assert!(
        detail.contains("malformed-tie") && detail.contains('1'),
        "detail must name the malformed tie and its measure: {detail}"
    );
}
