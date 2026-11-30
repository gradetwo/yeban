//! T-FIX-2003170 定向判据：`snapshot_ref` 只是快照点占位，校验不得放行错位引用。
//!
//! 修复前 `CommitGraph::validate` 只看提交/深度/分支引用，不看快照点，
//! 因此非快照深度挂一个"快照引用"也能通过；本判据在旧代码上必须失败。

use std::str::FromStr as _;

use yeban_model::commit::{CommitDraft, CommitGraph};
use yeban_model::{ContentHash, EntityId};

fn id(text: &str) -> EntityId {
    EntityId::from_str(text).expect("valid ulid")
}

#[test]
fn non_snapshot_depth_cannot_carry_a_snapshot_ref() {
    let mut graph = CommitGraph::new();
    let _root = graph
        .genesis(CommitDraft::new(
            id("01J8ZQ00000000000000000001"),
            "main",
            "agent",
            "root",
        ))
        .expect("genesis");
    let child = graph
        .append(CommitDraft::new(
            id("01J8ZQ00000000000000000002"),
            "main",
            "agent",
            "child",
        ))
        .expect("append");

    graph.commits.get_mut(&child).expect("child").snapshot_ref =
        Some(ContentHash::of_bytes(b"bogus-placeholder"));

    assert!(
        graph.validate().is_err(),
        "深度 2 不是快照点，挂 snapshot_ref 必须被 validate 拒绝"
    );
}
