//! Regression test (T-FIX-2021155): an `FF 51` tempo meta whose declared
//! length is not exactly 3 must be rejected loudly. A declared length above
//! 3 (still inside the track) used to swallow the following note events as
//! tempo payload: import succeeded with the notes silently gone. A length
//! below 3 silently dropped the tempo. Neither may pass as a clean success.

use yeban_midi::midi::parse_smf;

fn smf(track: &[u8]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(0u16.to_be_bytes()); // format 0
    out.extend(1u16.to_be_bytes()); // one track
    out.extend(480u16.to_be_bytes()); // PPQ 480
    out.extend(b"MTrk");
    out.extend((track.len() as u32).to_be_bytes());
    out.extend(track);
    out
}

/// One C4 note (on at tick 0, off at tick 480) plus end-of-track.
const NOTES: &[u8] = &[
    0x00, 0x90, 0x3C, 0x64, // delta 0, note on C4 vel 100
    0x83, 0x60, 0x80, 0x3C, 0x40, // delta 480, note off
    0x00, 0xFF, 0x2F, 0x00, // end of track
];

fn track_with_tempo(tempo_event: &[u8]) -> Vec<u8> {
    let mut track = tempo_event.to_vec();
    track.extend(NOTES);
    smf(&track)
}

#[test]
fn tempo_meta_declared_length_not_three_is_loud_error() {
    // Declared length 6 / 10: the extra payload bytes are the note-on event
    // bytes; before the fix this parsed OK with notes == 0.
    for declared in [6u8, 10] {
        let bytes = track_with_tempo(&[0x00, 0xFF, 0x51, declared, 0x07, 0xA1, 0x20]);
        let err =
            parse_smf(&bytes).expect_err("tempo meta declaring more than 3 bytes must fail loudly");
        let message = err.to_string();
        assert!(
            message.contains("malformed tempo meta event 0x51")
                && message.contains(&format!("declares {declared} payload bytes")),
            "error should name the malformed tempo meta and its declared length: {message}"
        );
    }

    // Declared length below 3: tempo used to be silently dropped.
    for tempo_event in [
        &[0x00, 0xFF, 0x51, 0x02, 0x07, 0xA1][..],
        &[0x00, 0xFF, 0x51, 0x00][..],
    ] {
        let err = parse_smf(&track_with_tempo(tempo_event))
            .expect_err("tempo meta declaring fewer than 3 bytes must fail loudly");
        assert!(
            err.to_string().contains("malformed tempo meta event 0x51"),
            "error should name the malformed tempo meta: {err}"
        );
    }
}

#[test]
fn tempo_meta_length_three_still_parses_notes_and_tempo() {
    let parsed = parse_smf(&track_with_tempo(&[
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20,
    ]))
    .expect("well-formed tempo meta parses");
    assert_eq!(parsed.notes.len(), 1, "note survives a well-formed tempo");
    assert_eq!(parsed.tempos.len(), 1);
    assert_eq!(parsed.tempos[0].microseconds_per_quarter, Some(500_000));
}
