//! T-FIX-2016742：普通（非重叠）录音落盘不得撞 `SetAsset` mismatch。
//!
//! 根因：`plan_audio_import`（T-FIX-2015987）已在 plan.ops 里带一条
//! `Op::SetAsset`，录音落点又按同一旧状态插入第二条，同批两条
//! `old_asset: None`，第二条 post-condition 必拒，空白工程录音进不了工程。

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

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-2016742-{tag}-{}-{}",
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

/// 空白工程形态：无摆放、无资产索引、无片段池条目。
fn blank_project() -> (YebanProjectV1, EntityId) {
    let mut project = filled_project();
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    project.assets.clear();
    project.clip_pool.clear();
    let track = audio_track(&project);
    (project, track)
}

fn port_for(project: &YebanProjectV1) -> UndoPort {
    UndoPort::new(
        UndoSession::open("<2016742>", "yeban-app", project.clone(), NOW).expect("打开会话"),
    )
}

/// ① 空白工程普通录音正常落盘进工程；保存（序列化）后重开 clip 仍在，
/// 资产索引恰一条且许可为 user-recorded。
#[test]
fn blank_project_recording_lands_and_survives_reopen() {
    let scratch = Scratch::new("blank");
    let (project, track) = blank_project();
    let port = port_for(&project);
    let landed = land_recording_at(&port, &scratch.wav(), NOW, 0, RecordTarget::Track(track))
        .expect("空白工程普通录音必须落盘进工程");
    assert!(landed.committed, "必须真提交");
    let placed = landed.placement.expect("必须有摆放");
    assert_eq!(placed.track_id, track);

    let after = port.project();
    assert_eq!(after.tracks[&track].clips.len(), 1, "Audio 轨上恰一条 clip");
    assert!(
        after.tracks[&track]
            .clips
            .contains_key(&placed.placement.id)
    );
    assert_eq!(after.assets.len(), 1, "资产索引恰一条");
    let asset = after.assets.get(&landed.asset).expect("资产索引必须登记");
    assert_eq!(asset.license, "user-recorded");
    assert_eq!(asset.byte_len, landed.asset_bytes as u64);

    // 保存后重开：工程文档序列化往返，clip 与资产索引仍在。
    let saved = serde_json::to_string(&after).expect("保存序列化");
    let reopened: YebanProjectV1 = serde_json::from_str(&saved).expect("重开反序列化");
    assert_eq!(reopened.tracks[&track].clips.len(), 1, "重开后 clip 仍在");
    assert!(
        reopened.assets.contains_key(&landed.asset),
        "重开后资产索引仍在"
    );
}

/// ② 回归：已有片段时重叠录音仍响亮拒绝（T-FIX-2013915 行为不变）。
#[test]
fn overlapping_recording_still_rejected() {
    let scratch = Scratch::new("overlap");
    let (mut project, track) = blank_project();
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
            start_tick: 0,
            duration_ticks: 3840,
            ..ClipPlacement::default()
        },
    );
    let port = port_for(&project);
    let error = land_recording_at(&port, &scratch.wav(), NOW, 960, RecordTarget::Track(track))
        .expect_err("重叠必须响亮拒绝");
    let RecordLandingError::OverlappingPlacements { conflicts, .. } = &error else {
        panic!("必须是 OverlappingPlacements，实得 {error:?}");
    };
    assert_eq!(conflicts, &vec![placement], "必须列出冲突摆放 id");
    assert_eq!(
        port.project().tracks[&track].clips.len(),
        1,
        "拒绝后被拒绝 take 未入工程"
    );
}
