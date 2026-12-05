//! T-FIX-2005387：单 MTrk 多通道 MIDI 导入按通道拆轨；单通道行为不变。
//!
//! 直接走 `import_midi_bytes`（真实解析 → `plan_midi_import` → 一次带来源提交），
//! 不另造映射旁路。字节夹具格式 0、960 PPQ、一条 MTrk：通道 0 与通道 1 各一颗音符。

use yeban_app::import_midi::{MidiImportOptions, import_midi_bytes};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ClipContent;

fn vlq(mut value: u32) -> Vec<u8> {
    let mut out = vec![u8::try_from(value & 0x7F).expect("7 bit")];
    value >>= 7;
    while value > 0 {
        out.push(0x80 | u8::try_from(value & 0x7F).expect("7 bit"));
        value >>= 7;
    }
    out.reverse();
    out
}

/// 格式 0、1 条 MTrk；`channels` 里每个通道放一颗 960-tick 的 C4/C5。
fn smf(channels: &[u8]) -> Vec<u8> {
    let mut track: Vec<u8> = Vec::new();
    for &channel in channels {
        let key = if channel == 0 { 0x3C } else { 0x48 };
        track.push(0x00);
        track.push(0x90 | (channel & 0x0F));
        track.extend_from_slice(&[key, 0x64]);
        track.extend(vlq(960));
        track.push(0x80 | (channel & 0x0F));
        track.extend_from_slice(&[key, 0x40]);
        // 通道之间不推进时间：下一轮开头的 0x00 delta 已足够。
    }
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes()); // format 0
    bytes.extend_from_slice(&1u16.to_be_bytes()); // one MTrk
    bytes.extend_from_slice(&960u16.to_be_bytes());
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

fn open(project: yeban_model::YebanProjectV1) -> UndoPort {
    let session =
        UndoSession::open("<判据:T-FIX-2005387>", "yeban-app", project, 1).expect("打开会话");
    UndoPort::new(session)
}

#[test]
fn a_single_mtrk_with_two_channels_splits_into_two_tracks_named_by_channel() {
    let project = yeban_model::samples::filled_project();
    let before_tracks = project.tracks.len();
    let before_target_name = project
        .tracks
        .values()
        .find(|track| {
            track.clips.values().any(|placement| {
                matches!(
                    project.clip_pool[&placement.clip_id].content,
                    ClipContent::Midi { .. }
                )
            })
        })
        .expect("样本工程有 MIDI 目标轨")
        .name
        .clone();
    let port = open(project);
    let report = import_midi_bytes(&port, &smf(&[0, 1]), &MidiImportOptions::default(), 10)
        .expect("多通道单 MTrk 必须能导入");

    assert_eq!(report.notes, 2, "两颗音符都必须进来");
    let after = port.project();
    assert_eq!(
        after.tracks.len(),
        before_tracks + 1,
        "两个通道只许多一条轨"
    );

    let mut channels: Vec<(u8, String)> = after
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values())
        .filter_map(|note| note.channel.map(|channel| (channel, note.id)))
        .filter_map(|(channel, id)| {
            after
                .tracks
                .values()
                .find(|track| {
                    track.clips.values().any(|placement| {
                        after.clip_pool[&placement.clip_id]
                            .content
                            .notes()
                            .is_some_and(|notes| notes.contains_key(&id))
                    })
                })
                .map(|track| (channel, track.name.clone()))
        })
        .collect();
    channels.sort_by_key(|(channel, _)| *channel);
    channels.dedup();
    assert_eq!(channels.len(), 2, "通道 0/1 必须落在两条不同名的轨");
    assert!(
        channels
            .iter()
            .any(|(channel, name)| *channel == 0 && name.contains("Channel 1")),
        "首通道目标轨名必须带 Channel 1: {channels:?}"
    );
    assert!(
        channels
            .iter()
            .any(|(channel, name)| *channel == 1 && name.contains("Channel 2")),
        "第二通道新轨名必须带 Channel 2: {channels:?}"
    );
    assert!(
        channels
            .iter()
            .any(|(_, name)| name.starts_with(&before_target_name)),
        "首通道目标轨名应基于既有目标名，不能空降: {channels:?}"
    );
}

#[test]
fn a_single_channel_mtrk_does_not_split_or_rename() {
    let project = yeban_model::samples::filled_project();
    let before_tracks = project.tracks.len();
    let before_names: Vec<String> = project.tracks.values().map(|t| t.name.clone()).collect();
    let port = open(project);
    let report = import_midi_bytes(&port, &smf(&[0]), &MidiImportOptions::default(), 10)
        .expect("单通道必须能导入");
    assert_eq!(report.notes, 1);
    let after = port.project();
    assert_eq!(after.tracks.len(), before_tracks, "单通道不得新建轨");
    assert_eq!(
        after
            .tracks
            .values()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>(),
        before_names,
        "单通道不得改任何轨名"
    );
    let imported = after
        .clip_pool
        .get(&report.clip_id)
        .and_then(|entry| entry.content.notes())
        .expect("目标片段");
    assert_eq!(imported.len(), 5, "原有 4 颗 + 导入 1 颗");
}
