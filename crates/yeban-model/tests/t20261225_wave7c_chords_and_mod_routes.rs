//! Wave 7C model tests: ChordMarker / ModRoute ops roundtrip, validation, and backward compat.

use yeban_model::ops::Op;
use yeban_model::samples::filled_project;
use yeban_model::{
    AutomationTarget, ChordMarker, EntityId, ModRoute, ModSource, ModWaveform, YebanProjectV1,
};

#[test]
fn chords_and_mod_routes_ops_roundtrip_and_undo() {
    let mut project = filled_project();
    let track_id = project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != project.master_bus_track_id)
        .expect("non-master track");

    // SetChords sorts by (tick, id) and inverts cleanly.
    let c1 = ChordMarker {
        id: EntityId::new(),
        tick: 960,
        duration_ticks: 960,
        symbol: "G7".to_owned(),
    };
    let c0 = ChordMarker {
        id: EntityId::new(),
        tick: 0,
        duration_ticks: 960,
        symbol: "Cmaj7".to_owned(),
    };
    let set_chords = Op::SetChords {
        old_chords: Vec::new(),
        new_chords: vec![c1.clone(), c0.clone()],
    };
    set_chords.precondition(&project).expect("valid SetChords");
    set_chords.apply(&mut project).expect("apply SetChords");
    assert_eq!(project.chords.len(), 2);
    assert_eq!(project.chords[0].symbol, "Cmaj7");
    assert_eq!(project.chords[1].symbol, "G7");

    let undo_chords = Op::SetChords {
        old_chords: project.chords.clone(),
        new_chords: Vec::new(),
    };
    undo_chords.apply(&mut project).expect("clear chords");
    assert!(project.chords.is_empty());

    // SetModRoute inserts, updates, and inverts to RemoveModRoute.
    let route_id = EntityId::new();
    let route = ModRoute {
        id: route_id,
        source: ModSource::Lfo {
            waveform: ModWaveform::Sine,
            rate_hz: 1.5,
            phase: 0.0,
        },
        target: AutomationTarget::TrackVolume { track_id },
        depth: -3.0,
        enabled: true,
    };
    let add_route = Op::SetModRoute {
        route_id,
        old_route: None,
        new_route: route.clone(),
    };
    add_route.precondition(&project).expect("valid SetModRoute");
    add_route.apply(&mut project).expect("apply SetModRoute");
    assert_eq!(project.mod_routes, vec![route.clone()]);

    let inv = add_route
        .structural_inverse()
        .expect("inverse of SetModRoute");
    inv.precondition(&project).expect("valid RemoveModRoute");
    inv.apply(&mut project).expect("apply RemoveModRoute");
    assert!(project.mod_routes.is_empty());

    // Reject empty chord symbol and non-positive LFO rate.
    let bad_chord = Op::SetChords {
        old_chords: Vec::new(),
        new_chords: vec![ChordMarker {
            id: EntityId::new(),
            tick: 0,
            duration_ticks: 960,
            symbol: "   ".to_owned(),
        }],
    };
    assert!(bad_chord.precondition(&project).is_err());

    let bad_route = Op::SetModRoute {
        route_id,
        old_route: None,
        new_route: ModRoute {
            id: route_id,
            source: ModSource::Lfo {
                waveform: ModWaveform::Saw,
                rate_hz: 0.0,
                phase: 0.0,
            },
            target: AutomationTarget::TrackVolume { track_id },
            depth: 1.0,
            enabled: true,
        },
    };
    assert!(bad_route.precondition(&project).is_err());

    // Empty chords/mod_routes are omitted from JSON for backward compatibility.
    let json = serde_json::to_string(&project).expect("serialize");
    assert!(!json.contains("\"chords\""));
    assert!(!json.contains("\"mod_routes\""));
    let roundtrip: YebanProjectV1 = serde_json::from_str(&json).expect("deserialize");
    assert!(roundtrip.chords.is_empty());
    assert!(roundtrip.mod_routes.is_empty());
}
