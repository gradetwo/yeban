//! Regression tests (T-FIX-2020751): a meta event whose declared VLQ payload
//! length runs past the end of its track chunk must be rejected loudly instead
//! of silently yielding the remaining bytes as a complete payload (for example
//! `FF 03` declaring `0x0FFFFFFF` bytes with only `"abc"` left in the track).

use yeban_midi::midi::{MidiError, parse_smf};

fn smf(format: u16, ppq: u16, tracks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(format.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend(ppq.to_be_bytes());
    for track in tracks {
        out.extend(b"MTrk");
        out.extend((track.len() as u32).to_be_bytes());
        out.extend(track);
    }
    out
}

fn truncated_track(meta_type: u8) -> Vec<u8> {
    // delta 0, FF <meta_type>, VLQ 0x0FFFFFFF (FF FF FF 7F), 3 payload bytes.
    let mut track = vec![0x00, 0xFF, meta_type, 0xFF, 0xFF, 0xFF, 0x7F];
    track.extend_from_slice(b"abc");
    track
}

fn issue_fixture(meta_type: u8) -> Vec<u8> {
    smf(0, 480, &[truncated_track(meta_type)])
}

#[test]
fn truncated_meta_payload_is_loud_parse_error() {
    let bytes = issue_fixture(0x03);
    match parse_smf(&bytes) {
        Err(MidiError::Decode(msg)) => {
            assert!(
                msg.contains("truncated meta event"),
                "unexpected error: {msg}"
            );
            assert!(msg.contains("0x03"), "meta type should be named: {msg}");
            assert!(
                msg.contains("268435455") || msg.contains("0x0FFFFFFF"),
                "declared length should be reported: {msg}"
            );
            assert!(
                msg.contains("3"),
                "available payload length should be reported: {msg}"
            );
        }
        other => panic!("truncated track-name meta must fail loudly, got {other:?}"),
    }
}

#[test]
fn every_truncated_meta_kind_rejects_the_same_way() {
    // Text, copyright, track name, tempo, time signature and an unknown meta
    // type all share the same declared-length-over-EOF truncation shape.
    for meta_type in [0x01, 0x02, 0x03, 0x51, 0x58, 0x7F] {
        let bytes = issue_fixture(meta_type);
        let err = parse_smf(&bytes).expect_err("truncated meta must be rejected");
        let MidiError::Decode(msg) = err else {
            panic!("expected Decode error for 0x{meta_type:02X}, got {err:?}");
        };
        assert!(
            msg.contains("truncated meta event") && msg.contains(&format!("0x{meta_type:02X}")),
            "unexpected error for 0x{meta_type:02X}: {msg}"
        );
    }
}

#[test]
fn truncated_meta_in_later_track_is_rejected_too() {
    let good = vec![0x00, 0xFF, 0x03, 0x02, b'O', b'K', 0x00, 0xFF, 0x2F, 0x00];
    let bytes = smf(1, 480, &[good, truncated_track(0x03)]);
    assert!(matches!(parse_smf(&bytes), Err(MidiError::Decode(_))));
}

#[test]
fn complete_meta_and_contrast_malformed_inputs_keep_their_behavior() {
    // A complete track-name meta still parses normally.
    let good = vec![
        0x00, 0xFF, 0x03, 0x03, b'a', b'b', b'c', 0x00, 0xFF, 0x2F, 0x00,
    ];
    let parsed = parse_smf(&smf(0, 480, &[good])).expect("complete meta parses");
    assert_eq!(parsed.track_names.len(), 1);
    assert_eq!(parsed.track_names[0].text.as_deref(), Some("abc"));

    // Contrast: a SysEx whose declared length overruns the track is already a
    // loud parse error.
    let sysex = vec![0x00, 0xF0, 0x05, b'x'];
    assert!(matches!(
        parse_smf(&smf(0, 480, &[sysex])),
        Err(MidiError::Decode(_))
    ));

    // Contrast: a NoteOn without a matching NoteOff is already a loud error.
    let hanging_note = vec![0x00, 0x90, 0x3C, 0x64, 0x00, 0xFF, 0x2F, 0x00];
    assert!(matches!(
        parse_smf(&smf(0, 480, &[hanging_note])),
        Err(MidiError::UnclosedNote { .. })
    ));
}
