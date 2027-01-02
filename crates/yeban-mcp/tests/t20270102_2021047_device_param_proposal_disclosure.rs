//! T-FIX-2021047 (ISS-MYBT4OQ7-AE2871): a pending DeviceParam `setParam`
//! proposal must be reviewable before merge. `yeban_list_proposals`
//! `opSummary` and the merge-conflict `conflictingOps` detail must carry
//! trackId/deviceId/paramName (plus slot/param index), the old value, the
//! requested value and the clamped applied value with a `clamped` flag —
//! including after save/reopen, where the creation receipt's
//! `resolvedParams` is long gone. The same disclosure covers the other
//! setParam lanes' clamps (TrackVolume here).

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    domain::execute(domain, &call).expect("execute tool")
}

fn run(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn edit(domain: &mut Domain, auto_merge: bool, ops: Value) -> Value {
    run(
        domain,
        "yeban_edit_notes",
        json!({ "autoMerge": auto_merge, "ops": ops }),
    )
}

fn listed_summary(domain: &mut Domain, proposal_id: &str) -> Value {
    let listed = run(domain, "yeban_list_proposals", json!({}));
    let entry = listed["proposals"]
        .as_array()
        .and_then(|proposals| {
            proposals
                .iter()
                .find(|p| p["proposalId"] == json!(proposal_id))
        })
        .unwrap_or_else(|| panic!("proposal {proposal_id} not listed: {listed}"));
    entry["opSummary"][0].clone()
}

#[test]
fn device_param_pending_summary_conflict_and_clamp_disclose_identity() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2021047-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run(
        &mut domain,
        "yeban_open_project",
        json!({ "create": true, "path": path.to_string_lossy(), "title": "Disclosure" }),
    );
    edit(
        &mut domain,
        true,
        json!([{ "kind": "addTrack", "name": "Keys", "trackKind": "Midi" }]),
    );
    let queried = run(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let track = queried["project"]["tracks"]
        .as_object()
        .and_then(|tracks| {
            tracks
                .iter()
                .find(|(_, track)| track["name"] == "Keys")
                .map(|(id, _)| id.clone())
        })
        .expect("Keys track");
    let inserted = edit(
        &mut domain,
        true,
        json!([{
            "kind": "insertDevice", "trackId": track,
            "device": {
                "name": "Filter", "kind": "InternalEffect",
                "params": [
                    { "name": "cutoff_hz", "value": 1000.0 },
                    { "name": "resonance", "value": 0.0 }
                ]
            }
        }]),
    );
    let device_id = inserted["insertedDeviceIds"][0]
        .as_str()
        .unwrap_or_else(|| panic!("insertedDeviceIds: {inserted}"))
        .to_owned();

    // Pending DeviceParam setParam: summary names the exact device/param.
    let proposed = edit(
        &mut domain,
        false,
        json!([{
            "kind": "setParam", "lane": "DeviceParam", "trackId": track,
            "deviceId": device_id, "paramName": "cutoff_hz", "delta": 200.0
        }]),
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    for summary in [
        proposed["proposal"]["opSummary"][0].clone(),
        listed_summary(&mut domain, &proposal_id),
    ] {
        assert_eq!(summary["op"], json!("SetParam"), "{summary}");
        assert_eq!(summary["lane"], json!("DeviceParam"), "{summary}");
        assert_eq!(summary["track_id"], json!(track), "{summary}");
        assert_eq!(summary["deviceId"], json!(device_id), "{summary}");
        assert_eq!(summary["paramName"], json!("cutoff_hz"), "{summary}");
        assert_eq!(summary["slotIndex"], json!(0), "{summary}");
        assert_eq!(summary["paramIndex"], json!(0), "{summary}");
        assert_eq!(summary["oldValue"], json!(1000.0), "{summary}");
        assert_eq!(summary["newValue"], json!(1200.0), "{summary}");
        assert_eq!(summary["clamped"], json!(false), "{summary}");
    }

    // Mainline moves the same param: merge conflict names device/param too.
    edit(
        &mut domain,
        true,
        json!([{
            "kind": "setParam", "lane": "DeviceParam", "trackId": track,
            "deviceId": device_id, "paramName": "cutoff_hz", "value": 5000.0
        }]),
    );
    let rejected = run_result(
        &mut domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");
    let data = &rejected["error"]["data"];
    assert_eq!(data["reason"], json!("proposalConflict"), "{rejected}");
    let conflict = &data["conflictingOps"][0];
    assert_eq!(conflict["trackId"], json!(track), "{conflict}");
    assert_eq!(conflict["deviceId"], json!(device_id), "{conflict}");
    assert_eq!(conflict["paramName"], json!("cutoff_hz"), "{conflict}");
    assert_eq!(conflict["slotIndex"], json!(0), "{conflict}");
    assert_eq!(conflict["paramIndex"], json!(0), "{conflict}");
    assert_eq!(conflict["proposalOldValue"], json!(1000.0), "{conflict}");
    assert_eq!(conflict["proposalNewValue"], json!(1200.0), "{conflict}");
    assert_eq!(conflict["currentValue"], json!(5000.0), "{conflict}");
    assert_eq!(conflict["clamped"], json!(false), "{conflict}");
    run(
        &mut domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "superseded" }),
    );

    // Clamped delta: requested vs applied must survive in the pending
    // summary, including after save/reopen.
    let clamped = edit(
        &mut domain,
        false,
        json!([{
            "kind": "setParam", "lane": "DeviceParam", "trackId": track,
            "deviceId": device_id, "paramName": "cutoff_hz", "delta": 1.0e9
        }]),
    );
    let clamped_id = clamped["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let requested = f64::from(5000.0_f32 + 1.0e9_f32);
    let assert_clamped = |summary: &Value| {
        assert_eq!(summary["deviceId"], json!(device_id), "{summary}");
        assert_eq!(summary["paramName"], json!("cutoff_hz"), "{summary}");
        assert_eq!(summary["oldValue"], json!(5000.0), "{summary}");
        assert_eq!(summary["newValue"], json!(20000.0), "{summary}");
        assert_eq!(summary["requestedValue"], json!(requested), "{summary}");
        assert_eq!(summary["appliedValue"], json!(20000.0), "{summary}");
        assert_eq!(summary["clamped"], json!(true), "{summary}");
    };
    assert_clamped(&clamped["proposal"]["opSummary"][0]);
    assert_clamped(&listed_summary(&mut domain, &clamped_id));
    run(&mut domain, "yeban_save_project", json!({}));
    run(&mut domain, "yeban_close_project", json!({}));
    run(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_clamped(&listed_summary(&mut domain, &clamped_id));

    // Same root cause on the TrackVolume lane: a clamped pending delta
    // discloses requested/applied/clamped in opSummary.
    let volume = edit(
        &mut domain,
        false,
        json!([{
            "kind": "setParam", "lane": "TrackVolume", "trackId": track,
            "delta": 100.0
        }]),
    );
    let volume_summary = &volume["proposal"]["opSummary"][0];
    assert_eq!(volume_summary["lane"], json!("TrackVolume"), "{volume}");
    assert_eq!(volume_summary["track_id"], json!(track), "{volume}");
    assert_eq!(volume_summary["requestedValue"], json!(100.0), "{volume}");
    assert_eq!(volume_summary["appliedValue"], json!(24.0), "{volume}");
    assert_eq!(volume_summary["clamped"], json!(true), "{volume}");

    let _ = std::fs::remove_dir_all(&dir);
}
