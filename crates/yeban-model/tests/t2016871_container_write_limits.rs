//! T-FIX-2016871：容器写侧必须按读侧同一组限额预检，不得产出「存得下、打不开」。

use yeban_model::container::{
    ContainerEntry, ContainerLimits, DEFAULT_MAX_ENTRIES, read_container, write_container,
};

#[test]
fn write_container_rejects_more_entries_than_read_container_accepts() {
    let entries: Vec<ContainerEntry> = (0..=DEFAULT_MAX_ENTRIES)
        .map(|index| ContainerEntry::new(format!("f{index}.bin"), vec![0_u8]))
        .collect();
    let error = write_container(&entries).expect_err("超条目数必须响亮拒绝保存");
    let message = error.to_string();
    assert!(
        message.contains(&(DEFAULT_MAX_ENTRIES + 1).to_string())
            && message.contains(&DEFAULT_MAX_ENTRIES.to_string()),
        "错误必须点名实际条目数与上限，实际：{message}"
    );

    // 红对照的镜像：恰好 4096 条仍然写得下，也能被读回来（不误伤正常工程）。
    let ok: Vec<ContainerEntry> = (0..DEFAULT_MAX_ENTRIES)
        .map(|index| ContainerEntry::new(format!("f{index}.bin"), vec![0_u8]))
        .collect();
    let bytes = write_container(&ok).expect("恰在上限的容器必须可写");
    let archive = read_container(&bytes, &ContainerLimits::default()).expect("必须可读回");
    assert_eq!(archive.len(), DEFAULT_MAX_ENTRIES);
}
