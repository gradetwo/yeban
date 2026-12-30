//! T-FIX-2020681 (ISS-MYA8IQ4H-364975): a combining-only name such as
//! U+0301 alone (no base character, renders invisible) was accepted and
//! persisted for track / section / scene / clip / title with no warning,
//! and NFC "Café" plus NFD "Cafe\u{301}" tracks coexisted silently with
//! each exact form resolving by trackName. Baseless names must now reject
//! loudly on every name surface, written names are NFC-normalized so the
//! visually identical duplicate hits the duplicate-name guard, and name
//! lookup treats canonical equivalents as the same name (ambiguous when
//! both legacy forms exist). Legitimate names with a visible base —
//! including a base plus combining marks — stay accepted.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn edit(dispatcher: &mut Dispatcher, ops: Vec<Value>) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

fn scratch_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "yeban_combining_only_{tag}_{}_{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

fn open_scratch(dispatcher: &mut Dispatcher, tag: &str) {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": scratch_path(tag).to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1 }
        }),
    );
    assert_eq!(opened["status"], "success", "create scratch: {opened}");
}

fn query(dispatcher: &mut Dispatcher, fields: Value) -> Value {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": fields, "limit": 1000 }),
    );
    assert_eq!(q["status"], "success", "query: {q}");
    q["data"]["project"].clone()
}

fn seed_track_id(dispatcher: &mut Dispatcher) -> String {
    let project = query(dispatcher, json!(["tracks", "master_bus_track_id"]));
    let master = project["master_bus_track_id"].as_str().expect("master");
    project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seed track")
        .clone()
}

fn assert_rejected(value: &Value, what: &str) {
    assert_eq!(value["isError"], true, "{what} must reject: {value}");
}

/// Baseless / render-invisible names: combining marks alone, several
/// marks, marks with spaces, an enclosing mark, a variation selector,
/// and a mark from another script.
const BASELESS: &[&str] = &[
    "\u{301}",
    "\u{300}\u{301}\u{302}",
    " \u{301} ",
    "\u{488}",
    "\u{fe0f}",
    "\u{5b0}",
    "\u{20d0}",
];

#[test]
fn combining_only_names_rejected_on_all_surfaces() {
    let mut d = new_dispatcher();

    // Title at project creation.
    let bad_title = call_tool(
        &mut d,
        "yeban_open_project",
        json!({
            "path": scratch_path("title").to_string_lossy(),
            "create": true,
            "title": "\u{301}",
            "seed": { "trackCount": 1 }
        }),
    );
    assert_rejected(&bad_title, "create title combining-only");

    open_scratch(&mut d, "surfaces");
    let track_id = seed_track_id(&mut d);

    for bad in BASELESS {
        // Track creation and rename.
        let new_id = EntityId::new().to_canonical_string();
        assert_rejected(
            &edit(
                &mut d,
                vec![json!({ "kind": "addTrack", "trackId": new_id,
                             "name": bad, "trackKind": "Midi" })],
            ),
            &format!("addTrack name {bad:?}"),
        );
        assert_rejected(
            &edit(
                &mut d,
                vec![json!({ "kind": "setTrackName", "trackId": track_id,
                             "name": bad })],
            ),
            &format!("setTrackName {bad:?}"),
        );
        // Section creation.
        let section_id = EntityId::new().to_canonical_string();
        assert_rejected(
            &edit(
                &mut d,
                vec![json!({ "kind": "setSection", "section": {
                    "sectionId": section_id, "create": true, "name": bad,
                    "startTick": 0, "endTick": 960 } })],
            ),
            &format!("setSection name {bad:?}"),
        );
        // Scene creation.
        let scene_id = EntityId::new().to_canonical_string();
        assert_rejected(
            &edit(
                &mut d,
                vec![json!({ "kind": "setScene", "scene": {
                    "sceneId": scene_id, "create": true, "name": bad } })],
            ),
            &format!("setScene name {bad:?}"),
        );
        // Clip creation.
        let clip_id = EntityId::new().to_canonical_string();
        assert_rejected(
            &call_tool(
                &mut d,
                "yeban_edit_notes",
                json!({
                    "trackId": track_id, "create": true, "clipId": clip_id,
                    "clipName": bad, "autoMerge": true,
                    "ops": [{ "kind": "add", "note": {
                        "pitch": 60, "startTick": 0, "durationTicks": 480 } }]
                }),
            ),
            &format!("create clipName {bad:?}"),
        );
        // Title rename.
        assert_rejected(
            &edit(&mut d, vec![json!({ "kind": "setTitle", "title": bad })]),
            &format!("setTitle {bad:?}"),
        );
    }

    // Nothing baseless persisted: only the seed track exists and its name
    // still has a visible base.
    let project = query(&mut d, json!(["tracks", "sections", "scenes", "title"]));
    let names: Vec<&str> = project["tracks"]
        .as_object()
        .expect("tracks")
        .values()
        .filter_map(|track| track["name"].as_str())
        .collect();
    assert!(
        names.iter().all(|name| !BASELESS.contains(name)),
        "baseless track name persisted: {names:?}"
    );
    assert_ne!(
        project["title"],
        json!("\u{301}"),
        "baseless title persisted"
    );
}

#[test]
fn nfc_nfd_visually_identical_names_collide_loudly() {
    let mut d = new_dispatcher();
    open_scratch(&mut d, "nfcnfd");

    let nfc_id = EntityId::new().to_canonical_string();
    let added = edit(
        &mut d,
        vec![json!({ "kind": "addTrack", "trackId": nfc_id,
                     "name": "Caf\u{e9}", "trackKind": "Midi" })],
    );
    assert_eq!(added["status"], "success", "add NFC track: {added}");

    // The NFD twin is the same visible name: duplicate guard, not a
    // second indistinguishable track.
    let nfd_id = EntityId::new().to_canonical_string();
    let twin = edit(
        &mut d,
        vec![json!({ "kind": "addTrack", "trackId": nfd_id,
                     "name": "Cafe\u{301}", "trackKind": "Midi" })],
    );
    assert_rejected(&twin, "addTrack NFD twin of NFC name");
    assert_eq!(
        twin["error"]["data"]["reason"], "duplicateTrackName",
        "NFD twin must hit duplicate guard: {twin}"
    );

    // Lookup by either canonical form resolves the one track.
    for form in ["Caf\u{e9}", "Cafe\u{301}"] {
        let by_name = call_tool(
            &mut d,
            "yeban_query_engine_state",
            json!({ "trackName": form }),
        );
        assert_eq!(
            by_name["status"], "success",
            "trackName {form:?} lookup: {by_name}"
        );
        assert_eq!(by_name["data"]["track"]["id"], json!(nfc_id), "{by_name}");
    }
}

#[test]
fn legitimate_names_with_visible_base_accepted_and_normalized() {
    let mut d = new_dispatcher();
    open_scratch(&mut d, "legit");

    // Base + combining mark (NFD) is a real name; it is stored NFC.
    let id = EntityId::new().to_canonical_string();
    let added = edit(
        &mut d,
        vec![json!({ "kind": "addTrack", "trackId": id,
                     "name": "Cafe\u{301} \u{4e3b}\u{97f3}\u{1f3b9}",
                     "trackKind": "Midi" })],
    );
    assert_eq!(added["status"], "success", "add legit track: {added}");
    let project = query(&mut d, json!(["tracks"]));
    assert_eq!(
        project["tracks"][&id]["name"],
        json!("Caf\u{e9} \u{4e3b}\u{97f3}\u{1f3b9}"),
        "stored name must be NFC: {project}"
    );

    // A single base letter carrying a mark, and a heart plus variation
    // selector, are visible names.
    for name in ["e\u{301}", "\u{2764}\u{fe0f}"] {
        let rename = edit(
            &mut d,
            vec![json!({ "kind": "setTrackName", "trackId": id, "name": name })],
        );
        assert_eq!(rename["status"], "success", "rename to {name:?}: {rename}");
    }
}
