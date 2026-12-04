//! 冻结 S2 判据：`Op::apply` 的冻结守卫（T-FIX-2005088）。
//!
//! ## 它补的是哪一格
//!
//! S1（T-FIX-2005087）只给了"轨道已冻结"的事实源（`TrackV3::frozen`）与写入入口
//! （`Op::SetTrackFrozen`），但没有任何东西阻止**改动已冻结轨的声音内容** ——
//! 冻结后继续改音符/器件/调律，烘焙 PCM 与工程就静默脱节。
//!
//! 修后：`Op::apply` 先过 [`Op::check_frozen_target`]（冻结守卫），目标轨已冻结时
//! 改动内容的操作一律以 [`ModelError::FrozenTrack`] 响亮拒绝；混音门（mute/solo）
//! 与实时参数门（delay/polarity/音量/声相/发送）照常放行；`Batch` 的子操作逐条受检。
//!
//! ## 七条判据
//!
//! | # | 断言 | 证什么 |
//! | :--- | :--- | :--- |
//! | ① | 冻结轨上改内容（调律/器件旁路/片段改名/设备参数/跨轨移摆放/删轨）全被 `FrozenTrack` 拒，且文档逐字节不变 | 守卫拦得住、拦得准 |
//! | ② | 冻结轨上混音门与实时参数门（mute/solo/改名/移轨/delay/polarity/音量泳道）照常放行 | 守卫不误伤 |
//! | ③ | 冻结主总线被 `FrozenTrack` 拒；冻结普通轨照常成功 | 主总线边界 |
//! | ④ | 含冻结内容操作的 `Batch` 整体被拒，且先行的放行子操作被回滚 | 批量原子性 |
//! | ⑤ | 解冻后内容操作恢复 | 拒绝是状态性的，不是永久性的 |
//! | ⑥ | 触及冻结轨的路由（改发送增益/新建连接边）被拒；不触及冻结轨的边照常 | 路由覆盖 |
//! | ⑦ | 片段池改名只看"引用落在冻结轨上"：落在冻结轨的拒，没落上的放行 | 共享内容的精确性 |

use yeban_model::samples::filled_project;
use yeban_model::{
    AutomationTarget, EntityId, ModelError, Op, RoutingEdge, RoutingKind, YebanProjectV1,
};

/// 按名取轨（夹具：Lead 是 MIDI 轨、带器件与摆放；Bass 是音频轨）。
fn track_named(project: &YebanProjectV1, name: &str) -> EntityId {
    project
        .tracks
        .values()
        .find(|track| track.name == name)
        .unwrap_or_else(|| panic!("夹具必须有 {name} 轨"))
        .id
}

/// 冻结一条轨（`old_frozen = false`，夹具默认未冻结）。
fn freeze(project: &mut YebanProjectV1, track_id: EntityId) {
    Op::SetTrackFrozen {
        track_id,
        old_frozen: false,
        new_frozen: true,
    }
    .apply(project)
    .expect("冻结必须成功");
}

/// 断言结果是 `FrozenTrack`，且指向给定的轨。
fn assert_frozen_rejection(result: Result<(), ModelError>, track_id: EntityId) {
    match result {
        Err(ModelError::FrozenTrack {
            track_id: rejected,
            op,
            detail,
        }) => {
            assert_eq!(rejected, track_id, "拒绝必须指向目标轨");
            assert!(!op.is_empty(), "拒绝必须带 op 名");
            assert!(!detail.is_empty(), "拒绝必须带人话原因");
        }
        other => panic!("期望 FrozenTrack（轨 {track_id}），实际 {other:?}"),
    }
}

/// Lead 轨第一条摆放引用的片段池条目。
fn clip_on_lead(project: &YebanProjectV1) -> EntityId {
    let lead = track_named(project, "Lead");
    project
        .track(&lead)
        .expect("Lead 轨在")
        .clips
        .values()
        .next()
        .expect("Lead 轨至少有一条摆放")
        .clip_id
}

/// 任一触及 Lead 轨的路由边（源或目的）。
fn edge_touching_lead(project: &YebanProjectV1) -> (EntityId, RoutingEdge) {
    let lead = track_named(project, "Lead");
    project
        .routing_graph
        .edges
        .iter()
        .find(|(_, edge)| edge.source_node == lead || edge.destination_node == lead)
        .map(|(id, edge)| (*id, *edge))
        .expect("夹具必须有触及 Lead 轨的路由边")
}

/// ① 冻结轨上改内容全被拒，且文档不变。
#[test]
fn frozen_track_rejects_content_ops_and_leaves_document_untouched() {
    let lead = track_named(&filled_project(), "Lead");
    let bass = track_named(&filled_project(), "Bass");
    let mut project = filled_project();
    freeze(&mut project, lead);
    let frozen = project.clone();
    let clip_id = clip_on_lead(&project);
    let device_id = project.track(&lead).expect("Lead 轨在").devices[0].id;
    let placement_id = *project
        .track(&lead)
        .expect("Lead 轨在")
        .clips
        .keys()
        .next()
        .expect("Lead 轨至少有一条摆放");

    let content_ops = [
        Op::SetTrackTune {
            track_id: lead,
            old_tune_cents: 0.0,
            new_tune_cents: 100.0,
        },
        Op::SetDeviceBypassed {
            track_id: lead,
            device_id,
            old_bypassed: false,
            new_bypassed: true,
        },
        Op::SetClipName {
            clip_id,
            old_name: "Clip".to_owned(),
            new_name: "Renamed".to_owned(),
        },
        Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: lead,
                slot_index: 0,
                param_index: 0,
            },
            old_val: 1200.0,
            new_val: 800.0,
        },
        Op::MoveClipPlacementToTrack {
            from_track: lead,
            to_track: bass,
            placement_id,
            old_start_tick: 0,
            new_start_tick: 1920,
        },
        Op::RemoveTrack {
            track_id: lead,
            previous_track: project.track(&lead).expect("Lead 轨在").clone(),
            previous_index: None,
            previous_routing_node: false,
            previous_routing_edges: Vec::new(),
        },
    ];
    for op in content_ops {
        let name = op.name();
        assert_frozen_rejection(op.apply(&mut project), lead);
        assert_eq!(project, frozen, "被拒的操作（{name}）必须不改变文档");
    }

    // 红对照：同一批操作在**未冻结**的工程上都不触发冻结拒绝
    // （`SetTrackTune` 等应通过守卫；前置条件若因载荷不符而拒，那是另一回事）。
    let mut fresh = filled_project();
    for op in [
        Op::SetTrackTune {
            track_id: lead,
            old_tune_cents: 0.0,
            new_tune_cents: 100.0,
        },
        Op::SetDeviceBypassed {
            track_id: lead,
            device_id,
            old_bypassed: false,
            new_bypassed: true,
        },
    ] {
        assert!(
            !matches!(op.apply(&mut fresh), Err(ModelError::FrozenTrack { .. })),
            "未冻结时 {} 不得触发冻结拒绝",
            op.name()
        );
    }
}

/// ② 冻结轨上混音门与实时参数门照常放行。
#[test]
fn frozen_track_allows_mix_and_metadata_ops() {
    let lead = track_named(&filled_project(), "Lead");
    let mut project = filled_project();
    freeze(&mut project, lead);

    Op::SetTrackMute {
        track_id: lead,
        old_mute: false,
        new_mute: true,
    }
    .apply(&mut project)
    .expect("冻结轨的 mute 必须放行");
    assert!(project.track(&lead).expect("Lead 轨在").mute);

    Op::SetTrackSolo {
        track_id: lead,
        old_solo: false,
        new_solo: true,
    }
    .apply(&mut project)
    .expect("冻结轨的 solo 必须放行");
    assert!(project.track(&lead).expect("Lead 轨在").solo);

    Op::SetTrackName {
        track_id: lead,
        old_name: "Lead".to_owned(),
        new_name: "Lead (frozen)".to_owned(),
    }
    .apply(&mut project)
    .expect("冻结轨的改名必须放行");

    Op::SetTrackDelay {
        track_id: lead,
        old_delay_samples: 0,
        new_delay_samples: 16,
    }
    .apply(&mut project)
    .expect("冻结轨的 delay（实时相位门）必须放行");

    Op::SetTrackPolarity {
        track_id: lead,
        old_invert: false,
        new_invert: true,
    }
    .apply(&mut project)
    .expect("冻结轨的 polarity（实时相位门）必须放行");

    Op::SetParam {
        target: AutomationTarget::TrackVolume { track_id: lead },
        old_val: -3.0,
        new_val: -6.0,
    }
    .apply(&mut project)
    .expect("冻结轨的音量参数（实时门）必须放行");
    assert_eq!(project.track(&lead).expect("Lead 轨在").volume_db, -6.0);
}

/// ③ 冻结主总线被拒；冻结普通轨照常成功。
#[test]
fn master_bus_cannot_be_frozen() {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    let result = Op::SetTrackFrozen {
        track_id: master,
        old_frozen: false,
        new_frozen: true,
    }
    .apply(&mut project);
    match result {
        Err(ModelError::FrozenTrack {
            track_id, detail, ..
        }) => {
            assert_eq!(track_id, master);
            assert!(
                detail.contains("master bus"),
                "主总线拒绝原因必须点明主总线：{detail}"
            );
        }
        other => panic!("冻结主总线必须被 FrozenTrack 拒，实际 {other:?}"),
    }
    // 普通轨冻结不受影响。
    let lead = track_named(&project, "Lead");
    Op::SetTrackFrozen {
        track_id: lead,
        old_frozen: false,
        new_frozen: true,
    }
    .apply(&mut project)
    .expect("冻结普通轨必须成功");
}

/// ④ 含冻结内容操作的 `Batch` 整体被拒，且先行的放行子操作被回滚。
#[test]
fn batch_with_frozen_content_op_is_rejected_atomically() {
    let lead = track_named(&filled_project(), "Lead");
    let mut project = filled_project();
    freeze(&mut project, lead);
    let batch = Op::Batch {
        ops: vec![
            Op::SetTrackName {
                track_id: lead,
                old_name: "Lead".to_owned(),
                new_name: "Lead (renamed in batch)".to_owned(),
            },
            Op::SetTrackTune {
                track_id: lead,
                old_tune_cents: 0.0,
                new_tune_cents: 100.0,
            },
        ],
        description: "batch: rename (allowed) + tune (frozen)".to_owned(),
    };
    assert_frozen_rejection(batch.apply(&mut project), lead);
    assert_eq!(
        project.track(&lead).expect("Lead 轨在").name,
        "Lead",
        "批量被拒时先行的改名子操作必须被回滚"
    );
}

/// ⑤ 解冻后内容操作恢复。
#[test]
fn unfreeze_restores_content_ops() {
    let lead = track_named(&filled_project(), "Lead");
    let mut project = filled_project();
    freeze(&mut project, lead);
    let tune = Op::SetTrackTune {
        track_id: lead,
        old_tune_cents: 0.0,
        new_tune_cents: 100.0,
    };
    assert_frozen_rejection(tune.clone().apply(&mut project), lead);
    Op::SetTrackFrozen {
        track_id: lead,
        old_frozen: true,
        new_frozen: false,
    }
    .apply(&mut project)
    .expect("解冻必须成功");
    Op::SetTrackTune {
        track_id: lead,
        old_tune_cents: 0.0,
        new_tune_cents: 100.0,
    }
    .apply(&mut project)
    .expect("解冻后调律必须恢复");
}

/// ⑥ 触及冻结轨的路由被拒；不触及的边照常。
#[test]
fn routing_touching_frozen_track_is_rejected() {
    let lead = track_named(&filled_project(), "Lead");
    let aux = track_named(&filled_project(), "Aux Reverb");
    let mut project = filled_project();
    let (edge_id, edge) = edge_touching_lead(&project);
    freeze(&mut project, lead);

    assert_frozen_rejection(
        Op::SetRoutingGain {
            edge_id,
            old_gain_db: edge.gain_db,
            new_gain_db: Some(-3.0),
        }
        .apply(&mut project),
        lead,
    );
    assert_frozen_rejection(
        Op::ConnectRouting {
            edge: RoutingEdge {
                id: EntityId::new(),
                source_node: lead,
                destination_node: aux,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        }
        .apply(&mut project),
        lead,
    );

    // 红对照：未冻结时同一条改增益操作通过守卫（不触发 FrozenTrack）。
    let mut fresh = filled_project();
    let (fresh_edge_id, fresh_edge) = edge_touching_lead(&fresh);
    assert!(
        !matches!(
            Op::SetRoutingGain {
                edge_id: fresh_edge_id,
                old_gain_db: fresh_edge.gain_db,
                new_gain_db: Some(-3.0),
            }
            .apply(&mut fresh),
            Err(ModelError::FrozenTrack { .. })
        ),
        "未冻结时改发送增益不得触发冻结拒绝"
    );
}

/// ⑦ 片段池改名只看"引用落在冻结轨上"：落在冻结轨的拒，没落上的放行。
#[test]
fn clip_pool_edit_is_rejected_only_when_placed_on_frozen_track() {
    let lead = track_named(&filled_project(), "Lead");
    let mut project = filled_project();
    let lead_clip = clip_on_lead(&project);
    // Bass 轨上的音频片段（未冻结）—— 改名必须放行。
    let bass_clip = project
        .clip_pool
        .values()
        .find(|entry| entry.id != lead_clip)
        .expect("夹具必须有第二条片段")
        .id;
    freeze(&mut project, lead);

    assert_frozen_rejection(
        Op::SetClipName {
            clip_id: lead_clip,
            old_name: "Clip".to_owned(),
            new_name: "Renamed".to_owned(),
        }
        .apply(&mut project),
        lead,
    );
    Op::SetClipName {
        clip_id: bass_clip,
        old_name: "Kick".to_owned(),
        new_name: "Kick (renamed)".to_owned(),
    }
    .apply(&mut project)
    .expect("未落在冻结轨上的片段改名必须放行");
}
