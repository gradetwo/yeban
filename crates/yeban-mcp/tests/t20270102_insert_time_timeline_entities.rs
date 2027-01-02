//! T-FIX-2021327 (ISS-MYCDRL55-7F1B9B): `insertTime` must ripple every
//! timeline-anchored entity. Placements/sections/automation and the
//! tempo/time-signature maps already shifted; lyrics stayed behind with
//! `warnings=[]`, silently desyncing from the music they belong to.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

struct Fx {
    domain: Domain,
    dir: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open_fx(tag: &str) -> Fx {
    let dir = std::env::temp_dir().join(format!(
        "yeban-insert-time-entities-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 0 } }),
    );
    Fx { domain, dir }
}

fn edit(fx: &mut Fx, ops: Value) -> Value {
    run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

fn project(fx: &mut Fx) -> Value {
    run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["tempo_map", "time_signature_map", "lyrics"], "limit": 1000 }),
    )["project"]
        .clone()
}

fn lyric_ticks(project: &Value) -> Vec<u64> {
    project["lyrics"]
        .as_array()
        .expect("lyrics array")
        .iter()
        .map(|line| line["start_tick"].as_u64().expect("start_tick"))
        .collect()
}

fn map_ticks(project: &Value, field: &str) -> Vec<u64> {
    let mut ticks: Vec<u64> = project[field]
        .as_object()
        .expect("map object")
        .keys()
        .map(|tick| tick.parse().expect("tick key"))
        .collect();
    ticks.sort_unstable();
    ticks
}

fn seed(fx: &mut Fx) {
    let _ = edit(
        fx,
        json!([
            { "kind": "setTempoPoint", "tick": 3840, "bpm": 60.0 },
            { "kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4" },
            { "kind": "setLyrics", "lines": [
                { "startTick": 960, "text": "before" },
                { "startTick": 3840, "text": "chorus" }
            ] }
        ]),
    );
}

#[test]
fn insert_time_shifts_lyrics_with_tempo_and_time_signature_maps() {
    let mut fx = open_fx("shift");
    seed(&mut fx);
    let before = project(&mut fx);
    assert_eq!(lyric_ticks(&before), vec![960, 3840]);
    assert_eq!(map_ticks(&before, "tempo_map"), vec![3840]);
    assert_eq!(map_ticks(&before, "time_signature_map"), vec![3840]);

    // Issue repro shape: ripple insert before the chorus entities.
    let data = edit(
        &mut fx,
        json!([{ "kind": "insertTime", "atTick": 1920, "deltaTicks": 3840 }]),
    );
    assert_eq!(data["warnings"], json!([]), "{data}");

    let after = project(&mut fx);
    assert_eq!(
        lyric_ticks(&after),
        vec![960, 7680],
        "lyric before atTick stays, lyric at/after atTick shifts: {after}"
    );
    assert_eq!(map_ticks(&after, "tempo_map"), vec![7680]);
    assert_eq!(map_ticks(&after, "time_signature_map"), vec![7680]);

    // Negative ripple back: everything returns, still in sync.
    let _ = edit(
        &mut fx,
        json!([{ "kind": "insertTime", "atTick": 5760, "deltaTicks": -3840 }]),
    );
    let restored = project(&mut fx);
    assert_eq!(lyric_ticks(&restored), vec![960, 3840]);
    assert_eq!(map_ticks(&restored, "tempo_map"), vec![3840]);
    assert_eq!(map_ticks(&restored, "time_signature_map"), vec![3840]);
}

#[test]
fn insert_time_rejects_lyric_collision_atomically() {
    let mut fx = open_fx("collision");
    seed(&mut fx);

    // Shifting the 3840 lyric by -2880 would land it on the unshifted
    // 960 lyric; lyrics require strictly ascending start ticks.
    let value = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 1920, "deltaTicks": -2880 }]
        }),
    );
    assert_eq!(value["status"], json!("error"), "{value}");

    let after = project(&mut fx);
    assert_eq!(lyric_ticks(&after), vec![960, 3840], "state unchanged");
    assert_eq!(map_ticks(&after, "tempo_map"), vec![3840]);
}
