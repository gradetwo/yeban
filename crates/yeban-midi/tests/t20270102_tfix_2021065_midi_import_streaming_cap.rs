//! ISS-MYBWVJNF-2C4C7A: oversized SMF must abort near the 250000-note import
//! cap instead of parsing/materializing every note first.

use yeban_midi::import::{MAX_IMPORT_NOTES, MidiImportError, parse_smf_for_import};
use yeban_midi::midi::{MidiError, parse_smf};

fn smf_with_note_pairs(note_count: usize, terminate: bool) -> Vec<u8> {
    let mut track = Vec::with_capacity(note_count * 8 + 8);
    for i in 0..note_count {
        let key = (60 + (i % 12)) as u8;
        // delta 0, NoteOn vel 100, delta 0, NoteOn vel 0 (note off)
        track.extend_from_slice(&[0x00, 0x90, key, 0x64, 0x00, 0x90, key, 0x00]);
    }
    if terminate {
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    }
    let mut bytes = Vec::with_capacity(14 + 8 + track.len());
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&480u16.to_be_bytes());
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

#[test]
fn over_cap_smf_is_rejected_at_note_limit_while_streaming() {
    let at_cap = smf_with_note_pairs(MAX_IMPORT_NOTES, true);
    let parsed = match parse_smf(&at_cap) {
        Ok(parsed) => parsed,
        Err(err) => panic!("恰好达到上限必须可解析: {err}"),
    };
    assert_eq!(parsed.notes.len(), MAX_IMPORT_NOTES);

    let over_cap = smf_with_note_pairs(MAX_IMPORT_NOTES + 1, true);
    let err = match parse_smf(&over_cap) {
        Ok(parsed) => panic!(
            "超过上限必须响亮拒绝，实际解析出 {} 个音符",
            parsed.notes.len()
        ),
        Err(err) => err,
    };
    assert!(
        matches!(err, MidiError::NoteLimitExceeded { limit, .. } if limit == MAX_IMPORT_NOTES),
        "实际: {err:?}"
    );
}

#[test]
fn over_cap_open_notes_abort_early_instead_of_growing_open_table() {
    let mut track = Vec::new();
    for i in 0..=MAX_IMPORT_NOTES {
        let key = (i % 128) as u8;
        track.extend_from_slice(&[0x00, 0x90, key, 0x64]);
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&480u16.to_be_bytes());
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&track);
    let err = match parse_smf(&bytes) {
        Ok(parsed) => panic!(
            "海量未闭合 NoteOn 也必须在中止，实际 Ok {} 音符",
            parsed.notes.len()
        ),
        Err(err) => err,
    };
    assert!(
        matches!(err, MidiError::NoteLimitExceeded { limit, .. } if limit == MAX_IMPORT_NOTES),
        "实际: {err:?}"
    );
}

#[test]
fn import_parser_maps_over_cap_to_refused_with_existing_limit_wording() {
    let over_cap = smf_with_note_pairs(MAX_IMPORT_NOTES + 1, true);
    match parse_smf_for_import(&over_cap) {
        Err(MidiImportError::Refused(reason)) => {
            assert!(reason.contains("250000"), "{reason}");
            assert!(reason.contains("拒绝物化落盘"), "{reason}");
            assert!(reason.contains("请拆分文件后分批导入"), "{reason}");
        }
        other => panic!("超限导入必须映射 Refused，实际: {other:?}"),
    }
}
