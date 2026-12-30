//! Regression: reloading an SFZ with different sample limits must apply the
//! requested limits instead of silently reusing the cached load and echoing
//! the original limits (ISS-MYA8UZ8A-755162).

use std::path::PathBuf;

use yeban_mcp::Dispatcher;
use yeban_mcp::security::Channel;
use yeban_mcp::security::{BearerToken, RunMode, ScopeSet};

fn write_wav(path: &std::path::Path) {
    let samples: [i16; 64] = [0; 64];
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

fn fixture(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sfz-limits-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    write_wav(&dir.join("a.wav"));
    write_wav(&dir.join("b.wav"));
    let sfz = dir.join("test.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=a.wav lokey=60 hikey=60 pitch_keycenter=60\n\
         <region> sample=b.wav lokey=62 hikey=62 pitch_keycenter=62\n",
    )
    .expect("write sfz");
    sfz
}

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(0);
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-sfz-limits/demo.yeban"),
            yeban_model::samples::filled_project(),
            false,
        )
        .expect("open in-memory");
    (dispatcher, authorization)
}

fn load(
    dispatcher: &mut Dispatcher,
    authorization: &str,
    sfz: &std::path::Path,
    extra: serde_json::Value,
) -> serde_json::Value {
    let mut arguments = serde_json::json!({ "path": sfz.display().to_string() });
    if let (Some(map), Some(extra)) = (arguments.as_object_mut(), extra.as_object()) {
        map.extend(extra.clone());
    }
    let call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": "load",
        "method": "tools/call",
        "params": { "name": "yeban_load_sfz", "arguments": arguments }
    })
    .to_string();
    let result = dispatcher
        .handle_line(Channel::Http, Some(authorization), &call)
        .response
        .expect("response")
        .result
        .expect("result");
    assert_eq!(
        result.get("status").and_then(|v| v.as_str()),
        Some("success"),
        "load_sfz must succeed: {result}"
    );
    result.get("data").cloned().unwrap_or_default()
}

fn has_budget_warning(data: &serde_json::Value) -> bool {
    data.get("warnings")
        .and_then(|v| v.as_array())
        .is_some_and(|warnings| {
            warnings
                .iter()
                .any(|w| w.get("code").and_then(|c| c.as_str()) == Some("sfzSampleBudgetTruncated"))
        })
}

#[test]
fn stricter_reload_applies_limits_instead_of_silent_reuse() {
    let sfz = fixture("stricter");
    let (mut dispatcher, authorization) = dispatcher();

    let first = load(&mut dispatcher, &authorization, &sfz, serde_json::json!({}));
    assert_eq!(first["reused"], serde_json::json!(false), "{first}");
    assert_eq!(first["silentRegionCount"], serde_json::json!(0), "{first}");
    assert_eq!(
        first["sampleLimits"]["maxSampleFiles"],
        serde_json::json!(1024)
    );
    assert_eq!(
        first["sampleLimits"]["maxSampleFrames"],
        serde_json::json!(134_217_728)
    );

    // Stricter frame budget on reload: must be applied, not silently ignored.
    let strict = load(
        &mut dispatcher,
        &authorization,
        &sfz,
        serde_json::json!({ "maxSampleFrames": 1, "maxSampleFiles": 1 }),
    );
    assert_eq!(strict["reused"], serde_json::json!(false), "{strict}");
    assert_ne!(strict["instrumentId"], first["instrumentId"], "{strict}");
    assert_eq!(
        strict["sampleLimits"]["maxSampleFiles"],
        serde_json::json!(1)
    );
    assert_eq!(
        strict["sampleLimits"]["maxSampleFrames"],
        serde_json::json!(1)
    );
    assert!(
        strict["silentRegionCount"].as_u64().unwrap_or(0) >= 1,
        "strict limits must silence regions: {strict}"
    );
    assert!(has_budget_warning(&strict), "{strict}");

    // Same limits again: genuine reuse of the strict load.
    let strict_again = load(
        &mut dispatcher,
        &authorization,
        &sfz,
        serde_json::json!({ "maxSampleFrames": 1, "maxSampleFiles": 1 }),
    );
    assert_eq!(
        strict_again["reused"],
        serde_json::json!(true),
        "{strict_again}"
    );
    assert_eq!(strict_again["instrumentId"], strict["instrumentId"]);
    assert_eq!(
        strict_again["sampleLimits"]["maxSampleFrames"],
        serde_json::json!(1)
    );

    // File-count limit alone, stricter than the cached default load.
    let files_only = load(
        &mut dispatcher,
        &authorization,
        &sfz,
        serde_json::json!({ "maxSampleFiles": 1 }),
    );
    assert_eq!(
        files_only["reused"],
        serde_json::json!(false),
        "{files_only}"
    );
    assert_eq!(
        files_only["sampleLimits"]["maxSampleFiles"],
        serde_json::json!(1)
    );
    assert_eq!(
        files_only["sampleLimits"]["maxSampleFrames"],
        serde_json::json!(134_217_728)
    );
    assert_eq!(
        files_only["silentRegionCount"],
        serde_json::json!(1),
        "{files_only}"
    );
    assert!(has_budget_warning(&files_only), "{files_only}");

    // Back to defaults: the original default load is reused truthfully.
    let defaults = load(&mut dispatcher, &authorization, &sfz, serde_json::json!({}));
    assert_eq!(defaults["reused"], serde_json::json!(true), "{defaults}");
    assert_eq!(defaults["instrumentId"], first["instrumentId"]);
    assert_eq!(defaults["silentRegionCount"], serde_json::json!(0));
    assert!(!has_budget_warning(&defaults), "{defaults}");
}

#[test]
fn strict_first_then_default_reload_applies_default_limits() {
    let sfz = fixture("strict-first");
    let (mut dispatcher, authorization) = dispatcher();

    let strict = load(
        &mut dispatcher,
        &authorization,
        &sfz,
        serde_json::json!({ "maxSampleFrames": 1, "maxSampleFiles": 1 }),
    );
    assert_eq!(strict["reused"], serde_json::json!(false), "{strict}");
    assert!(
        strict["silentRegionCount"].as_u64().unwrap_or(0) >= 1,
        "{strict}"
    );
    assert!(has_budget_warning(&strict), "{strict}");

    let defaults = load(&mut dispatcher, &authorization, &sfz, serde_json::json!({}));
    assert_eq!(defaults["reused"], serde_json::json!(false), "{defaults}");
    assert_ne!(defaults["instrumentId"], strict["instrumentId"]);
    assert_eq!(
        defaults["silentRegionCount"],
        serde_json::json!(0),
        "{defaults}"
    );
    assert_eq!(
        defaults["sampleLimits"]["maxSampleFiles"],
        serde_json::json!(1024)
    );
    assert!(!has_budget_warning(&defaults), "{defaults}");
}
