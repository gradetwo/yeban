//! 混音台发送电平与发送开关的「保存 / 重开 / 另存为」一致性判据（T-FIX-2003927）。
//!
//! 发送在模型里的唯一形态是 `RoutingKind::SendToAux` 路由边：
//! - **电平** = `RoutingEdge::gain_db`（`Option<f32>`）；
//! - **开关** = 这条边在不在（界面 `send-create` / `send-remove`）。
//!
//! 因此「一致」有三条必须同时成立：
//! 1. 电平值逐位不变；
//! 2. `None`（单位增益）与 `Some(0.0)`（0 dB）**不许被合并** —— 两者在界面上是
//!    两种文案（"单位增益" vs "0 dB"）；
//! 3. 被关掉（删除）的发送重开后不许复活，也不许换成另一条边的电平。
//!
//! 判据走与 GUI 保存同一个写入口（`save::save_project_file`），
//! 另存为用同一入口写到第二个路径，再分别读回比对。

use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use yeban_app::save::save_project_file;
use yeban_model::container::{ContainerLimits, read_project_container};
use yeban_model::{EntityId, RoutingEdge, RoutingKind, TrackKind, TrackV3, YebanProjectV1};

fn id(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-send-reopen-{tag}-{}-{}",
        std::process::id(),
        EntityId::new()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    dir
}

/// 工程：master + 一条音频轨 + 一条辅助返回轨；音频轨上有三条 `SendToAux` 边，
/// 电平分别是 `Some(-6.0)` / `None`（单位增益）/ `Some(0.0)`（0 dB）。
/// 另有一条**已删除**的发送（只在注释里体现，不入图）。
fn project_with_sends() -> YebanProjectV1 {
    let master = id("M1");
    let audio = id("T0");
    let aux = id("T1");
    let mut project = YebanProjectV1 {
        id: id("Z1"),
        title: "send save/reopen".to_owned(),
        bpm: 120.0,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        audio,
        TrackV3 {
            id: audio,
            name: "Audio".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        aux,
        TrackV3 {
            id: aux,
            name: "Aux Return".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        },
    );
    for node in [master, audio, aux] {
        project.routing_graph.nodes.push(node);
    }

    // 三条发送：电平 −6.0 / 单位增益 / 0 dB（后两者必须区分）
    for (tail, gain) in [("E0", Some(-6.0_f32)), ("E1", None), ("E2", Some(0.0_f32))] {
        let edge = id(tail);
        project.routing_graph.edges.insert(
            edge,
            RoutingEdge {
                id: edge,
                source_node: audio,
                destination_node: aux,
                kind: RoutingKind::SendToAux,
                gain_db: gain,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    // 音频轨 → master 的常规路由
    let main_edge = id("E9");
    project.routing_graph.edges.insert(
        main_edge,
        RoutingEdge {
            id: main_edge,
            source_node: audio,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
}

fn send_gains(project: &YebanProjectV1, source: EntityId) -> Vec<(String, Option<f32>)> {
    let mut rows: Vec<(String, Option<f32>)> = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == RoutingKind::SendToAux && edge.source_node == source)
        .map(|edge| (edge.id.to_canonical_string(), edge.gain_db))
        .collect();
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows
}

fn save_then_open(project: &YebanProjectV1, path: &Path) -> YebanProjectV1 {
    save_project_file(project, path).expect("保存必须成功");
    let bytes = std::fs::read(path).expect("读回文件");
    read_project_container(&bytes, &ContainerLimits::default())
        .expect("读回容器必须成功")
        .project
}

#[test]
fn send_level_and_switch_survive_save_and_reopen() {
    let dir = scratch("reopen");
    let project = project_with_sends();
    let before = send_gains(&project, id("T0"));
    assert_eq!(before.len(), 3, "夹具应有三条发送");

    let reopened = save_then_open(&project, &dir.join("a.yeban"));
    let after = send_gains(&reopened, id("T0"));

    assert_eq!(before, after, "保存重开后发送行（边身份 + 电平）变了");
    // 逐条点名：None 与 Some(0.0) 不许被合并
    assert_eq!(
        after,
        vec![
            (id("E0").to_canonical_string(), Some(-6.0_f32)),
            (id("E1").to_canonical_string(), None),
            (id("E2").to_canonical_string(), Some(0.0_f32)),
        ],
        "单位增益（None）与 0 dB（Some(0.0)）在重开后必须仍是两种状态"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn send_state_is_identical_after_save_as() {
    let dir = scratch("saveas");
    let project = project_with_sends();

    // 保存到 A
    let a_path = dir.join("a.yeban");
    save_project_file(&project, &a_path).expect("保存 A");
    // 另存为到 B（同一写入口、第二个落点）
    let b_path = dir.join("b.yeban");
    save_project_file(&project, &b_path).expect("另存为 B");

    let a_bytes = std::fs::read(&a_path).expect("读 A");
    let b_bytes = std::fs::read(&b_path).expect("读 B");
    assert_eq!(
        a_bytes, b_bytes,
        "同一工程保存与另存为写出的容器字节必须相同（确定性）"
    );

    let from_a = send_gains(&save_then_open(&project, &dir.join("c.yeban")), id("T0"));
    let reopened_b = read_project_container(&b_bytes, &ContainerLimits::default())
        .expect("读回 B")
        .project;
    let from_b = send_gains(&reopened_b, id("T0"));
    assert_eq!(from_a, from_b, "另存为后再打开，发送行与保存时不一致");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_removed_send_does_not_come_back_after_reopen() {
    let dir = scratch("removed");
    let mut project = project_with_sends();
    // 关掉中间那条发送（None 电平那条）
    project.routing_graph.edges.remove(&id("E1"));

    let reopened = save_then_open(&project, &dir.join("removed.yeban"));
    let after = send_gains(&reopened, id("T0"));
    assert_eq!(after.len(), 2, "关掉的发送重开后不许复活");
    assert!(
        after
            .iter()
            .all(|(edge_id, _)| edge_id != &id("E1").to_canonical_string()),
        "被删除的发送边身份仍然出现在重开后的工程里"
    );
    assert_eq!(
        after,
        vec![
            (id("E0").to_canonical_string(), Some(-6.0_f32)),
            (id("E2").to_canonical_string(), Some(0.0_f32)),
        ],
        "删除一条发送后，其余发送的电平不许被错位改写"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
