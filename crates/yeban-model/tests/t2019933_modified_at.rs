//! T-FIX-2019933 (audit R1792-2 residual): `modified_at_unix_ms` had zero
//! host write points — new projects always carried 0 and external projects
//! kept the file's stale value, while the manual says both timestamps are
//! host-written. These criteria pin the single write entries: creation
//! stamps both fields with the same value, saving refreshes only the
//! modification stamp, a broken clock (0) never overwrites, and unknown
//! metadata keys survive a round trip instead of being silently dropped.

use yeban_model::YebanProjectV1;
use yeban_model::project::ProjectMetadata;

#[test]
fn creation_stamps_modified_equal_to_created() {
    let mut project = YebanProjectV1::default();
    assert_eq!(project.metadata.modified_at_unix_ms, 0);
    project.record_creation_time(1_760_000_000_000);
    assert_eq!(project.metadata.created_at_unix_ms, 1_760_000_000_000);
    assert_eq!(project.metadata.modified_at_unix_ms, 1_760_000_000_000);
}

#[test]
fn save_refreshes_modified_and_keeps_created() {
    let mut project = YebanProjectV1::default();
    project.record_creation_time(1_000);
    assert!(project.record_modification_time(2_500));
    assert_eq!(project.metadata.created_at_unix_ms, 1_000);
    assert_eq!(project.metadata.modified_at_unix_ms, 2_500);
}

#[test]
fn external_stale_value_refreshes_on_save() {
    let mut project = YebanProjectV1::default();
    project.metadata.created_at_unix_ms = 111;
    project.metadata.modified_at_unix_ms = 222;
    assert!(project.record_modification_time(999_999));
    assert_eq!(project.metadata.modified_at_unix_ms, 999_999);
}

#[test]
fn broken_clock_never_writes_zero() {
    let mut project = YebanProjectV1::default();
    project.record_creation_time(1_000);
    assert!(!project.record_modification_time(0));
    assert_eq!(project.metadata.modified_at_unix_ms, 1_000);
}

#[test]
fn unknown_metadata_keys_round_trip_instead_of_vanishing() {
    let raw = r#"{
        "description": "d",
        "created_at_unix_ms": 10,
        "modified_at_unix_ms": 20,
        "tags": [],
        "future_field": {"nested": true}
    }"#;
    let metadata: ProjectMetadata = serde_json::from_str(raw).expect("metadata parses");
    assert_eq!(
        metadata.unknown_fields.get("future_field"),
        Some(&serde_json::json!({"nested": true}))
    );
    let written = serde_json::to_string(&metadata).expect("metadata serializes");
    assert!(
        written.contains("\"future_field\""),
        "unknown key must be written back, got: {written}"
    );
    let reread: ProjectMetadata = serde_json::from_str(&written).expect("round trip parses");
    assert_eq!(reread, metadata);
}

#[test]
fn known_only_metadata_writes_no_unknown_key() {
    let metadata = ProjectMetadata::default();
    let written = serde_json::to_string(&metadata).expect("metadata serializes");
    assert!(
        !written.contains("unknown_fields"),
        "empty retention map must not appear on disk, got: {written}"
    );
}
