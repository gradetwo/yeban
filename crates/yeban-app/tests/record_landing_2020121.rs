//! T-FIX-2020121（审计 R1883-3 F1/F2/F3）：多轨录音编组三条预检。
//!
//! - F1：`armed_track_ids` 读工程保存的待录集合（TUI 起录与 GUI 同口径）。
//! - F2：punch 替换撞挂 take 组的旧摆放，落地前预检点名拒绝。
//! - F3：落点含冻结轨，落地前预检点名拒绝，整批不提交。

use std::path::PathBuf;

use yeban_app::record_landing::{
    RecordLandingError, RecordTarget, armed_track_ids, land_recording_at,
};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, TakeGroup, TrackKind};
use yeban_model::samples::filled_project;
use yeban_model::{AssetHash, EntityId, YebanProjectV1};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

const NOW: u64 = 1_760_000_000_000;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-2020121-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }

    fn wav(&self) -> PathBuf {
        let path = self.0.join("take.wav");
        let pcm = vec![0_i16; 48_000];
        write_plain_wav(
            &path,
            &PcmFormat::integer(1, 48_000, 16),
            &PcmBuffer::Int16(pcm),
        )
        .expect("写夹具 WAV");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn audio_tracks(project: &YebanProjectV1) -> Vec<EntityId> {
    project
        .tracks
        .iter()
        .filter(|(id, track)| **id != project.master_bus_track_id && track.kind == TrackKind::Audio)
        .map(|(id, _)| *id)
        .collect()
}

fn blank_project() -> YebanProjectV1 {
    let mut project = filled_project();
    for track in project.tracks.values_mut() {
        track.clips.clear();
        track.armed = None;
        track.frozen = None;
    }
    project.assets.clear();
    project.clip_pool.clear();
    project.take_groups.clear();
    project.transport.punch_in_tick = None;
    project.transport.punch_out_tick = None;
    project
}

fn port_for(project: &YebanProjectV1) -> UndoPort {
    UndoPort::new(
        UndoSession::open("<2020121>", "yeban-app", project.clone(), NOW).expect("打开会话"),
    )
}

fn seed_clip(
    project: &mut YebanProjectV1,
    track: EntityId,
    start_tick: u64,
) -> (EntityId, EntityId) {
    let clip = EntityId::new();
    let placement = EntityId::new();
    project.clip_pool.insert(
        clip,
        yeban_model::project::ClipPoolEntry {
            id: clip,
            name: "old take".to_owned(),
            content: ClipContent::Audio {
                asset: AssetHash::of_bytes(b"old-take-2020121"),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    );
    project.tracks.get_mut(&track).expect("音轨").clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick,
            duration_ticks: 3840,
            ..ClipPlacement::default()
        },
    );
    (clip, placement)
}

/// F1：待录集合只收已 Arm 的音频轨（主总线与未 Arm 轨不入集）。
#[test]
fn armed_track_ids_reads_saved_arm_set() {
    let mut project = blank_project();
    let audio = audio_tracks(&project);
    assert!(!audio.is_empty(), "filled_project 必须含音频轨");
    assert!(armed_track_ids(&project).is_empty(), "未 Arm 时集合为空");
    project.tracks.get_mut(&audio[0]).expect("音轨").armed = Some(true);
    assert_eq!(armed_track_ids(&project), vec![audio[0]]);
}

/// F3：冻结落点预检点名拒绝，工程一位不动。
#[test]
fn frozen_target_landing_refused_by_name() {
    let scratch = Scratch::new("frozen");
    let mut project = blank_project();
    let track = audio_tracks(&project)[0];
    project.tracks.get_mut(&track).expect("音轨").frozen = Some(true);
    let port = port_for(&project);
    let error = land_recording_at(&port, &scratch.wav(), NOW, 0, RecordTarget::Track(track))
        .expect_err("冻结落点必须响亮拒绝");
    let RecordLandingError::FrozenTargetTracks { tracks } = &error else {
        panic!("必须是 FrozenTargetTracks，实得 {error:?}");
    };
    assert_eq!(tracks, &vec![track], "必须点名冻结轨");
    assert!(
        port.project().tracks[&track].clips.is_empty(),
        "拒绝后片段未入工程"
    );
}

/// F2：punch 覆盖挂 take 组的旧摆放，预检点名拒绝，旧摆放与组原样保留。
#[test]
fn punch_over_take_group_placement_refused_by_name() {
    let scratch = Scratch::new("punch-group");
    let mut project = blank_project();
    let track = audio_tracks(&project)[0];
    let (clip, placement) = seed_clip(&mut project, track, 0);
    project.take_groups.insert(
        placement,
        TakeGroup {
            id: placement,
            takes: vec![clip],
            active_take: 0,
            comp_regions: Vec::new(),
        },
    );
    // 录音 48000 帧 @48k、工程缺省速度下覆盖 [0, 3840) 足够；
    // punch 区间取 [960, 1920)，落在旧摆放与录音覆盖之内。
    project.transport.punch_in_tick = Some(960);
    project.transport.punch_out_tick = Some(1920);
    let port = port_for(&project);
    let error = land_recording_at(&port, &scratch.wav(), NOW, 0, RecordTarget::Track(track))
        .expect_err("punch 撞挂组摆放必须响亮拒绝");
    let RecordLandingError::PunchTakeGroupBlocks {
        track: named_track,
        placement: named_placement,
    } = &error
    else {
        panic!("必须是 PunchTakeGroupBlocks，实得 {error:?}");
    };
    assert_eq!(*named_track, track);
    assert_eq!(*named_placement, placement, "必须点名挡路的挂组摆放");
    let after = port.project();
    assert_eq!(after.tracks[&track].clips.len(), 1, "旧摆放原样保留");
    assert!(
        after.take_groups.contains_key(&placement),
        "take 组原样保留"
    );
}
