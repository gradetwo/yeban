//! T-FIX-2020308: transport/loop/section writes skip the full note-pool
//! validation/digest tax without regressing batch semantics or digest parity.

use serde_json::{Value, json};
use yeban_mcp::domain::store::{self, ClipDigestCache};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::ops::{Op, ops_are_structural_safe};
use yeban_model::project::MAX_COUNT_IN_BARS;
use yeban_model::{ClipContent, ClipPoolEntry, EntityId, MidiNote, YebanProjectV1};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn note(id: EntityId, start_tick: u64, pitch: u8) -> MidiNote {
    MidiNote {
        id,
        start_tick,
        duration_ticks: 120,
        pitch,
        velocity: 96,
        channel: None,
        probability: None,
        ratchet: None,
        micro_timing_ticks: None,
        slide: None,
        pitch_bend_curve: Vec::new(),
        syllable: None,
        phonemes: Vec::new(),
        detune_cents: None,
    }
}

#[test]
fn digest_cache_matches_fresh_digest_and_tracks_content_and_structural_edits() {
    let mut project = YebanProjectV1::default();
    let clip_id = EntityId::new();
    let mut notes = std::collections::BTreeMap::new();
    for i in 0..64u64 {
        let id = EntityId::new();
        notes.insert(id, note(id, i * 120, 48 + (i % 24) as u8));
    }
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "PoolTax".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let (d0, cache) = store::digest_of_project_with_cache(&project, &ClipDigestCache::new())
        .expect("cold digest");
    assert_eq!(
        d0,
        store::digest_of_project(&project).expect("fresh digest")
    );

    let mut structural = project.clone();
    structural.transport.metronome_enabled = !structural.transport.metronome_enabled;
    let (d1, _) =
        store::digest_of_project_with_cache(&structural, &cache).expect("cached structural digest");
    assert_ne!(d0, d1);
    assert_eq!(
        d1,
        store::digest_of_project(&structural).expect("fresh structural digest"),
        "reusing clip cache must equal a cold digest"
    );

    let mut content_changed = structural.clone();
    let first_note = content_changed
        .clip_pool
        .get(&clip_id)
        .and_then(|entry| entry.content.notes())
        .and_then(|notes| notes.values().next())
        .expect("note")
        .id;
    if let Some(notes) = content_changed
        .clip_pool
        .get_mut(&clip_id)
        .and_then(|entry| entry.content.notes_mut())
    {
        notes.get_mut(&first_note).expect("note").pitch = 127;
    }
    let (d2, _) = store::digest_of_project_with_cache(&content_changed, &ClipDigestCache::new())
        .expect("content digest");
    assert_ne!(d1, d2);
    assert_eq!(
        d2,
        store::digest_of_project(&content_changed).expect("fresh content digest")
    );
}

#[test]
fn structural_ops_are_classified_and_strict_validation_remains_for_other_ops() {
    let mut project = YebanProjectV1::default();
    let old_config = project.transport;
    let mut new_config = old_config;
    new_config.metronome_enabled = !new_config.metronome_enabled;
    let transport = Op::SetTransportConfig {
        old_config,
        new_config,
    };
    let batch = Op::Batch {
        ops: vec![transport.clone()],
        description: "structural".to_owned(),
    };
    assert!(ops_are_structural_safe(std::slice::from_ref(&transport)));
    assert!(ops_are_structural_safe(&[batch]));
    let tempo = Op::SetTempo {
        old_bpm: project.bpm,
        new_bpm: project.bpm + 1.0,
    };
    assert!(!ops_are_structural_safe(std::slice::from_ref(&tempo)));
    assert!(!ops_are_structural_safe(&[Op::Batch {
        ops: vec![transport.clone(), tempo.clone()],
        description: "mixed".to_owned(),
    }]));
    assert!(!ops_are_structural_safe(&[Op::Batch {
        ops: vec![tempo],
        description: "tempo".to_owned(),
    }]));

    // Structural validation still checks transport invariants loudly.
    let mut bad = project.clone();
    bad.transport.count_in_bars = MAX_COUNT_IN_BARS + 1;
    assert!(bad.validate_for_ops(&[transport]).is_err());
    // Non-structural ops still run the full project validation.
    project.bpm = -1.0;
    let structural_only = Op::SetTempo {
        old_bpm: -1.0,
        new_bpm: 120.0,
    };
    assert!(project.validate_for_ops(&[structural_only]).is_err());
    let transport_for_valid = Op::SetTransportConfig {
        old_config: project.transport,
        new_config: project.transport,
    };
    assert!(project.validate_for_ops(&[transport_for_valid]).is_ok());
}

#[test]
fn domain_structural_writes_keep_digest_parity_and_pool_notes_intact() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-structural-pool-tax-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("project.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2 } }),
    );
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let mut targets = Vec::new();
    if let Some(tracks) = q["project"]["tracks"].as_object() {
        for (track_id, track) in tracks {
            if let Some(clips) = track["clips"].as_object() {
                for (placement_id, clip) in clips {
                    targets.push((
                        track_id.clone(),
                        placement_id.clone(),
                        clip["clip_id"].as_str().expect("clip id").to_owned(),
                    ));
                }
            }
        }
    }
    assert!(targets.len() >= 2, "seed must create two placements");
    targets.truncate(2);
    for (idx, (track_id, _, clip_id)) in targets.iter().enumerate() {
        let notes: Vec<Value> = (0..128)
            .map(|i| {
                json!({
                    "startTick": i * 120 + idx as u64,
                    "durationTicks": 100,
                    "pitch": 48 + (i % 24),
                    "velocity": 90
                })
            })
            .collect();
        let added = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [{ "kind": "addNotes", "notes": notes }]
            }),
        );
        assert!(added.get("error").is_none(), "add notes: {added}");
    }
    let before_notes = domain.active_project().expect("active").clip_pool.len();
    let note_count = |d: &Domain| -> usize {
        d.active_project()
            .expect("active")
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .map(std::collections::BTreeMap::len)
            .sum()
    };
    let seeded_note_count = note_count(&domain);
    assert!(
        seeded_note_count >= 256,
        "seed + added notes: {seeded_note_count}"
    );

    let transport = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTransportConfig", "metronomeEnabled": true, "countInBars": 0, "launchQuantization": "Bar" }]
        }),
    );
    assert!(transport.get("error").is_none(), "transport: {transport}");
    let digest = transport["merge"]["projectDigest"]
        .as_str()
        .expect("digest");
    assert_eq!(
        digest,
        store::digest_of_project(domain.active_project().expect("active")).expect("fresh digest")
    );

    let (track_id, placement_id, _) = targets[0].clone();
    let loop_write = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementLoop",
                "trackId": track_id,
                "placementId": placement_id,
                "loopEnabled": true,
                "loopStartTick": 0,
                "loopEndTick": 1920
            }]
        }),
    );
    assert!(loop_write.get("error").is_none(), "loop: {loop_write}");
    assert_eq!(
        loop_write["merge"]["projectDigest"]
            .as_str()
            .expect("digest"),
        store::digest_of_project(domain.active_project().expect("active")).expect("fresh digest")
    );

    let section_id = EntityId::new().to_canonical_string();
    let section_create = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setSection",
                "section": {
                    "sectionId": section_id,
                    "create": true,
                    "name": "A",
                    "startTick": 0,
                    "endTick": 1920
                }
            }]
        }),
    );
    assert!(
        section_create.get("error").is_none(),
        "section: {section_create}"
    );
    let section_update = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setSection",
                "section": {
                    "sectionId": section_id,
                    "name": "B",
                    "startTick": 0,
                    "endTick": 1920
                }
            }]
        }),
    );
    assert!(
        section_update.get("error").is_none(),
        "section update: {section_update}"
    );
    assert_eq!(
        section_update["merge"]["projectDigest"]
            .as_str()
            .expect("digest"),
        store::digest_of_project(domain.active_project().expect("active")).expect("fresh digest")
    );

    let mut batch_ops = Vec::new();
    for (idx, (track_id, placement_id, _)) in targets.iter().enumerate() {
        batch_ops.push(json!({
            "kind": "setClipPlacementLoop",
            "trackId": track_id,
            "placementId": placement_id,
            "loopEnabled": idx % 2 == 0,
            "loopStartTick": 0,
            "loopEndTick": 1920
        }));
    }
    let batch = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": batch_ops }),
    );
    assert!(batch.get("error").is_none(), "batch loop: {batch}");
    assert_eq!(
        batch["merge"]["projectDigest"].as_str().expect("digest"),
        store::digest_of_project(domain.active_project().expect("active")).expect("fresh digest")
    );
    let seeded_note_count = note_count(&domain);
    assert!(
        seeded_note_count >= 256,
        "seed + added notes: {seeded_note_count}"
    );
    assert_eq!(
        domain.active_project().expect("active").clip_pool.len(),
        before_notes
    );

    // Non-structural edit must still update digest and clear the clip cache path.
    let (track_id, _, clip_id) = targets[0].clone();
    let non_structural = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": [{
                "startTick": 960,
                "durationTicks": 60,
                "pitch": 60,
                "velocity": 80
            }]}]
        }),
    );
    assert!(
        non_structural.get("error").is_none(),
        "add note: {non_structural}"
    );
    assert_eq!(note_count(&domain), seeded_note_count + 1);
    assert_ne!(
        non_structural["merge"]["projectDigest"]
            .as_str()
            .expect("digest"),
        section_update["merge"]["projectDigest"]
            .as_str()
            .expect("digest")
    );
    assert_eq!(
        non_structural["merge"]["projectDigest"]
            .as_str()
            .expect("digest"),
        store::digest_of_project(domain.active_project().expect("active")).expect("fresh digest")
    );
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
