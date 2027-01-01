//! Diagnostic bundles must not leak credentials from config.json or logs.
//! ISS-MXVJWPB4-765B6B: nested objects and arrays in settings/config were
//! copied verbatim, while path redaction only replaced $HOME.

use yeban_diagnostics::{collect_bundle_from, redact, redact_secret_values};

#[test]
fn json_nested_and_array_credentials_are_masked() {
    let raw = r#"{
        "api_key": "sk-live-secret",
        "nested": {"password": "hunter2", "keep": "visible"},
        "servers": [{"token": "tok-1", "name": "primary"}],
        "apiKeys": ["k1", "k2"],
        "token_count": 3,
        "path": "/music/take.wav"
    }"#;
    let out = redact_secret_values(raw);
    for secret in ["sk-live-secret", "hunter2", "tok-1", "k1", "k2"] {
        assert!(!out.contains(secret), "credential leaked ({secret}): {out}");
    }
    assert!(out.contains(r#""api_key": "<redacted>""#), "{out}");
    assert!(out.contains(r#""password": "<redacted>""#), "{out}");
    assert!(out.contains(r#""token": "<redacted>""#), "{out}");
    assert!(
        out.contains(r#""apiKeys": ["<redacted>", "<redacted>"]"#),
        "{out}"
    );
    // Non-credential fields stay readable so diagnostics remain useful.
    assert!(out.contains(r#""keep": "visible""#), "{out}");
    assert!(out.contains(r#""token_count": 3"#), "{out}");
    assert!(out.contains(r#""name": "primary""#), "{out}");
}

#[test]
fn log_and_header_key_value_credentials_are_masked() {
    let log =
        "password=hunter2 level=info\nAuthorization: Bearer tok-abc\napi_key: sk-123\nkeep=visible";
    let out = redact_secret_values(log);
    for secret in ["hunter2", "tok-abc", "sk-123"] {
        assert!(!out.contains(secret), "credential leaked ({secret}): {out}");
    }
    assert!(out.contains("level=info"), "{out}");
    assert!(out.contains("keep=visible"), "{out}");
    assert!(out.contains("Authorization: Bearer <redacted>"), "{out}");
}

#[test]
fn collect_bundle_redacts_secret_fields_from_settings_file() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-diag-secret-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let settings = dir.join("settings.json");
    std::fs::write(
        &settings,
        r#"{"audio_output_device":"speakers","svs":{"api_key":"sk-secret"}}"#,
    )
    .expect("write settings");
    let collected = collect_bundle_from(Some(&settings), None, None, vec![], vec![]);
    assert!(collected.config_json.contains("speakers"));
    assert!(
        !collected.config_json.contains("sk-secret"),
        "{}",
        collected.config_json
    );
    assert!(collected.config_json.contains("<redacted>"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn binary_entries_stay_untouched() {
    let binary = [0xff_u8, 0x00, b'p', b'a', b's', b's'];
    assert_eq!(redact(&binary), binary);
}
