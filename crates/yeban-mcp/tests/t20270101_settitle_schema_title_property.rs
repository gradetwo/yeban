//! T-FIX-2021219 (ISS-MYC9Q3QZ-AC7164): the `setTitle` op branch in
//! `tools/list` required `title` but declared no `title` property, so its
//! type and 200-code-point cap were undiscoverable from the schema.
//!
//! Root cause: input-schema compaction strips the schema annotation key
//! `title` at depth >= 4, and the `setTitle` branch's `properties` map sits
//! at that depth, so the property definition named `title` was deleted too.

use serde_json::Value;
use yeban_mcp::tools::catalog_ref;

fn edit_notes_ops() -> Vec<Value> {
    let tools = catalog_ref()["tools"].as_array().expect("tools array");
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "yeban_edit_notes")
        .expect("yeban_edit_notes in catalog");
    tool["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .expect("ops oneOf branches")
        .clone()
}

#[test]
fn set_title_branch_declares_title_property() {
    let branches = edit_notes_ops();
    let branch = branches
        .iter()
        .find(|branch| branch["properties"]["kind"]["const"] == "setTitle")
        .expect("setTitle branch");
    let title = &branch["properties"]["title"];
    assert_eq!(title["type"], "string", "setTitle branch: {branch}");
    assert_eq!(title["maxLength"], 200, "setTitle branch: {branch}");
}

/// Every field named in a branch's `required` must be declared in its
/// `properties`; a required-but-undeclared field is undiscoverable.
#[test]
fn every_op_branch_required_field_is_declared() {
    for branch in edit_notes_ops() {
        let Some(required) = branch["required"].as_array() else {
            continue;
        };
        let properties = branch["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("branch without properties: {branch}"));
        for field in required {
            let field = field.as_str().expect("required entry is a string");
            assert!(
                properties.contains_key(field),
                "required field {field:?} not declared in properties: {branch}"
            );
        }
    }
}
