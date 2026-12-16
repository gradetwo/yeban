//! T-FIX-2020093 F1：`insert_commit` 在分支头登记前 prune，新提交成为
//! 唯一可裁候选时被裁掉，产生悬空 branch head。红回归两形：
//! `max_commits=1` 与受保护提交数超过上限。

use yeban_model::EntityId;
use yeban_model::commit::{CommitDraft, CommitGraph};

fn draft(branch: &str, message: &str) -> CommitDraft {
    CommitDraft::new(EntityId::new(), branch, "agent", message)
}

/// max_commits=1：追加新提交后分支头必须指向存在的提交，
/// 且新提交本身不得被裁（裁掉的只能是最老的根提交）。
#[test]
fn append_with_max_commits_one_keeps_new_head() {
    let mut graph = CommitGraph::new();
    graph.set_max_commits(1);
    let root = graph.genesis(draft("main", "genesis")).expect("genesis");
    let head = graph.append(draft("main", "step")).expect("append");

    assert_ne!(head, root);
    assert!(
        graph.commit(&head).is_ok(),
        "新提交不得被 prune 裁掉（悬空 branch head）"
    );
    assert_eq!(
        graph.branch_head("main").expect("branch").head,
        head,
        "分支头必须指向新提交"
    );
    graph.validate().expect("图谱必须自洽");
    assert_eq!(graph.commit_count(), 1, "上限 1 时只保留新头");
}

/// 受保护提交（分支头 + 多分支共享祖先）超过上限时：
/// 新提交不得被裁，图谱保持自洽，超出部分如实保留（软上限）。
#[test]
fn append_with_protected_over_limit_keeps_new_head() {
    let mut graph = CommitGraph::new();
    let root = graph.genesis(draft("main", "genesis")).expect("genesis");
    let second = graph.append(draft("main", "second")).expect("second");
    // 两条分支共享 root/second 祖先链：二者被多头钉住（受保护）。
    graph.create_branch("side", &second).expect("side branch");
    graph.set_max_commits(1);

    let head = graph.append(draft("main", "third")).expect("third");
    assert!(
        graph.commit(&head).is_ok(),
        "受保护超上限时新提交仍不得被裁（悬空 branch head）"
    );
    assert_eq!(graph.branch_head("main").expect("main").head, head);
    assert_eq!(graph.branch_head("side").expect("side").head, second);
    assert!(graph.commit(&root).is_ok(), "共享祖先受保护不得裁");
    graph.validate().expect("图谱必须自洽");
}

/// fork_anonymous 同理：匿名分支头登记前 prune 不得裁掉新提交。
#[test]
fn fork_anonymous_with_max_commits_one_keeps_new_head() {
    let mut graph = CommitGraph::new();
    graph.set_max_commits(1);
    let root = graph.genesis(draft("main", "genesis")).expect("genesis");
    let (branch, head) = graph
        .fork_anonymous(&root, draft("main", "fork"), &[])
        .expect("fork");
    assert!(
        graph.commit(&head).is_ok(),
        "fork 新提交不得被 prune 裁掉（悬空匿名分支头）"
    );
    assert_eq!(graph.branch_head(&branch).expect("anon").head, head);
    graph.validate().expect("图谱必须自洽");
}
