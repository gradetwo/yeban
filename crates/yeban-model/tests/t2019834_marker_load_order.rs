//! 乱序播放标记装载后必须确定性排序（T-FIX-2019834 F3）。
//!
//! 删除/改名取存储序首个同 tick 标记、标记列表按存储序展示、
//! 上一个/下一个跳转取存储序首个命中——存储序只由
//! `Op::AddPlaybackMarker` 维护，手改/外部写入的乱序文件此前装载后
//! 原样保留，上述行为随文件写法漂移。装载时按 (tick, id) 排序并在
//! `load_notes` 响亮登记后，行为只取决于标记集合本身。

use std::collections::BTreeMap;

use yeban_model::container::{ContainerLimits, read_project_container, write_project_container};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, PlaybackMarker};

fn marker(tick: u64, label: &str) -> PlaybackMarker {
    PlaybackMarker {
        id: EntityId::new(),
        tick,
        label: label.to_owned(),
    }
}

/// 乱序（含同 tick）标记写入容器再装载：顺序归一为 (tick, id)，
/// 且 load_notes 点名这次排序；已排序时不产生该条登记。
#[test]
fn out_of_order_markers_are_sorted_on_load_with_a_note() {
    let late = marker(3_840, "late");
    let same_tick_a = marker(960, "same-a");
    let same_tick_b = marker(960, "same-b");
    let early = marker(0, "early");

    let mut project = filled_project();
    project.markers = vec![
        late.clone(),
        same_tick_b.clone(),
        early.clone(),
        same_tick_a.clone(),
    ];
    let bytes = write_project_container(&project, b"{}", &BTreeMap::new()).expect("写容器");
    let archive = read_project_container(&bytes, &ContainerLimits::default()).expect("读容器");

    let mut expected = project.markers.clone();
    expected.sort_by_key(|m| (m.tick, m.id));
    assert_eq!(
        archive.project.markers, expected,
        "装载后标记必须按 (tick, id) 排序，删除/改名/列表/跳转才确定"
    );
    assert_eq!(
        archive
            .load_notes
            .iter()
            .filter(|note| note.contains("markers") && note.contains("(tick, id)"))
            .count(),
        1,
        "乱序装载必须在 load_notes 恰好响亮登记一次，实际: {:?}",
        archive.load_notes
    );
    // 同 tick 组首个（删除/改名目标）只取决于 id 序，不取决于文件写法。
    let group_first = archive
        .project
        .markers
        .iter()
        .find(|m| m.tick == 960)
        .expect("同 tick 组必须存在");
    assert_eq!(
        group_first.id,
        same_tick_a.id.min(same_tick_b.id),
        "同 tick 组首个必须是 id 较小者"
    );

    // 已排序的工程装载后顺序不变，且不产生 markers 排序登记。
    let mut sorted = filled_project();
    sorted.markers = expected;
    let bytes = write_project_container(&sorted, b"{}", &BTreeMap::new()).expect("写容器");
    let archive = read_project_container(&bytes, &ContainerLimits::default()).expect("读容器");
    assert_eq!(archive.project.markers, sorted.markers);
    assert_eq!(
        archive
            .load_notes
            .iter()
            .filter(|note| note.contains("markers"))
            .count(),
        0,
        "已排序时不得凭空登记 markers 排序: {:?}",
        archive.load_notes
    );
}
