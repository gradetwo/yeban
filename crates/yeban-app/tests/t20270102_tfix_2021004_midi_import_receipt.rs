//! T-FIX-2021004 / ISS-MYBNL5KT-0E35CB: GUI/API MIDI import success receipts must
//! disclose created tracks/clips/notes, skipped empty/control tracks, and
//! unmapped program changes that fall back to the default built-in timbre.

use std::path::PathBuf;

use yeban_app::import_midi::{MidiImportError, MidiImportOptions, import_midi_bytes};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::default_project;

fn open_port() -> UndoPort {
    let session = UndoSession::open("t2021004", "test", default_project(), 1).expect("session");
    UndoPort::new(session)
}

fn vlq(mut n: u32) -> Vec<u8> {
    let mut out = vec![(n & 0x7f) as u8];
    n >>= 7;
    while n > 0 {
        out.insert(0, 0x80 | (n & 0x7f) as u8);
        n >>= 7;
    }
    out
}

fn track(events: &[(u32, &[u8])]) -> Vec<u8> {
    let mut data = Vec::new();
    for (delta, event) in events {
        data.extend(vlq(*delta));
        data.extend_from_slice(event);
    }
    let mut out = b"MTrk".to_vec();
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

fn smf(tracks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend(480u16.to_be_bytes());
    for t in tracks {
        out.extend(t);
    }
    out
}

fn note_track(channel_status: u8, key: u8) -> Vec<u8> {
    track(&[
        (0, &[channel_status, key, 0x64]),
        (480, &[channel_status & 0x0F | 0x80, key, 0x40]),
        (0, b"\xff\x2f\x00"),
    ])
}

#[test]
fn empty_track_and_unmapped_program_change_are_counted_in_receipt() {
    let notes_a = note_track(0x90, 0x3C);
    let notes_b = track(&[
        (0, &[0xC1, 0x28]), // Program Change 40 on channel 2
        (0, &[0x91, 0x40, 0x64]),
        (480, &[0x81, 0x40, 0x40]),
        (0, b"\xff\x2f\x00"),
    ]);
    let empty = track(&[(0, b"\xff\x03\x05Empty"), (0, b"\xff\x2f\x00")]);
    let bytes = smf(&[notes_a, notes_b, empty]);
    let port = open_port();
    let report = import_midi_bytes(&port, &bytes, &MidiImportOptions::default(), 2)
        .expect("3-track MIDI with empty track must import");

    assert_eq!(report.notes, 2);
    assert_eq!(
        report.created_tracks, 2,
        "two note tracks create two model tracks"
    );
    assert_eq!(report.created_clips, 2, "two note tracks create two clips");
    assert_eq!(
        report.losses.empty_tracks_skipped, 1,
        "empty MTrk skipped count"
    );
    assert_eq!(report.losses.control_tracks_skipped, 0);
    assert_eq!(
        report.losses.unmapped_program_changes, 1,
        "program 40 stored but default timbre"
    );
    let summary = report.losses.loss_summary(report.lyrics);
    assert!(
        summary.contains("空轨×1"),
        "summary must name skipped empty track: {summary}"
    );
    assert!(
        summary.contains("未映射 program-change×1"),
        "summary must disclose unmapped program change: {summary}"
    );
    let line = report.summary();
    for field in [
        "createdTracks=2",
        "createdClips=2",
        "notes=2",
        "empty-tracks-skipped=1",
        "control-tracks-skipped=0",
        "unmapped-program-changes=1",
    ] {
        assert!(line.contains(field), "receipt missing {field}: {line}");
    }
}

#[test]
fn control_only_track_is_counted_separately_from_empty_track() {
    let notes = note_track(0x90, 0x3C);
    let empty = track(&[(0, b"\xff\x2f\x00")]);
    let control = track(&[(0, &[0xB0, 0x07, 0x64]), (0, b"\xff\x2f\x00")]);
    let port = open_port();
    let report = import_midi_bytes(
        &port,
        &smf(&[notes, empty, control]),
        &MidiImportOptions::default(),
        2,
    )
    .expect("control-only track must import");
    assert_eq!(report.losses.empty_tracks_skipped, 1);
    assert_eq!(report.losses.control_tracks_skipped, 1);
    assert_eq!(report.losses.unmapped_program_changes, 0);
    let summary = report.losses.loss_summary(report.lyrics);
    assert!(
        summary.contains("空轨×1") && summary.contains("控制轨×1"),
        "{summary}"
    );
}

#[test]
fn clean_import_has_no_loss_alert_and_failure_remains_loud() {
    let port = open_port();
    let report = import_midi_bytes(
        &port,
        &smf(&[note_track(0x90, 0x3C)]),
        &MidiImportOptions::default(),
        2,
    )
    .expect("clean single-track MIDI imports");
    assert_eq!(report.notes, 1);
    assert_eq!(report.created_tracks, 1);
    assert_eq!(report.created_clips, 1);
    assert!(report.losses.is_empty());
    assert!(report.losses.loss_summary(report.lyrics).is_empty());
    assert!(report.summary().contains("createdTracks=1"));
    assert!(report.summary().contains("empty-tracks-skipped=0"));

    let error = import_midi_bytes(&port, b"not-a-midi", &MidiImportOptions::default(), 3)
        .expect_err("malformed MIDI must still fail loudly");
    assert!(matches!(error, MidiImportError::Parse(_)), "{error:?}");
}

#[test]
fn import_summary_msgid_exists_once_in_every_catalog() {
    const MSGID: &str = "（新建 {} 轨 / {} 片段 / {} 音符；跳过空轨 {}、控制轨 {}；未映射 program-change {}，按默认音色播放）";
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("translations");
    for lang in [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let path = root.join(lang).join("LC_MESSAGES").join("yeban-app.po");
        let body = std::fs::read_to_string(&path).expect("catalog exists");
        assert_eq!(
            body.matches(MSGID).count(),
            1,
            "{} must contain msgid once",
            path.display()
        );
    }
}
