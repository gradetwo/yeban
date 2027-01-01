//! ISS-MY4ZMEQ6-B157D9: deleting a macro target device drops DeviceParam
//! mappings, must disclose `macroMappingAffected`, and `set_macro` on a macro
//! left with no mappings must warn instead of silently returning success.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{AutomationTarget, EntityId};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let debug = args.clone();
    let value = run_result(domain, name, args);
    assert_eq!(
        value["status"],
        json!("success"),
        "{name} {debug} failed: {value}"
    );
    value["data"].clone()
}

fn open_fixture(domain: &mut Domain, tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-macro-rm-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("proj.yeban");
    run_tool(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "bpm": 120,
            "seed": { "trackCount": 1 }
        }),
    );
    path
}

fn non_master_track(domain: &mut Domain) -> String {
    let data = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = data["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id");
    data["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .cloned()
        .expect("non-master track")
}

fn has_mapping_warning(data: &Value, reason: &str, track: &str, macro_index: usize) -> bool {
    data["warnings"].as_array().is_some_and(|warnings| {
        warnings.iter().any(|warning| {
            warning["code"] == json!("macroMappingAffected")
                && warning["reason"] == json!(reason)
                && warning["trackId"] == json!(track)
                && warning["macroIndex"] == json!(macro_index)
        })
    })
}

#[test]
fn remove_target_device_discloses_mapping_loss_and_set_macro_warns_empty() {
    let mut domain = Domain::new();
    let _path = open_fixture(&mut domain, "remove");
    let track = non_master_track(&mut domain);
    run_tool(
        &mut domain,
        "yeban_apply_preset",
        json!({
            "trackId": track,
            "presetId": "sys:yeban-synth:warm-analog-pad",
            "autoMerge": true
        }),
    );

    let track_id: EntityId = track.parse().expect("track id");
    let (macro_index, slot_index, device_id, before_total) = {
        let project = domain.active_project().expect("active project");
        let track_data = &project.tracks[&track_id];
        let before_total: usize = track_data
            .macros
            .iter()
            .map(|macro_param| macro_param.mappings.len())
            .sum();
        let mut found = None;
        for (index, macro_param) in track_data.macros.iter().enumerate() {
            if macro_param.mappings.len() != 1 {
                continue;
            }
            for mapping in &macro_param.mappings {
                if let AutomationTarget::DeviceParam {
                    track_id: target_track,
                    slot_index,
                    ..
                } = mapping.target
                    && target_track == track_id
                {
                    found = Some((
                        index,
                        slot_index,
                        track_data.devices[slot_index].id.to_canonical_string(),
                        before_total,
                    ));
                }
            }
        }
        found.expect("preset must map a macro to a DeviceParam")
    };

    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [{
                "kind": "removeDevice",
                "trackId": track,
                "deviceId": device_id
            }]
        }),
    );
    assert!(
        has_mapping_warning(&removed, "targetDeviceRemoved", &track, macro_index),
        "removeDevice must disclose dropped macro mapping: {removed}"
    );
    let warning = removed["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .find(|warning| {
            warning["code"] == json!("macroMappingAffected")
                && warning["reason"] == json!("targetDeviceRemoved")
                && warning["trackId"] == json!(track)
        })
        .expect("mapping warning");
    assert_eq!(warning["macroIndex"], json!(macro_index), "{warning}");
    assert_eq!(warning["removedSlot"], json!(slot_index), "{warning}");
    assert_eq!(warning["deviceId"], json!(device_id), "{warning}");

    {
        let project = domain.active_project().expect("active project");
        let track_data = &project.tracks[&track_id];
        let after_total: usize = track_data
            .macros
            .iter()
            .map(|macro_param| macro_param.mappings.len())
            .sum();
        assert_eq!(
            after_total,
            before_total - 1,
            "exactly the removed target mapping must be dropped"
        );
        assert!(
            track_data.macros[macro_index].mappings.is_empty(),
            "target macro must be left empty"
        );
    }

    let dead = run_tool(
        &mut domain,
        "yeban_set_macro",
        json!({
            "trackId": track,
            "macroIndex": macro_index,
            "value": 0.5,
            "autoMerge": true
        }),
    );
    assert!(
        has_mapping_warning(&dead, "noMappings", &track, macro_index),
        "set_macro on an unmapped macro must warn instead of silent success: {dead}"
    );
}
