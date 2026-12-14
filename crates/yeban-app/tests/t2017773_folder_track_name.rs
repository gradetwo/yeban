//! T-FIX-2017773（审计 T-AUDIT-20261212-596 B1）：新建 Folder 轨的默认名
//! 序号只数已有文件夹轨，不被普通 MIDI 轨数顶跳号（旧口径按
//! `TrackKind::Midi` 计数，已有 3 条 MIDI 轨时首个 Folder 名为
//! `Folder 4`）。文件夹轨在模型里没有独立种类标记（`kind` 同为
//! `TrackKind::Midi`、空文件夹也无人以 `folder_id` 指向它），故按
//! 默认名 `Folder` / `Folder <数字>` 识别已有文件夹轨独立计数。

use yeban_app::bridge::{NewTrackKind, new_track_name};
use yeban_model::YebanProjectV1;
use yeban_model::project::{TrackKind, TrackV3};

fn insert(project: &mut YebanProjectV1, name: &str, kind: TrackKind) {
    let mut track = TrackV3 {
        name: name.to_owned(),
        kind,
        ..TrackV3::default()
    };
    track.id = yeban_model::ids::EntityId::new();
    project.insert_track(track).expect("插轨");
}

fn project_with_midi_tracks(count: usize) -> YebanProjectV1 {
    let mut project = YebanProjectV1::default();
    insert(&mut project, "Master", TrackKind::Master);
    for index in 1..=count {
        insert(&mut project, &format!("MIDI {index}"), TrackKind::Midi);
    }
    project
}

#[test]
fn first_folder_name_does_not_skip_over_midi_tracks() {
    let project = project_with_midi_tracks(3);
    assert_eq!(
        new_track_name(&project, NewTrackKind::Folder),
        "Folder 1",
        "已有 MIDI 轨不得把首个 Folder 编号顶跳号"
    );
}

#[test]
fn folder_name_increments_over_existing_folders_only() {
    let mut project = project_with_midi_tracks(3);
    insert(&mut project, "Folder 1", TrackKind::Midi);
    assert_eq!(
        new_track_name(&project, NewTrackKind::Folder),
        "Folder 2",
        "已有空文件夹（无人以 folder_id 指向）也要计入序号，连建不重名"
    );
    insert(&mut project, "Folder 2", TrackKind::Midi);
    assert_eq!(new_track_name(&project, NewTrackKind::Folder), "Folder 3");
}

#[test]
fn bare_folder_name_counts_and_other_kinds_unchanged() {
    let mut project = project_with_midi_tracks(1);
    insert(&mut project, "Folder", TrackKind::Midi);
    assert_eq!(
        new_track_name(&project, NewTrackKind::Folder),
        "Folder 2",
        "无序号的默认名 Folder 同样计入"
    );
    // 其它轨种口径：MIDI 序号不数文件夹轨（镜像面，2017773 残留），
    // Audio/Aux 仍按同 kind 现有轨数 + 1。
    assert_eq!(new_track_name(&project, NewTrackKind::Midi), "MIDI 2");
    assert_eq!(new_track_name(&project, NewTrackKind::Audio), "Audio 1");
    assert_eq!(new_track_name(&project, NewTrackKind::AuxReturn), "Aux 1");
}
