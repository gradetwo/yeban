//! T-FIX-2021190 (ISS-MYC8HH6L-DB6665): a `setParam` delta clamped at the
//! boundary it already sits on compiles to a dropped no-op. Mixed with
//! effective ops, the proposal title counted the original input ops
//! ("音轨级编辑: 2 步") while `opCount`/`opSummary` counted only the
//! effective ops (1), and the `setParamDeltaClamped` warning's `opIndex`
//! pointed at the dropped op with nothing saying it indexes the submitted
//! `ops[]` (swapped order: `opIndex: 1` with no `opSummary[1]`).
//!
//! Fixed semantics: the title counts effective ops only, so title /
//! `opCount` / `opSummary` agree; the clamp warning keeps the submitted
//! `opIndex` and says so (`opIndexBasis: "submittedOps"`) plus whether the
//! clamped op was dropped as a no-op (`noOp`), and the `noOp` warning
//! names the dropped submitted indices (`opIndices`).

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let value = domain::execute(domain, &call).expect("execute tool");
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

fn warning<'a>(data: &'a Value, code: &str) -> &'a Value {
    data["warnings"]
        .as_array()
        .and_then(|warnings| warnings.iter().find(|w| w["code"] == code))
        .unwrap_or_else(|| panic!("{code} warning missing: {data}"))
}

fn assert_title_agrees(data: &Value, steps: u64) {
    let proposal = &data["proposal"];
    assert_eq!(
        proposal["title"],
        json!(format!("音轨级编辑: {steps} 步")),
        "title must count effective ops only: {proposal}"
    );
    assert_eq!(proposal["opCount"], json!(steps), "opCount: {proposal}");
    assert_eq!(
        proposal["opSummary"].as_array().map(Vec::len),
        Some(steps as usize),
        "opSummary: {proposal}"
    );
}

#[test]
fn clamped_noop_mixed_batch_counts_and_op_index_agree() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-clamp-noop-mixed-{}-{}",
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
        json!({ "create": true, "path": path.to_string_lossy(), "title": "Clamp Mixed" }),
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
    // Volume pinned at the +24 dB boundary.
    edit(
        &mut domain,
        true,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": 24.0 }]),
    );

    // Repro A (pending proposal): clamped no-op first, effective pan second.
    let data = edit(
        &mut domain,
        false,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 5.0 },
            { "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": 0.5 }
        ]),
    );
    assert_title_agrees(&data, 1);
    let clamp = warning(&data, "setParamDeltaClamped");
    assert_eq!(clamp["opIndex"], json!(0), "clamp warning: {clamp}");
    assert_eq!(
        clamp["opIndexBasis"],
        json!("submittedOps"),
        "clamp warning must name its index basis: {clamp}"
    );
    assert_eq!(
        clamp["noOp"],
        json!(true),
        "clamped-at-boundary op is dropped, say so: {clamp}"
    );
    let noop = warning(&data, "noOp");
    assert_eq!(noop["count"], json!(1), "noOp warning: {noop}");
    assert_eq!(
        noop["opIndices"],
        json!([0]),
        "noOp warning must name dropped submitted indices: {noop}"
    );
    assert_eq!(noop["opIndexBasis"], json!("submittedOps"), "{noop}");
    let proposal_id = data["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    // Persisted proposal keeps the agreeing counts after save/reopen.
    run(&mut domain, "yeban_save_project", json!({}));
    run(&mut domain, "yeban_close_project", json!({}));
    run(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let listed = run(&mut domain, "yeban_list_proposals", json!({}));
    let reopened = listed["proposals"]
        .as_array()
        .and_then(|proposals| {
            proposals
                .iter()
                .find(|p| p["proposalId"] == json!(proposal_id))
        })
        .unwrap_or_else(|| panic!("proposal missing after reopen: {listed}"));
    assert_eq!(
        reopened["title"],
        json!("音轨级编辑: 1 步"),
        "reopened title: {reopened}"
    );
    assert_eq!(reopened["opCount"], json!(1), "reopened: {reopened}");
    assert_eq!(
        reopened["opSummary"].as_array().map(Vec::len),
        Some(1),
        "reopened: {reopened}"
    );

    // Swapped order: the dangling opIndex 1 is the submitted index of the
    // dropped op, disclosed as such (opSummary has no index 1 by design).
    let data = edit(
        &mut domain,
        false,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": 0.5 },
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 5.0 }
        ]),
    );
    assert_title_agrees(&data, 1);
    let clamp = warning(&data, "setParamDeltaClamped");
    assert_eq!(clamp["opIndex"], json!(1), "clamp warning: {clamp}");
    assert_eq!(clamp["opIndexBasis"], json!("submittedOps"), "{clamp}");
    assert_eq!(clamp["noOp"], json!(true), "{clamp}");
    assert_eq!(warning(&data, "noOp")["opIndices"], json!([1]), "{data}");

    // autoMerge:true mixed batch: same agreeing counts on the landed receipt.
    let data = edit(
        &mut domain,
        true,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 5.0 },
            { "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": 0.5 }
        ]),
    );
    assert_title_agrees(&data, 1);
    assert_eq!(warning(&data, "setParamDeltaClamped")["noOp"], json!(true));

    // 10x delta:+5 from -16: eight effective steps reach +24, the last two
    // clamp at the boundary and drop; title/opCount/opSummary all say 8.
    edit(
        &mut domain,
        true,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": -16.0 }]),
    );
    let ten: Vec<Value> = (0..10)
        .map(|_| json!({ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 5.0 }))
        .collect();
    let data = edit(&mut domain, false, Value::Array(ten));
    assert_title_agrees(&data, 8);
    assert_eq!(warning(&data, "noOp")["opIndices"], json!([8, 9]), "{data}");
    let clamp_indices: Vec<Value> = data["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter(|w| w["code"] == "setParamDeltaClamped")
        .map(|w| w["opIndex"].clone())
        .collect();
    assert_eq!(clamp_indices, vec![json!(8), json!(9)], "{data}");

    // Clamped but effective (20 + 10 -> 24): stays in the proposal, title
    // counts it, and the warning says it was not dropped.
    edit(
        &mut domain,
        true,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": 20.0 }]),
    );
    let data = edit(
        &mut domain,
        false,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 10.0 },
            { "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": 0.1 }
        ]),
    );
    assert_title_agrees(&data, 2);
    let clamp = warning(&data, "setParamDeltaClamped");
    assert_eq!(clamp["opIndex"], json!(0), "{clamp}");
    assert_eq!(clamp["opIndexBasis"], json!("submittedOps"), "{clamp}");
    assert_eq!(clamp["noOp"], json!(false), "{clamp}");

    let _ = std::fs::remove_dir_all(&dir);
}
