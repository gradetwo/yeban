//! Regression T-FIX-2021138 (ISS-MYC7AXD6-F30518): `yeban_correct_pitch`
//! `tuningHz` accepted any value in (0, 20000] — 1e-308 (underflows to
//! 0.0 as f32), 1 and 20000 all passed, and dryRun answered
//! `wouldSubmit: true` with no warning. A4 tuning must stay in the
//! plausible [380, 480] Hz band (baroque 415 … modern 440–446, with
//! margin), rejected loudly on both the real and dryRun paths, and a
//! non-number `tuningHz` must not silently fall back to 440.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn call_tool(dispatcher: &mut Dispatcher, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": "yeban_correct_pitch", "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    {
        let v = serde_json::to_value(resp).expect("serialize response");
        if v["result"].is_null() {
            v
        } else {
            v["result"].clone()
        }
    }
}

fn args(tuning: Value, dry_run: bool) -> Value {
    json!({
        "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        "clipId": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
        "keyRoot": 0,
        "scale": "major",
        "tuningHz": tuning,
        "dryRun": dry_run,
    })
}

#[test]
fn absurd_tuning_hz_is_rejected_on_real_and_dry_run_paths() {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    for tuning in [
        json!(1e-308),
        json!(1),
        json!(379.9),
        json!(480.1),
        json!(20000),
    ] {
        for dry_run in [false, true] {
            let resp = call_tool(&mut dispatcher, args(tuning.clone(), dry_run));
            assert_eq!(
                resp["status"], "error",
                "tuning={tuning} dryRun={dry_run}: {resp}"
            );
            assert_eq!(
                resp["error"]["code"], "INVALID_PARAMETER_RANGE",
                "tuning={tuning} dryRun={dry_run}: {resp}"
            );
            let data = &resp["error"]["data"];
            assert_eq!(data["reason"], "tuningHzOutOfRange", "{resp}");
            assert_eq!(data["parameter"], "tuningHz", "{resp}");
            assert_eq!(data["minHz"], 380.0, "{resp}");
            assert_eq!(data["maxHz"], 480.0, "{resp}");
            assert!(
                !resp.to_string().contains("wouldSubmit"),
                "dryRun must not promise submission: {resp}"
            );
        }
    }
    // Non-number tuningHz must not silently default to 440: the schema
    // layer rejects it loudly before the domain parse.
    let resp = call_tool(&mut dispatcher, args(json!("440"), true));
    let text = resp.to_string();
    assert!(text.contains("invalidParamType"), "{resp}");
    assert!(!text.contains("wouldSubmit"), "{resp}");
}

#[test]
fn plausible_tuning_hz_passes_validation() {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    for tuning in [380.0, 415.3, 432.0, 440.0, 446.0, 480.0] {
        let resp = call_tool(&mut dispatcher, args(json!(tuning), true));
        // No project is open in this dispatcher, so a valid tuningHz gets
        // past parameter validation and fails later — never with the
        // tuning range error.
        assert_ne!(
            resp["error"]["data"]["reason"], "tuningHzOutOfRange",
            "tuning={tuning}: {resp}"
        );
    }
}
