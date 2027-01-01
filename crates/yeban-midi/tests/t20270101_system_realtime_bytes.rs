//! T-FIX-2021062：系统/实时状态字节不得静默截断轨道余部。

use yeban_midi::midi::{MidiAuxEventKind, parse_smf};

fn smf(track: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&[0x03, 0xC0]);
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
    bytes.extend_from_slice(track);
    bytes
}

/// note60（0..480）后插入一个系统/实时事件，再 note62（480..960）+ EOT。
fn track_with(status: u8, delta_before_status: &[u8]) -> Vec<u8> {
    let mut track = vec![0x00, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 64];
    track.extend_from_slice(delta_before_status);
    track.push(status);
    match status {
        0xF1 | 0xF3 => track.push(0x01),
        0xF2 => track.extend_from_slice(&[0x01, 0x02]),
        _ => {}
    }
    track.extend_from_slice(&[
        0x00, 0x90, 62, 100, 0x83, 0x60, 0x80, 62, 64, 0x00, 0xFF, 0x2F, 0x00,
    ]);
    track
}

#[test]
fn t20270101_system_realtime_bytes_do_not_truncate_track() {
    for status in [
        0xF1u8, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE,
    ] {
        let parsed = parse_smf(&smf(&track_with(status, &[0x00])))
            .unwrap_or_else(|e| panic!("{status:02X} 应可导入: {e:?}"));
        let keys: Vec<_> = parsed.notes.iter().map(|note| note.key()).collect();
        assert_eq!(
            keys,
            vec![(0, 60, 100, 0, 480), (0, 62, 100, 480, 480)],
            "{status:02X} 之后的音符不得丢失"
        );
        assert_eq!(parsed.end_tick, 960, "{status:02X} end_tick");
        assert_eq!(
            parsed.aux_events.count(MidiAuxEventKind::SystemRealtime),
            1,
            "{status:02X} 必须计数披露"
        );
    }
}

#[test]
fn t20270101_stripped_event_delta_carries_to_next_event() {
    // F8 事件自带 delta 480：剥离后 note62 应落在 480+480=960，时序不丢。
    let parsed = parse_smf(&smf(&track_with(0xF8, &[0x83, 0x60]))).expect("可导入");
    let keys: Vec<_> = parsed.notes.iter().map(|note| note.key()).collect();
    assert_eq!(keys, vec![(0, 60, 100, 0, 480), (0, 62, 100, 960, 480)]);
    assert_eq!(parsed.end_tick, 1440);
}

#[test]
fn t20270101_running_status_survives_realtime_byte_and_counts_add_up() {
    // note60 on 后 F8 + FE 两颗实时字节，再以 running status 写 note62 on。
    let track: &[u8] = &[
        0x00, 0x90, 60, 100, // note60 on
        0x00, 0xF8, // 时钟
        0x00, 0xFE, // active sensing
        0x83, 0x60, 62, 100, // +480 running status note62 on
        0x83, 0x60, 0x80, 60, 64, // +480 note60 off（显式）
        0x00, 0x80, 62, 64, // note62 off
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let parsed = parse_smf(&smf(track)).expect("可导入");
    assert_eq!(parsed.notes.len(), 2, "两颗音符都在: {:?}", parsed.notes);
    assert_eq!(
        parsed.aux_events.count(MidiAuxEventKind::SystemRealtime),
        2,
        "两颗实时字节逐颗计数"
    );
}

#[test]
fn t20270101_clean_file_reports_zero_system_realtime() {
    let track: &[u8] = &[
        0x00, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 64, 0x00, 0xFF, 0x2F, 0x00,
    ];
    let parsed = parse_smf(&smf(track)).expect("可导入");
    assert_eq!(parsed.notes.len(), 1);
    assert_eq!(parsed.aux_events.count(MidiAuxEventKind::SystemRealtime), 0);
}
