//! 侧链目的校验（T-FIX-2017251，裁决 4581，审计 T-AUDIT-20261212-386 B2/B3）：
//! - B2：侧链目的为 Master 必须响亮拒绝（此前只拦「源是总线」）。
//! - B3：同一目的组已有侧链边时，再建一条必须响亮拒绝（此前求值首边胜出、
//!   后建边静默不求值）。目的组口径：节点级边以目的节点为组；lane 边以
//!   目的轨 lane_chains 中含 dest_lane 的组为组，不同组（及节点级）互不冲突
//!   ——鼓预置同轨多组 lane 侧链依赖此口径。
//!
//! 红对照（修前）：三条拒绝断言都会拿到 `Ok(())`（边静默落盘），本文件即红。

use yeban_model::ids::EntityId;
use yeban_model::ops::Op;
use yeban_model::project::{LaneChainDef, RoutingEdge, RoutingKind};
use yeban_model::samples::{demo_id, demo_project};

fn sidechain(
    id: EntityId,
    source: EntityId,
    destination: EntityId,
    source_lane: Option<u8>,
    dest_lane: Option<u8>,
) -> Op {
    Op::ConnectRouting {
        edge: RoutingEdge {
            id,
            source_node: source,
            destination_node: destination,
            kind: RoutingKind::Sidechain,
            gain_db: None,
            source_lane,
            dest_lane,
        },
    }
}

#[test]
fn sidechain_destination_master_is_rejected_loudly() {
    let mut project = demo_project();
    let master = project.master_bus_track_id;
    let edge_id = demo_id("S1");
    let before = project.routing_graph.edges.len();

    let error = sidechain(edge_id, demo_id("T1"), master, None, None)
        .apply(&mut project)
        .expect_err("侧链目的为 Master 必须被拒绝，不得静默落盘");

    let message = error.to_string();
    assert!(
        message.contains("sidechain") && message.contains("master"),
        "错误文案必须说明侧链目的不得为 master：{message}"
    );
    assert!(
        message.contains(&master.to_string()),
        "错误文案必须带上 master 节点 id：{message}"
    );
    assert_eq!(project.routing_graph.edges.len(), before);
    assert!(!project.routing_graph.edges.contains_key(&edge_id));
}

#[test]
fn second_sidechain_to_same_destination_is_rejected_loudly() {
    let mut project = demo_project();
    let first = demo_id("S2");
    sidechain(first, demo_id("T1"), demo_id("T2"), None, None)
        .apply(&mut project)
        .expect("第一条侧链边必须照常能建");

    let second = demo_id("S3");
    let error = sidechain(second, demo_id("T3"), demo_id("T2"), None, None)
        .apply(&mut project)
        .expect_err("同一目的已有侧链边时第二条必须被拒绝，不得静默不求值");

    let message = error.to_string();
    assert!(
        message.contains(&demo_id("T2").to_string()),
        "错误文案必须带上目的节点 id：{message}"
    );
    assert!(
        message.contains(&first.to_string()),
        "错误文案必须点名已存在的侧链边：{message}"
    );
    assert!(!project.routing_graph.edges.contains_key(&second));

    // 放行对照：换一个目的照常能建（守卫按目的组判，不误伤）。
    sidechain(demo_id("S4"), demo_id("T3"), demo_id("T4"), None, None)
        .apply(&mut project)
        .expect("不同目的的侧链边必须照常能建");
}

#[test]
fn lane_sidechain_conflict_is_judged_per_destination_group() {
    let mut project = demo_project();
    let track = demo_id("T2");
    project
        .tracks
        .get_mut(&track)
        .expect("演示工程必须有 T2")
        .lane_chains = vec![
        LaneChainDef {
            keys: vec![36, 37],
            name: "low".to_owned(),
            devices: Vec::new(),
            pan: None,
            gain_db: None,
            mute: false,
            solo: false,
        },
        LaneChainDef {
            keys: vec![42],
            name: "high".to_owned(),
            devices: Vec::new(),
            pan: None,
            gain_db: None,
            mute: false,
            solo: false,
        },
    ];

    let first = demo_id("S5");
    sidechain(first, track, track, Some(35), Some(36))
        .apply(&mut project)
        .expect("第一条 lane 侧链边必须照常能建");

    // dest_lane 37 与 36 同组：第二条键边必须被拒绝并点名已有边。
    let same_group = demo_id("S6");
    let error = sidechain(same_group, track, track, Some(38), Some(37))
        .apply(&mut project)
        .expect_err("同一目的 lane 组已有侧链边时第二条必须被拒绝");
    let message = error.to_string();
    assert!(
        message.contains(&first.to_string()),
        "错误文案必须点名已存在的侧链边：{message}"
    );
    assert!(!project.routing_graph.edges.contains_key(&same_group));

    // 放行对照：不同目的组、以及节点级边，与已有 lane 边互不冲突。
    sidechain(demo_id("S7"), track, track, Some(35), Some(42))
        .apply(&mut project)
        .expect("不同目的 lane 组的侧链边必须照常能建（鼓预置同轨多组依赖此口径）");
    sidechain(demo_id("S8"), demo_id("T1"), track, None, None)
        .apply(&mut project)
        .expect("节点级侧链边与 lane 组边是不同目的组，必须照常能建");
}
