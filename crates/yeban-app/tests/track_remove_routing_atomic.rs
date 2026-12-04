//! T-FIX-2005376：删轨必须原子收走 routing_graph 节点与全部入/出边。
//!
//! ① 单独施加 `Op::RemoveTrack`（不靠调用方先手工断边/取节点）后，工程里不得
//!    再有该轨的节点或任何引用它的边；随后离线导出 WAV 必须成功（基线会在
//!    `RoutingNodeNotFound` / 孤儿节点上失败）。
//! ② 界面/MCP 使用的完整删轨批次（断边 → 取节点 → 取轨）一次撤销后，路由图
//!    逐字段回到删除前，导出仍然可用。

use std::path::PathBuf;

use yeban_app::bridge::track_delete_ops_on;
use yeban_app::export_wav::{WavExportOptions, export_wav};
use yeban_mcp::domain::notes::{NoteOp, compile};
use yeban_model::ops::Op;
use yeban_model::project::YebanProjectV1;
use yeban_model::samples::filled_project;

fn target_track(project: &YebanProjectV1) -> yeban_model::EntityId {
    let id = project.display_track_ids()[0];
    assert!(
        project.routing_graph.nodes.contains(&id),
        "夹具前提：展示轨必须在路由图里"
    );
    assert!(
        project
            .routing_graph
            .edges
            .values()
            .any(|edge| edge.source_node == id || edge.destination_node == id),
        "夹具前提：展示轨必须有入/出边"
    );
    id
}

fn export_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-remove-track-{tag}-{}.wav",
        yeban_model::EntityId::new()
    ))
}

#[test]
fn direct_remove_track_cleans_routing_and_export_succeeds() {
    let mut project = filled_project();
    let track_id = target_track(&project);
    let previous_track = project.tracks[&track_id].clone();
    let previous_index = project
        .display_track_ids()
        .iter()
        .position(|id| *id == track_id);
    let routing_before = project.routing_graph.clone();
    let (previous_routing_node, previous_routing_edges) =
        project.routing_removal_snapshot(&track_id);

    let op = Op::RemoveTrack {
        track_id,
        previous_track,
        previous_index,
        previous_routing_node,
        previous_routing_edges,
    };
    op.apply(&mut project).expect("删轨必须成功");

    assert!(
        !project.routing_graph.nodes.contains(&track_id),
        "RemoveTrack 必须收走该轨的路由节点"
    );
    assert!(
        !project
            .routing_graph
            .edges
            .values()
            .any(|edge| edge.source_node == track_id || edge.destination_node == track_id),
        "RemoveTrack 必须收走全部入/出边"
    );
    project.validate().expect("删轨后工程必须仍然合法");

    let path = export_path("direct");
    export_wav(&project, &path, WavExportOptions::default())
        .expect("删轨后导出 WAV 必须成功，⛔ 不得因孤儿路由节点失败");
    let _ = std::fs::remove_file(path);

    op.apply_inverse(&mut project).expect("一次撤销必须成功");
    assert_eq!(
        project.routing_graph, routing_before,
        "直接 RemoveTrack 的一次撤销也必须还原节点与全部入/出边"
    );
}

#[test]
fn full_track_delete_batch_undo_restores_routing_and_export() {
    let mut project = filled_project();
    let track_id = target_track(&project);
    let routing_before = project.routing_graph.clone();
    let ops = track_delete_ops_on(&project, project.tracks.get(&track_id)).expect("展示轨必须可删");
    let batch = Op::Batch {
        ops,
        description: "remove track".to_owned(),
    };
    batch.apply(&mut project).expect("完整删轨批次必须成功");

    assert!(!project.routing_graph.nodes.contains(&track_id));
    assert!(
        !project
            .routing_graph
            .edges
            .values()
            .any(|edge| edge.source_node == track_id || edge.destination_node == track_id)
    );
    project.validate().expect("批次删轨后工程合法");

    let path = export_path("batch");
    export_wav(&project, &path, WavExportOptions::default()).expect("批次删轨后导出 WAV 必须成功");
    let _ = std::fs::remove_file(path);

    batch.apply_inverse(&mut project).expect("一次撤销必须成功");
    assert_eq!(
        project.routing_graph, routing_before,
        "一次撤销必须逐字段还原删除前的路由图（节点与全部入/出边）"
    );
    project.validate().expect("撤销后工程合法");
}

#[test]
fn mcp_remove_track_is_atomic_and_export_undo_round_trips() {
    let mut project = filled_project();
    let track_id = target_track(&project);
    let routing_before = project.routing_graph.clone();
    let envelope_clip = project.tracks[&track_id]
        .clips
        .keys()
        .next()
        .copied()
        .unwrap_or_else(yeban_model::EntityId::new);

    let compiled = compile(
        &project,
        &track_id,
        &envelope_clip,
        &[NoteOp::RemoveTrack { track_id }],
    )
    .expect("MCP removeTrack 必须编译");
    assert_eq!(compiled.len(), 1, "removeTrack 必须是单条原子 op");

    let batch = Op::Batch {
        ops: compiled,
        description: "MCP removeTrack".to_owned(),
    };
    batch.apply(&mut project).expect("MCP 删轨必须成功");
    assert!(!project.routing_graph.nodes.contains(&track_id));
    assert!(
        !project
            .routing_graph
            .edges
            .values()
            .any(|edge| edge.source_node == track_id || edge.destination_node == track_id)
    );
    project.validate().expect("MCP 删轨后工程合法");

    let path = export_path("mcp");
    export_wav(&project, &path, WavExportOptions::default()).expect("MCP 删轨后导出 WAV 必须成功");
    let _ = std::fs::remove_file(path);

    batch.apply_inverse(&mut project).expect("一次撤销必须成功");
    assert_eq!(
        project.routing_graph, routing_before,
        "MCP 删轨一次撤销必须还原节点与全部入/出边"
    );
}
