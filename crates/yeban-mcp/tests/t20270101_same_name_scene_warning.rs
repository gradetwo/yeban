//! T-FIX-2021360 (ISS-MYCGWKMQ-CC14D5): duplicate scene names must not
//! be silent. Mirrors the `sameNameSection` caliber exactly: creation
//! or a rename into a collision warns `sameNameScene` on the direct
//! (autoMerge) receipt and on the pending-proposal merge receipt;
//! editing an already-duplicated scene under its existing name does
//! not re-warn.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::EntityId;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-same-name-scene-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    Fixture { domain, dir }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn create_scene(&mut self, auto_merge: bool, scene_id: &str, name: &str) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "autoMerge": auto_merge, "ops": [{
                "kind": "setScene",
                "scene": { "sceneId": scene_id, "create": true, "name": name }
            }] }),
        )
    }

    fn patch_scene(&mut self, scene_id: &str, patch: Value) -> Value {
        let mut scene = json!({ "sceneId": scene_id });
        scene
            .as_object_mut()
            .expect("scene object")
            .extend(patch.as_object().expect("patch object").clone());
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "autoMerge": true, "ops": [{ "kind": "setScene", "scene": scene }] }),
        )
    }
}

fn fresh_id() -> String {
    EntityId::new().to_canonical_string()
}

fn same_name_scene_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|warning| warning["code"] == json!("sameNameScene"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn direct_duplicate_scene_create_warns_same_name_scene() {
    let mut fx = fixture("direct");
    let first_id = fresh_id();
    let first = fx.create_scene(true, &first_id, "Drop");
    assert!(
        same_name_scene_warnings(&first).is_empty(),
        "first scene must not warn: {first}"
    );
    let second_id = fresh_id();
    let second = fx.create_scene(true, &second_id, "Drop");
    let warnings = same_name_scene_warnings(&second);
    assert_eq!(
        warnings.len(),
        1,
        "duplicate scene create must warn sameNameScene exactly once: {second}"
    );
    assert_eq!(warnings[0]["sceneName"], json!("Drop"), "{second}");
    assert_eq!(warnings[0]["sceneId"], json!(second_id), "{second}");
    assert_eq!(
        warnings[0]["sameNameSceneIds"],
        json!([first_id]),
        "{second}"
    );
}

#[test]
fn pending_merge_duplicate_scene_warns_same_name_scene() {
    let mut fx = fixture("pending");
    // Pending proposal creates "Drop" first (no collision at proposal time).
    let pending_id = fresh_id();
    let proposed = fx.create_scene(false, &pending_id, "Drop");
    assert!(
        same_name_scene_warnings(&proposed).is_empty(),
        "pending create with no mainline collision must not warn: {proposed}"
    );
    let proposal_id = proposed["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {proposed}"))
        .to_owned();
    // Mainline creates a same-name scene after the proposal base.
    let mainline_id = fresh_id();
    let _ = fx.create_scene(true, &mainline_id, "Drop");
    // Merging the pending duplicate must disclose sameNameScene,
    // mirroring sameNameSection on pending section merges.
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    let warnings = same_name_scene_warnings(&merged);
    assert_eq!(
        warnings.len(),
        1,
        "pending merge into duplicate scene name must warn: {merged}"
    );
    assert_eq!(warnings[0]["sceneName"], json!("Drop"), "{merged}");
    assert_eq!(warnings[0]["sceneId"], json!(pending_id), "{merged}");
    assert_eq!(
        warnings[0]["sameNameSceneIds"],
        json!([mainline_id]),
        "{merged}"
    );
}

#[test]
fn rename_into_duplicate_scene_warns_but_same_name_edit_does_not_rewarn() {
    let mut fx = fixture("rename");
    let first_id = fresh_id();
    let _ = fx.create_scene(true, &first_id, "Drop");
    let second_id = fresh_id();
    let _ = fx.create_scene(true, &second_id, "Verse");
    let renamed = fx.patch_scene(&second_id, json!({ "name": "Drop" }));
    let warnings = same_name_scene_warnings(&renamed);
    assert_eq!(
        warnings.len(),
        1,
        "renaming a scene into a duplicate name must warn: {renamed}"
    );
    assert_eq!(
        warnings[0]["sameNameSceneIds"],
        json!([first_id]),
        "{renamed}"
    );
    // Editing the already-duplicated scene under its existing name is
    // not new ambiguity (same caliber as sections): no re-warning.
    let edited = fx.patch_scene(&second_id, json!({ "tempo": 128.0 }));
    assert!(
        same_name_scene_warnings(&edited).is_empty(),
        "same-name edit of already-duplicated scene must not re-warn: {edited}"
    );
}
