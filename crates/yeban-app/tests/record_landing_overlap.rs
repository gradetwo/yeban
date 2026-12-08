//! T-FIX-839 / ISS-MWXSGWJN-E4FE32：同轨重叠重录必须**响亮拒绝**，
//! ⛔ 不再静默新增同时段摆放（两条素材一起响）。
//!
//! 为什么走"拒绝"而不是"替换"：现有模型 Op 只能整条移除 / 改长度 / 平移起点，
//! 无法把旧 take 的**头部**按任意 tick 从素材里裁掉 —— `SetClipPlacementOffset`
//! 只给 ±100 ms 的相位偏移，不是内容裁剪；平移起点会让旧素材从头重播，
//! 听到的不是"被覆盖后剩下的尾巴"。故按任务单给的替代口径拒绝并列出冲突 id。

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
/// 1 秒 48 kHz 单声道 ⇒ 120 BPM / PPQ 960 下约一小节（3840 tick）。
const NEW_START: u64 = 960;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-839-{tag}-{}-{}",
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

fn audio_track(project: &YebanProjectV1) -> EntityId {
    project
        .tracks
        .iter()
        .find(|(id, track)| **id != project.master_bus_track_id && track.kind == TrackKind::Audio)
        .map(|(id, _)| *id)
        .expect("filled_project 必须含一条音频轨")
}

/// 工程夹具：清空全部摆放，再在音频轨放一条指定区间的旧 take。
fn project_with_old_placement(
    old_start: u64,
    old_duration: u64,
) -> (YebanProjectV1, EntityId, EntityId) {
    let mut project = filled_project();
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let track = audio_track(&project);
    let clip = EntityId::new();
    let placement = EntityId::new();
    project.clip_pool.insert(
        clip,
        yeban_model::project::ClipPoolEntry {
            id: clip,
            name: "old take".to_owned(),
            content: ClipContent::Audio {
                asset: AssetHash::of_bytes(b"old-take"),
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
            start_tick: old_start,
            duration_ticks: old_duration,
            ..ClipPlacement::default()
        },
    );
    (project, track, placement)
}

fn port_for(project: &YebanProjectV1) -> UndoPort {
    UndoPort::new(
        UndoSession::open("<overlap>", "yeban-app", project.clone(), NOW).expect("打开会话"),
    )
}

fn expect_conflict(old_start: u64, old_duration: u64, tag: &str) -> EntityId {
    let scratch = Scratch::new(tag);
    let (project, track, old_placement) = project_with_old_placement(old_start, old_duration);
    let port = port_for(&project);
    let error = land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        NEW_START,
        RecordTarget::Track(track),
    )
    .expect_err("重叠必须响亮拒绝");
    let RecordLandingError::OverlappingPlacements { conflicts, .. } = &error else {
        panic!("必须是 OverlappingPlacements，实得 {error:?}");
    };
    assert_eq!(conflicts, &vec![old_placement], "必须列出冲突摆放 id");
    assert!(
        error
            .to_string()
            .contains(&old_placement.to_canonical_string()),
        "错误文案必须逐字带冲突 id: {error}"
    );
    // ⭐ T-FIX-2013915：用户可见细节必须点名目标轨／tick 区间／冲突个数与身份，
    // ⛔ 不能只有 Display 的技术行。
    let detail = error
        .overlap_user_detail(Some("Bass"))
        .expect("重叠错误必须给用户可见细节");
    assert!(detail.contains("与已有片段重叠"), "细节:{detail}");
    assert!(
        detail.contains("Bass"),
        "必须点名目标轨（标签优先）:{detail}"
    );
    assert!(
        detail.contains(&format!("[{NEW_START}, ")),
        "必须给 tick 区间（起点 {NEW_START}）:{detail}"
    );
    assert!(detail.contains("1 个"), "必须给冲突数量:{detail}");
    assert!(
        detail.contains(&old_placement.to_canonical_string()),
        "必须给冲突身份:{detail}"
    );
    let fallback = error.overlap_user_detail(None).expect("无标签也要给细节");
    assert!(
        fallback.contains("目标音频轨「") && !fallback.contains("Bass"),
        "无标签时退回轨 id:{fallback}"
    );
    assert!(
        port.project().tracks[&track].clips.len() == 1,
        "拒绝后工程一位不动（旧摆放仍在）"
    );
    old_placement
}

/// ① 同起点全重叠。
#[test]
fn full_overlap_is_rejected_with_conflict_id() {
    expect_conflict(NEW_START, 3840, "full");
}

/// ② 左部分重叠：旧 take 起点早于新 take，跨过新起点。
#[test]
fn left_partial_overlap_is_rejected_with_conflict_id() {
    expect_conflict(0, 2_000, "left");
}

/// ③ 右部分重叠：旧 take 起点落在新 take 区间内并延伸出去。
#[test]
fn right_partial_overlap_is_rejected_with_conflict_id() {
    expect_conflict(3_000, 8_000, "right");
}

/// ④ 不重叠照常落地；旧摆放保留，新增一条（两份同时段互不冲突）。
#[test]
fn non_overlapping_take_still_lands() {
    let scratch = Scratch::new("none");
    let (project, track, old_placement) = project_with_old_placement(10_000, 4_000);
    let port = port_for(&project);
    let landed = land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        NEW_START,
        RecordTarget::Track(track),
    )
    .expect("不重叠必须照常落地");
    assert_eq!(
        landed.placement.expect("必须落地").placement.start_tick,
        NEW_START
    );
    let clips = &port.project().tracks[&track].clips;
    assert_eq!(clips.len(), 2, "旧摆放保留 + 新摆放落地");
    assert!(clips.contains_key(&old_placement));
}

/// ⑤ 静音旧摆放不发声 ⇒ 不算冲突，照常落地。
#[test]
fn muted_old_placement_does_not_conflict() {
    let scratch = Scratch::new("muted");
    let (mut project, track, old_placement) = project_with_old_placement(NEW_START, 3840);
    project
        .tracks
        .get_mut(&track)
        .expect("音轨")
        .clips
        .get_mut(&old_placement)
        .expect("旧摆放")
        .muted = true;
    let port = port_for(&project);
    land_recording_at(
        &port,
        &scratch.wav(),
        NOW,
        NEW_START,
        RecordTarget::Track(track),
    )
    .expect("静音旧摆放不发声，不算冲突");
}
