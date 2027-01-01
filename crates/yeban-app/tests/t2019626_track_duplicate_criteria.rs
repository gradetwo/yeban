// @ui-declaration-guard: T-FIX-2019626 — 轨道复制入口与走带定位的静态源码守卫。
//! T-FIX-2019626 判据（2019572 F1/F3/F2）：轨道复制入口、走带定位语义 ID、
//! 淡化/导入/剪贴板/轨道复制四类专项无头判据。
//!
//! 语义面 = execute-action 背后的 ops 构造点 + `UndoPort::commit_ops` 撤销栈
//! （与 GUI 菜单同一条路径）；断言只看结构化状态（fade tick、clip_pool 条目、
//! project.json 结构化字段、轨道/路由计数），不用像素比对与整文件 hash。
//! 接线（菜单 a11y-id、命令分发、elements 登记）用源码文本 + 注册表断言钉住，
//! 改坏接线即红。GUI 实机未验（本机内存门禁，CI/大内存节点跑）：
//! `cargo test -p yeban-app --test t2019626_track_duplicate_criteria`

use std::rc::Rc;

use yeban_app::bridge::{demo_project, track_duplicate_ops};
use yeban_app::host::{
    ClipFadeMenu, clip_delete_ops_for_many, clip_fade_menu_targets, clip_fade_ops_for,
    clipboard_paste_ops_for_entries,
};
use yeban_app::import_audio::{AudioImportOptions, plan_audio_import};
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::project::ClipContent;
use yeban_model::{EntityId, YebanProjectV1};

fn open_port(project: YebanProjectV1) -> Rc<UndoPort> {
    let session = UndoSession::open("t2019626", "ui-test", project, 1).expect("会话必须能开");
    Rc::new(UndoPort::new(session))
}

/// 演示工程里第一条音频摆放（轨道、摆放身份、片段身份）。
fn first_audio_placement(project: &YebanProjectV1) -> (EntityId, EntityId, EntityId) {
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }))
            {
                return (track.id, placement.id, placement.clip_id);
            }
        }
    }
    panic!("演示工程必须有音频摆放");
}

fn placement_fades(
    port: &UndoPort,
    track_id: EntityId,
    placement_id: EntityId,
) -> (Option<u64>, Option<u64>) {
    port.with_project(|project| {
        let placement = &project.tracks[&track_id].clips[&placement_id];
        (placement.fade_in_ticks, placement.fade_out_ticks)
    })
    .expect("工程在会话里")
}

/// F2 淡化五动作：clip-fade-* 菜单档位 → fade_in/out_ticks 变化 + 撤销恢复。
#[test]
fn fade_five_actions_change_ticks_and_undo_restores() {
    let mut project = demo_project();
    let (track_id, placement_id, _) = first_audio_placement(&project);
    {
        let placement = project
            .tracks
            .get_mut(&track_id)
            .expect("轨道存在")
            .clips
            .get_mut(&placement_id)
            .expect("摆放存在");
        placement.duration_ticks = 7_680; // 2 小节（4/4），容得下 1 小节淡入+1 小节淡出
        placement.fade_in_ticks = None;
        placement.fade_out_ticks = None;
    }
    let port = open_port(project);
    let ulid = placement_id.to_canonical_string();
    type FadeStep = (ClipFadeMenu, (Option<u64>, Option<u64>));
    let steps: [FadeStep; 5] = [
        (ClipFadeMenu::InBeat, (Some(960), None)),
        (ClipFadeMenu::OutBeat, (Some(960), Some(960))),
        (ClipFadeMenu::InBar, (Some(3_840), Some(960))),
        (ClipFadeMenu::OutBar, (Some(3_840), Some(3_840))),
        (ClipFadeMenu::Clear, (None, None)),
    ];
    for (menu, expected) in steps {
        let (current_in, current_out) = placement_fades(&port, track_id, placement_id);
        let ops = port
            .with_project(|project| {
                let (new_in, new_out) =
                    clip_fade_menu_targets(project, menu, 0, current_in, current_out)
                        .expect("档位换算必须成功");
                clip_fade_ops_for(project, &ulid, new_in, new_out).expect("淡化 ops 必须构造成功")
            })
            .expect("工程在会话里");
        assert!(!ops.is_empty(), "{menu:?} 必须产出 ops");
        port.commit_ops(2, "set clip fade", ops)
            .expect("淡化提交必须成功");
        assert_eq!(
            placement_fades(&port, track_id, placement_id),
            expected,
            "{menu:?} 后 fade tick 必须等于档位值"
        );
    }
    // 五步逐一撤销，回到无淡化。
    for _ in 0..5 {
        port.perform(UiAction::Undo);
    }
    assert_eq!(
        placement_fades(&port, track_id, placement_id),
        (None, None),
        "撤销五步后必须恢复无淡化"
    );
}

/// F2 导入音频：plan + commit 后 clip_pool 有条目、资产索引已声明，撤销全退。
#[test]
fn import_audio_lands_clip_pool_entry_and_undo_removes() {
    let dir = std::env::temp_dir().join(format!("yeban-t2019626-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建夹具目录");
    let path = dir.join("probe.wav");
    let frames = 2_400_usize;
    let mut data = Vec::with_capacity(44 + frames * 2);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&((36 + frames * 2) as u32).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&48_000u32.to_le_bytes());
    data.extend_from_slice(&96_000u32.to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&((frames * 2) as u32).to_le_bytes());
    data.resize(44 + frames * 2, 0);
    std::fs::write(&path, &data).expect("写 WAV 夹具");

    let project = demo_project();
    let pool_before = project.clip_pool.len();
    let plan = plan_audio_import(&path, &project, &AudioImportOptions::default())
        .expect("导入规划必须成功");
    assert!(plan.clip_is_new, "新内容必须是新片段池条目");
    let clip_id = plan.clip.id;
    let asset = plan.asset.clone();
    let port = open_port(project);
    port.commit_ops(2, "import audio", plan.ops)
        .expect("导入提交必须成功");
    port.with_project(|project| {
        assert_eq!(project.clip_pool.len(), pool_before + 1);
        let entry = project.clip_pool.get(&clip_id).expect("导入条目必须在池里");
        assert_eq!(entry.name, "probe");
        assert!(matches!(entry.content, ClipContent::Audio { .. }));
        assert!(project.assets.contains_key(&asset), "资产索引必须同批声明");
    })
    .expect("工程在会话里");
    port.perform(UiAction::Undo);
    port.with_project(|project| {
        assert_eq!(project.clip_pool.len(), pool_before, "撤销后条目必须消失");
        assert!(!project.clip_pool.contains_key(&clip_id));
        assert!(
            !project.assets.contains_key(&asset),
            "撤销后资产索引必须消失"
        );
    })
    .expect("工程在会话里");
    let _ = std::fs::remove_dir_all(&dir);
}

/// F2 剪贴板往返：复制条目 → 粘贴 ops 落点结构化字段一致 → 剪切删摆放，
/// project.json 结构化字节（serde_json 值）逐字段对账，不用整文件 hash。
#[test]
fn clipboard_roundtrip_structured_bytes_and_cut() {
    let project = demo_project();
    let (track_id, placement_id, clip_id) = first_audio_placement(&project);
    let entry = project.clip_pool[&clip_id].clone();
    let placement = project.tracks[&track_id].clips[&placement_id];
    let entries = vec![(entry.clone(), placement, track_id, None)];
    let (ops, new_ids) = clipboard_paste_ops_for_entries(
        &entries,
        &project.assets,
        &yeban_app::host::clipboard_paste_display_tracks(&project),
        track_id,
        placement.start_tick + 7_680,
    )
    .expect("粘贴 ops 必须构造成功");
    assert_eq!(new_ids.len(), 1);
    let port = open_port(project);
    port.commit_ops(2, "paste clip", ops)
        .expect("粘贴提交必须成功");
    let pasted_id = new_ids[0];
    port.with_project(|project| {
        let pasted = &project.tracks[&track_id].clips[&pasted_id];
        assert_eq!(pasted.start_tick, placement.start_tick + 7_680);
        assert_eq!(pasted.duration_ticks, placement.duration_ticks);
        assert_ne!(pasted.clip_id, clip_id, "粘贴副本必须是新片段身份");
        // 结构化字节对账：project.json 里新条目与源条目除 id 外逐字段一致。
        let json = serde_json::to_value(project).expect("工程必须可序列化");
        let pool = json["clip_pool"].as_object().expect("clip_pool 是对象");
        let find = |id: EntityId| {
            pool.values()
                .find(|value| value["id"] == id.to_canonical_string())
                .expect("条目必须在 project.json 里")
                .clone()
        };
        let mut source_json = find(clip_id);
        let mut pasted_json = find(pasted.clip_id);
        source_json
            .as_object_mut()
            .expect("条目是对象")
            .remove("id");
        pasted_json
            .as_object_mut()
            .expect("条目是对象")
            .remove("id");
        assert_eq!(source_json, pasted_json, "粘贴副本结构化字段必须与源一致");
    })
    .expect("工程在会话里");
    // 剪切 = 复制（上面已证）+ 删除摆放 ops；删后摆放消失，撤销恢复。
    let cut_ops = port
        .with_project(|project| {
            clip_delete_ops_for_many(project, &[pasted_id.to_canonical_string()])
        })
        .expect("工程在会话里");
    assert!(!cut_ops.is_empty(), "剪切必须产出删除 ops");
    port.commit_ops(3, "cut clip", cut_ops)
        .expect("剪切提交必须成功");
    port.with_project(|project| {
        assert!(
            !project.tracks[&track_id].clips.contains_key(&pasted_id),
            "剪切后摆放必须消失"
        );
    })
    .expect("工程在会话里");
    port.perform(UiAction::Undo);
    port.with_project(|project| {
        assert!(
            project.tracks[&track_id].clips.contains_key(&pasted_id),
            "撤销剪切后摆放必须恢复"
        );
    })
    .expect("工程在会话里");
}

/// F1+F2 轨道复制：副本含片段/设置、插在源轨下方、出边复制，撤销全退、重做恢复；
/// 主总线拒绝响亮。
#[test]
fn track_duplicate_copies_clips_settings_routing_and_undoes() {
    let project = demo_project();
    let (source_id, _, _) = first_audio_placement(&project);
    let source = project.tracks[&source_id].clone();
    let tracks_before = project.tracks.len();
    let pool_before = project.clip_pool.len();
    let order_before = project.display_track_ids();
    let source_pos = order_before
        .iter()
        .position(|id| *id == source_id)
        .expect("源轨在显示顺序里");
    let distinct_source_clips = {
        let mut ids: Vec<EntityId> = source.clips.values().map(|p| p.clip_id).collect();
        for placement in source.clips.values() {
            if let Some(group) = project.take_groups.get(&placement.id) {
                ids.extend(group.takes.iter().copied());
            }
        }
        ids.sort();
        ids.dedup();
        ids.len()
    };
    let outgoing_before = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.source_node == source_id)
        .count();

    let (new_id, new_name, ops) =
        track_duplicate_ops(&project, source_id).expect("复制 ops 必须构造成功");
    assert_ne!(new_id, source_id);
    assert!(new_name.contains(&source.name), "副本名必须源于源轨名");
    let port = open_port(project);
    port.commit_ops(2, "duplicate track", ops)
        .expect("复制提交必须成功");
    port.with_project(|project| {
        assert_eq!(project.tracks.len(), tracks_before + 1);
        let copy = &project.tracks[&new_id];
        assert_eq!(copy.name, new_name);
        assert_eq!(copy.kind, source.kind);
        assert_eq!(copy.volume_db, source.volume_db);
        assert_eq!(copy.pan, source.pan);
        assert_eq!(copy.clips.len(), source.clips.len(), "片段摆放必须全复制");
        assert_eq!(copy.devices.len(), source.devices.len(), "设备链必须全复制");
        for (old, new) in source.devices.iter().zip(&copy.devices) {
            assert_ne!(old.id, new.id, "设备身份必须换新");
            assert_eq!(old.name, new.name);
        }
        for placement in copy.clips.values() {
            assert!(
                project.clip_pool.contains_key(&placement.clip_id),
                "副本摆放指向的条目必须在池里"
            );
            assert!(
                !source
                    .clips
                    .values()
                    .any(|old| old.clip_id == placement.clip_id),
                "副本片段必须是独立条目，不与源轨共享"
            );
        }
        assert_eq!(
            project.clip_pool.len(),
            pool_before + distinct_source_clips,
            "源轨引用的每份片段内容深拷贝一份片段池条目"
        );
        let order = project.display_track_ids();
        assert_eq!(order[source_pos + 1], new_id, "副本必须插在源轨正下方");
        let outgoing_copy = project
            .routing_graph
            .edges
            .values()
            .filter(|edge| edge.source_node == new_id)
            .count();
        assert_eq!(outgoing_copy, outgoing_before, "出边必须全复制");
        assert!(project.routing_graph.nodes.contains(&new_id));
    })
    .expect("工程在会话里");
    port.perform(UiAction::Undo);
    port.with_project(|project| {
        assert_eq!(project.tracks.len(), tracks_before, "撤销后副本轨必须消失");
        assert!(!project.tracks.contains_key(&new_id));
        assert_eq!(
            project.clip_pool.len(),
            pool_before,
            "撤销后副本条目必须消失"
        );
        assert_eq!(project.display_track_ids(), order_before);
    })
    .expect("工程在会话里");
    port.perform(UiAction::Redo);
    port.with_project(|project| {
        assert!(project.tracks.contains_key(&new_id), "重做后副本轨必须恢复");
    })
    .expect("工程在会话里");

    // 主总线拒绝：响亮 Err，不产出 ops。
    let project = demo_project();
    let master = project.master_bus_track_id;
    assert!(
        track_duplicate_ops(&project, master).is_err(),
        "主总线复制必须被拒绝"
    );
    assert!(
        track_duplicate_ops(&project, EntityId::new()).is_err(),
        "不存在的源轨必须被拒绝"
    );
}

/// F1/F3 接线钉：右键菜单 a11y-id、命令分发、走带定位语义 ID、注册表登记。
/// 改坏任一接线（删菜单项/改命令名/漏登记）本条即红。
#[test]
fn duplicate_and_locate_wiring_is_registered() {
    const ARRANGEMENT: &str = include_str!("../ui/arrangement.slint");
    const APP: &str = include_str!("../ui/app.slint");
    const MODALS: &str = include_str!("../ui/modals.slint");
    const DISPATCH: &str = include_str!("../src/host/aether_help.rs");
    assert!(
        ARRANGEMENT.contains("arrangement-track-context-duplicate"),
        "轨道右键菜单必须有复制入口 a11y-id"
    );
    assert!(
        ARRANGEMENT.contains("\"track-duplicate\""),
        "右键菜单必须派发 track-duplicate 动作"
    );
    assert!(
        DISPATCH.contains("\"track-duplicate\" => ui.invoke_track_duplicate()"),
        "命令分发必须接 track-duplicate"
    );
    assert!(
        DISPATCH.contains("\"transport-locate\" => ui.invoke_enter_transport_locate()"),
        "命令分发必须接 transport-locate 语义 ID"
    );
    assert!(
        APP.contains("public function enter-transport-locate()"),
        "主窗口必须暴露 enter-transport-locate"
    );
    assert!(
        APP.contains("transport-bar.enter-timecode-edit()"),
        "定位必须复用既有时间码编辑路径，不另造定位逻辑"
    );
    assert!(
        MODALS.contains("\"track-duplicate\""),
        "命令面板必须有复制轨道"
    );
    assert!(
        MODALS.contains("\"transport-locate\""),
        "命令面板必须有走带定位"
    );
    let registry = yeban_app::elements::ElementRegistry::demo();
    for id in [
        "arrangement-track-context-duplicate",
        "command-palette-track-duplicate",
        "command-palette-transport-locate",
    ] {
        assert!(registry.contains(id), "elements 注册表必须登记 {id}");
    }
}
