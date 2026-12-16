//! Solo-In-Place (SIP) 总线路由端到端回归测试：
//! 验证子轨独奏穿透下游总线、不泄露未独奏同级轨、显式静音总线仍截断，以及独奏总线唤醒未静音上游轨。

use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::meter::meter_channel;
use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot, retire_channel};
use yeban_model::music::MidiNote;
use yeban_model::project::{
    ClipContent, ClipPlacement, ClipPoolEntry, RoutingEdge, RoutingKind, TrackKind, TrackV3,
};
use yeban_model::{EntityId, YebanProjectV1};

fn build_bus_project(
    kick_solo: bool,
    snare_solo: bool,
    bus_solo: bool,
    bus_mute: bool,
    kick_has_note: bool,
    snare_has_note: bool,
) -> YebanProjectV1 {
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

    let vocal_id = EntityId::new();
    let kick_id = EntityId::new();
    let snare_id = EntityId::new();
    let bus_id = EntityId::new();

    let mut add_midi_track = |id: EntityId, name: &str, solo: bool, with_note: bool| {
        let mut tr = TrackV3 {
            id,
            name: name.to_string(),
            kind: TrackKind::Midi,
            solo,
            ..Default::default()
        };
        if with_note {
            let clip_id = EntityId::new();
            let note_id = EntityId::new();
            let mut notes = std::collections::BTreeMap::new();
            notes.insert(
                note_id,
                MidiNote {
                    id: note_id,
                    pitch: 60,
                    velocity: 110,
                    start_tick: 0,
                    duration_ticks: 960,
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
            tr.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: 0,
                    duration_ticks: 960,
                    ..Default::default()
                },
            );
        }
        project.tracks.insert(id, tr);
    };

    add_midi_track(vocal_id, "Vocal", false, true);
    add_midi_track(kick_id, "Kick", kick_solo, kick_has_note);
    add_midi_track(snare_id, "Snare", snare_solo, snare_has_note);

    let bus_track = TrackV3 {
        id: bus_id,
        name: "DrumBus".to_string(),
        kind: TrackKind::AuxReturn,
        solo: bus_solo,
        mute: bus_mute,
        ..Default::default()
    };
    project.tracks.insert(bus_id, bus_track);

    project.routing_graph.nodes = vec![vocal_id, kick_id, snare_id, bus_id, master];
    for (src, dst, kind) in [
        (kick_id, bus_id, RoutingKind::TrackToBus),
        (snare_id, bus_id, RoutingKind::TrackToBus),
        (bus_id, master, RoutingKind::BusToMaster),
    ] {
        let edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: src,
                destination_node: dst,
                kind,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }

    project
}

fn render_master_peak(project: &YebanProjectV1) -> f32 {
    let snapshot = EngineSnapshot::from_project(project, 1).expect("snapshot");
    let slot = SnapshotSlot::new(snapshot);
    let (mut events_tx, events_rx) = event_channel(64);
    let (retire_tx, _retire_rx) = retire_channel(16);
    let (publisher, _collector) = meter_channel(1024);
    let mut rt = EngineRuntime::new(&slot, retire_tx, events_rx, publisher);
    let _ = events_tx.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);

    let mut output = [0.0_f32; DEFAULT_BLOCK_FRAMES * 2];
    let mut peak = 0.0_f32;
    for _ in 0..8 {
        rt.process_quantum(&mut output, 2);
        for &s in &output {
            peak = peak.max(s.abs());
        }
    }
    peak
}

#[test]
fn soloing_track_routed_through_bus_produces_master_audio() {
    let project = build_bus_project(true, false, false, false, true, false);
    let peak = render_master_peak(&project);
    assert!(
        peak > 0.05,
        "soloing a track routed through an un-soloed bus must reach Master (peak={peak})"
    );
}

#[test]
fn soloing_track_through_bus_does_not_leak_unsoloed_sibling() {
    // Kick is soloed but silent (no notes); Snare is un-soloed on the same Bus with notes.
    let project = build_bus_project(true, false, false, false, false, true);
    let peak = render_master_peak(&project);
    assert_eq!(
        peak, 0.0,
        "un-soloed sibling track on the same bus must remain silent (peak={peak})"
    );
}

#[test]
fn muted_bus_blocks_soloed_upstream_track() {
    let project = build_bus_project(true, false, false, true, true, false);
    let peak = render_master_peak(&project);
    assert_eq!(
        peak, 0.0,
        "explicitly muted bus must still silence soloed upstream track (peak={peak})"
    );
}

#[test]
fn soloing_bus_makes_upstream_non_muted_track_audible() {
    let project = build_bus_project(false, false, true, false, true, false);
    let peak = render_master_peak(&project);
    assert!(
        peak > 0.05,
        "soloing a bus must make its non-muted upstream tracks audible (peak={peak})"
    );
}
