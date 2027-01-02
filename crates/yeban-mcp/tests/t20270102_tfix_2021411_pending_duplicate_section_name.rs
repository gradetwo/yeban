//! T-FIX-2021411 (ISS-MYCNAUQ9-725953): a pending proposal must not
//! bypass the duplicate section name guard. With a pending setSection
//! "Verse" open, a mainline autoMerge setSection "Verse" used to
//! succeed with warnings=[], the merge dryRun read clean, and the
//! duplicate name was created silently at merge time (sameNameSection
//! only appeared after merging). The mainline creation receipt and the
//! merge dryRun must both disclose sameNameSection before the
//! duplicate exists; differently named sections stay unaffected.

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

fn same_name_section_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|warning| warning["code"] == json!("sameNameSection"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

struct Fixture {
    domain: Domain,
    path: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "yeban_pending_dup_section_{tag}_{}_{}.yeban",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let mut domain = Domain::new();
        let _ = run_tool(
            &mut domain,
            "yeban_open_project",
            json!({
                "path": path.to_string_lossy(),
                "create": true,
                "seed": { "trackCount": 0 }
            }),
        );
        Self { domain, path }
    }

    fn create_section(
        &mut self,
        auto_merge: bool,
        name: &str,
        start_tick: u64,
        end_tick: u64,
    ) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": auto_merge,
                "ops": [{
                    "kind": "setSection",
                    "section": {
                        "sectionId": EntityId::new().to_canonical_string(),
                        "create": true,
                        "name": name,
                        "startTick": start_tick,
                        "endTick": end_tick,
                    }
                }]
            }),
        )
    }

    fn merge_preview(&self, proposal_id: &str) -> Value {
        domain::preview(
            &self.domain,
            &call(
                "yeban_merge_proposal",
                json!({ "proposalId": proposal_id, "dryRun": true }),
            ),
        )
        .expect("merge dryRun preview")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn proposal_id(data: &Value) -> String {
    data["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {data}"))
        .to_owned()
}

#[test]
fn pending_duplicate_section_name_warns_before_merge() {
    let mut fx = Fixture::new("verse");

    // Pending proposal introduces "Verse" first: nothing to collide with.
    let pending = fx.create_section(false, "Verse", 0, 3840);
    assert!(
        same_name_section_warnings(&pending).is_empty(),
        "first Verse must not warn: {pending}"
    );
    let verse_proposal = proposal_id(&pending);

    // Mainline autoMerge creates a second "Verse" while the pending
    // proposal is open: the receipt must disclose sameNameSection
    // naming the pending proposal instead of warnings=[].
    let mainline = fx.create_section(true, "Verse", 3840, 7680);
    let warnings = same_name_section_warnings(&mainline);
    assert_eq!(
        warnings.len(),
        1,
        "mainline Verse colliding with pending Verse must warn once: {mainline}"
    );
    assert_eq!(warnings[0]["sectionName"], json!("Verse"), "{mainline}");
    assert_eq!(
        warnings[0]["pendingProposalIds"],
        json!([verse_proposal]),
        "warning must name the pending proposal: {mainline}"
    );

    // Merge dryRun must not read clean either: merging would create
    // the duplicate name, so the preview discloses it beforehand.
    let preview = fx.merge_preview(&verse_proposal);
    let preview_warnings = same_name_section_warnings(&preview);
    assert_eq!(
        preview_warnings.len(),
        1,
        "merge dryRun must disclose sameNameSection: {preview}"
    );
    assert_eq!(
        preview_warnings[0]["sectionName"],
        json!("Verse"),
        "{preview}"
    );

    // Differently named sections are unaffected on every surface.
    let bridge = fx.create_section(false, "Bridge", 7680, 11520);
    assert!(
        same_name_section_warnings(&bridge).is_empty(),
        "pending Bridge must not warn: {bridge}"
    );
    let bridge_proposal = proposal_id(&bridge);
    let outro = fx.create_section(true, "Outro", 11520, 15360);
    assert!(
        same_name_section_warnings(&outro).is_empty(),
        "mainline Outro must not warn: {outro}"
    );
    let bridge_preview = fx.merge_preview(&bridge_proposal);
    assert!(
        same_name_section_warnings(&bridge_preview).is_empty(),
        "Bridge merge dryRun must stay clean: {bridge_preview}"
    );
    let bridge_merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": bridge_proposal }),
    );
    assert_eq!(bridge_merged["merged"], json!(true), "{bridge_merged}");
    assert!(
        same_name_section_warnings(&bridge_merged).is_empty(),
        "Bridge merge must not warn: {bridge_merged}"
    );

    // The real Verse merge keeps its established warning behavior.
    let verse_merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": verse_proposal }),
    );
    assert_eq!(verse_merged["merged"], json!(true), "{verse_merged}");
    assert_eq!(
        same_name_section_warnings(&verse_merged).len(),
        1,
        "Verse merge receipt keeps sameNameSection: {verse_merged}"
    );
}
