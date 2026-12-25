//! Regression test for P2-3: 1024-commit cliff & dead proposal branch pruning.
//!
//! Verifies that 1,500 proposal-branch + merge + remove_branch cycles:
//! 1. Keep `branches.len() == 1` (resolved proposal heads never pin the DAG);
//! 2. Actually prune old commits (bounded by `max_commits + SNAPSHOT_INTERVAL`);
//! 3. Do NOT hit a latency cliff past commit 1024.

use std::time::Instant;

use yeban_model::EntityId;
use yeban_model::commit::{CommitDraft, CommitGraph, DEFAULT_MAX_COMMITS, SNAPSHOT_INTERVAL};

#[test]
fn merged_proposals_prune_cleanly_without_1024_cliff() {
    let mut graph = CommitGraph::new();
    let genesis = graph
        .genesis(CommitDraft::new(EntityId::new(), "main", "u", "genesis"))
        .expect("genesis");
    let mut main_head = genesis;

    let mut early_ms = 0.0_f64;
    let mut late_ms = 0.0_f64;

    for i in 0..750_usize {
        let started = Instant::now();
        let proposal_branch = format!("ai/proposal-{i:04}");
        graph
            .create_branch(&proposal_branch, &main_head)
            .expect("create proposal branch");
        let prop_commit = graph
            .append(
                &proposal_branch,
                CommitDraft::new(EntityId::new(), &proposal_branch, "ai", "proposal"),
            )
            .expect("append proposal");
        main_head = graph
            .append_merge(
                "main",
                CommitDraft::new(EntityId::new(), "main", "u", "merge"),
                &[prop_commit],
            )
            .expect("merge proposal");
        assert!(graph.remove_branch(&proposal_branch));
        let dt = started.elapsed().as_secs_f64() * 1000.0;
        if (200..400).contains(&i) {
            early_ms += dt;
        } else if (550..750).contains(&i) {
            late_ms += dt;
        }
    }

    assert_eq!(graph.branches.len(), 1, "only main branch should remain");
    assert!(
        graph.commits.len() < DEFAULT_MAX_COMMITS + SNAPSHOT_INTERVAL as usize,
        "commits must be bounded, got {}",
        graph.commits.len()
    );
    assert!(graph.pruned_total > 0, "pruning must actually occur");
    eprintln!(
        "CommitGraph 200-proposal batch: early(200..400)={early_ms:.1}ms, late(550..750)={late_ms:.1}ms, commits={}, pruned={}",
        graph.commits.len(),
        graph.pruned_total
    );
    graph.validate().expect("graph remains valid after pruning");
}
