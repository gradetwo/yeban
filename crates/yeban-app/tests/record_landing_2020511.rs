//! T-FIX-2020511（ISS-MY9YH7OS-719468）：多轨 arm 录音逐轨落轨披露。
//!
//! - 一轨冲突只拒该轨，合法空轨照常落，被拒轨逐项披露（轨名/原因/WAV）。
//! - 全部轨被拒时错误逐轨列明，不给单数泛化提示。
//! - 分轨计划路径（land_multitrack_recording_plans_at）同口径。

use std::path::PathBuf;

use yeban_app::record_landing::{
    RecordLandingError, RecordTarget, land_multitrack_recording_plans_at, land_recording_at,
    plan_recording, rejected_disclosure,
};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, TrackKind};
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
            "yeban-2020511-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }

    fn wav(&self, name: &str, sample: i16) -> PathBuf {
        let path = self.0.join(name);
        let pcm = vec![sample; 48_000];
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
    // filled_project 只有一条音频轨，克隆一条作第二条待录轨。
    let first = audio_tracks(&project)[0];
    let mut second = project.tracks[&first].clone();
    second.id = EntityId::new();
    second.name = "第二音频轨".to_owned();
    second.clips.clear();
    let second_id = second.id;
    project.tracks.insert(second_id, second);
    if !project.track_order.is_empty() {
        project.track_order.push(second_id);
    }
    project
}

fn port_for(project: &YebanProjectV1) -> UndoPort {
    UndoPort::new(
        UndoSession::open("<2020511>", "yeban-app", project.clone(), NOW).expect("打开会话"),
    )
}

fn seed_clip(project: &mut YebanProjectV1, track: EntityId, start_tick: u64) {
    let clip = EntityId::new();
    let placement = EntityId::new();
    project.clip_pool.insert(
        clip,
        yeban_model::project::ClipPoolEntry {
            id: clip,
            name: "old take".to_owned(),
            content: ClipContent::Audio {
                asset: AssetHash::of_bytes(b"old-take-2020511"),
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
}

/// 一轨冲突、另一轨为空：空轨落轨，冲突轨逐项披露。
#[test]
fn conflicting_track_does_not_block_empty_track() {
    let scratch = Scratch::new("partial");
    let mut project = blank_project();
    let audio = audio_tracks(&project);
    assert!(audio.len() >= 2, "filled_project 必须含至少两条音频轨");
    let (conflict, empty) = (audio[0], audio[1]);
    seed_clip(&mut project, conflict, 0);
    let conflict_name = project.tracks[&conflict].name.clone();
    let port = port_for(&project);
    let landed = land_recording_at(
        &port,
        &scratch.wav("take.wav", 0),
        NOW,
        0,
        RecordTarget::Tracks(vec![conflict, empty]),
    )
    .expect("合法空轨必须照常落轨");
    assert_eq!(landed.placements.len(), 1, "只落合法轨");
    assert_eq!(landed.placements[0].track_id, empty);
    assert_eq!(landed.rejected.len(), 1, "冲突轨逐项披露");
    assert_eq!(landed.rejected[0].track_id, conflict);
    assert_eq!(landed.rejected[0].track_name, conflict_name);
    let disclosure = rejected_disclosure(&landed.rejected);
    assert!(
        disclosure.contains(&conflict_name),
        "披露点名轨：{disclosure}"
    );
    assert!(
        disclosure.contains("take.wav"),
        "披露含 WAV 路径：{disclosure}"
    );
    let after = port.project();
    assert_eq!(after.tracks[&empty].clips.len(), 1, "空轨已落 placement");
    assert_eq!(after.tracks[&conflict].clips.len(), 1, "冲突轨只有旧摆放");
}

/// 两轨都冲突：错误逐轨列明两条轨名与 WAV。
#[test]
fn all_tracks_rejected_lists_each_track() {
    let scratch = Scratch::new("all-rejected");
    let mut project = blank_project();
    let audio = audio_tracks(&project);
    assert!(audio.len() >= 2, "filled_project 必须含至少两条音频轨");
    let (a, b) = (audio[0], audio[1]);
    seed_clip(&mut project, a, 0);
    seed_clip(&mut project, b, 0);
    let (name_a, name_b) = (
        project.tracks[&a].name.clone(),
        project.tracks[&b].name.clone(),
    );
    let port = port_for(&project);
    let error = land_recording_at(
        &port,
        &scratch.wav("take.wav", 0),
        NOW,
        0,
        RecordTarget::Tracks(vec![a, b]),
    )
    .expect_err("全部冲突必须响亮拒绝");
    let RecordLandingError::AllTracksRejected { rejected } = &error else {
        panic!("必须是 AllTracksRejected，实得 {error:?}");
    };
    assert_eq!(rejected.len(), 2, "逐轨两条");
    let text = error.to_string();
    assert!(
        text.contains(&name_a) && text.contains(&name_b),
        "逐轨点名：{text}"
    );
    assert!(text.contains("take.wav"), "含 WAV 路径：{text}");
}

/// 分轨计划路径：一轨冲突不连坐另一轨。
#[test]
fn multitrack_plans_land_per_track() {
    let scratch = Scratch::new("multitrack");
    let mut project = blank_project();
    let audio = audio_tracks(&project);
    assert!(audio.len() >= 2, "filled_project 必须含至少两条音频轨");
    let (conflict, empty) = (audio[0], audio[1]);
    seed_clip(&mut project, conflict, 0);
    let port = port_for(&project);
    let plan_a = plan_recording(&scratch.wav("a.wav", 0), &project).expect("规划 a");
    let plan_b = plan_recording(&scratch.wav("b.wav", 100), &project).expect("规划 b");
    let landed = land_multitrack_recording_plans_at(
        &port,
        vec![(conflict, plan_a), (empty, plan_b)],
        NOW,
        0,
    )
    .expect("合法空轨必须照常落轨");
    assert_eq!(landed.placements.len(), 1);
    assert_eq!(landed.placements[0].track_id, empty);
    assert_eq!(landed.rejected.len(), 1);
    assert_eq!(landed.rejected[0].track_id, conflict);
    assert!(
        landed.rejected[0].path.ends_with("a.wav"),
        "被拒披露含该轨 WAV：{:?}",
        landed.rejected[0].path
    );
    let after = port.project();
    assert_eq!(after.tracks[&empty].clips.len(), 1, "空轨已落 placement");
    assert_eq!(after.tracks[&conflict].clips.len(), 1, "冲突轨只有旧摆放");
}
