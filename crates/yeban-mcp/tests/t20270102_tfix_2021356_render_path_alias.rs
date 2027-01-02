//! T-FIX-2021356 / ISS-MYCGP87O-D0DB02:
//!
//! The in-flight output-path placeholder of `yeban_render_master_start`
//! compared raw path strings, so an alias of the in-flight target
//! (`real/./alias.wav`, or via a symlinked directory) bypassed the
//! `renderOutputPathInUse` admission check: the second start was
//! accepted/queued and only failed asynchronously after the first job
//! finished. An alias of the in-flight target must be refused at start
//! time exactly like the identical string path, regardless of overwrite.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn run_tool_err(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(
        value["status"],
        json!("error"),
        "{name} should have failed: {value}"
    );
    value
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021356-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn wait_terminal(domain: &mut Domain, render_id: &str) -> Value {
    let started = std::time::Instant::now();
    loop {
        let status = run_tool(
            domain,
            "yeban_render_master_status",
            json!({ "renderId": render_id, "includeResult": true }),
        );
        if status["state"] != json!("rendering") {
            return status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "timeout waiting for render {render_id}; last status: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_path_in_use_conflict(conflict: &Value, id_first: &str) {
    assert_eq!(
        conflict["error"]["code"],
        json!("CONFLICT"),
        "alias start must be a CONFLICT, not accepted/queued: {conflict}"
    );
    let data = &conflict["error"]["data"];
    assert_eq!(data["reason"], json!("renderOutputPathInUse"), "{conflict}");
    assert_eq!(
        data["existingRenderId"].as_str(),
        Some(id_first),
        "conflict must name the in-flight task: {conflict}"
    );
    assert_eq!(data["stateChanged"], json!(false), "{conflict}");
    assert_eq!(data["retryable"], json!(false), "{conflict}");
}

fn start_first(domain: &mut Domain, out: &std::path::Path) -> String {
    let first = run_tool(
        domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": out.to_string_lossy(),
                "durationSeconds": 60, "threads": 1, "overwrite": false }),
    );
    first["renderId"]
        .as_str()
        .expect("renderId first")
        .to_owned()
}

#[test]
fn dot_segment_alias_of_inflight_path_is_refused_at_start() {
    let dir = scratch_dir("dot");
    let real = dir.join("real");
    std::fs::create_dir_all(&real).expect("create real dir");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );

    let out = real.join("alias.wav");
    let id_first = start_first(&mut domain, &out);

    // `real/./alias.wav` is the same file as the in-flight target.
    let dot_alias = format!("{}/./alias.wav", real.to_string_lossy());
    let conflict = run_tool_err(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dot_alias,
                "durationSeconds": 2, "threads": 1, "overwrite": false }),
    );
    assert_path_in_use_conflict(&conflict, &id_first);

    // `real/sub/../alias.wav` too, even with an overwrite grant.
    std::fs::create_dir_all(real.join("sub")).expect("create sub dir");
    let dotdot_alias = format!("{}/sub/../alias.wav", real.to_string_lossy());
    let conflict = run_tool_err(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": dotdot_alias,
                "durationSeconds": 2, "threads": 1, "overwrite": true }),
    );
    assert_path_in_use_conflict(&conflict, &id_first);

    let terminal = wait_terminal(&mut domain, &id_first);
    assert_eq!(
        terminal["state"],
        json!("done"),
        "first terminal: {terminal}"
    );
    assert_eq!(terminal["outputFile"]["exists"], json!(true), "{terminal}");
}

#[test]
fn symlink_dir_alias_of_inflight_path_is_refused_at_start() {
    let dir = scratch_dir("symlink");
    let real = dir.join("real");
    std::fs::create_dir_all(&real).expect("create real dir");
    let link = dir.join("linkdir");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&real, &link);
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&real, &link);
    #[cfg(not(any(unix, windows)))]
    let linked: std::io::Result<()> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no symlink API on this platform",
    ));
    if let Err(error) = linked {
        // Loud skip: symlink creation unavailable (e.g. Windows without
        // privilege); the ./ alias test still covers normalization.
        eprintln!("SKIP symlink_dir_alias: cannot create symlink: {error}");
        return;
    }

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );

    let out = real.join("alias.wav");
    let id_first = start_first(&mut domain, &out);

    // `linkdir/alias.wav` resolves to the in-flight target file.
    let link_alias = link.join("alias.wav");
    let conflict = run_tool_err(
        &mut domain,
        "yeban_render_master_start",
        json!({ "format": "wav", "path": link_alias.to_string_lossy(),
                "durationSeconds": 2, "threads": 1, "overwrite": false }),
    );
    assert_path_in_use_conflict(&conflict, &id_first);

    let terminal = wait_terminal(&mut domain, &id_first);
    assert_eq!(
        terminal["state"],
        json!("done"),
        "first terminal: {terminal}"
    );
    assert_eq!(terminal["outputFile"]["exists"], json!(true), "{terminal}");
}
