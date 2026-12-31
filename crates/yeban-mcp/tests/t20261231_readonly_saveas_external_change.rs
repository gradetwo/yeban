//! T-FIX-2020596: a readOnly session save-as after the source file was
//! externally replaced must not silently fork the stale snapshot.
//!
//! ISS-MYA1CB4T-6F203A: writer-session save loud-refuses an external change
//! (`externalFileChanged`), but readOnly save-as skipped that guard entirely:
//! `saved=true`, no warnings, and the fork carried the stale snapshot while
//! the original had moved on. Save-as must run the same on-disk identity
//! check against the source file and refuse unless `force: true` explicitly
//! accepts forking the stale snapshot.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

struct Harness {
    dispatcher: Dispatcher,
    dir: PathBuf,
}

impl Harness {
    fn new(tag: &str) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("yeban_2020596_{tag}_{}_{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir scratch");
        let token = BearerToken::generate().token;
        Self {
            dispatcher: Dispatcher::new(token, ScopeSet::all(), RunMode::Production),
            dir,
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let line = json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        })
        .to_string();
        let resp = self
            .dispatcher
            .handle_line(Channel::Stdio, None, &line)
            .response
            .expect("rpc response");
        serde_json::to_value(resp).expect("serialize response")["result"].clone()
    }

    /// Create the V1 project, close it, reopen readOnly, then externally
    /// replace the file bytes with a newer saved copy. Returns the paths.
    fn stale_readonly_session(&mut self) -> (PathBuf, PathBuf) {
        let path = self.dir.join("song.yeban");
        let created = self.call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
        );
        assert_eq!(created["status"], "success", "create V1: {created}");
        let closed = self.call("yeban_close_project", json!({}));
        assert_eq!(closed["status"], "success", "close V1: {closed}");

        let opened = self.call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "readOnly": true }),
        );
        assert_eq!(opened["status"], "success", "open readOnly: {opened}");
        assert_eq!(opened["data"]["readOnly"], true, "readOnly open: {opened}");

        // A newer saved copy replaces the file bytes behind the session.
        let newer = self.dir.join("newer.yeban");
        let mut other = Harness::new("newer");
        let made = other.call(
            "yeban_open_project",
            json!({ "path": newer.to_string_lossy(), "create": true, "seed": { "trackCount": 3 } }),
        );
        assert_eq!(made["status"], "success", "create newer copy: {made}");
        let _ = other.call("yeban_close_project", json!({}));
        std::fs::copy(&newer, &path).expect("external replacement");
        (path, self.dir.join("fork.yeban"))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn readonly_save_as_after_external_replacement_refuses_stale_fork() {
    let mut harness = Harness::new("refuse");
    let (path, fork) = harness.stale_readonly_session();

    let refused = harness.call(
        "yeban_save_project",
        json!({ "path": fork.to_string_lossy() }),
    );
    assert_eq!(refused["status"], "error", "save-as must refuse: {refused}");
    assert_eq!(
        refused["error"]["data"]["reason"], "externalFileChanged",
        "save-as names the external change: {refused}"
    );
    assert_eq!(
        refused["error"]["data"]["path"],
        Value::from(path.to_string_lossy().to_string()),
        "refusal names the changed source file: {refused}"
    );
    assert!(!fork.exists(), "no stale fork may be written");

    // The session is untouched: still readOnly on the original path.
    let query = harness.call("yeban_query_project", json!({}));
    assert_eq!(query["status"], "success", "query after refusal: {query}");
    assert_eq!(
        query["data"]["activePath"],
        Value::from(path.to_string_lossy().to_string()),
        "session still on source: {query}"
    );
}

#[test]
fn readonly_save_as_force_explicitly_accepts_stale_fork() {
    let mut harness = Harness::new("force");
    let (_path, fork) = harness.stale_readonly_session();

    let saved = harness.call(
        "yeban_save_project",
        json!({ "path": fork.to_string_lossy(), "force": true }),
    );
    assert_eq!(saved["status"], "success", "force save-as: {saved}");
    assert_eq!(saved["data"]["saved"], true, "force save-as: {saved}");
    assert!(fork.exists(), "explicit force writes the fork");
}

#[test]
fn readonly_save_as_unchanged_source_still_succeeds() {
    let mut harness = Harness::new("control");
    let path = harness.dir.join("song.yeban");
    let fork = harness.dir.join("fork.yeban");
    let created = harness.call(
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    assert_eq!(created["status"], "success", "create: {created}");
    let _ = harness.call("yeban_close_project", json!({}));
    let opened = harness.call(
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "readOnly": true }),
    );
    assert_eq!(opened["status"], "success", "open readOnly: {opened}");

    let saved = harness.call(
        "yeban_save_project",
        json!({ "path": fork.to_string_lossy() }),
    );
    assert_eq!(saved["status"], "success", "unchanged save-as: {saved}");
    assert_eq!(saved["data"]["saved"], true, "unchanged save-as: {saved}");
    assert!(fork.exists(), "control fork written");
}

#[test]
fn writer_save_and_save_as_after_external_replacement_both_refuse() {
    let mut harness = Harness::new("writer");
    let path = harness.dir.join("song.yeban");
    let fork = harness.dir.join("fork.yeban");
    let created = harness.call(
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    assert_eq!(created["status"], "success", "create: {created}");
    std::fs::write(&path, b"externally-replaced-bytes").expect("external replacement");

    let in_place = harness.call("yeban_save_project", json!({}));
    assert_eq!(in_place["status"], "error", "writer save: {in_place}");
    assert_eq!(
        in_place["error"]["data"]["reason"], "externalFileChanged",
        "writer save: {in_place}"
    );
    let save_as = harness.call(
        "yeban_save_project",
        json!({ "path": fork.to_string_lossy() }),
    );
    assert_eq!(save_as["status"], "error", "writer save-as: {save_as}");
    assert_eq!(
        save_as["error"]["data"]["reason"], "externalFileChanged",
        "writer save-as: {save_as}"
    );
    assert!(!fork.exists(), "no stale fork may be written");
}
