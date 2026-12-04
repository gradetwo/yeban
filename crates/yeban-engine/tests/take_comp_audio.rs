//! 多 take / comping 的**实时排程**判据（T-FIX-637）。
//!
//! 读数是 `mix_into` 写进左右暂存的样本值：两条候选 take 用不同常量 PCM
//! （take A = 0.5、take B = 0.25）⇒ "哪条 take 在响" 可以直接从样本值读出，
//! 不需要任何间接指标。
//!
//! | 判据 | 钉住什么 |
//! | :--- | :--- |
//! | [`switching_the_active_take_changes_rendered_samples`] | 切激活 take ⇒ 同一帧位置的样本从 0.5 变成 0.25 |
//! | [`comp_region_plays_only_the_selected_take_inside_its_range`] | comp 区间内 0.25、区间外回到激活 take 的 0.5；**未选中的 take 在区间外一个样本都不出** |
//! | [`placement_outside_its_span_is_silent`] | 摆放之外静音（take 组不会把声音漏到摆放外） |
//!
//! 口径：引擎逐轨暂存是**单声道、声相之前**；本夹具 pan = 0、轨音量 0 dB，
//! 单声道常量 PCM 于是原值写进左右两路（不提声相）。

use std::str::FromStr;
use std::sync::Arc;

use yeban_engine::audio_clip::{AudioPcm, mix_into, project_audio_clips};
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, CompRegion, EntityId, LoopConfig, Op,
    TakeGroup, TrackKind, TrackV3, YebanProjectV1,
};

fn id(index: u128) -> EntityId {
    EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
}

/// 120 BPM / 960 PPQ / 48 kHz ⇒ 每 tick 25 帧；摆放 3840 tick = 96000 帧。
const DURATION_TICKS: u64 = 3_840;
const FRAMES: usize = 96_000;

const TAKE_A_SAMPLE: f32 = 0.5;
const TAKE_B_SAMPLE: f32 = 0.25;

struct Fixture {
    project: YebanProjectV1,
    track: EntityId,
    take_a: EntityId,
    take_b: EntityId,
    placement: EntityId,
    asset_a: AssetHash,
    asset_b: AssetHash,
}

fn audio_clip(clip: EntityId, name: &str, asset: AssetHash) -> ClipPoolEntry {
    ClipPoolEntry {
        id: clip,
        name: name.to_owned(),
        content: ClipContent::Audio {
            asset,
            gain_db: 0.0,
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
        },
    }
}

fn fixture() -> Fixture {
    let master = id(1);
    let track = id(2);
    let take_a = id(10);
    let take_b = id(11);
    let placement = id(50);
    let asset_a = AssetHash::of_bytes(b"take-a-asset");
    let asset_b = AssetHash::of_bytes(b"take-b-asset");

    let mut project = YebanProjectV1 {
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "Vox".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        },
    );
    project
        .clip_pool
        .insert(take_a, audio_clip(take_a, "Take 1", asset_a.clone()));
    project
        .clip_pool
        .insert(take_b, audio_clip(take_b, "Take 2", asset_b.clone()));
    Op::AddClipPlacement {
        track_id: track,
        placement: ClipPlacement {
            id: placement,
            clip_id: take_a,
            start_tick: 0,
            duration_ticks: DURATION_TICKS,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    }
    .apply(&mut project)
    .expect("fixture placement");
    for node in [master, track] {
        Op::AddRoutingNode { node }
            .apply(&mut project)
            .expect("routing node");
    }

    Fixture {
        project,
        track,
        take_a,
        take_b,
        placement,
        asset_a,
        asset_b,
    }
}

fn set_group(fixture: &mut Fixture, active: u32, comp: Vec<CompRegion>) {
    let old = fixture.project.take_groups.get(&fixture.placement).cloned();
    let group = TakeGroup {
        id: fixture.placement,
        takes: vec![fixture.take_a, fixture.take_b],
        active_take: active,
        comp_regions: comp,
    };
    let old_clip_id = fixture.project.tracks[&fixture.track].clips[&fixture.placement].clip_id;
    let new_clip_id = group.active_clip().expect("group has an active take");
    Op::SetClipTakes {
        track_id: fixture.track,
        placement_id: fixture.placement,
        old_clip_id,
        new_clip_id,
        old_group: old,
        new_group: Some(group),
    }
    .apply(&mut fixture.project)
    .expect("SetClipTakes applies");
}

fn mono_pcm(value: f32) -> AudioPcm {
    let samples: Arc<[f32]> = Arc::from(vec![value; FRAMES].into_boxed_slice());
    AudioPcm::new(samples, 1, 48_000).expect("mono constant pcm")
}

/// 排程 + 注入两条 take 的 PCM 后，读第 `frame` 帧的左声道值。
fn sample_at(fixture: &Fixture, frame: u64) -> f32 {
    let mut schedules = project_audio_clips(&fixture.project);
    let schedule = schedules
        .get_mut(&fixture.track)
        .expect("audio track must have a schedule");
    schedule.attach_pcm(&fixture.asset_a, &Arc::new(mono_pcm(TAKE_A_SAMPLE)));
    schedule.attach_pcm(&fixture.asset_b, &Arc::new(mono_pcm(TAKE_B_SAMPLE)));
    let mut left = vec![0.0f32; 1];
    let mut right = vec![0.0f32; 1];
    mix_into(schedule, frame, &mut left, &mut right);
    assert_eq!(left[0], right[0], "单声道源左右同值");
    left[0]
}

#[test]
fn switching_the_active_take_changes_rendered_samples() {
    let mut fixture = fixture();
    set_group(&mut fixture, 0, Vec::new());
    assert_eq!(sample_at(&fixture, 12_000), TAKE_A_SAMPLE, "激活 take A");

    let before = fixture.project.take_groups[&fixture.placement].clone();
    let group = TakeGroup {
        id: fixture.placement,
        takes: vec![fixture.take_a, fixture.take_b],
        active_take: 1,
        comp_regions: Vec::new(),
    };
    Op::SetClipTakes {
        track_id: fixture.track,
        placement_id: fixture.placement,
        old_clip_id: fixture.take_a,
        new_clip_id: fixture.take_b,
        old_group: Some(before),
        new_group: Some(group),
    }
    .apply(&mut fixture.project)
    .expect("switch active take");

    assert_eq!(
        sample_at(&fixture, 12_000),
        TAKE_B_SAMPLE,
        "切到 take B 后同一帧的样本随之变化"
    );
}

#[test]
fn comp_region_plays_only_the_selected_take_inside_its_range() {
    let mut fixture = fixture();
    // tick 960..1920 = 帧 24000..48000。
    set_group(
        &mut fixture,
        0,
        vec![CompRegion {
            start_tick: 960,
            end_tick: 1_920,
            take: 1,
        }],
    );
    assert_eq!(sample_at(&fixture, 0), TAKE_A_SAMPLE, "区间前：激活 take A");
    assert_eq!(
        sample_at(&fixture, 24_000),
        TAKE_B_SAMPLE,
        "区间起点：comp 指定的 take B"
    );
    assert_eq!(sample_at(&fixture, 47_999), TAKE_B_SAMPLE, "区间内末帧");
    assert_eq!(
        sample_at(&fixture, 48_000),
        TAKE_A_SAMPLE,
        "区间终点：回到激活 take A（未选中的 take B 在区间外不出声）"
    );
}

#[test]
fn placement_outside_its_span_is_silent() {
    let mut fixture = fixture();
    set_group(
        &mut fixture,
        0,
        vec![CompRegion {
            start_tick: 0,
            end_tick: 1_920,
            take: 1,
        }],
    );
    // 摆放终点 = 3840 tick = 帧 96000 ⇒ 该帧及其后必须静音。
    assert_eq!(sample_at(&fixture, 96_000), 0.0, "摆放之后静音");
    assert_eq!(sample_at(&fixture, 200_000), 0.0, "远在摆放之后仍静音");
}
