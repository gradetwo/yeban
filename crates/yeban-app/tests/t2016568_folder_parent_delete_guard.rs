//! 裁决 3658 F-01 原为删除仍有子轨的文件夹父轨**响亮拒绝**；T-FIX-2017657
//! （审计 465 M-1）改语义为可删：子轨改挂祖父级（无祖父级升根）、同撤销步
//! 还原。保存前跑 `validate()`（悬空 `folder_id` 的工程不得落盘）不变。
//!
//! 两条判据都从**公开 API** 走：`bridge::track_delete_*_on` 与 `save::save_archive_file`。

use std::path::PathBuf;

use yeban_app::bridge::{
    track_delete_availability_on, track_delete_ops_on, track_delete_reason_on,
};
use yeban_app::save::{SaveError, save_archive_file};
use yeban_model::YebanProjectV1;
use yeban_model::container::ProjectArchive;
use yeban_model::project::{TrackKind, TrackV3};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2016568-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 主总线 + 一条文件夹父轨 + 一条挂在它下面的子轨。
fn project_with_folder_child() -> YebanProjectV1 {
    let mut project = YebanProjectV1::default();
    let mut master = TrackV3 {
        name: "Master".to_owned(),
        kind: TrackKind::Master,
        ..TrackV3::default()
    };
    master.id = yeban_model::ids::EntityId::new();
    project.master_bus_track_id = master.id;
    let master_id = master.id;
    project.insert_track(master).expect("插主总线");
    project.routing_graph.nodes.push(master_id);

    let mut folder = TrackV3 {
        name: "Folder".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    folder.id = yeban_model::ids::EntityId::new();
    project.insert_track(folder.clone()).expect("插父轨");
    project.routing_graph.nodes.push(folder.id);

    let mut child = TrackV3 {
        name: "Child".to_owned(),
        kind: TrackKind::Midi,
        folder_id: Some(folder.id),
        ..TrackV3::default()
    };
    child.id = yeban_model::ids::EntityId::new();
    let child_id = child.id;
    project.insert_track(child).expect("插子轨");
    project.routing_graph.nodes.push(child_id);
    project.routing_graph.sort_nodes();

    project.validate().expect("这份工程本身合法");
    project
}

fn folder_track(project: &YebanProjectV1, name: &str) -> TrackV3 {
    project
        .tracks
        .values()
        .find(|track| track.name == name)
        .cloned()
        .expect("找得到这条轨")
}

#[test]
fn delete_folder_with_child_reparents_child_to_root_and_undo_restores() {
    let mut project = project_with_folder_child();
    let folder = folder_track(&project, "Folder");
    let child_id = folder_track(&project, "Child").id;

    assert_eq!(
        track_delete_reason_on(&project, Some(&folder)),
        "",
        "有子轨的父轨可删（子轨改挂），不再拒绝"
    );
    let (available, reason) = track_delete_availability_on(&project, Some(&folder));
    assert!(available, "界面上删除必须可用");
    assert_eq!(reason, "");

    let ops = track_delete_ops_on(&project, Some(&folder)).expect("给出删除操作");
    assert_eq!(ops.len(), 1, "一次删除只发一条 RemoveTrack");
    ops[0].apply(&mut project).expect("删除父轨");
    assert!(!project.tracks.contains_key(&folder.id));
    assert_eq!(
        project.tracks.get(&child_id).expect("子轨在位").folder_id,
        None,
        "父轨无祖父级，子轨升为根轨，不得悬空"
    );
    project.validate().expect("删除后工程校验通过");

    ops[0].apply_inverse(&mut project).expect("同撤销步还原");
    assert!(project.tracks.contains_key(&folder.id), "父轨还原");
    assert_eq!(
        project.tracks.get(&child_id).expect("子轨在位").folder_id,
        Some(folder.id),
        "撤销把子轨挂回父轨"
    );
    project.validate().expect("撤销后工程校验通过");
}

#[test]
fn delete_folder_after_moving_child_out_is_allowed() {
    let mut project = project_with_folder_child();
    let folder = folder_track(&project, "Folder");
    let child_id = folder_track(&project, "Child").id;

    project
        .tracks
        .get_mut(&child_id)
        .expect("子轨在位")
        .folder_id = None;

    assert_eq!(
        track_delete_reason_on(&project, Some(&folder)),
        "",
        "子轨移出后父轨应可删"
    );
    let ops = track_delete_ops_on(&project, Some(&folder)).expect("子轨移出后应给出删除操作");
    assert_eq!(ops.len(), 1, "一次删除只发一条 RemoveTrack");
}

#[test]
fn leaf_track_without_children_still_deletable() {
    let project = project_with_folder_child();
    let child = folder_track(&project, "Child");
    assert_eq!(track_delete_reason_on(&project, Some(&child)), "");
    assert!(track_delete_ops_on(&project, Some(&child)).is_ok());
}

#[test]
fn save_refuses_project_with_dangling_folder_id() {
    let mut project = project_with_folder_child();
    let child_id = folder_track(&project, "Child").id;
    let ghost = yeban_model::ids::EntityId::new();
    project
        .tracks
        .get_mut(&child_id)
        .expect("子轨在位")
        .folder_id = Some(ghost);

    // 前提：这份工程确实过不了 validate（否则本用例没测到东西）。
    assert!(project.validate().is_err(), "悬空 folder_id 必须让校验失败");

    let dir = temp_dir("save-dangling");
    let path = dir.join("broken.yeban");
    let archive = ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };

    match save_archive_file(&archive, &path) {
        Err(SaveError::InvalidProject { message }) => {
            assert!(
                message.contains("track") || message.to_lowercase().contains("not found"),
                "校验错误要逐字带出，实际: {message}"
            );
        }
        other => panic!("保存必须被拒，却拿到 {other:?}"),
    }
    assert!(!path.exists(), "拒存时不得留下文件");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_still_writes_healthy_project() {
    let dir = temp_dir("save-ok");
    let path = dir.join("healthy.yeban");
    let archive = ProjectArchive {
        project: project_with_folder_child(),
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    save_archive_file(&archive, &path).expect("合法工程必须能保存");
    assert!(path.exists(), "保存后文件要在");
    let _ = std::fs::remove_dir_all(&dir);
}
