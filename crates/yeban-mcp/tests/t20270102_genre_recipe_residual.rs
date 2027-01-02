//! Genre recipe apply residual disclosure (ISS-MYCDRP2U-5CD0B1, T-FIX-2021326).
//! Core commit-model fix already landed; residuals: dryRun outer preview
//! must reflect the mutation, bpm overwrite + duplicate starter track must
//! warn, and an open pending proposal must be disclosed on apply.
use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(
        domain,
        &ToolCall::from_params(Some(&json!({"name": name, "arguments": args})))
            .expect("parse ToolCall"),
    )
    .expect("execute tool")
}

fn data(domain: &mut Domain, name: &str, args: Value) -> Value {
    let v = run(domain, name, args);
    assert_eq!(v["status"], json!("success"), "{name}: {v}");
    v["data"].clone()
}

fn warning_codes(v: &Value) -> Vec<String> {
    v["warnings"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|w| w["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn genre_recipe_dry_run_preview_and_apply_warnings() {
    let dir = std::env::temp_dir().join(format!("yeban-genre-residual-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.yeban");
    let mut d = Domain::new();
    data(
        &mut d,
        "yeban_open_project",
        json!({"path": path.to_string_lossy(), "create": true, "bpm": 90,
               "seed": {"trackCount": 1}}),
    );

    // dryRun: outer preview must show the mutation it previews.
    let dry = domain::preview(
        &d,
        &ToolCall::from_params(Some(&json!({
            "name": "yeban_genre_recipe",
            "arguments": {"action": "apply", "recipeId": "dubstep", "dryRun": true}
        })))
        .expect("parse dryRun"),
    )
    .expect("preview dryRun");
    assert_eq!(dry["projectChanges"], json!(true), "{dry}");
    assert_ne!(
        dry["projectDigestBefore"], dry["projectDigestAfter"],
        "{dry}"
    );
    assert_eq!(
        dry["commitCountAfter"].as_u64(),
        dry["commitCountBefore"].as_u64().map(|n| n + 1),
        "{dry}"
    );
    assert!(
        warning_codes(&dry["result"]).contains(&"genreRecipeBpmOverwrite".to_owned()),
        "dryRun must warn bpm overwrite: {dry}"
    );

    // Real apply warns bpm overwrite; re-apply warns duplicate starter.
    let applied = data(
        &mut d,
        "yeban_genre_recipe",
        json!({"action": "apply", "recipeId": "dubstep"}),
    );
    assert!(
        warning_codes(&applied).contains(&"genreRecipeBpmOverwrite".to_owned()),
        "{applied}"
    );
    let again = data(
        &mut d,
        "yeban_genre_recipe",
        json!({"action": "apply", "recipeId": "dubstep"}),
    );
    assert!(
        warning_codes(&again).contains(&"genreRecipeDuplicateStarterTrack".to_owned()),
        "{again}"
    );

    // Open pending proposal must be disclosed on apply.
    let q = data(
        &mut d,
        "yeban_query_project",
        json!({"fields": ["tracks", "master_bus_track_id"], "limit": 100}),
    );
    let master = q["project"]["master_bus_track_id"].as_str().unwrap();
    let track = q["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|k| k.as_str() != master)
        .unwrap()
        .clone();
    data(
        &mut d,
        "yeban_edit_notes",
        json!({"ops": [{"kind": "setTrackName", "trackId": track, "name": "Pending"}]}),
    );
    let with_pending = data(
        &mut d,
        "yeban_genre_recipe",
        json!({"action": "apply", "recipeId": "trap"}),
    );
    assert!(
        with_pending["pendingProposals"]["count"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "{with_pending}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
