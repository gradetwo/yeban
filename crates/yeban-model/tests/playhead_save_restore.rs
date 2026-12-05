//! T-FIX-2006185：`transport.playhead_ticks` 保存位往返 + 旧工程兼容。
//!
//! - `Some(t)` 保存 → 读回逐位一致（含容器往返）；
//! - 缺键（旧工程）⇒ `None`、响亮不报错，`validate()` 通过；
//! - 默认工程 `None` 且序列化时不落盘（冻结样本字节不变，见 `model_isolation`）；
//! - `Some(0)` 是真实的保存值，不得被坍缩成 `None`。

use std::collections::BTreeMap;

use serde_json::Value;
use yeban_model::YebanProjectV1;
use yeban_model::container::{ContainerLimits, read_project_container, write_project_container};
use yeban_model::samples::{default_project, filled_project};

#[test]
fn playhead_ticks_round_trips_when_set() {
    let mut project = filled_project();
    project.transport.playhead_ticks = Some(4800);
    let json = serde_json::to_string(&project).expect("serialize project");
    assert!(
        json.contains("\"playhead_ticks\":4800"),
        "落盘必须带保存位，实测缺失"
    );
    let reopened: YebanProjectV1 = serde_json::from_str(&json).expect("deserialize project");
    assert_eq!(reopened.transport.playhead_ticks, Some(4800));
    assert_eq!(reopened.validate(), Ok(()));
}

#[test]
fn missing_playhead_key_reads_as_none_without_error() {
    // 旧工程：从一份带保存位的工程 JSON 里删掉该键 ⇒ 必须读回 None、不报错、不非法。
    let mut project = filled_project();
    project.transport.playhead_ticks = Some(4800);
    let mut value: Value = serde_json::to_value(&project).expect("project to JSON");
    let removed = value
        .get_mut("transport")
        .and_then(|t| t.as_object_mut())
        .and_then(|t| t.remove("playhead_ticks"));
    assert_eq!(removed, Some(Value::from(4800)), "夹具：删除前键必须存在");
    let reopened: YebanProjectV1 =
        serde_json::from_value(value).expect("缺键旧工程必须读成功（响亮不报错）");
    assert_eq!(
        reopened.transport.playhead_ticks, None,
        "缺键 ⇒ 默认 0（None）"
    );
    assert_eq!(reopened.validate(), Ok(()));
}

#[test]
fn default_project_omits_playhead_key() {
    for project in [default_project(), filled_project()] {
        assert_eq!(project.transport.playhead_ticks, None);
        let value: Value = serde_json::to_value(&project).expect("project to JSON");
        assert!(
            value
                .get("transport")
                .and_then(|t| t.get("playhead_ticks"))
                .is_none(),
            "None 时保存位不得落盘（否则冻结样本字节会变）"
        );
    }
}

#[test]
fn playhead_zero_is_a_real_saved_value_not_none() {
    let mut project = filled_project();
    project.transport.playhead_ticks = Some(0);
    let json = serde_json::to_string(&project).expect("serialize project");
    assert!(json.contains("\"playhead_ticks\":0"), "Some(0) 必须落盘");
    let reopened: YebanProjectV1 = serde_json::from_str(&json).expect("deserialize project");
    assert_eq!(reopened.transport.playhead_ticks, Some(0));
}

#[test]
fn container_round_trip_preserves_playhead() {
    let mut project = filled_project();
    project.transport.playhead_ticks = Some(9600);
    let bytes = write_project_container(&project, b"{\"graph\":\"dag-bytes\"}", &BTreeMap::new())
        .expect("write container");
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("read container");
    assert_eq!(archive.project.transport.playhead_ticks, Some(9600));
}
