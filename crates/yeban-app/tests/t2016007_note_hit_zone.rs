//! T-FIX-2016007 回归：卷帘音符命中区与视觉尺寸分离——默认缩放下八分音符
//! 命中区 ≥24×16px、十六分音符命中宽补足到 24px、相邻音高不误触、
//! 缩放变化时最小命中宽保持不变；命中区外的空白点仍不命中（框选可起）。

use std::str::FromStr as _;

use yeban_app::bridge::{NOTE_BLOCK_HEIGHT_PX, ViewState};
use yeban_model::ids::EntityId;
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig};

/// 单剪辑三音符工程：A（60，八分音符）、B（61，八分音符，同列相邻音高）、
/// C（62，十六分音符，远处）。默认缩放 30 tick/px 下：
/// A/B：x=32、宽 16；A y=212、B y=198（高音在上）；C：x=160、宽 8、y=184。
fn three_note_view() -> ViewState {
    let mut project = yeban_model::samples::filled_project();
    project.clip_pool.clear();
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let clip_id = EntityId::from_str("01J8ZQ00000000000000000A01").unwrap();
    let mut notes = std::collections::BTreeMap::new();
    for (suffix, pitch, start_tick, duration_ticks) in [
        ("A02", 60u8, 960u64, 480u64),
        ("A03", 61u8, 960u64, 480u64),
        ("A04", 62u8, 4800u64, 240u64),
    ] {
        let id = EntityId::from_str(&format!("01J8ZQ00000000000000000{suffix}")).unwrap();
        notes.insert(
            id,
            MidiNote {
                id,
                start_tick,
                duration_ticks,
                pitch,
                velocity: 100,
                channel: None,
                probability: None,
                ratchet: None,
                micro_timing_ticks: None,
                slide: None,
                pitch_bend_curve: Vec::new(),
                syllable: None,
                phonemes: Vec::new(),
                detune_cents: None,
            },
        );
    }
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "HitZone".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let placement_id = EntityId::from_str("01J8ZQ00000000000000000A05").unwrap();
    let track = project
        .tracks
        .values_mut()
        .next()
        .expect("filled_project 必须有轨道");
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 9600,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    ViewState::from_project(&project).expect("三音符工程必须能投影")
}

fn pitch_of(view: &ViewState, hit: Option<usize>) -> Option<u8> {
    hit.map(|index| view.notes[index].pitch)
}

#[test]
fn note_geometry_matches_default_zoom_assumptions() {
    let view = three_note_view();
    assert_eq!(view.notes.len(), 3);
    let by_pitch = |pitch: u8| {
        view.notes
            .iter()
            .find(|note| note.pitch == pitch)
            .unwrap_or_else(|| panic!("缺音高 {pitch} 的音符"))
    };
    let a = by_pitch(60);
    assert_eq!((a.x, a.width, a.y), (32.0, 16.0, 212.0));
    let b = by_pitch(61);
    assert_eq!((b.x, b.width, b.y), (32.0, 16.0, 198.0));
    let c = by_pitch(62);
    assert_eq!((c.x, c.width, c.y), (160.0, 8.0, 184.0));
}

#[test]
fn eighth_note_hit_zone_is_24_by_16_at_default_zoom() {
    let view = three_note_view();
    // 中心命中。
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 40.0, 217.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(60)
    );
    // 纵向：视觉底下方 3px 仍命中（命中底 y=225，含边界）；4px 处（y=226）落空。
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 40.0, 225.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(60)
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 40.0, 226.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        None
    );
    // 横向：命中左沿 x=28 命中，x=27 落空；右沿 x=52 命中，x=53 落空。
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 28.0, 217.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(60)
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 27.0, 217.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        None
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 52.0, 217.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(60)
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 53.0, 217.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        None
    );
}

#[test]
fn adjacent_pitch_does_not_steal_hit_in_overlap() {
    let view = three_note_view();
    // 两命中矩形在 y 209..211 重叠；y=211 归 A（离 A 视觉 1px、离 B 视觉 3px），
    // y=209 归 B（离 B 视觉 1px、离 A 视觉 3px）；中点 y=210 必须命中其一。
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 40.0, 211.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(60)
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 40.0, 209.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(61)
    );
    assert!(
        view.hit_test_visible(0.0, 2000.0, 40.0, 210.0, NOTE_BLOCK_HEIGHT_PX)
            .is_some(),
        "两命中矩形中点必须命中其一"
    );
    // B 视觉中心命中 B。
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 40.0, 203.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(61)
    );
}

#[test]
fn sixteenth_note_hit_width_grows_to_24() {
    let view = three_note_view();
    // C 视觉 160..168、中心 164；命中 152..176。
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 153.0, 189.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(62)
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 151.0, 189.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        None
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 175.0, 189.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(62)
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 177.0, 189.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        None
    );
}

#[test]
fn min_hit_width_holds_when_zoomed_out() {
    let mut project = yeban_model::samples::filled_project();
    project.clip_pool.clear();
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let clip_id = EntityId::from_str("01J8ZQ00000000000000000B01").unwrap();
    let note_id = EntityId::from_str("01J8ZQ00000000000000000B02").unwrap();
    let mut notes = std::collections::BTreeMap::new();
    notes.insert(
        note_id,
        MidiNote {
            id: note_id,
            start_tick: 960,
            duration_ticks: 480,
            pitch: 60,
            velocity: 100,
            channel: None,
            probability: None,
            ratchet: None,
            micro_timing_ticks: None,
            slide: None,
            pitch_bend_curve: Vec::new(),
            syllable: None,
            phonemes: Vec::new(),
            detune_cents: None,
        },
    );
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "HitZoneZoom".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let placement_id = EntityId::from_str("01J8ZQ00000000000000000B03").unwrap();
    let track = project
        .tracks
        .values_mut()
        .next()
        .expect("filled_project 必须有轨道");
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 9600,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    // 缩小到 60 tick/px：八分音符视觉仅 8px 宽，命中宽仍补足到 24px
    // （视觉 16..24、中心 20，命中 8..32）。
    let view = ViewState::from_project_with_zoom(&project, 60).expect("缩放投影必须成功");
    assert_eq!(view.notes.len(), 1);
    assert_eq!((view.notes[0].x, view.notes[0].width), (16.0, 8.0));
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 9.0, 217.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        Some(60)
    );
    assert_eq!(
        pitch_of(
            &view,
            view.hit_test_visible(0.0, 2000.0, 7.0, 217.0, NOTE_BLOCK_HEIGHT_PX)
        ),
        None
    );
}

#[test]
fn blank_point_still_misses_so_marquee_can_start() {
    let view = three_note_view();
    // 远离一切音符命中区的空白点：框选（marquee）仍可在此起手。
    assert_eq!(
        view.hit_test_visible(0.0, 2000.0, 500.0, 217.0, NOTE_BLOCK_HEIGHT_PX),
        None
    );
    assert_eq!(
        view.hit_test_visible(0.0, 2000.0, 100.0, 100.0, NOTE_BLOCK_HEIGHT_PX),
        None
    );
}
