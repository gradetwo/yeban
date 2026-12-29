//! 工程文件版本迁移残留修复判据（T-FIX-2020126，审计 R1884-3）。
//!
//! - F2：过新 schema 且字段形状不兼容时，完整打开先过版本头探针，
//!   得 `VersionTooNew`（升级提示）而非通用 `InvalidProjectJson`。
//! - F3：嵌套未知字段装载时响亮登记将被丢弃的键路径；顶层与
//!   metadata 未知字段保留回写、不进丢弃登记。
//! - F4：旧 Aux->Aux `TrackToBus` 边严格读得类型化
//!   `AuxMigrationRequired` 并指向 MCP 迁移参数。

use std::collections::BTreeMap;

use yeban_model::container::{
    ContainerEntry, ContainerError, ContainerLimits, VersionTooNewKind, read_project_container,
    write_container,
};
use yeban_model::project::{RoutingEdge, RoutingKind, TrackKind};
use yeban_model::samples::{demo_id, demo_project};

fn container_with_project_json(project_json: Vec<u8>) -> Vec<u8> {
    write_container(&[
        ContainerEntry::new("project.json", project_json),
        ContainerEntry::new("history.dag", b"{}".to_vec()),
    ])
    .expect("写容器")
}

fn project_value() -> serde_json::Value {
    serde_json::to_value(demo_project()).expect("序列化演示工程")
}

/// F2 红对照：schema 过新 + 既有字段形状改坏（bpm 改字符串）时，
/// 修前全量反序列化先失败成 InvalidProjectJson；修后探针先行，
/// 必须是 VersionTooNew/SchemaTooNew。
#[test]
fn too_new_schema_with_incompatible_shape_gets_version_verdict() {
    let mut value = project_value();
    value["schema_version"] = serde_json::json!(99);
    value["bpm"] = serde_json::json!("not-a-number");
    let bytes = container_with_project_json(serde_json::to_vec(&value).expect("序列化"));
    let error = read_project_container(&bytes, &ContainerLimits::default())
        .expect_err("过新工程必须被拒绝");
    assert!(
        matches!(
            error,
            ContainerError::VersionTooNew {
                kind: VersionTooNewKind::SchemaTooNew,
                required: 99,
                ..
            }
        ),
        "过新且形状不兼容必须得版本裁决（升级提示），实际: {error:?}"
    );
}

/// F3：嵌套未知字段（轨道内）装载说明点名路径；顶层与 metadata
/// 未知字段保留且不进丢弃登记；无未知字段时无此登记。
#[test]
fn nested_unknown_fields_are_named_in_load_notes() {
    let mut value = project_value();
    value["future_top_level"] = serde_json::json!({"x": 1});
    value["metadata"]["future_meta"] = serde_json::json!("keep-me");
    let track_id = value["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().next().cloned())
        .expect("演示工程必须有轨道");
    value["tracks"][&track_id]["future_track_field"] = serde_json::json!(42);
    let bytes = container_with_project_json(serde_json::to_vec(&value).expect("序列化"));
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("同 schema 应可打开");
    assert!(
        archive
            .project
            .unknown_fields
            .contains_key("future_top_level"),
        "顶层未知字段必须保留"
    );
    assert!(
        archive
            .project
            .metadata
            .unknown_fields
            .contains_key("future_meta"),
        "metadata 未知字段必须保留"
    );
    let note = archive
        .load_notes
        .iter()
        .find(|note| note.contains("未知嵌套字段"))
        .unwrap_or_else(|| panic!("嵌套未知字段必须响亮登记，实际: {:?}", archive.load_notes));
    assert!(
        note.contains("future_track_field"),
        "登记必须点名将被丢弃的嵌套键，实际: {note}"
    );
    assert!(
        !note.contains("future_top_level") && !note.contains("future_meta"),
        "保留面字段不得进丢弃登记，实际: {note}"
    );

    // 无未知字段：不产生该登记（防差分假阳性）。
    let clean = container_with_project_json(serde_json::to_vec(&project_value()).expect("序列化"));
    let archive =
        read_project_container(&clean, &ContainerLimits::default()).expect("干净工程应可打开");
    let unexpected: Vec<_> = archive
        .load_notes
        .iter()
        .filter(|note| note.contains("未知嵌套字段"))
        .collect();
    assert!(
        unexpected.is_empty(),
        "干净工程不得误报嵌套未知字段，实际: {:?}",
        archive.load_notes
    );
}

/// T-FIX-2020281：MCP 回读拼写 `inputChannels`（camelCase）必须作为已知字段接纳，
/// 而不是当作未知嵌套字段丢弃。
#[test]
fn camel_case_input_channels_spelling_is_known_and_parsed() {
    let mut value = project_value();
    let track_id = value["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().next().cloned())
        .expect("演示工程必须有轨道");
    value["tracks"][&track_id]["inputChannels"] = serde_json::json!({
        "mode": "mono",
        "channel": 3
    });
    let bytes = container_with_project_json(serde_json::to_vec(&value).expect("序列化"));
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("同 schema 应可打开");
    assert!(!archive.project.tracks.is_empty(), "演示工程必须有轨道");
    // 用序列化回读避免依赖具体 EntityId 字符串格式。
    let serialized = serde_json::to_value(&archive.project).expect("序列化工程");
    let parsed = &serialized["tracks"][&track_id]["input_channels"];
    assert_eq!(
        parsed,
        &serde_json::json!({"mode": "mono", "channel": 3}),
        "camelCase inputChannels 必须解析进规范字段 input_channels"
    );
    assert_eq!(
        archive
            .load_notes
            .iter()
            .filter(|note| note.contains("inputChannels"))
            .count(),
        0,
        "已接纳的 camelCase 字段不得进未知字段登记，实际: {:?}",
        archive.load_notes
    );
}

/// F4：旧 Aux->Aux 边严格读得类型化 AuxMigrationRequired，
/// 详情指向 MCP autoMigrate / migrationDryRun。
#[test]
fn aux_to_aux_edge_gets_typed_migration_rejection() {
    let mut project = demo_project();
    for aux in [demo_id("T5"), demo_id("T6")] {
        project
            .tracks
            .get_mut(&aux)
            .expect("演示工程必须有 T5/T6")
            .kind = TrackKind::AuxReturn;
        for edge in project.routing_graph.edges.values_mut() {
            if edge.source_node == aux {
                edge.kind = RoutingKind::BusToMaster;
            }
        }
    }
    let edge = RoutingEdge {
        id: yeban_model::EntityId::new(),
        source_node: demo_id("T5"),
        destination_node: demo_id("T6"),
        kind: RoutingKind::TrackToBus,
        gain_db: None,
        source_lane: None,
        dest_lane: None,
    };
    project.routing_graph.edges.insert(edge.id, edge);
    let bytes = yeban_model::container::write_project_container(&project, b"{}", &BTreeMap::new())
        .expect("写容器");
    let error = read_project_container(&bytes, &ContainerLimits::default())
        .expect_err("旧 Aux 边严格读必须拒绝");
    match error {
        ContainerError::AuxMigrationRequired { detail } => {
            assert!(
                detail.contains("autoMigrate") && detail.contains("migrationDryRun"),
                "拒绝详情必须指向 MCP 迁移参数，实际: {detail}"
            );
        }
        other => panic!("必须是类型化 AuxMigrationRequired，实际: {other:?}"),
    }
}
