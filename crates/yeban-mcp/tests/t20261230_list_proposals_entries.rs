//! Regression tests (T-FIX-2020517, ISS-MY9YTWFE-195BB9): a pending freeze
//! proposal must be discoverable through the standard MCP surfaces.
//! `yeban_freeze_track` with `autoMerge:false` carries the new
//! `proposalId` at the top of `data`, in `structuredContent`, and in the
//! `content` text; `yeban_list_proposals` returns the `proposals` entry
//! array (id/kind/title/status/...) in `structuredContent`, with the
//! `kind:"freeze"` filter returning the same entry. Before the fix the
//! structured content held only scalar counts, so a client reading the
//! standard surfaces could not learn the pending proposal's id or kind.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::output_schema;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

struct Fixture {
    dispatcher: Dispatcher,
    authorization: String,
    dir: PathBuf,
    track_id: String,
    seq: u64,
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-list-proposals-entries-{tag}-{}-{}",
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

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch_dir(tag);
        let token = BearerToken::generate().token;
        let authorization = format!("Bearer {}", token.expose());
        let mut fixture = Self {
            dispatcher: Dispatcher::new(token, ScopeSet::all(), RunMode::Production),
            authorization,
            dir: dir.clone(),
            track_id: String::new(),
            seq: 0,
        };
        fixture.dispatcher.domain_mut().set_now_ms(0);
        let path = dir.join("proj.yeban");
        let opened = fixture.call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                    "seed": { "trackCount": 1 } }),
        );
        assert_eq!(opened["status"], json!("success"), "open failed: {opened}");
        let query = fixture.call(
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["data"]["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned();
        fixture.track_id = query["data"]["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .find(|id| id.as_str() != master)
            .expect("seeded track")
            .clone();
        fixture
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.seq += 1;
        let line = json!({
            "jsonrpc": "2.0",
            "id": self.seq,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })
        .to_string();
        let outcome = self
            .dispatcher
            .handle_line(Channel::Http, Some(&self.authorization), &line);
        let response = outcome.response.expect("response");
        match response.result {
            Some(result) => result,
            None => response
                .error
                .map(|error| serde_json::to_value(error).expect("error value"))
                .unwrap_or(Value::Null),
        }
    }
}

fn content_text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

#[test]
fn pending_freeze_proposal_is_listed_with_entries_and_id() {
    let mut fx = Fixture::new("freeze");

    let frozen = fx.call(
        "yeban_freeze_track",
        json!({ "trackId": fx.track_id, "autoMerge": false }),
    );
    assert_eq!(frozen["status"], json!("success"), "{frozen}");
    let proposal_id = frozen["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("nested proposal id")
        .to_owned();
    assert_eq!(
        frozen["data"]["proposalId"],
        json!(proposal_id),
        "freeze receipt must carry top-level proposalId: {frozen}"
    );
    assert_eq!(
        frozen["structuredContent"]["proposalId"],
        json!(proposal_id),
        "structuredContent must carry proposalId: {frozen}"
    );
    assert!(
        content_text(&frozen).contains(&proposal_id),
        "content text must name the proposalId: {frozen}"
    );

    let listed = fx.call("yeban_list_proposals", json!({}));
    assert_eq!(listed["status"], json!("success"), "{listed}");
    let entries = listed["structuredContent"]["proposals"]
        .as_array()
        .expect("structuredContent proposals entry array");
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["proposalId"], json!(proposal_id), "{listed}");
    assert_eq!(entries[0]["kind"], json!("freeze"), "{listed}");
    assert_eq!(entries[0]["status"], json!("open"), "{listed}");
    assert!(
        entries[0]["title"].as_str().is_some_and(|t| !t.is_empty()),
        "{listed}"
    );
    assert!(
        content_text(&listed).contains(&proposal_id),
        "content text must name listed proposal ids: {listed}"
    );

    // The kind filter returns the same entry, not just a count.
    let filtered = fx.call("yeban_list_proposals", json!({ "kind": "freeze" }));
    assert_eq!(filtered["structuredContent"]["filteredCount"], json!(1));
    assert_eq!(
        filtered["structuredContent"]["proposals"][0]["proposalId"],
        json!(proposal_id),
        "{filtered}"
    );

    // A non-matching kind returns no entries but keeps the open total.
    let other = fx.call("yeban_list_proposals", json!({ "kind": "notes" }));
    assert_eq!(other["structuredContent"]["proposals"], json!([]));
    assert_eq!(other["structuredContent"]["openCount"], json!(1));

    // Both tools declare an output schema that the real data satisfies.
    for (tool, result) in [
        ("yeban_freeze_track", &frozen),
        ("yeban_list_proposals", &listed),
    ] {
        assert!(
            output_schema::COVERED_TOOLS.contains(&tool),
            "{tool} must be registered in COVERED_TOOLS"
        );
        let schema = output_schema::for_tool(tool).expect("output schema");
        output_schema::validate(&schema, &result["data"])
            .unwrap_or_else(|violation| panic!("{tool} data violates schema: {violation}"));
    }

    let _ = std::fs::remove_dir_all(&fx.dir);
}
