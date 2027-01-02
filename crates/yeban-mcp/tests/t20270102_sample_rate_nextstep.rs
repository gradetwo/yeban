//! T-FIX-2021222 (ISS-MYCABQYZ-75A0EC): an illegal `sampleRate` must
//! not be "repaired" in `nextStep` by deleting the optional field
//! (replay exports at the project/default rate) or rewriting it to a
//! guessed legal rate (nearest/first candidate/clamped bound): both
//! replay into a successful export at a sample rate nobody asked
//! for. The template must keep the rejected value verbatim, be
//! marked `needsReplacement`, and make the caller pick a legal rate
//! explicitly.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(&resp).expect("serialize response");
    value["result"].clone()
}

fn open_project(dispatcher: &mut Dispatcher, tag: &str) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-sample-rate-nextstep-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("project.yeban");
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "RateNext" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    dir.display().to_string()
}

fn assert_rate_kept(resp: &Value, rejected: u64, label: &str) {
    assert_ne!(resp["status"], "success", "{label} must reject: {resp}");
    let data = &resp["error"]["data"];
    let next = &data["nextStep"];
    assert_eq!(
        next["arguments"]["sampleRate"], rejected,
        "{label}: nextStep must keep the rejected sampleRate verbatim \
         (not deleted, not rewritten): {resp}"
    );
    assert_eq!(
        next["needsReplacement"], true,
        "{label}: nextStep must be marked needsReplacement: {resp}"
    );
}

#[test]
fn t20270102_sample_rate_nextstep_never_deletes_or_rewrites() {
    let mut dispatcher = new_dispatcher();
    let dir = open_project(&mut dispatcher, "main");

    // export_stems: unsupported rate; the error carries `supported`,
    // which the sanitizer ignored, deleting the optional field so a
    // verbatim replay exported stems at the project rate.
    let stems = call_tool(
        &mut dispatcher,
        "yeban_export_stems",
        json!({ "outDir": format!("{dir}/stems"), "sampleRate": 12345 }),
    );
    assert_rate_kept(&stems, 12345, "export_stems");

    // render_master mp3: 96000 is a legal project rate but not an
    // MPEG rate; deleting it replayed an mp3 at the project rate.
    let mp3 = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "path": format!("{dir}/master.mp3"),
            "format": "mp3",
            "sampleRate": 96000,
            "frames": 48000
        }),
    );
    assert_rate_kept(&mp3, 96000, "render_master mp3");

    // render_master wav: rate outside the canonical enum.
    let wav = call_tool(
        &mut dispatcher,
        "yeban_render_master",
        json!({
            "path": format!("{dir}/master.wav"),
            "format": "wav",
            "sampleRate": 12345,
            "frames": 48000
        }),
    );
    assert_rate_kept(&wav, 12345, "render_master wav");
}
