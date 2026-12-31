//! T-FIX-2020600: theory `propose_section` with an exotic scale must not
//! silently generate out-of-scale harmony.
//!
//! ISS-MYA2C2LA-62D798: ballad's default progression (I-vi-IV-V roman
//! qualities) over "C whole tone" produced chords C/A#m/F#/G# whose chord
//! tones leave the scale while the melody stays in it, with warnings=[].
//! The progression qualities may stand, but the clash must be disclosed.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn propose_theory(scale: &str) -> Value {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let call = |dispatcher: &mut Dispatcher, tool: &str, arguments: Value| -> Value {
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
        serde_json::to_value(resp).expect("serialize response")["result"].clone()
    };
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban_2020600_{}_{}_{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let opened = call(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 0 } }),
    );
    assert_eq!(opened["status"], "success", "create scratch: {opened}");
    call(
        &mut dispatcher,
        "yeban_propose_section",
        json!({
            "materialSource": "theory",
            "sectionName": "Ex",
            "bars": 4,
            "stylePreset": "ballad",
            "scale": scale,
            "includeMelody": true,
            "melodySeed": 3,
            "autoMerge": true,
        }),
    )
}

fn out_of_scale_warning(result: &Value) -> Option<Value> {
    result["data"]["warnings"].as_array().and_then(|warnings| {
        warnings
            .iter()
            .find(|warning| warning["code"] == "harmonyOutOfScale")
            .cloned()
    })
}

#[test]
fn exotic_scale_default_progression_discloses_out_of_scale_harmony() {
    for scale in ["C whole tone", "C harmonic minor"] {
        let result = propose_theory(scale);
        assert_eq!(result["status"], "success", "{scale}: {result}");
        let warning = out_of_scale_warning(&result)
            .unwrap_or_else(|| panic!("{scale} must disclose out-of-scale harmony: {result}"));
        assert!(
            warning["scale"].as_str().is_some_and(|s| !s.is_empty()),
            "{scale} warning names the scale: {warning}"
        );
        let chords = warning["chords"].as_array().expect("warning chords");
        assert!(
            !chords.is_empty(),
            "{scale} warning lists chords: {warning}"
        );
        for chord in chords {
            assert!(
                chord["outOfScalePitchClasses"]
                    .as_array()
                    .is_some_and(|pcs| !pcs.is_empty()),
                "{scale} chord lists out-of-scale pitch classes: {chord}"
            );
        }
    }
}

#[test]
fn diatonic_major_progression_has_no_out_of_scale_warning() {
    let result = propose_theory("C major");
    assert_eq!(result["status"], "success", "C major: {result}");
    assert!(
        out_of_scale_warning(&result).is_none(),
        "C major I-vi-IV-V is diatonic and must not warn: {result}"
    );
}
