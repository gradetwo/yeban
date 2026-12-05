//! T-FIX-2005379 判据：播放标记点增删跳 + 标记与 cycle 区间随工程持久化。
//!
//! 纯模型层判据，不依赖 GUI。UI 判据由 yeban-app 的测试在 CI 上跑。

use yeban_model::Op;
use yeban_model::ids::EntityId;
use yeban_model::project::{PlaybackMarker, TransportConfig, YebanProjectV1};

fn marker(_id: char, tick: u64, label: &str) -> PlaybackMarker {
    PlaybackMarker {
        id: EntityId::new(),
        tick,
        label: label.to_owned(),
    }
}

fn commit(doc: &mut YebanProjectV1, op: Op) {
    op.apply(doc).expect("op applies");
}

#[test]
fn markers_add_delete_and_jump() {
    let mut doc = YebanProjectV1::default();
    let a = marker('A', 960, "intro");
    let b = marker('B', 3840, "chorus");

    commit(&mut doc, Op::AddPlaybackMarker { marker: b.clone() });
    commit(&mut doc, Op::AddPlaybackMarker { marker: a.clone() });

    // 添加后按 tick 升序（与写入顺序无关）。
    assert_eq!(doc.markers.len(), 2);
    assert_eq!(doc.markers[0].tick, 960);
    assert_eq!(doc.markers[1].tick, 3840);

    // 跳转：严格大于/小于当前 tick，不环绕。
    assert_eq!(doc.marker_after(0).map(|m| m.tick), Some(960));
    assert_eq!(doc.marker_after(960).map(|m| m.tick), Some(3840));
    assert_eq!(doc.marker_after(3840), None);
    assert_eq!(doc.marker_before(4000).map(|m| m.tick), Some(3840));
    assert_eq!(doc.marker_before(1000).map(|m| m.tick), Some(960));
    assert_eq!(doc.marker_before(960), None);

    // 删除自带撤销载荷，逆操作原样恢复。
    let del = Op::DeletePlaybackMarker { marker: a.clone() };
    commit(&mut doc, del.clone());
    assert_eq!(doc.markers.len(), 1);
    assert_eq!(doc.markers[0].id, b.id);
    del.apply_inverse(&mut doc).expect("inverse applies");
    assert_eq!(doc.markers.len(), 2);
    assert_eq!(doc.markers[0], a);
}

#[test]
fn markers_and_cycle_survive_save_reopen() {
    let mut doc = YebanProjectV1::default();
    commit(
        &mut doc,
        Op::AddPlaybackMarker {
            marker: marker('A', 960, "intro"),
        },
    );
    commit(
        &mut doc,
        Op::AddPlaybackMarker {
            marker: marker('B', 3840, "chorus"),
        },
    );
    let old = doc.transport;
    let new = TransportConfig {
        cycle_start_tick: Some(960),
        cycle_end_tick: Some(3840),
        ..old
    };
    commit(
        &mut doc,
        Op::SetTransportConfig {
            old_config: old,
            new_config: new,
        },
    );
    assert!(doc.has_valid_cycle());

    // 保存 → 重开。
    let json = serde_json::to_string(&doc).expect("serialize project");
    let reopened: YebanProjectV1 = serde_json::from_str(&json).expect("deserialize project");
    assert_eq!(reopened.markers, doc.markers);
    assert_eq!(reopened.transport.cycle_start_tick, Some(960));
    assert_eq!(reopened.transport.cycle_end_tick, Some(3840));
    assert!(reopened.has_valid_cycle());
    assert_eq!(
        reopened.marker_after(0).map(|m| m.label.as_str()),
        Some("intro")
    );
}

#[test]
fn old_project_without_markers_or_cycle_is_byte_identical_on_resave() {
    let doc = YebanProjectV1::default();
    let json = serde_json::to_string(&doc).expect("serialize default");
    assert!(!json.contains("markers"));
    assert!(!json.contains("cycle_start_tick"));
    let reopened: YebanProjectV1 = serde_json::from_str(&json).expect("deserialize");
    assert!(reopened.markers.is_empty());
    assert_eq!(reopened.transport.cycle_start_tick, None);
    assert_eq!(reopened.transport.cycle_end_tick, None);
    let resaved = serde_json::to_string(&reopened).expect("reserialize");
    assert_eq!(resaved, json, "旧工程逐字节不变");
}

#[test]
fn invalid_cycle_is_rejected_by_model_helper() {
    let mut doc = YebanProjectV1::default();
    assert!(!doc.has_valid_cycle());
    doc.transport.cycle_start_tick = Some(3840);
    doc.transport.cycle_end_tick = Some(960);
    assert!(!doc.has_valid_cycle(), "终点 <= 起点不构成合法区间");
    doc.transport.cycle_end_tick = Some(3841);
    assert!(doc.has_valid_cycle());
}
