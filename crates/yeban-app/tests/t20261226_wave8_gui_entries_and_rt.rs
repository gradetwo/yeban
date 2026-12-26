//! Wave 8 集成判据：P0-5 Cue/PFL/AFL/Talkback 与硬件输入路由、
//! P3-1 #7 调制矩阵投影、P3-1 #6 和弦轨道识别、P3-1 #2/#3/#4 音频工具纯函数与控件注册表覆盖。

use std::collections::BTreeMap;

use yeban_app::bridge::{
    detect_chords_from_midi_project, format_track_input_routing, project_chord_label_at,
    project_chord_rows, project_mod_route_rows,
};
use yeban_app::elements::ElementRegistry;
use yeban_app::host::{denoise_stereo_pcm, encode_pcm_to_wav_bytes, plan_silence_clip_ops};
use yeban_app::record_wav::{ChannelRoute, deinterleave_block_for_route};
use yeban_dsp::denoise::SpectralDenoiseConfig;
use yeban_dsp::stem_sep::{StemSeparationConfig, separate_stems_stereo};
use yeban_model::music::MidiNote;
use yeban_model::project::TrackInputRouting;
use yeban_model::{
    AutomationTarget, ChordMarker, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, ModRoute,
    ModSource, ModWaveform, Op, TrackKind, TrackV3, YebanProjectV1,
};

fn make_midi_chord_project() -> (YebanProjectV1, EntityId) {
    let mut project = YebanProjectV1::default();
    let master = EntityId::new();
    project.master_bus_track_id = master;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_string(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    let track_id = EntityId::new();
    let clip_id = EntityId::new();
    let mut notes = BTreeMap::new();
    // Bar 1: C major (C4, E4, G4)
    for pitch in [60u8, 64, 67] {
        let nid = EntityId::new();
        notes.insert(
            nid,
            MidiNote {
                id: nid,
                pitch,
                velocity: 100,
                start_tick: 0,
                duration_ticks: 960 * 4,
                ..MidiNote::default()
            },
        );
    }
    // Bar 2: A minor (A3, C4, E4)
    for pitch in [57u8, 60, 64] {
        let nid = EntityId::new();
        notes.insert(
            nid,
            MidiNote {
                id: nid,
                pitch,
                velocity: 100,
                start_tick: 960 * 4,
                duration_ticks: 960 * 4,
                ..MidiNote::default()
            },
        );
    }
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Chords".to_string(),
            content: ClipContent::Midi { notes },
        },
    );
    let mut track = TrackV3 {
        id: track_id,
        name: "Keys".to_string(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    let pid = EntityId::new();
    track.clips.insert(
        pid,
        ClipPlacement {
            id: pid,
            clip_id,
            start_tick: 0,
            duration_ticks: 960 * 8,
            ..ClipPlacement::default()
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes = vec![track_id, master];
    (project, track_id)
}

#[test]
fn track_input_routing_format_and_deinterleave_roundtrip() {
    let tid = EntityId::new();
    assert!(!format_track_input_routing(None).is_empty());
    let mono_l = TrackInputRouting::Mono { channel: 0 };
    let stereo_34 = TrackInputRouting::StereoPair { start_channel: 2 };
    assert!(format_track_input_routing(Some(mono_l)).contains('1'));
    assert!(format_track_input_routing(Some(stereo_34)).contains("3-4"));

    let route = ChannelRoute::from_track_routing(tid, stereo_34);
    assert_eq!(route.start_ch, 2);
    assert_eq!(route.width, 2);
    // 2 frames x 4 channels
    let interleaved = vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
    let extracted = deinterleave_block_for_route(&interleaved, 4, &route);
    assert_eq!(extracted, vec![0.3, 0.4, 0.7, 0.8]);
}

#[test]
fn mod_route_and_chord_projection_and_midi_auto_detect() {
    let (mut project, track_id) = make_midi_chord_project();
    project.mod_routes.push(ModRoute {
        id: EntityId::new(),
        source: ModSource::Lfo {
            waveform: ModWaveform::Sine,
            rate_hz: 2.0,
            phase: 0.0,
        },
        target: AutomationTarget::TrackVolume { track_id },
        depth: -6.0,
        enabled: true,
    });
    let mod_rows = project_mod_route_rows(&project);
    assert_eq!(mod_rows.len(), 1);
    assert!(mod_rows[0].source_label.contains("2.0"));
    assert!(mod_rows[0].depth_label.contains("-6.0"));
    assert!(mod_rows[0].enabled);

    let detected = detect_chords_from_midi_project(&project);
    assert_eq!(detected.len(), 2, "应检测到两个小节的和弦");
    assert_eq!(detected[0].symbol, "C");
    assert_eq!(detected[1].symbol, "Am");

    project.chords = vec![ChordMarker {
        id: EntityId::new(),
        tick: 0,
        duration_ticks: 960 * 4,
        symbol: "Cmaj7".to_string(),
    }];
    assert_eq!(project_chord_label_at(&project, 100), "Cmaj7");
    let rows = project_chord_rows(&project);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].position_label, "1:1");
}

#[test]
fn audio_tools_silence_denoise_and_stem_sep_helpers_work() {
    let sr = 48_000u32;
    let mut mono = vec![0.0f32; sr as usize * 2];
    // Two active bursts separated by silence
    for s in &mut mono[4_800..14_400] {
        *s = 0.5;
    }
    for s in &mut mono[48_000..62_400] {
        *s = 0.5;
    }

    let mut project = YebanProjectV1::default();
    let master = EntityId::new();
    project.master_bus_track_id = master;
    let tid = EntityId::new();
    let cid = EntityId::new();
    let pid = EntityId::new();
    project.clip_pool.insert(
        cid,
        ClipPoolEntry {
            id: cid,
            name: "Audio".to_string(),
            content: ClipContent::Audio {
                asset: yeban_model::AssetHash::of_bytes(b"stub"),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    );
    let mut track = TrackV3 {
        id: tid,
        name: "Vox".to_string(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    track.clips.insert(
        pid,
        ClipPlacement {
            id: pid,
            clip_id: cid,
            start_tick: 0,
            duration_ticks: 960 * 4,
            ..ClipPlacement::default()
        },
    );
    project.tracks.insert(master, TrackV3::default());
    project.tracks.insert(tid, track);

    let strip_ops = plan_silence_clip_ops(&project, tid, pid, &mono, sr, false).expect("strip ops");
    assert!(matches!(strip_ops[0], Op::RemoveClipPlacement { .. }));
    assert_eq!(strip_ops.len(), 3, "1 remove + 2 active placements");

    let trim_ops = plan_silence_clip_ops(&project, tid, pid, &mono, sr, true).expect("trim ops");
    assert_eq!(trim_ops.len(), 2, "1 remove + 1 trimmed placement");

    let (den_l, den_r) = denoise_stereo_pcm(&mono, &mono, sr, &SpectralDenoiseConfig::default());
    assert_eq!(den_l.len(), mono.len());
    assert_eq!(den_r.len(), mono.len());

    let stems = separate_stems_stereo(
        &mono[..8192],
        &mono[..8192],
        sr,
        &StemSeparationConfig::default(),
    );
    let wav = encode_pcm_to_wav_bytes(&stems.drums.0, &stems.drums.1, sr).expect("wav encode");
    assert!(wav.starts_with(b"RIFF"));
    assert!(wav.len() > 44);
}

#[test]
fn element_registry_covers_wave8_ids() {
    let reg = ElementRegistry::demo();
    for id in [
        "control-room-solo-sip",
        "control-room-solo-pfl",
        "control-room-solo-afl",
        "control-room-cue-mute",
        "control-room-cue-down",
        "control-room-cue-up",
        "control-room-talkback",
        "control-room-talkback-dim",
        "mod-panel-open-button",
        "mod-panel",
        "mod-panel-add-route",
        "chord-panel-open-button",
        "chord-panel",
        "chord-panel-auto-detect",
        "arrangement-clip-context-spectral-denoise",
        "arrangement-clip-context-strip-silence",
        "arrangement-clip-context-trim-silence",
        "arrangement-clip-context-separate-stems",
    ] {
        assert!(reg.get(id).is_some(), "ElementRegistry missing {id}");
    }
}
