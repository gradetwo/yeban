//! T-FIX-840：punch 区间内落地 —— 区间外音频不落摆放，区间内旧摆放整条替换（一步撤销）。
//! 未设区间时整段录音口径不变。

use std::path::PathBuf;

use yeban_app::record_landing::{RecordLandingError, RecordTarget, land_recording_at};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, TrackKind};
use yeban_model::samples::filled_project;
use yeban_model::{AssetHash, EntityId, YebanProjectV1};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

const NOW: u64 = 1_760_000_000_000;
const REC_START: u64 = 960;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-840-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("临时目录");
        Self(dir)
    }
    fn wav(&self) -> PathBuf {
        self.wav_frames(48_000)
    }

    fn wav_frames(&self, frames: usize) -> PathBuf {
        let path = self.0.join("take.wav");
        write_plain_wav(
            &path,
            &PcmFormat::integer(1, 48_000, 16),
            &PcmBuffer::Int16(vec![0_i16; frames]),
        )
        .expect("写 WAV");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn project() -> (YebanProjectV1, EntityId) {
    let mut project = filled_project();
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let track = project
        .tracks
        .iter()
        .find(|(id, t)| **id != project.master_bus_track_id && t.kind == TrackKind::Audio)
        .map(|(id, _)| *id)
        .expect("音频轨");
    (project, track)
}

fn port_for(project: &YebanProjectV1) -> UndoPort {
    UndoPort::new(
        UndoSession::open("<punch-landing>", "yeban-app", project.clone(), NOW).expect("会话"),
    )
}

fn add_old(project: &mut YebanProjectV1, track: EntityId, start: u64, duration: u64) -> EntityId {
    let clip = EntityId::new();
    let placement = EntityId::new();
    project.clip_pool.insert(
        clip,
        yeban_model::project::ClipPoolEntry {
            id: clip,
            name: "old".to_owned(),
            content: ClipContent::Audio {
                asset: AssetHash::of_bytes(b"old"),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );
    project.tracks.get_mut(&track).expect("音轨").clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: start,
            duration_ticks: duration,
            ..ClipPlacement::default()
        },
    );
    placement
}

#[test]
fn interval_inside_recording_lands_only_that_interval() {
    let scratch = Scratch::new("inside");
    let (mut project, track) = project();
    project.transport.punch_in_tick = Some(1_920);
    project.transport.punch_out_tick = Some(2_880);
    let expected_skip =
        yeban_model::time_math::ticks_to_frames(960, project.bpm, yeban_model::ids::PPQ, 48_000)
            .expect("换算必须有解");
    let port = port_for(&project);
    let landed = land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        REC_START,
        RecordTarget::Track(track),
    )
    .expect("区间内必须落地");
    let placed = landed.placement.expect("摆放").placement;
    assert_eq!(placed.start_tick, 1_920);
    assert_eq!(placed.duration_ticks, 960);
    assert_eq!(
        placed.source_start_samples,
        Some(expected_skip),
        "跳过区间外对应的帧数"
    );
}

#[test]
fn punch_interval_outside_recording_is_rejected() {
    let scratch = Scratch::new("outside");
    let (mut project, track) = project();
    project.transport.punch_in_tick = Some(0);
    project.transport.punch_out_tick = Some(960);
    let port = port_for(&project);
    let error = land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        REC_START,
        RecordTarget::Track(track),
    )
    .expect_err("区间外必须拒绝");
    assert!(matches!(error, RecordLandingError::PunchNotCovered { .. }));
}

#[test]
fn no_punch_interval_falls_back_to_whole_recording() {
    let scratch = Scratch::new("fallback");
    let (project, track) = project();
    let port = port_for(&project);
    let landed = land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        REC_START,
        RecordTarget::Track(track),
    )
    .expect("未设区间照常落地");
    let placed = landed.placement.expect("摆放").placement;
    assert_eq!(placed.start_tick, REC_START, "起点仍是起录 tick");
    assert_eq!(placed.source_start_samples, None);
}

#[test]
fn fully_contained_old_placement_is_replaced_in_one_undo_step() {
    let scratch = Scratch::new("replace");
    let (mut project, track) = project();
    project.transport.punch_in_tick = Some(1_920);
    project.transport.punch_out_tick = Some(2_880);
    let old = add_old(&mut project, track, 1_920, 960);
    let port = port_for(&project);
    land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        REC_START,
        RecordTarget::Track(track),
    )
    .expect("整条在区间内的旧摆放应可替换");
    let clips = &port.project().tracks[&track].clips;
    assert!(!clips.contains_key(&old), "旧摆放已被同批移除");
    assert_eq!(clips.len(), 1, "只剩新 take");
    port.perform(yeban_app::undo::UiAction::Undo);
    let clips = &port.project().tracks[&track].clips;
    assert!(clips.contains_key(&old), "一步撤销恢复旧摆放");
}

#[test]
fn partially_overlapping_old_placement_is_rejected_loudly() {
    let scratch = Scratch::new("partial");
    let (mut project, track) = project();
    project.transport.punch_in_tick = Some(1_920);
    project.transport.punch_out_tick = Some(2_880);
    let old = add_old(&mut project, track, 2_400, 3_840);
    let port = port_for(&project);
    let error = land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        REC_START,
        RecordTarget::Track(track),
    )
    .expect_err("部分重叠必须响亮拒绝");
    let RecordLandingError::PunchPartialOverlap { conflicts } = &error else {
        panic!("必须是 PunchPartialOverlap，实得 {error:?}");
    };
    assert_eq!(conflicts, &vec![old]);
}

#[test]
fn punch_source_offset_uses_the_tempo_map() {
    let scratch = Scratch::new("tempo");
    let (mut project, track) = project();
    project.bpm = 120.0;
    project.tempo_map.insert(1_440, 240.0);
    project.transport.punch_in_tick = Some(1_920);
    project.transport.punch_out_tick = Some(2_880);
    let port = port_for(&project);
    let placed = land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        REC_START,
        RecordTarget::Track(track),
    )
    .expect("tempo-mapped punch lands")
    .placement
    .expect("placement")
    .placement;
    // 480 ticks at 120 BPM + 480 ticks at 240 BPM, at 48 kHz.
    assert_eq!(placed.source_start_samples, Some(18_000));
    assert_eq!((placed.start_tick, placed.duration_ticks), (1_920, 960));
}

#[test]
fn rounded_recording_duration_does_not_create_missing_punch_frames() {
    let scratch = Scratch::new("short");
    let (mut project, track) = project();
    project.bpm = 120.0;
    project.transport.punch_in_tick = Some(REC_START);
    project.transport.punch_out_tick = Some(REC_START + 1);
    let port = port_for(&project);
    let before = port.display().commit_count;
    let error = land_recording_at(
        &port,
        &scratch.wav_frames(1),
        NOW,
        REC_START,
        RecordTarget::Track(track),
    )
    .expect_err("one source frame cannot fill one tick of a 120 BPM take");
    assert!(matches!(error, RecordLandingError::PunchNotCovered { .. }));
    assert_eq!(port.display().commit_count, before);
}
