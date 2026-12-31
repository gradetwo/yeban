//! T-FIX-2020739 (ISS-MYAFNMFN-3304E7): a `render_master_start` killed with
//! SIGKILL mid-write leaves a hidden `.<name>.tmp-<ULID>` orphan. A fresh
//! process opening the project and a same-path `overwrite: true` re-render
//! both used to succeed silently with the orphan still beside the output.
//! Orphan render temps must be cleaned up or loudly disclosed, and a fresh
//! temp (possibly another live process still writing) must never be deleted.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const FRESH_ORPHAN: &str = ".kill.wav.tmp-01MB40SB1XJ4W7ASF18539XCN5";
const STALE_ORPHAN: &str = ".kill.wav.tmp-01MB40SB1XJ4W7ASF18539XCN6";
const DECOY: &str = ".kill.wav.tmp-backup";

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let value = domain::execute(domain, &call).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261231-orphan-render-temp-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn orphan_warnings(data: &Value) -> Vec<&Value> {
    data["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .filter(|warning| warning["code"] == "orphanTempFile")
        .collect()
}

fn warning_for<'a>(data: &'a Value, file_name: &str) -> Option<&'a Value> {
    orphan_warnings(data).into_iter().find(|warning| {
        warning["path"]
            .as_str()
            .is_some_and(|p| p.ends_with(file_name))
    })
}

#[test]
fn orphan_render_temp_is_disclosed_on_open_and_rerender_and_stale_one_cleaned() {
    let dir = scratch_dir("main");
    let project_path = dir.join("song.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": project_path.to_string_lossy(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{
                    "pitch": 69,
                    "startTick": 0,
                    "durationTicks": 3840,
                    "velocity": 100
                }]
            }
        }),
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));

    // Simulate the SIGKILL leftovers beside the render target.
    let fresh = dir.join(FRESH_ORPHAN);
    std::fs::write(&fresh, vec![0_u8; 20_480]).expect("plant fresh orphan");
    let stale = dir.join(STALE_ORPHAN);
    std::fs::write(&stale, vec![0_u8; 1_024]).expect("plant stale orphan");
    let stale_file = std::fs::OpenOptions::new()
        .write(true)
        .open(&stale)
        .expect("open stale orphan");
    stale_file
        .set_modified(SystemTime::now() - Duration::from_secs(7_200))
        .expect("backdate stale orphan");
    drop(stale_file);
    let decoy = dir.join(DECOY);
    std::fs::write(&decoy, b"user file, not a render temp").expect("plant decoy");

    // Fresh process: open must disclose the orphans, delete nothing fresh.
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );
    let fresh_warning = warning_for(&opened, FRESH_ORPHAN)
        .unwrap_or_else(|| panic!("open must disclose the fresh orphan: {opened}"));
    assert_eq!(fresh_warning["removed"], json!(false), "{fresh_warning}");
    assert_eq!(fresh_warning["bytes"], json!(20_480), "{fresh_warning}");
    assert!(
        warning_for(&opened, DECOY).is_none(),
        "non-ULID decoy must not be flagged: {opened}"
    );
    assert!(fresh.exists(), "open must not delete a fresh temp");
    assert!(decoy.exists(), "open must not touch the decoy");

    // Same-path overwrite re-render: fresh orphan disclosed and retained
    // (it may belong to a live writer), stale orphan cleaned and disclosed.
    let rendered = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "frames": 48000,
            "path": dir.join("kill.wav").to_string_lossy(),
            "overwrite": true,
        }),
    );
    let fresh_warning = warning_for(&rendered, FRESH_ORPHAN)
        .unwrap_or_else(|| panic!("re-render must disclose the fresh orphan: {rendered}"));
    assert_eq!(fresh_warning["removed"], json!(false), "{fresh_warning}");
    assert!(
        fresh.exists(),
        "re-render must not delete a fresh temp another live process may own"
    );
    let stale_warning = warning_for(&rendered, STALE_ORPHAN)
        .unwrap_or_else(|| panic!("re-render must disclose the stale orphan: {rendered}"));
    assert_eq!(stale_warning["removed"], json!(true), "{stale_warning}");
    assert!(!stale.exists(), "stale orphan must be cleaned up");
    assert!(
        warning_for(&rendered, DECOY).is_none(),
        "non-ULID decoy must not be flagged: {rendered}"
    );
    assert!(decoy.exists(), "re-render must not touch the decoy");
    let disclosed = rendered["orphanTempFiles"]
        .as_array()
        .expect("orphanTempFiles array on render receipt");
    assert_eq!(disclosed.len(), 2, "{rendered}");

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
