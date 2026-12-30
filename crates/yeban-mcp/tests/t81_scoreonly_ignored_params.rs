//! T-81 / ISS-MY7VJC7P-484636: `get_song_overview` in scoreOnly mode must not
//! silently ignore `expected_levels` / non-default `profile`. Those params
//! only participate in the full audio analysis (envelope_deviation etc.), so
//! the receipt (JSON `warnings[]` and the HTML banner) must name them as
//! ignored and point at `scoreOnly:false`. Bare scoreOnly stays warning-free.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn open_demo(tag: &str) -> (Domain, PathBuf) {
    let dir = std::env::temp_dir().join(format!("yeban-t81-overview-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("demo.yeban");
    let project = yeban_model::samples::demo_project();
    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &[], &assets).expect("container");
    std::fs::write(&path, bytes).expect("write project");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    (domain, dir)
}

fn score_only_warnings(overview: &Value) -> Vec<Value> {
    overview["warnings"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|row| row["code"] == "scoreOnlyParamsIgnored")
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn t81_score_only_with_expected_levels_and_profile_discloses_ignored_params() {
    let (mut domain, dir) = open_demo("disclose");
    let overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({
            "scoreOnly": true,
            "profile": "orchestral",
            "expected_levels": { "Chorus": 5 }
        }),
    );
    assert_eq!(overview["scoreOnly"], true);
    assert_eq!(overview["audioUnavailable"], true);
    let warnings = score_only_warnings(&overview);
    assert_eq!(
        warnings.len(),
        1,
        "scoreOnly + expected_levels/profile must disclose exactly once: {overview}"
    );
    assert_eq!(
        warnings[0]["ignoredParams"],
        json!(["profile", "expected_levels"]),
        "ignored params must be named: {}",
        warnings[0]
    );
    let hint = warnings[0]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("scoreOnly:false") && hint.contains("envelope_deviation"),
        "hint must point at the full analysis for envelope_deviation: {hint}"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t81_score_only_expected_levels_alone_discloses() {
    let (mut domain, dir) = open_demo("levels-only");
    let overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": true, "expected_levels": { "Chorus": 5 } }),
    );
    let warnings = score_only_warnings(&overview);
    assert_eq!(warnings.len(), 1, "must disclose: {overview}");
    assert_eq!(warnings[0]["ignoredParams"], json!(["expected_levels"]));
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t81_bare_score_only_has_no_spurious_warning() {
    let (mut domain, dir) = open_demo("bare");
    for args in [
        json!({ "scoreOnly": true }),
        json!({ "scoreOnly": true, "profile": "default", "expected_levels": {} }),
    ] {
        let overview = run_tool(&mut domain, "get_song_overview", args);
        assert_eq!(overview["scoreOnly"], true);
        assert!(
            score_only_warnings(&overview).is_empty(),
            "no ignored params => no warning: {overview}"
        );
    }
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t81_score_only_html_discloses_ignored_params() {
    let (mut domain, dir) = open_demo("html");
    let html = run_tool(
        &mut domain,
        "get_song_overview",
        json!({
            "scoreOnly": true,
            "format": "html",
            "expected_levels": { "Chorus": 5 }
        }),
    );
    let html = html.as_str().expect("html string");
    assert!(
        html.contains("expected_levels") && html.contains("scoreOnly:false"),
        "HTML banner must name the ignored param and the remedy"
    );
    let bare = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": true, "format": "html" }),
    );
    let bare = bare.as_str().expect("html string");
    assert!(
        !bare.contains("expected_levels"),
        "bare scoreOnly HTML must not claim params were ignored"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
