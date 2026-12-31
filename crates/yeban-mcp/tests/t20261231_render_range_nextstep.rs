//! T-FIX-2020893 (ISS-MYB1MGXJ-E1BCDB): an equal or reversed render
//! range (`960/960`, `1920/960`) was rejected, but `nextStep` deleted
//! the optional `startTick` and kept `endTick`, so replaying the
//! template verbatim succeeded and wrote a different `[0, 960)` export
//! to disk. The `0/0` template kept `endTick: 0` and failed again, and
//! an illegal `endTick` type was "corrected" to `0`, which is doomed
//! for any `startTick >= 0`. Every such template must keep the original
//! range semantics, be marked `needsReplacement`, and never replay
//! verbatim into a successful (or differently-scoped) export. The same
//! template serves `export_stems` and nested `outputs[]` ranges.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

/// Returns the whole JSON-RPC envelope: domain failures land in
/// `result.error.data`, request-layer type failures in `error.data`.
fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn next_step(envelope: &Value) -> Value {
    let domain = &envelope["result"]["error"]["data"]["nextStep"];
    if domain.is_object() {
        return domain.clone();
    }
    envelope["error"]["data"]["nextStep"].clone()
}

fn scratch_dir(label: &str) -> std::path::PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-render-range-nextstep-{}-{label}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn open_project(dispatcher: &mut Dispatcher, dir: &std::path::Path) {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": dir.join("project.yeban").display().to_string(),
            "create": true,
            "seed": { "trackCount": 0 }
        }),
    );
    assert_eq!(
        opened["result"]["status"], "success",
        "create scratch: {opened}"
    );
}

/// The template must demand replacement, keep both range endpoints
/// verbatim, and replaying it must not succeed.
fn assert_range_template(
    dispatcher: &mut Dispatcher,
    tool: &str,
    envelope: &Value,
    start: &Value,
    end: &Value,
) {
    assert_ne!(
        envelope["result"]["status"], "success",
        "rejected range must not succeed: {envelope}"
    );
    let next = next_step(envelope);
    assert_eq!(
        next["needsReplacement"], true,
        "range template must demand replacement: {next}"
    );
    let arguments = &next["arguments"];
    assert_eq!(
        &arguments["startTick"], start,
        "nextStep must keep the original startTick, not delete it: {next}"
    );
    assert_eq!(
        &arguments["endTick"], end,
        "nextStep must keep the original endTick verbatim: {next}"
    );
    let replay = call_tool(dispatcher, tool, arguments.clone());
    assert_ne!(
        replay["result"]["status"], "success",
        "verbatim replay must not export a different range: {replay}"
    );
}

#[test]
fn render_and_stems_invalid_range_next_step_keeps_original_range() {
    let dir = scratch_dir("ranges");
    let mut dispatcher = new_dispatcher();
    open_project(&mut dispatcher, &dir);

    for (start, end) in [(960_u64, 960_u64), (1920, 960), (0, 0)] {
        let out = dir.join(format!("render-{start}-{end}.wav"));
        let rejected = call_tool(
            &mut dispatcher,
            "yeban_render_master",
            json!({
                "path": out.display().to_string(),
                "format": "wav",
                "startTick": start,
                "endTick": end,
            }),
        );
        assert_range_template(
            &mut dispatcher,
            "yeban_render_master",
            &rejected,
            &json!(start),
            &json!(end),
        );
        assert!(
            !out.exists(),
            "no render file may be written for {start}/{end}"
        );

        let stems_dir = dir.join(format!("stems-{start}-{end}"));
        let rejected = call_tool(
            &mut dispatcher,
            "yeban_export_stems",
            json!({
                "outDir": stems_dir.display().to_string(),
                "startTick": start,
                "endTick": end,
            }),
        );
        assert_range_template(
            &mut dispatcher,
            "yeban_export_stems",
            &rejected,
            &json!(start),
            &json!(end),
        );
        assert!(
            !stems_dir.exists(),
            "no stems directory may be created for {start}/{end}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn illegal_end_tick_type_next_step_is_not_corrected_to_zero() {
    let dir = scratch_dir("illegal-type");
    let mut dispatcher = new_dispatcher();
    open_project(&mut dispatcher, &dir);

    let out = dir.join("illegal.wav");
    let rejected = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "path": out.display().to_string(),
            "format": "wav",
            "startTick": 0,
            "endTick": "960",
        }),
    );
    assert_range_template(
        &mut dispatcher,
        "yeban_render_master",
        &rejected,
        &json!(0),
        &json!("960"),
    );
    assert!(!out.exists(), "no render file may be written");

    let stems_dir = dir.join("stems-illegal");
    let rejected = call_tool(
        &mut dispatcher,
        "yeban_export_stems",
        json!({
            "outDir": stems_dir.display().to_string(),
            "startTick": 960,
            "endTick": -1,
        }),
    );
    assert_range_template(
        &mut dispatcher,
        "yeban_export_stems",
        &rejected,
        &json!(960),
        &json!(-1),
    );
    assert!(!stems_dir.exists(), "no stems directory may be created");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn outputs_nested_invalid_range_next_step_keeps_outputs() {
    let dir = scratch_dir("outputs");
    let mut dispatcher = new_dispatcher();
    open_project(&mut dispatcher, &dir);

    let out = dir.join("nested.wav");
    let outputs = json!([{
        "path": out.display().to_string(),
        "startTick": 960,
        "endTick": 960,
    }]);
    let rejected = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({ "format": "wav", "outputs": outputs }),
    );
    assert_ne!(
        rejected["result"]["status"], "success",
        "nested bad range must not succeed: {rejected}"
    );
    let next = next_step(&rejected);
    assert_eq!(
        next["needsReplacement"], true,
        "nested range template must demand replacement: {next}"
    );
    assert_eq!(
        next["arguments"]["outputs"], outputs,
        "nextStep must keep the original outputs range verbatim: {next}"
    );
    let replay = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        next["arguments"].clone(),
    );
    assert_ne!(
        replay["result"]["status"], "success",
        "verbatim replay must not export a different range: {replay}"
    );
    assert!(!out.exists(), "no render file may be written");
    let _ = std::fs::remove_dir_all(&dir);
}
