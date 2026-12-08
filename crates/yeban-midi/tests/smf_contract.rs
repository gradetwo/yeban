//! `yeban-midi` 的**集成判据**（只经公开 API，形同 `yeban-mcp` / `yeban-app` 的视角）。

use std::collections::BTreeMap;
use std::fs;

use yeban_midi::midi::{
    DEFAULT_PPQ, MidiError, MidiExport, MidiExportTrack, MidiFormat, MidiTempo, ParsedMidi,
    parse_smf, track_chunks, track_from_notes,
};
use yeban_midi::vlq;
use yeban_model::music::MidiNote;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType, EntityId,
};

/// 造一颗合法音符（力度 100 = `yeban_model::music::DEFAULT_VELOCITY`）。
fn note(start_tick: u64, pitch: u8, duration_ticks: u64) -> MidiNote {
    MidiNote::new(EntityId::new(), start_tick, pitch, duration_ticks)
}

/// 大端 `u32` —— 手工拼 SMF 时反复要用。
fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

/// 手工拼一个规范合法的 SMF：一个 `MThd` + 若干 `MTrk`。
fn hand_built_smf(format: u16, timing: [u8; 2], track_payloads: &[&[u8]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&be32(6));
    bytes.extend_from_slice(&format.to_be_bytes());
    bytes.extend_from_slice(&(track_payloads.len() as u16).to_be_bytes());
    bytes.extend_from_slice(&timing);
    for payload in track_payloads {
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&be32(payload.len() as u32));
        bytes.extend_from_slice(payload);
    }
    bytes
}

/// 回读结果的规范化键集合（**排序后**，便于整体相等断言）。
fn parsed_keys(parsed: &ParsedMidi) -> Vec<(u8, u8, u8, u64, u64)> {
    let mut keys: Vec<(u8, u8, u8, u64, u64)> =
        parsed.notes.iter().map(|note| note.key()).collect();
    keys.sort_unstable();
    keys
}

/// 判据 ①: 手工拼的 **SMF 1** 真实字节（不由本 crate 产出）被逐音符读回。
#[test]
fn hand_built_smf1_bytes_parse_note_by_note() {
    let conductor: &[u8] = &[
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // Tempo 0x07A120 = 500000
        0x00, 0xFF, 0x58, 0x04, 0x04, 0x02, 0x18, 0x08, // 4/4
        0x00, 0xFF, 0x2F, 0x00, // EndOfTrack
    ];
    let notes: &[u8] = &[
        0x00, 0x93, 0x3C, 0x64, // NoteOn  ch3 key60 vel100
        0x83, 0x60, 0x83, 0x3C, 0x40, // +480 NoteOff ch3 key60
        0x00, 0x93, 0x3E, 0x64, // +0   NoteOn  ch3 key62 vel100
        0x83, 0x60, 0x83, 0x3E, 0x40, // +480 NoteOff ch3 key62
        0x00, 0xFF, 0x2F, 0x00, // EndOfTrack
    ];
    let bytes = hand_built_smf(1, [0x03, 0xC0], &[conductor, notes]);

    let parsed = parse_smf(&bytes).expect("手工拼的 SMF 1 必须可读");
    assert_eq!(parsed.format, MidiFormat::Parallel);
    assert_eq!(parsed.ppq, 960);
    assert_eq!(
        parsed_keys(&parsed),
        vec![(3, 60, 100, 0, 480), (3, 62, 100, 480, 480)],
        "逐音符: (通道, 音高, 力度, 起始 tick, 时值)"
    );
    assert_eq!(parsed.tempos.len(), 1, "tick 0 的 Tempo 与拍号合并成一条");
    assert_eq!(parsed.tempos[0].tick, 0);
    assert_eq!(
        parsed.tempos[0].microseconds_per_quarter,
        Some(500_000),
        "120 BPM"
    );
    assert_eq!(parsed.tempos[0].numerator, Some(4));
    assert_eq!(parsed.tempos[0].denominator_pow2, Some(2), "4 分音符 = 2^2");
}

/// 判据 ②: 手工拼的 **SMF 0** 真实字节被读回，且通道来自事件自己的状态字节。
#[test]
fn hand_built_smf0_bytes_parse_and_keep_each_channel() {
    let track: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // NoteOn ch0 key60
        0x00, 0x99, 0x24, 0x7F, // NoteOn ch9 key36 vel127
        0x81, 0x70, 0x80, 0x3C, 0x00, // +240 NoteOff ch0 (vel 0)
        0x00, 0x89, 0x24, 0x00, // +0   NoteOff ch9 (vel 0)
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let bytes = hand_built_smf(0, [0x01, 0xE0], &[track]);

    let parsed = parse_smf(&bytes).expect("手工拼的 SMF 0 必须可读");
    assert_eq!(parsed.format, MidiFormat::SingleTrack);
    assert_eq!(parsed.ppq, 480, "0x01E0 = 480");
    assert_eq!(
        parsed_keys(&parsed),
        vec![(0, 60, 64, 0, 240), (9, 36, 127, 0, 240)]
    );
}

/// 判据 ③: 本 crate 编出的字节在字面层面就是合法 SMF 1。
#[test]
fn exported_bytes_have_literal_smf1_header_and_terminators() {
    let export = MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::Parallel,
        ppq: DEFAULT_PPQ,
        tempos: Vec::new(),
        tracks: vec![track_from_notes("", 0, &[note(480, 60, 240)])],
        key_signature: None,
        title: None,
        copyright: None,
    };
    let bytes = export.to_smf_bytes().expect("编码");

    assert_eq!(&bytes[0..4], b"MThd", "chunk 标识");
    assert_eq!(
        &bytes[4..8],
        &[0x00, 0x00, 0x00, 0x06],
        "MThd 负载恒为 6 字节"
    );
    assert_eq!(
        u16::from_be_bytes([bytes[8], bytes[9]]),
        1,
        "格式号 1 (SMF 1, 大端)"
    );
    assert_eq!(
        u16::from_be_bytes([bytes[10], bytes[11]]),
        2,
        "轨道数 2 = conductor + 1 条音符轨 (大端)"
    );
    assert_eq!(&bytes[12..14], &[0x03, 0xC0], "时间分度 0x03C0 = 960");

    let chunks = track_chunks(&bytes).expect("chunk 布局");
    assert_eq!(chunks.len(), 3, "MThd + conductor + 1 条音符轨");
    assert_eq!(&chunks[0].fourcc, b"MThd");
    assert_eq!(chunks[0].payload, 8..14, "MThd 负载在文件里的范围");
    for chunk in &chunks[1..] {
        assert_eq!(&chunk.fourcc, b"MTrk");
        let payload = &bytes[chunk.payload.clone()];
        assert_eq!(
            &payload[payload.len() - 3..],
            &[0xFF, 0x2F, 0x00],
            "MTrk 必须以 EndOfTrack 收尾"
        );
    }
    assert_eq!(
        &bytes[chunks[1].payload.clone()],
        &[
            0x00, 0xFF, 0x03, 0x0F, // delta 0, TrackName 长度 15
            b'Y', b'e', b'b', b'a', b'n', b' ', b'C', b'o', b'n', b'd', b'u', b'c', b't', b'o',
            b'r', 0x00, 0xFF, 0x2F, 0x00, // EndOfTrack
        ],
        "conductor 轨恒名为 \"Yeban Conductor\"（`to_smf_bytes` 里那条 `lanes.push`）+ EndOfTrack"
    );

    let lane = &bytes[chunks[2].payload.clone()];
    assert_eq!(&lane[0..2], &[0x83, 0x60], "480 的 VLQ 是 83 60");
    let mut cursor = 0usize;
    assert_eq!(
        vlq::decode(lane, &mut cursor),
        Some(480),
        "本 crate 的独立 VLQ 解码器必须读出 480"
    );
    assert_eq!(cursor, 2, "恰好消费 2 字节");
    assert_eq!(
        &lane[2..5],
        &[0x90, 0x3C, 0x64],
        "NoteOn ch0 key60 vel100 (`MidiNote::new` 的默认力度 = 100)"
    );

    let parsed = parse_smf(&bytes).expect("回读");
    assert_eq!(parsed_keys(&parsed), vec![(0, 60, 100, 480, 240)]);
}

/// 判据 ④ (**端到端**): 工程 → SMF 字节 → **真实文件** → 字节 → 回读 ⇒ 逐音符与工程一致。
#[test]
fn project_to_file_to_parsed_notes_is_field_exact() {
    let project = yeban_model::samples::demo_project();
    let bytes = yeban_midi::export::export_from_project(&project)
        .expect("演示夹具必须可投影")
        .to_smf_bytes()
        .expect("编码");

    let path =
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("midi_contract_project_to_file.mid");
    fs::write(&path, &bytes).expect("写临时 .mid");
    let on_disk = fs::read(&path).expect("读回临时 .mid");
    let _ = fs::remove_file(&path);
    assert_eq!(on_disk, bytes, "文件里的字节必须与内存里的字节完全相同");

    let mut model_notes: Vec<(u64, u8)> = Vec::new();
    for track in project.tracks.values() {
        if track.id == project.master_bus_track_id {
            continue;
        }
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let Some(pool) = entry.content.notes() else {
                continue;
            };
            for n in pool.values() {
                model_notes.push((placement.start_tick.saturating_add(n.start_tick), n.pitch));
            }
        }
    }
    model_notes.sort_unstable();

    let parsed = parse_smf(&on_disk).expect("导出的字节必须能被 SMF 读取面读回");
    let mut parsed_starts: Vec<(u64, u8)> = parsed
        .notes
        .iter()
        .map(|note| (note.start_tick, note.key))
        .collect();
    parsed_starts.sort_unstable();
    assert_eq!(
        parsed_starts, model_notes,
        "逐音符: (绝对起始 tick, 音高) 必须与工程侧独立数出来的一致"
    );
    assert_eq!(parsed.ppq, 960, "时间分度必须是工程的 960 PPQ");
    assert_eq!(parsed.format, MidiFormat::Parallel, "D47: 恒为 SMF 1");
}

/// 判据 ⑤ (`[ARCH-DET-*]`): 同一工程两次导出 ⇒ **逐字节相同**（经由文件也不变）。
#[test]
fn export_is_byte_deterministic_across_two_calls() {
    let project = yeban_model::samples::demo_project();
    let first = yeban_midi::export::export_from_project(&project)
        .expect("投影")
        .to_smf_bytes()
        .expect("编码");
    let second = yeban_midi::export::export_from_project(&project)
        .expect("投影")
        .to_smf_bytes()
        .expect("编码");
    assert_eq!(first, second, "同一工程两次导出的字节必须完全相同");
    assert!(!first.is_empty(), "非空才算真的导出了东西");
}

/// 判据 ⑥: 三条**已文档化**的拒绝在真实字节上真的发生。
#[test]
fn documented_rejections_fire_on_real_bytes() {
    let format_two = hand_built_smf(2, [0x03, 0xC0], &[&[0x00, 0xFF, 0x2F, 0x00]]);
    assert_eq!(
        parse_smf(&format_two),
        Err(MidiError::UnsupportedFormat(2)),
        "格式 2 必须被拒绝"
    );

    let smpte = hand_built_smf(0, [0xE8, 0x04], &[&[0x00, 0xFF, 0x2F, 0x00]]);
    assert_eq!(
        parse_smf(&smpte),
        Err(MidiError::UnsupportedTimecode),
        "SMPTE 时间码必须被拒绝"
    );

    let mut lying = Vec::new();
    lying.extend_from_slice(b"MThd");
    lying.extend_from_slice(&be32(999));
    lying.extend_from_slice(&[0u8; 6]);
    match track_chunks(&lying) {
        Err(MidiError::Decode(message)) => {
            assert!(
                message.contains("声明 999 字节"),
                "错误必须点名说谎的长度；实际: {message}"
            );
        }
        other => panic!("期望 Decode, 得到 {other:?}"),
    }

    let mut truncated = hand_built_smf(0, [0x03, 0xC0], &[&[0x00, 0xFF, 0x2F, 0x00]]);
    truncated.truncate(truncated.len() - 1);
    assert!(
        matches!(track_chunks(&truncated), Err(MidiError::Decode(_))),
        "MTrk 声明 4 字节但只剩 3 字节 ⇒ 必须报 Decode"
    );
}

/// 判据 ⑦: 回读的两条"严格"承诺在真实字节上成立（未闭合音符 / 孤立 `NoteOff`）。
#[test]
fn unbalanced_notes_are_rejected_from_outside_the_crate() {
    let unclosed = hand_built_smf(
        0,
        [0x03, 0xC0],
        &[&[0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]],
    );
    assert_eq!(
        parse_smf(&unclosed),
        Err(MidiError::UnclosedNote {
            start_tick: 0,
            key: 60
        })
    );

    let orphan = hand_built_smf(
        0,
        [0x03, 0xC0],
        &[&[0x00, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]],
    );
    assert_eq!(
        parse_smf(&orphan),
        Err(MidiError::UnmatchedNoteOff { tick: 0, key: 60 })
    );
}

/// 判据 ⑧a: 文件尾部**不足 8 字节**的残渣必须被响亮拒绝，并报告残渣长度。
#[test]
fn trailing_residue_is_rejected_with_its_length() {
    let mut trailing = hand_built_smf(0, [0x03, 0xC0], &[&[0x00, 0xFF, 0x2F, 0x00]]);
    trailing.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x00]);

    let error = track_chunks(&trailing).expect_err("尾部残渣必须报错");
    match &error {
        MidiError::TrailingResidue { bytes } => assert_eq!(*bytes, 5, "必须报告残渣字节数"),
        other => panic!("期望 TrailingResidue，实际 {other:?}"),
    }
    assert!(
        error.to_string().contains('5'),
        "错误文本必须指明残渣长度: {error}"
    );
}

/// 判据 ⑧b: 结构性截断（`MTrk` 声明 4 字节、实际只有 3 字节）时，
#[test]
fn structural_truncation_is_rejected_by_track_chunks_but_not_midly() {
    let mut truncated = hand_built_smf(0, [0x03, 0xC0], &[&[0x00, 0xFF, 0x2F, 0x00]]);
    truncated.truncate(truncated.len() - 1);
    assert!(
        matches!(track_chunks(&truncated), Err(MidiError::Decode(_))),
        "严格的一侧: track_chunks 报 Decode"
    );
    let parsed = parse_smf(&truncated).expect("宽松的一侧: midly 目前接受它");
    assert_eq!(parsed.notes.len(), 0, "接受的结果是 0 颗音符");
    assert_eq!(parsed.ppq, 960, "头还是被读出来了");
}

/// 判据 ⑨: `MidiExport` 的边界输入被**精确**拒绝（跨 crate 视角）。
#[test]
fn encoder_boundaries_are_rejected_precisely() {
    let base = MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::SingleTrack,
        ppq: DEFAULT_PPQ,
        tempos: Vec::new(),
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        key_signature: None,
        title: None,
        copyright: None,
    };

    let zero_ppq = MidiExport {
        ppq: 0,
        ..base.clone()
    };
    assert_eq!(zero_ppq.to_smf_bytes(), Err(MidiError::InvalidPpq(0)));

    let no_tracks = MidiExport {
        tracks: Vec::new(),
        ..base.clone()
    };
    assert_eq!(no_tracks.to_smf_bytes(), Err(MidiError::NoTracks));

    let beyond = u64::from(vlq::VLQ_MAX) + 1;
    let too_far = MidiExport {
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(beyond, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        ..base.clone()
    };
    assert_eq!(
        too_far.to_smf_bytes(),
        Err(MidiError::DeltaOverflow {
            tick: beyond,
            delta: beyond
        })
    );

    let bad_channel = MidiExport {
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 16,
            notes: vec![note(0, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        ..base
    };
    assert_eq!(
        bad_channel.to_smf_bytes(),
        Err(MidiError::ChannelOutOfRange(16))
    );

    let clamped = MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::Parallel,
        ppq: DEFAULT_PPQ,
        tempos: vec![MidiTempo {
            tick: 0,
            microseconds_per_quarter: Some(0x00FF_FFFF + 1),
            numerator: None,
            denominator_pow2: None,
        }],
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        key_signature: None,
        title: None,
        copyright: None,
    };
    let bytes = clamped.to_smf_bytes().expect("钳制后必须能编码");
    assert_eq!(
        parse_smf(&bytes).expect("回读").tempos[0].microseconds_per_quarter,
        Some(0x00FF_FFFF),
        "超过 u24 的 mpqn 被钳到 0x00FFFFFF"
    );
}

/// 一条只有一个音符的单轨 `MidiExport`（下面几条判据的公共底座）。
fn single_track_export(ppq: u16) -> MidiExport {
    MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::SingleTrack,
        ppq,
        tempos: Vec::new(),
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        key_signature: None,
        title: None,
        copyright: None,
    }
}

/// 判据 ⑩ (类别④ 参数极值): 15 位时间分度字段的**上界**必须被拒绝，不许被掩码回绕。
#[test]
fn ppq_above_the_15_bit_field_is_rejected_instead_of_masked() {
    for ppq in [0x8000u16, 0x83C0, 0xC000, 0xFFFF] {
        assert_eq!(
            single_track_export(ppq).to_smf_bytes(),
            Err(MidiError::InvalidPpq(ppq)),
            "ppq {ppq:#06x} 必须被拒绝，不许掩码成 {:#06x}",
            ppq & 0x7FFF
        );
    }

    let bytes = single_track_export(0x7FFF)
        .to_smf_bytes()
        .expect("0x7FFF 是 15 位字段的上界，必须接受");
    assert_eq!(&bytes[12..14], &[0x7F, 0xFF], "时间分度字段原样写 0x7FFF");
    assert_eq!(parse_smf(&bytes).expect("回读").ppq, 0x7FFF);
}

/// 判据 ⑪ (类别① 越界输入): 时间分度为 **0** 的 `MThd` 在**读**这一侧也必须被拒绝。
#[test]
fn a_zero_division_header_is_rejected_by_the_reader() {
    let zero = hand_built_smf(0, [0x00, 0x00], &[&[0x00, 0xFF, 0x2F, 0x00]]);
    assert_eq!(
        parse_smf(&zero),
        Err(MidiError::InvalidPpq(0)),
        "时间分度 0 必须被拒绝（不是回出一个 ppq = 0 的读数）"
    );

    let one = hand_built_smf(0, [0x00, 0x01], &[&[0x00, 0xFF, 0x2F, 0x00]]);
    assert_eq!(parse_smf(&one).expect("分度 1 是合法的").ppq, 1);
}

/// 判据 ⑫ (类别④ 参数极值): 只给**一半**拍号的 tempo 记录必须被拒绝，不许静默丢弃。
#[test]
fn half_a_time_signature_is_rejected_instead_of_dropped() {
    let cases = [(Some(4u8), None), (None, Some(2u8))];
    for (index, (numerator, denominator_pow2)) in cases.into_iter().enumerate() {
        let source = MidiExport {
            markers: Vec::new(),
            drum_channel_overrides: 0,
            format: MidiFormat::Parallel,
            ppq: DEFAULT_PPQ,
            tempos: vec![MidiTempo {
                tick: 0,
                microseconds_per_quarter: None,
                numerator,
                denominator_pow2,
            }],
            tracks: vec![MidiExportTrack {
                name: String::new(),
                channel: 0,
                notes: vec![note(0, 60, 120)],
                control_changes: Vec::new(),

                bend_range_semitones: 2,
            }],
            key_signature: None,
            title: None,
            copyright: None,
        };
        assert_eq!(
            source.to_smf_bytes(),
            Err(MidiError::HalfTimeSignature {
                tick: 0,
                numerator,
                denominator_pow2,
            }),
            "第 {index} 个半拍号必须被拒绝，不许静默丢弃"
        );
    }

    let empty = MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::Parallel,
        ppq: DEFAULT_PPQ,
        tempos: vec![MidiTempo {
            tick: 0,
            microseconds_per_quarter: None,
            numerator: None,
            denominator_pow2: None,
        }],
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        key_signature: None,
        title: None,
        copyright: None,
    };
    let bytes = empty
        .to_smf_bytes()
        .expect("两个事件都没有的记录是空组，必须照常编码");
    assert!(parse_smf(&bytes).expect("回读").tempos.is_empty());

    let paired = MidiExport {
        tempos: vec![MidiTempo {
            tick: 0,
            microseconds_per_quarter: None,
            numerator: Some(3),
            denominator_pow2: Some(3),
        }],
        ..single_track_export(DEFAULT_PPQ)
    };
    let parsed = parse_smf(&paired.to_smf_bytes().expect("编码")).expect("回读");
    assert_eq!(parsed.tempos.len(), 1);
    assert_eq!(parsed.tempos[0].numerator, Some(3));
    assert_eq!(parsed.tempos[0].denominator_pow2, Some(3));
}

/// 判据 ⑬ (类别①/⑦ 越界字节与长度极值): SMF 两个读入口对**任意字节**只产生
#[test]
fn smf_readers_never_panic_on_arbitrary_bytes() {
    /// 种子固定的 xorshift64\*：判据必须可复现，因此不用系统熵。
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, bound: usize) -> usize {
            (self.next() % bound as u64) as usize
        }
    }

    let corpus: Vec<Vec<u8>> = vec![
        hand_built_smf(1, [0x03, 0xC0], &[&[0x00, 0xFF, 0x2F, 0x00]]),
        hand_built_smf(
            0,
            [0x03, 0xC0],
            &[&[
                0x00, 0x90, 0x3C, 0x40, 0x60, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00,
            ]],
        ),
        include_bytes!("fixtures/fur_elise_woo59_384ppq_3mtrk.mid").to_vec(),
        include_bytes!("fixtures/fur_elise_480ppq_1mtrk.mid").to_vec(),
        include_bytes!("fixtures/fur_elise_480ppq_3mtrk.mid").to_vec(),
        Vec::new(),
    ];

    let mut runs: usize = 0;
    for original in &corpus {
        for cut in (0..=original.len()).step_by(3) {
            let slice = &original[..cut];
            let _ = parse_smf(slice);
            let _ = track_chunks(slice);
            runs += 2;
        }
        if original.is_empty() {
            continue;
        }
        let mut copy = original.clone();
        let mut rng = Rng(0x1234_5678_9ABC_DEF0 ^ original.len() as u64);
        for index in (0..original.len()).step_by(5) {
            copy[index] ^= 1u8 << rng.below(8);
            let _ = parse_smf(&copy);
            let _ = track_chunks(&copy);
            runs += 2;
            copy[index] = original[index];
        }
        let mut inserted = original.clone();
        for index in (0..original.len()).step_by(97) {
            inserted.insert(index, 0x80);
            let _ = parse_smf(&inserted);
            let _ = track_chunks(&inserted);
            runs += 2;
            inserted.remove(index);
        }
    }

    let mut rng = Rng(0xDEAD_BEEF_CAFE_BABE);
    for _ in 0..20_000 {
        let len = rng.below(512);
        let bytes: Vec<u8> = (0..len).map(|_| (rng.next() >> 33) as u8).collect();
        let _ = parse_smf(&bytes);
        let _ = track_chunks(&bytes);
        runs += 2;
    }

    println!("smf_readers_never_panic_on_arbitrary_bytes: runs={runs}");
    assert!(runs >= 5_000, "探针只跑了 {runs} 次，样本太少");
}

/// 判据 ⑭ (类别⑤ 幂等 / `ARCH-DET-001`): tempo map 的**输入 Vec 顺序**不影响导出字节。
#[test]
fn tempo_map_bytes_depend_only_on_content_not_input_order() {
    let first = MidiTempo {
        tick: 0,
        microseconds_per_quarter: Some(500_000),
        numerator: Some(4),
        denominator_pow2: Some(2),
    };
    let second = MidiTempo {
        tick: 0,
        microseconds_per_quarter: Some(833_333),
        numerator: Some(3),
        denominator_pow2: Some(2),
    };
    let with = |tempos: Vec<MidiTempo>| MidiExport {
        tempos,
        ..single_track_export(DEFAULT_PPQ)
    };
    let forward = with(vec![first, second]).to_smf_bytes().expect("编码");
    let reversed = with(vec![second, first]).to_smf_bytes().expect("编码");
    assert_eq!(forward, reversed, "同一批 tempo 记录换序后字节必须不变");

    let other = with(vec![
        first,
        MidiTempo {
            microseconds_per_quarter: Some(833_332),
            ..second
        },
    ])
    .to_smf_bytes()
    .expect("编码");
    assert_ne!(forward, other, "内容不同必须改变字节");

    let records = |bytes: &[u8]| {
        let mut out = parse_smf(bytes).expect("回读").tempos;
        out.sort_by_key(|tempo| {
            (
                tempo.tick,
                tempo.microseconds_per_quarter,
                tempo.numerator,
                tempo.denominator_pow2,
            )
        });
        out
    };
    assert_eq!(records(&forward), records(&reversed));
    assert_eq!(records(&forward).len(), 2, "两条记录一条不少");
}

/// 判据 ⑮ (类别④/⑦ 累加溢出): 音符的结束 tick 用**饱和**加法算 ⇒ 越过 `u64` 上界时
#[test]
fn a_note_at_the_end_of_the_tick_axis_is_refused_not_wrapped() {
    let export = MidiExport {
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(u64::MAX, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        ..single_track_export(DEFAULT_PPQ)
    };
    assert_eq!(
        export.to_smf_bytes(),
        Err(MidiError::DeltaOverflow {
            tick: u64::MAX,
            delta: u64::MAX,
        }),
        "末端 tick 的 delta 超过 VLQ 的 28 位上限 ⇒ 明确拒绝"
    );
}

/// 判据 ⑯ (类别④): 同一个 `(通道, 音高)` 的**重叠**音符按"后开先关"配对。
#[test]
fn overlapping_same_key_notes_close_last_opened_first_closed() {
    let track: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // NoteOn ch0 key60 vel64 @0
        0x83, 0x60, 0x90, 0x3C, 0x40, // +480: 同一个 (通道, 音高) 再开一次
        0x83, 0x60, 0x80, 0x3C, 0x00, // +480: 先关掉**后**开的那一个
        0x83, 0x60, 0x80, 0x3C, 0x00, // +480: 再关掉先开的那一个
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let parsed = parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[track])).expect("必须可读");
    assert_eq!(
        parsed_keys(&parsed),
        vec![(0, 60, 64, 0, 1440), (0, 60, 64, 480, 480)],
        "后开先关: 第一个 NoteOff 结束 tick 480 那颗, 第二个结束 tick 0 那颗"
    );
}

/// 判据 ⑰ (类别④): 未闭合音符的**上报身份** = 最早仍未闭合的那一颗。
#[test]
fn the_reported_unclosed_note_is_the_earliest_still_open() {
    let track: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // A: key60 @0
        0x0A, 0x90, 0x3E, 0x40, // +10 B: key62 @10
        0x0A, 0x90, 0x40, 0x40, // +10 C: key64 @20
        0x0A, 0x80, 0x3C, 0x00, // +10 关掉 A
        0x00, 0xFF, 0x2F, 0x00,
    ];
    assert_eq!(
        parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[track])),
        Err(MidiError::UnclosedNote {
            start_tick: 10,
            key: 62,
        }),
        "B 是**最早**仍未闭合的音符 (A 已被关掉)"
    );
}

/// 判据 ⑱ (类别⑤): 格式 0 且输入**多于一条**轨道时不写 `TrackName`；
#[test]
fn format_zero_with_several_tracks_writes_no_track_name() {
    let has_track_name = |bytes: &[u8]| {
        let chunks = track_chunks(bytes).expect("chunk 布局");
        assert_eq!(chunks.len(), 2, "MThd + 一条 MTrk");
        let payload = &bytes[chunks[1].payload.clone()];
        payload
            .windows(2)
            .any(|window| window[0] == 0xFF && window[1] == 0x03)
    };

    let two = MidiExport {
        tracks: vec![
            MidiExportTrack {
                name: "A".to_owned(),
                channel: 0,
                notes: vec![note(0, 60, 120)],
                control_changes: Vec::new(),

                bend_range_semitones: 2,
            },
            MidiExportTrack {
                name: "B".to_owned(),
                channel: 1,
                notes: vec![note(0, 64, 120)],
                control_changes: Vec::new(),

                bend_range_semitones: 2,
            },
        ],
        ..single_track_export(DEFAULT_PPQ)
    };
    let bytes = two.to_smf_bytes().expect("编码");
    assert!(
        !has_track_name(&bytes),
        "格式 0 且多于一条输入轨道 ⇒ 不写 TrackName meta"
    );
    assert_eq!(parse_smf(&bytes).expect("回读").notes.len(), 2);

    let one = MidiExport {
        tracks: vec![MidiExportTrack {
            name: "A".to_owned(),
            channel: 0,
            notes: vec![note(0, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        ..single_track_export(DEFAULT_PPQ)
    };
    let bytes = one.to_smf_bytes().expect("编码");
    assert!(
        has_track_name(&bytes),
        "只有一条输入轨道时 TrackName 必须保留"
    );
}

/// 判据 ⑲ (类别④ 参数极值): MIDI 音高的**上界本身** 127 必须接受，128 必须拒绝。
#[test]
fn pitch_127_is_accepted_and_128_is_rejected() {
    let highest = MidiExport {
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 127, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        ..single_track_export(DEFAULT_PPQ)
    };
    let bytes = highest.to_smf_bytes().expect("127 是 7 位字段的上界");
    assert_eq!(parse_smf(&bytes).expect("回读").notes[0].key, 127);

    let too_high = MidiExport {
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 128, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        ..single_track_export(DEFAULT_PPQ)
    };
    assert_eq!(
        too_high.to_smf_bytes(),
        Err(MidiError::PitchOutOfRange(128))
    );
}

/// 判据 ⑳ (类别① 非有限输入 / 类别④ 参数极值): `from_bpm` 对非有限 BPM 回退，
#[test]
fn bpm_conversion_handles_non_finite_input_and_clamps_both_ends() {
    for bpm in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 0.0, -120.0] {
        assert_eq!(
            MidiTempo::from_bpm(bpm).microseconds_per_quarter,
            Some(500_000),
            "非正 / 非有限的 BPM ({bpm}) 必须回退到 120 BPM"
        );
    }
    assert_eq!(
        MidiTempo::from_bpm(3.0).microseconds_per_quarter,
        Some(0x00FF_FFFF),
        "mpqn 是 u24 ⇒ 上钳到 0x00FFFFFF"
    );
    assert_eq!(
        MidiTempo::from_bpm(1.0e300).microseconds_per_quarter,
        Some(1),
        "极大 BPM 的 mpqn 下钳到 1 (⛔ 不是 0)"
    );
}

/// 判据 ㉑ (类别④): 拍号只与**同一个 tick 上、紧邻的前一条** tempo 配对；
#[test]
fn a_time_signature_pairs_only_within_the_same_tick() {
    let track: &[u8] = &[
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // Tempo 500000 @0
        0x64, 0xFF, 0x58, 0x04, 0x03, 0x02, 0x18, 0x08, // +100: 拍号 3/4
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let parsed = parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[track])).expect("必须可读");
    assert_eq!(
        parsed.tempos,
        vec![
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: Some(500_000),
                numerator: None,
                denominator_pow2: None,
            },
            MidiTempo {
                tick: 100,
                microseconds_per_quarter: None,
                numerator: Some(3),
                denominator_pow2: Some(2),
            },
        ],
        "跨 tick 的拍号必须落成**只有拍号**的记录, ⛔ 不许挂到上一条 tempo 上"
    );
}

/// 判据 ㉒ (新轴: running status 的**数据字节数**边界): 省略状态字节时，
#[test]
fn running_status_keeps_the_previous_status_and_its_data_length() {
    let track: &[u8] = &[
        0x00, 0xC0, 0x05, // Program Change ch0 (1 个数据字节) ⇒ 状态 0xC0 生效
        0x00,
        0x05, // delta 0, 裸数据字节 ⇒ running status 0xC0 再一个 Program Change
        0x00, 0x90, 0x3C, 0x40, // NoteOn ch0 key60 vel64
        0x83, 0x60, 0x3C,
        0x00, // +480, 裸数据字节 ⇒ running status 0x90, vel0 = NoteOff
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let parsed =
        parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[track])).expect("running status 必须可读");
    assert_eq!(
        parsed_keys(&parsed),
        vec![(0, 60, 64, 0, 480)],
        "Program Change 不产生音符; 两次 running status 各吃 1 / 2 个数据字节"
    );
    assert_eq!(parsed.tempos.len(), 0, "Program Change 不是 tempo map 事件");

    let explicit: &[u8] = &[
        0x00, 0xC0, 0x05, // 显式的 Program Change
        0x00, 0xC0, 0x05, // 显式的第二个 Program Change
        0x00, 0x90, 0x3C, 0x40, 0x83, 0x60, 0x90, 0x3C, 0x00, // 显式的 NoteOn vel0
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let explicit =
        parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[explicit])).expect("显式状态字节也必须可读");
    assert_eq!(
        parsed_keys(&explicit),
        parsed_keys(&parsed),
        "bare 数据字节与显式状态字节必须读出同一批音符"
    );

    let orphan: &[u8] = &[0x00, 0x05, 0x00, 0xFF, 0x2F, 0x00];
    let orphan =
        parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[orphan])).expect("实测: 目前接受这种开头");
    assert_eq!(
        orphan.notes.len(),
        0,
        "没有可继承的状态字节时, 不许凭空猜出一个音符"
    );
    assert!(orphan.tempos.is_empty());
}

/// 判据 ㉓ (新轴: running status 的**取消**边界): meta 事件取消 running status
#[test]
fn a_meta_event_cancels_running_status() {
    let track: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // NoteOn ch0 key60 vel64 ⇒ 状态 0x90 生效
        0x00, 0xFF, 0x01, 0x02, 0x41,
        0x42, // Text meta (FF 01 02 "AB") ⇒ 取消 running status
        0x60, 0x3C, 0x00, // 裸数据字节 (没有状态字节) ⇒ 不是合法事件
        0x00, 0xFF, 0x2F, 0x00,
    ];
    assert!(
        parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[track])).is_err(),
        "meta 之后的裸数据字节没有状态字节可依附"
    );
}

/// 判据 ㉔ (类别④ 拍号边界值): `FF 58` 的分子与分母幂字段**原样**往返 ——
#[test]
fn time_signature_meta_fields_round_trip_at_their_extremes() {
    let source = MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::Parallel,
        ppq: DEFAULT_PPQ,
        tempos: vec![
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: None,
                numerator: Some(0),
                denominator_pow2: Some(0),
            },
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: None,
                numerator: Some(255),
                denominator_pow2: Some(255),
            },
        ],
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 60, 120)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        key_signature: None,
        title: None,
        copyright: None,
    };
    let bytes = source.to_smf_bytes().expect("编码");
    let records: Vec<(Option<u8>, Option<u8>)> = parse_smf(&bytes)
        .expect("回读")
        .tempos
        .iter()
        .map(|tempo| (tempo.numerator, tempo.denominator_pow2))
        .collect();
    assert_eq!(
        records,
        vec![(Some(0), Some(0)), (Some(255), Some(255))],
        "0 与 255 都必须原样回来"
    );
}

/// 判据 ㉕ (新轴: 调号的边界值): `FF 59`（Key Signature）**不导出**，回读时被忽略，
#[test]
fn key_signature_meta_is_ignored_without_moving_the_tick() {
    let track: &[u8] = &[
        0x00, 0xFF, 0x59, 0x02, 0xF9, 0x00, // fifths = -7 (0xF9), mode 0
        0x00, 0xFF, 0x59, 0x02, 0x07, 0x01, // fifths = +7, mode 1 (minor)
        0x00, 0x90, 0x3C, 0x40, // NoteOn ch0 key60 vel64 @0
        0x83, 0x60, 0x80, 0x3C, 0x00, // +480 NoteOff
        0x00, 0xFF, 0x59, 0x02, 0x7F, 0x00, // 越界 fifths = 127 (仍必须不 panic)
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let parsed = parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[track])).expect("必须可读");
    assert_eq!(
        parsed_keys(&parsed),
        vec![(0, 60, 64, 0, 480)],
        "调号事件不移动 tick、不改变音符"
    );
    assert!(parsed.tempos.is_empty(), "调号不是 tempo map 记录");

    let export = single_track_export(DEFAULT_PPQ);
    let bytes = export.to_smf_bytes().expect("编码");
    assert!(
        !bytes
            .windows(2)
            .any(|window| window[0] == 0xFF && window[1] == 0x59),
        "导出侧不写调号元事件"
    );
}

/// 判据 (类别⑤ 幂等性 / 同一音的**重叠**): 同一个 `(通道, 音高)` 上重叠的两颗音符
#[test]
fn overlapping_notes_of_one_key_close_last_in_first_out() {
    let track: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // tick 0:   NoteOn  ch0 key60 vel64
        0x64, 0x90, 0x3C, 0x64, // +100:     NoteOn  ch0 key60 vel100（重叠）
        0x64, 0x80, 0x3C, 0x00, // +100=200: NoteOff ch0 key60
        0x64, 0x80, 0x3C, 0x00, // +100=300: NoteOff ch0 key60
        0x00, 0xFF, 0x2F, 0x00, // EndOfTrack
    ];
    let bytes = hand_built_smf(0, [0x03, 0xC0], &[track]);
    let parsed = parse_smf(&bytes).expect("手工拼的重叠音符必须可读");
    assert_eq!(
        parsed_keys(&parsed),
        vec![(0, 60, 64, 0, 300), (0, 60, 100, 100, 100)],
        "后开的先关: 力度 100 的那颗只活了 100 tick"
    );
}

/// 判据 (类别① 越界输入 / 错误读数): 同一轨道上有**多颗**未闭合音符时，
#[test]
fn an_unclosed_note_reports_the_earliest_open_note() {
    let track: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // tick 0:   NoteOn key60（先开）
        0x64, 0x90, 0x40, 0x40, // +100:     NoteOn key64（后开）
        0x00, 0xFF, 0x2F, 0x00, // 两颗都没有 NoteOff
    ];
    let bytes = hand_built_smf(0, [0x03, 0xC0], &[track]);
    assert_eq!(
        parse_smf(&bytes),
        Err(MidiError::UnclosedNote {
            start_tick: 0,
            key: 60
        }),
        "必须点名**最早**开启的那一颗未闭合音符"
    );
}

/// 判据 (类别⑤ 幂等性 / 配对边界): 拍号只挂到**同一 tick**、紧邻的前一条 tempo 上。
#[test]
fn a_signature_later_than_the_tempo_does_not_attach_to_it() {
    let conductor: &[u8] = &[
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // tick 0:   Tempo 500000
        0x83, 0x60, 0xFF, 0x58, 0x04, 0x04, 0x02, 0x18, 0x08, // +480: 4/4（不同 tick）
        0x00, 0xFF, 0x2F, 0x00, // EndOfTrack
    ];
    let bytes = hand_built_smf(0, [0x03, 0xC0], &[conductor]);
    let parsed = parse_smf(&bytes).expect("回读");
    assert_eq!(parsed.tempos.len(), 2, "不同 tick 的拍号是两条记录");
    let tempo = parsed
        .tempos
        .iter()
        .find(|tempo| tempo.microseconds_per_quarter.is_some())
        .expect("必须有一条带 tempo 的记录");
    assert_eq!(tempo.tick, 0);
    assert_eq!(
        tempo.numerator, None,
        "tick 480 的拍号不得挂到 tick 0 的 tempo 上"
    );
    let signature = parsed
        .tempos
        .iter()
        .find(|tempo| tempo.numerator.is_some())
        .expect("必须有一条带拍号的记录");
    assert_eq!(signature.tick, 480);
    assert_eq!(signature.microseconds_per_quarter, None);
}

/// 判据 (类别⑤ 幂等性 / running status 边界): 同一段音乐分别用**running status**
#[test]
fn running_status_and_explicit_status_bytes_parse_identically() {
    let explicit: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // NoteOn  ch0 key60 vel64
        0x00, 0x90, 0x3E, 0x50, // NoteOn  ch0 key62 vel80
        0x83, 0x60, 0x80, 0x3C, 0x00, // +480 NoteOff ch0 key60
        0x00, 0x80, 0x3E, 0x00, // +0   NoteOff ch0 key62
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let running: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // NoteOn  ch0 key60 vel64（建立状态）
        0x00, 0x3E, 0x50, // running: NoteOn ch0 key62 vel80
        0x83, 0x60, 0x80, 0x3C, 0x00, // +480 NoteOff ch0 key60
        0x00, 0x3E, 0x00, // running: NoteOff ch0 key62
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let explicit_bytes = hand_built_smf(0, [0x03, 0xC0], &[explicit]);
    let running_bytes = hand_built_smf(0, [0x03, 0xC0], &[running]);
    assert!(
        running_bytes.len() < explicit_bytes.len(),
        "running status 那份必须更短（否则本判据没在测 running status）"
    );
    let a = parse_smf(&explicit_bytes).expect("显式状态字节必须可读");
    let b = parse_smf(&running_bytes).expect("running status 必须可读");
    assert_eq!(a, b, "省掉状态字节不得改变读数");
    assert_eq!(
        parsed_keys(&a),
        vec![(0, 60, 64, 0, 480), (0, 62, 80, 0, 480)],
        "两颗音符都从 tick 0 起, 时值 480"
    );
    let zero_velocity: &[u8] = &[
        0x00, 0x90, 0x3C, 0x40, // NoteOn ch0 key60 vel64
        0x60, 0x3C, 0x00, // running: NoteOn ch0 key60 vel0 ⇒ 关闭
        0x00, 0xFF, 0x2F, 0x00,
    ];
    let closed = parse_smf(&hand_built_smf(0, [0x03, 0xC0], &[zero_velocity]))
        .expect("running status 下的零力度 NoteOn 也必须可读");
    assert_eq!(parsed_keys(&closed), vec![(0, 60, 64, 0, 96)]);
}
/// 判据 (R70②: **交付字节的字面契约**): 一份最小导出（格式 0、960 PPQ、**无 tempo**、
#[test]
fn a_minimal_export_is_pinned_byte_for_byte() {
    let export = MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::SingleTrack,
        ppq: DEFAULT_PPQ,
        tempos: Vec::new(),
        tracks: vec![MidiExportTrack {
            name: String::new(),
            channel: 0,
            notes: vec![note(0, 60, 480)],
            control_changes: Vec::new(),

            bend_range_semitones: 2,
        }],
        key_signature: None,
        title: None,
        copyright: None,
    };
    let bytes = export.to_smf_bytes().expect("编码");
    assert_eq!(
        bytes,
        vec![
            0x4D, 0x54, 0x68, 0x64, 0x00, 0x00, 0x00, 0x06, // "MThd" + 负载长度 6
            0x00, 0x00, // 格式 0（大端）
            0x00, 0x01, // 1 条轨道（大端）
            0x03, 0xC0, // 960 PPQ（大端）
            0x4D, 0x54, 0x72, 0x6B, 0x00, 0x00, 0x00, 0x0D, // "MTrk" + 负载长度 13
            0x00, 0x90, 0x3C, 0x64, // delta 0, NoteOn ch0 key 60 vel 100
            0x83, 0x60, 0x80, 0x3C, 0x00, // delta 480, NoteOff ch0 key 60 vel 0
            0x00, 0xFF, 0x2F, 0x00, // EndOfTrack
        ],
        "最小导出的完整字节（字面契约）"
    );
    assert_eq!(bytes.len(), 35, "长度本身也是契约的一部分");
    assert_eq!(&bytes[14..18], b"MTrk", "第 14 字节起是第二条 chunk 的标识");
    assert_eq!(
        &bytes[18..22],
        &[0x00, 0x00, 0x00, 0x0D],
        "MTrk 的负载长度字段（大端 13）"
    );
}
/// 判据 (R78④: **文档表两方向**): 本文件的**文档/字面读数**与**实际写出的 conductor 轨
#[test]
fn the_conductor_track_documentation_matches_the_written_bytes() {
    let bytes = MidiExport {
        markers: Vec::new(),
        drum_channel_overrides: 0,
        format: MidiFormat::Parallel,
        ppq: DEFAULT_PPQ,
        tempos: Vec::new(),
        tracks: vec![track_from_notes("", 0, &[note(480, 60, 240)])],
        key_signature: None,
        title: None,
        copyright: None,
    }
    .to_smf_bytes()
    .expect("编码");
    let chunks = track_chunks(&bytes).expect("chunk 布局");
    let conductor = &bytes[chunks[1].payload.clone()];

    let name_len = conductor[3];
    let name = &conductor[4..4 + usize::from(name_len)];
    let doc = include_str!("smf_contract.rs");
    assert!(
        doc.contains(&format!("TrackName 长度 {name_len}")),
        "文档必须写明 conductor 轨的 TrackName 长度是 {name_len}"
    );
    assert!(
        doc.contains(&format!("0x{name_len:02X}")),
        "文档必须写出长度字段的字面值 0x{name_len:02X}"
    );
    let head_first_5 = name[..5]
        .iter()
        .map(|byte| format!("b'{}'", *byte as char))
        .collect::<Vec<_>>()
        .join(", ");
    assert!(
        doc.contains(&head_first_5),
        "文档必须逐字节列出 conductor 名字的前 5 个字节: {head_first_5}"
    );

    assert_eq!(
        conductor[0..3],
        [0x00, 0xFF, 0x03],
        "delta 0 + TrackName 元事件"
    );
    assert_eq!(
        conductor[3], 0x0F,
        "TrackName 长度字段（文档写的是 15 / 0x0F）"
    );
    assert_eq!(conductor[3], 15, "同一件事的十进制读数");
    assert_eq!(
        &conductor[4..19],
        b"Yeban Conductor",
        "文档列出的名称字节必须原样出现在负载里"
    );
    assert_eq!(
        &conductor[19..23],
        &[0x00, 0xFF, 0x2F, 0x00],
        "TrackName 之后紧跟 EndOfTrack"
    );
}
/// 判据 (R115 ＋ **R160**): 判据里**不许**把"针"绑定成变量再去搜索同一份被
#[test]
fn no_needle_is_bound_to_a_variable_before_being_searched() {
    let mut arms_ran = 0usize;
    eprintln!(
        "[R187-PROBE b25:smf_contract::no_needle_is_bound_to_a_variable_before_being_searched] ran"
    );
    /// 形态注册表：**只**认这两种"针绑成变量后去搜索"的写法（R160 双向归零见 §②）。
    const FORMS: [&str; 2] = ["contains(<ident>)", "contains(&<ident>)"];

    /// 探测器：返回 `(绑定的名字, 命中的形态)`。
    fn detector(source: &str) -> Vec<(String, &'static str)> {
        let mut bound: Vec<String> = Vec::new();
        for line in source.lines() {
            let t = line.trim();
            let Some(rest) = t.strip_prefix("let ") else {
                continue;
            };
            let Some((name, value)) = rest.split_once(" = ") else {
                continue;
            };
            let (name, value) = (name.trim(), value.trim());
            if !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && value.starts_with('"')
                && value.ends_with(';')
                && value.len() > 4
            {
                bound.push(name.to_owned());
            }
        }
        let mut hits: Vec<(String, &'static str)> = Vec::new();
        for name in bound {
            if source.contains(&format!("contains({name})")) {
                hits.push((name.clone(), FORMS[0]));
            }
            if source.contains(&format!("contains(&{name})")) {
                hits.push((name, FORMS[1]));
            }
        }
        hits
    }

    let samples: [(&'static str, &'static str, usize); 2] = [
        (
            FORMS[0],
            concat!(
                "let needle = \"TrackName 长度 15\";\nassert!(doc.con",
                "tains(needle));\n"
            ),
            1,
        ),
        (
            FORMS[1],
            concat!(
                "let needle = \"TrackName 长度 15\";\nassert!(doc.con",
                "tains(&needle));\n"
            ),
            1,
        ),
    ];
    let mut seen: Vec<&'static str> = Vec::new();
    for (form, sample, want) in samples {
        let hits = detector(sample);
        assert_eq!(
            hits.len(),
            want,
            "正对照（形态 {form}）：探针必须发现已知坏样例"
        );
        for (_, got) in &hits {
            seen.push(got);
        }
    }
    for form in FORMS {
        assert!(
            seen.contains(&form),
            "形态 {form} 没有任何正对照 ⇒ 有形态没人证明（R160 少一条）"
        );
    }
    for got in &seen {
        assert!(
            FORMS.contains(got),
            "正对照命中了未注册的形态 {got}（R160 多一条）"
        );
    }

    let near_miss = "let b = \"needdle\";\nassert!(doc.contains(bb));\n";
    arms_ran += 1;
    assert_eq!(
        detector(near_miss).len(),
        0,
        "near-miss：`contains(bb)` 不许被 `contains(b)` 的探针误报（R119）"
    );
    let known_good = "let n = 15;\nassert!(doc.contains(&format!(\"长度 {n}\")));\n";
    arms_ran += 1;
    assert_eq!(detector(known_good).len(), 0, "负对照：不许误报");

    let mut scanned_lines = 0usize; // R188: 只用于诊断
    let searched: [(&str, &str); 2] = [
        ("musicxml_contract.rs", include_str!("musicxml_contract.rs")),
        ("real_world_smf.rs", include_str!("real_world_smf.rs")),
    ];
    const SEARCHED_FLOOR: usize = 2;
    let margin = searched.len() - SEARCHED_FLOOR;
    eprintln!(
        "DIAGNOSTIC searched_set: actual={} floor={SEARCHED_FLOOR} margin={margin} \
         （⚠️ 余量为 0 ⇒ 再删一个被搜文件就会红，那是**有意**的下界，⛔ 不是回归）",
        searched.len()
    );
    arms_ran += 1;
    assert!(
        searched.len() >= SEARCHED_FLOOR,
        "R211①：本文件被排除后，别处至少要有 {SEARCHED_FLOOR} 个被搜文件（实际 {}）",
        searched.len()
    );
    let one_file_set = searched.len() - 1;
    arms_ran += 1;
    assert!(
        one_file_set < SEARCHED_FLOOR,
        "旧形态（无下界）会放行 {one_file_set} 个文件的集合 ⇒ 这正是缺口"
    );
    arms_ran += 1;
    assert!(
        !(one_file_set >= SEARCHED_FLOOR),
        "新谓词必须判 {one_file_set} 个文件的集合不合格"
    );
    for (name, source) in searched {
        scanned_lines += source.lines().count();
        assert_eq!(
            detector(source).len(),
            0,
            "{name} 里出现了 R104 的「针绑成变量」绕过形态"
        );
    }
    eprintln!(
        "DIAGNOSTIC no_needle_is_bound_to_a_variable: scanned_lines={scanned_lines} forms={FORMS:?}"
    );
    eprintln!(
        "[R187-PROBE b31:smf_contract::no_needle_is_bound_to_a_variable] arms_ran={arms_ran} of 13"
    );
}

/// 数一份 SMF 里的歌词元事件（`FF 05`）：`(tick, 文本字节)`，按文件顺序。
fn lyric_events(bytes: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let chunks = track_chunks(bytes).expect("chunk 布局");
    let mut out = Vec::new();
    for chunk in &chunks[1..] {
        let lane = &bytes[chunk.payload.clone()];
        let mut tick = 0u64;
        let mut cursor = 0usize;
        let mut status = 0u8;
        while cursor < lane.len() {
            let delta = vlq::decode(lane, &mut cursor).expect("delta");
            tick += u64::from(delta);
            let first = lane[cursor];
            if first == 0xFF {
                cursor += 1;
                let kind = lane[cursor];
                cursor += 1;
                let len = vlq::decode(lane, &mut cursor).expect("meta 长度");
                let len = usize::try_from(len).expect("小尺寸");
                if kind == 0x05 {
                    out.push((tick, lane[cursor..cursor + len].to_vec()));
                }
                cursor += len;
            } else if first & 0x80 != 0 {
                status = first;
                cursor += 1 + channel_data_len(status);
            } else {
                cursor += channel_data_len(status);
            }
        }
    }
    out
}

/// 一个通道状态字节后面跟几个数据字节（导出只会出现 `8n`/`9n`，这里按规范全覆盖）。
fn channel_data_len(status: u8) -> usize {
    match status & 0xF0 {
        0xC0 | 0xD0 => 1,
        _ => 2,
    }
}

/// ⭐ `#312` 判据：歌词真的进了文件 —— `filled` 样本的 4 颗音符
#[test]
fn filled_sample_writes_its_four_syllables_as_lyric_events() {
    let project = yeban_model::samples::filled_project();
    let bytes = yeban_midi::export::export_from_project(&project)
        .expect("filled 样本必须可投影")
        .to_smf_bytes()
        .expect("编码");
    assert_eq!(
        lyric_events(&bytes),
        vec![
            (0, b"do".to_vec()),
            (960, b"re".to_vec()),
            (1908, b"mi".to_vec()),
            (2880, b"fa".to_vec()),
        ],
        "歌词按音符的生效起点落盘（micro_timing_ticks 已并入）"
    );
    let parsed = parse_smf(&bytes).expect("回读");
    assert_eq!(parsed.notes.len(), 4);
    assert_eq!(parsed.ppq, 960);
    assert_eq!(
        parsed
            .control_changes
            .iter()
            .map(|cc| (cc.tick, cc.controller, cc.value))
            .collect::<Vec<(u64, u8, u8)>>(),
        vec![(0, 7, 90), (3840, 7, 127)],
        "音量泳道的两个作者点 ⇒ 两条 CC 7，值按 ADR-0015 D3 的逆向公式"
    );
    assert_eq!(bytes.len(), 223, "filled 导出必须是 223 B");
    assert_eq!(
        yeban_model::AssetHash::of_bytes(&bytes).as_str(),
        "018f5d242d599e82eae69539ced25817d2ffb2578931d6894c42fcc57ad232cd",
        "filled 导出字节的 sha256 必须一位不变"
    );
    assert_eq!(
        yeban_model::AssetHash::of_bytes(&export_without_control_changes(&project)).as_str(),
        "b34ad7616d2adab05ebddd5ff370af6062491300c371a7509fef120e31407665",
        "把 CC 表清空必须逐字节回到 ADR-0015 之前 + 两条段落 marker 的 214 B ⇒ 新增的字节**只**是 CC 事件与段落 marker"
    );
}

/// ⭐ ADR-0015 D3 的**参照投影**：同一工程、同一条码路径，但把每条轨的 CC 表清空。
fn export_without_control_changes(project: &yeban_model::YebanProjectV1) -> Vec<u8> {
    let mut export = yeban_midi::export::export_from_project(project).expect("投影");
    for track in &mut export.tracks {
        track.control_changes.clear();
    }
    export.to_smf_bytes().expect("编码")
}

/// ⭐ ADR-0015 D3 判据：带读通的 `TrackVolume` / `TrackPan` 泳道 ⇒ 逐点写成 CC 7 / CC 10；
#[test]
fn readable_volume_and_pan_lanes_are_written_as_control_changes() {
    let bytes = yeban_midi::export::export_from_project(&yeban_model::samples::demo_project())
        .expect("投影")
        .to_smf_bytes()
        .expect("编码");
    let parsed = parse_smf(&bytes).expect("回读");
    assert_eq!(
        parsed
            .control_changes
            .iter()
            .map(|cc| (cc.tick, cc.controller, cc.value))
            .collect::<Vec<(u64, u8, u8)>>(),
        vec![(0, 7, 106), (1920, 7, 80), (3840, 7, 120)],
        "demo 首轨的三条音量点 -3.2 / -8.0 / -1.0 dB ⇒ 106 / 80 / 120（手算：\
         round(127·10^{{-0.08, -0.2, -0.025}}）；slot 0 的 DeviceParam 泳道读通关闭 ⇒ 不写"
    );
    assert_eq!(
        bytes.len(),
        213,
        "demo 导出必须是 213 B（173 B + T-FIX-2012513 的四条段落 marker）"
    );
    assert_eq!(
        yeban_model::AssetHash::of_bytes(&bytes).as_str(),
        "098c9ee858e3a73cc165a8d47721a5475d850aeaabfb146927240c3f94e1db09"
    );
}

/// ⭐ ADR-0015 D4 判据：带读通的 `MidiCc` 泳道 ⇒ 逐点写回同号 CC（原始值原样）；
#[test]
fn readable_midi_cc_lanes_are_written_back_verbatim() {
    let mut project = yeban_model::samples::demo_project();
    let track_id = *project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id)
        .expect("demo 有 MIDI 轨");
    let lane = |controller: u8, points: &[(u64, f32)], read_enabled: bool| {
        let mut lane_points = BTreeMap::new();
        for (tick, value) in points {
            let id = EntityId::new();
            lane_points.insert(
                id,
                AutomationPoint {
                    id,
                    tick: *tick,
                    value: *value,
                    curve: CurveType::Linear,
                },
            );
        }
        AutomationLane {
            target: AutomationTarget::MidiCc {
                track_id,
                controller,
                channel: None,
            },
            points: lane_points,
            read_enabled,
            write_mode: AutomationWriteMode::Off,
            domain: None,
        }
    };
    let track = project.tracks.get_mut(&track_id).expect("demo 首轨");
    track.automation_lanes.insert(
        AutomationTarget::MidiCc {
            track_id,
            controller: 1,
            channel: None,
        },
        lane(1, &[(480, 50.0)], true),
    );
    track.automation_lanes.insert(
        AutomationTarget::MidiCc {
            track_id,
            controller: 11,
            channel: None,
        },
        lane(11, &[(960, 90.0)], true),
    );
    track.automation_lanes.insert(
        AutomationTarget::MidiCc {
            track_id,
            controller: 64,
            channel: None,
        },
        lane(64, &[(0, 127.0), (1920, 0.0)], true),
    );
    track.automation_lanes.insert(
        AutomationTarget::MidiCc {
            track_id,
            controller: 2,
            channel: None,
        },
        lane(2, &[(0, 100.0)], false),
    );
    project.validate().expect("夹具必须合法");

    let bytes = yeban_midi::export::export_from_project(&project)
        .expect("投影")
        .to_smf_bytes()
        .expect("编码");
    let parsed = parse_smf(&bytes).expect("回读");
    let mut got: Vec<(u64, u8, u8)> = parsed
        .control_changes
        .iter()
        .map(|cc| (cc.tick, cc.controller, cc.value))
        .collect();
    got.sort_unstable();
    assert_eq!(
        got,
        vec![
            (0, 7, 106),
            (0, 64, 127),
            (480, 1, 50),
            (960, 11, 90),
            (1920, 7, 80),
            (1920, 64, 0),
            (3840, 7, 120),
        ],
        "CC 1/11/64 原样写回、CC 2（读通关闭）不写、既有 CC 7 点一个字不动"
    );
}

/// ⭐ `#312` **正对照（两条，缺一不可）**：
#[test]
fn lyrics_do_not_change_the_bytes_of_projects_without_them() {
    const DEMO_SHA256: &str = "a495117c70d10aa5a8bd3a2dc024eb85de25a1036e6ec2324b745ffd68f5363b";
    const FILLED_BEFORE_SHA256: &str =
        "f821eec8fc5c6309e88a19577f047cf4f10d6db6e8409f7d58c86a37e42014c3";

    let demo_bytes = export_without_control_changes(&yeban_model::samples::demo_project());
    assert_eq!(
        yeban_model::AssetHash::of_bytes(&demo_bytes).as_str(),
        DEMO_SHA256,
        "无歌词工程的导出（⛔ 不含 ADR-0015 新写的 CC，那部分由上一条判据单独钉）\
         必须逐字节等于本层基线（[ARCH-EXT-002] 后实测，{} 字节）",
        demo_bytes.len()
    );
    assert!(
        lyric_events(&demo_bytes).is_empty(),
        "无歌词工程不许凭空出现歌词事件"
    );

    let mut stripped = yeban_model::samples::filled_project();
    for clip in stripped.clip_pool.values_mut() {
        if let yeban_model::project::ClipContent::Midi { notes } = &mut clip.content {
            for note in notes.values_mut() {
                note.syllable = None;
                note.phonemes.clear();
            }
        }
    }
    let stripped_bytes = export_without_control_changes(&stripped);
    assert_eq!(
        yeban_model::AssetHash::of_bytes(&stripped_bytes).as_str(),
        FILLED_BEFORE_SHA256,
        "去歌词的 filled 必须等于改前 filled 的字节（{} 字节）",
        stripped_bytes.len()
    );
    assert!(lyric_events(&stripped_bytes).is_empty());

    let filled_bytes = export_without_control_changes(&yeban_model::samples::filled_project());
    assert_ne!(
        yeban_model::AssetHash::of_bytes(&filled_bytes).as_str(),
        FILLED_BEFORE_SHA256,
        "带歌词的 filled 必须写出额外的 FF 05（本单的目的）"
    );
    assert_eq!(
        filled_bytes.len() - stripped_bytes.len(),
        4 * 6,
        "4 条 2 字节文本的歌词 ⇒ +24 字节"
    );
}
