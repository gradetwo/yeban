//! T-FIX-2020695 regression (ISS-MYAC8749-11E733): `contributions:true`
//! with `format:"flac"` used to slip past the PCM-container guard (which
//! only rejected lossy mp3/ogg) and fail later with the cryptic internal
//! arithmetic error "母带负载字节数不是 3 的倍数"; async start accepted
//! the request and only failed in status, and async dryRun was false-green.
//! FLAC must be rejected up front, exactly like mp3/ogg, with the
//! `contributionsRequiresPcmContainer` reason and a corrective hint, on
//! the sync, async-start and dryRun paths alike.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))).expect("ToolCall")
}

fn fixture(tag: &str) -> (Domain, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "yeban-contrib-flac-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("fixture.yeban");
    let mut domain = Domain::new();
    let planned = domain::plan(
        &domain,
        &call(
            "yeban_open_project",
            json!({
                "path": path.to_string_lossy(),
                "create": true,
                "seed": { "trackCount": 2, "notes": [] }
            }),
        ),
    )
    .expect("plan open");
    domain::apply(&mut domain, planned).expect("apply open");
    (domain, dir)
}

fn plan_err(domain: &Domain, name: &str, args: Value) -> String {
    match domain::plan(domain, &call(name, args)) {
        Ok(_) => panic!("{name} must reject contributions with a non-PCM container at plan time"),
        Err(fault) => format!("{fault:?}"),
    }
}

fn assert_clean_rejection(fault: &str, format: &str) {
    assert!(
        fault.contains("contributionsRequiresPcmContainer"),
        "{format} rejection must carry the clean reason, got: {fault}"
    );
    assert!(
        fault.contains("hint"),
        "{format} rejection must carry a corrective hint, got: {fault}"
    );
    assert!(
        !fault.contains("不是 3 的倍数"),
        "{format} must not leak the internal arithmetic error, got: {fault}"
    );
}

#[test]
fn contributions_flac_rejected_cleanly_sync_async_and_dry() {
    let (domain, dir) = fixture("flac");
    let out = dir.join("x.flac");
    for (tool, extra) in [
        ("yeban_render_master", json!({})),
        ("yeban_render_master", json!({ "dryRun": true })),
        ("yeban_render_master_start", json!({})),
        ("yeban_render_master_start", json!({ "dryRun": true })),
    ] {
        let mut args = json!({
            "format": "flac",
            "path": out.to_string_lossy(),
            "overwrite": true,
            "frames": 48000,
            "contributions": true
        });
        args.as_object_mut()
            .expect("args object")
            .extend(extra.as_object().expect("extra object").clone());
        let fault = plan_err(&domain, tool, args);
        assert_clean_rejection(&fault, "flac");
    }
}

#[test]
fn contributions_lossy_contrast_and_wav_still_accepted() {
    let (domain, dir) = fixture("contrast");
    for format in ["mp3", "ogg"] {
        let out = dir.join(format!("x.{format}"));
        let fault = plan_err(
            &domain,
            "yeban_render_master_start",
            json!({
                "format": format,
                "path": out.to_string_lossy(),
                "overwrite": true,
                "frames": 48000,
                "contributions": true
            }),
        );
        assert_clean_rejection(&fault, format);
    }
    // PCM container contrast: async start planning must still accept
    // contributions with wav (plan only validates, no render runs).
    let out = dir.join("x.wav");
    domain::plan(
        &domain,
        &call(
            "yeban_render_master_start",
            json!({
                "format": "wav",
                "path": out.to_string_lossy(),
                "overwrite": true,
                "frames": 48000,
                "contributions": true
            }),
        ),
    )
    .expect("wav contributions must stay accepted");
}
