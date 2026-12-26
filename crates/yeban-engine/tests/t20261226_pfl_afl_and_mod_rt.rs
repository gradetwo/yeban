//! P0-5 PFL/AFL Cue 路由与 P3-1 #7 实时调制路由（LFO / RandomSnh / EnvFollower）端到端测试。

use std::collections::BTreeMap;

use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::meter::meter_channel;
use yeban_engine::mixer::SoloMode;
use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot, retire_channel};
use yeban_model::music::MidiNote;
use yeban_model::project::{
    AutomationTarget, ClipContent, ClipPlacement, ClipPoolEntry, ModRoute, ModSource, ModWaveform,
    TrackKind, TrackV3,
};
use yeban_model::{EntityId, YebanProjectV1};

fn make_tone_project(
    track_a_volume_db: f32,
    track_a_pan: f32,
    track_a_solo: bool,
    track_b_solo: bool,
    mod_routes: Vec<ModRoute>,
) -> (YebanProjectV1, EntityId, EntityId) {
    let mut project = YebanProjectV1::default();
    let master = EntityId::new();
    project.master_bus_track_id = master;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_string(),
            kind: TrackKind::Master,
            ..Default::default()
        },
    );

    let track_a = EntityId::new();
    let track_b = EntityId::new();
    for (id, name, vol, pan, solo, pitch) in [
        (
            track_a,
            "TrackA",
            track_a_volume_db,
            track_a_pan,
            track_a_solo,
            60u8,
        ),
        (track_b, "TrackB", 0.0, 0.0, track_b_solo, 67u8),
    ] {
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut notes = BTreeMap::new();
        notes.insert(
            note_id,
            MidiNote {
                id: note_id,
                pitch,
                velocity: 110,
                start_tick: 0,
                duration_ticks: 960 * 4,
                ..Default::default()
            },
        );
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("{name}-clip"),
                content: ClipContent::Midi { notes },
            },
        );
        let placement_id = EntityId::new();
        let mut track = TrackV3 {
            id,
            name: name.to_string(),
            kind: TrackKind::Midi,
            volume_db: vol,
            pan,
            solo,
            ..Default::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960 * 4,
                ..Default::default()
            },
        );
        project.tracks.insert(id, track);
    }

    project.routing_graph.nodes = vec![track_a, track_b, master];
    project.mod_routes = mod_routes;
    (project, track_a, track_b)
}

fn render_blocks(
    project: &YebanProjectV1,
    solo_mode: SoloMode,
    channels: u16,
    blocks: usize,
) -> Vec<f32> {
    let snap = EngineSnapshot::from_project(project, 1).expect("snapshot");
    let slot = SnapshotSlot::new(snap);
    let (retire_tx, _retire_rx) = retire_channel(4);
    let (mut evt_tx, evt_rx) = event_channel(64);
    let (meter_tx, _meter_rx) = meter_channel(64);
    let mut rt = EngineRuntime::new_boxed(&slot, retire_tx, evt_rx, meter_tx);
    rt.monitor_controls().set_solo_mode(solo_mode);
    let pushed = evt_tx.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);
    assert_eq!(pushed, 1, "play event");

    let ch = channels as usize;
    let mut out = vec![0.0f32; blocks * DEFAULT_BLOCK_FRAMES * ch];
    for b in 0..blocks {
        let start = b * DEFAULT_BLOCK_FRAMES * ch;
        let end = start + DEFAULT_BLOCK_FRAMES * ch;
        rt.process_quantum(&mut out[start..end], channels);
    }
    out
}

fn channel_rms(buf: &[f32], channels: usize, ch_idx: usize) -> f32 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for frame in buf.chunks_exact(channels) {
        let s = f64::from(frame[ch_idx]);
        sum += s * s;
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f64).sqrt() as f32
    }
}

#[test]
fn pfl_keeps_main_full_and_taps_solo_track_prefader_to_cue() {
    let (proj_loud, _, _) = make_tone_project(0.0, 0.0, true, false, vec![]);
    let (proj_quiet, _, _) = make_tone_project(-18.0, 0.0, true, false, vec![]);
    let (proj_no_solo_b, _, _) = make_tone_project(-60.0, 0.0, false, false, vec![]);

    let out_loud = render_blocks(&proj_loud, SoloMode::Pfl, 4, 24);
    let out_quiet = render_blocks(&proj_quiet, SoloMode::Pfl, 4, 24);
    let out_sip = render_blocks(&proj_quiet, SoloMode::Sip, 4, 24);
    let out_main_b = render_blocks(&proj_no_solo_b, SoloMode::Pfl, 4, 24);

    let cue_loud = channel_rms(&out_loud, 4, 2);
    let cue_quiet = channel_rms(&out_quiet, 4, 2);
    assert!(cue_loud > 1e-3, "PFL Cue 必须有声: {cue_loud}");
    assert!(
        (cue_loud - cue_quiet).abs() < cue_loud * 0.05,
        "PFL 推子前监听应不受 -18 dB 推子影响: loud={cue_loud}, quiet={cue_quiet}"
    );

    let main_quiet_pfl = channel_rms(&out_quiet, 4, 0);
    let main_quiet_sip = channel_rms(&out_sip, 4, 0);
    let main_b_only = channel_rms(&out_main_b, 4, 0);
    assert!(
        main_quiet_pfl > main_quiet_sip * 1.1 && main_quiet_pfl > main_b_only * 0.5,
        "PFL 不应静音未独奏轨的主输出: pfl={main_quiet_pfl}, sip={main_quiet_sip}, b_only={main_b_only}"
    );
}

#[test]
fn afl_taps_solo_track_post_fader_and_post_pan_to_cue() {
    let (proj_loud, _, _) = make_tone_project(0.0, -1.0, true, false, vec![]);
    let (proj_quiet, _, _) = make_tone_project(-18.0, -1.0, true, false, vec![]);

    let out_loud = render_blocks(&proj_loud, SoloMode::Afl, 4, 24);
    let out_quiet = render_blocks(&proj_quiet, SoloMode::Afl, 4, 24);

    let cue_loud_l = channel_rms(&out_loud, 4, 2);
    let cue_loud_r = channel_rms(&out_loud, 4, 3);
    let cue_quiet_l = channel_rms(&out_quiet, 4, 2);

    assert!(cue_loud_l > 1e-3, "AFL Cue 左声道必须有声: {cue_loud_l}");
    assert!(
        cue_loud_l > cue_quiet_l * 4.0,
        "AFL 推子后监听必须随 -18 dB 衰减: loud={cue_loud_l}, quiet={cue_quiet_l}"
    );
    assert!(
        cue_loud_r < cue_loud_l * 0.05,
        "AFL 声像后监听在 hard left 下右声道应接近静音: l={cue_loud_l}, r={cue_loud_r}"
    );
}

#[test]
fn rt_mod_routes_lfo_random_and_env_follower_modulate_output() {
    let (base_proj, track_a, track_b) = make_tone_project(-6.0, 0.0, false, false, vec![]);
    let base_out = render_blocks(&base_proj, SoloMode::Sip, 2, 48);
    let base_l = channel_rms(&base_out, 2, 0);
    let base_r = channel_rms(&base_out, 2, 1);

    let mut lfo_proj = base_proj.clone();
    lfo_proj.mod_routes = vec![
        ModRoute {
            id: EntityId::new(),
            source: ModSource::Lfo {
                waveform: ModWaveform::Square,
                rate_hz: 1.0,
                phase: 0.0,
            },
            target: AutomationTarget::TrackVolume { track_id: track_a },
            depth: -18.0,
            enabled: true,
        },
        ModRoute {
            id: EntityId::new(),
            source: ModSource::Lfo {
                waveform: ModWaveform::Square,
                rate_hz: 1.0,
                phase: 0.0,
            },
            target: AutomationTarget::TrackPan { track_id: track_b },
            depth: -1.0,
            enabled: true,
        },
    ];
    let lfo_out_1 = render_blocks(&lfo_proj, SoloMode::Sip, 2, 48);
    let lfo_out_2 = render_blocks(&lfo_proj, SoloMode::Sip, 2, 48);
    assert_eq!(lfo_out_1, lfo_out_2, "LFO 调制必须 L1 逐位确定性");
    assert!(
        (channel_rms(&lfo_out_1, 2, 0) - base_l).abs() > 1e-3
            || (channel_rms(&lfo_out_1, 2, 1) - base_r).abs() > 1e-3,
        "LFO 音量/声像调制必须可测地改变输出"
    );
    assert!(
        channel_rms(&lfo_out_1, 2, 0) > channel_rms(&lfo_out_1, 2, 1) * 1.1,
        "Square LFO 向左调制声像应抬高左声道相对右声道的比例"
    );

    let mut snh_proj = base_proj.clone();
    snh_proj.mod_routes = vec![ModRoute {
        id: EntityId::new(),
        source: ModSource::RandomSnh {
            rate_hz: 8.0,
            seed: 42,
        },
        target: AutomationTarget::TrackVolume { track_id: track_a },
        depth: -12.0,
        enabled: true,
    }];
    let snh_out = render_blocks(&snh_proj, SoloMode::Sip, 2, 48);
    assert_ne!(snh_out, base_out, "RandomSnh 调制必须改变输出");

    let mut env_proj = base_proj.clone();
    env_proj.mod_routes = vec![ModRoute {
        id: EntityId::new(),
        source: ModSource::EnvFollower {
            source_track_id: track_b,
            attack_ms: 5.0,
            release_ms: 50.0,
        },
        target: AutomationTarget::TrackVolume { track_id: track_a },
        depth: -24.0,
        enabled: true,
    }];
    let env_out = render_blocks(&env_proj, SoloMode::Sip, 2, 48);
    assert_ne!(env_out, base_out, "EnvFollower 调制必须改变输出");
}
