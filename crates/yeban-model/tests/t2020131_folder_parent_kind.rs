//! F3 红对照：主总线/辅助返回不得当文件夹父级（T-FIX-2020131）。
use yeban_model::ops::Op;
use yeban_model::project::{TrackKind, YebanProjectV1};
use yeban_model::samples::{demo_id, demo_project};

fn connect_error(
    project: &mut YebanProjectV1,
    child: yeban_model::ids::EntityId,
    parent: yeban_model::ids::EntityId,
) -> String {
    Op::SetTrackFolder {
        track_id: child,
        old_folder: None,
        new_folder: Some(parent),
    }
    .apply(project)
    .expect_err("非法父级种类必须被拒绝")
    .to_string()
}

#[test]
fn master_cannot_be_folder_parent() {
    let mut project = demo_project();
    let master = project.master_bus_track_id;
    let msg = connect_error(&mut project, demo_id("T1"), master);
    assert!(!msg.contains("FolderParentKindInvalid")); // Display 为人类文案
    assert!(
        msg.contains("Master") && msg.contains(&master.to_string()),
        "{msg}"
    );
    assert_eq!(project.tracks.get(&demo_id("T1")).unwrap().folder_id, None);
}

#[test]
fn aux_return_cannot_be_folder_parent() {
    let mut project = demo_project();
    let aux = demo_id("T5");
    project.tracks.get_mut(&aux).unwrap().kind = TrackKind::AuxReturn;
    let msg = connect_error(&mut project, demo_id("T1"), aux);
    assert!(
        msg.contains("AuxReturn") && msg.contains(&aux.to_string()),
        "{msg}"
    );
    assert_eq!(project.tracks.get(&demo_id("T1")).unwrap().folder_id, None);
}

#[test]
fn document_validation_rejects_invalid_folder_parent_kind() {
    let mut project = demo_project();
    let master = project.master_bus_track_id;
    project.tracks.get_mut(&demo_id("T1")).unwrap().folder_id = Some(master);
    let err = project
        .validate()
        .expect_err("加载校验必须拒绝主总线父级")
        .to_string();
    assert!(
        err.contains("Master") && err.contains(&master.to_string()),
        "{err}"
    );
}
