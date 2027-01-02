//! 撤销重做、工具切换、钢琴卷帘网格与编辑、片段循环/淡化/变形/拖拽与窗口装配。

#[allow(unused_imports)]
use super::*;

/// 把撤销入口接到界面上（`toggle-undo-tree`、× 关闭、时光机的"撤销一步"/"重做一步"按钮、节点点击）。
pub(super) fn show_diagnostics_export_receipt(ui: &MainWindow, export: &DiagnosticsExport) {
    report_notice(ui, &export.detail, !export.ok);
}

/// 每次动作之后：
pub fn wire_undo(ui: &MainWindow, port: &Rc<UndoPort>) {
    {
        let port = Rc::clone(port);
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_toggle_undo_tree(move || {
            port.perform(UiAction::ToggleUndoTree);
            refresh_undo(&weak, &port, false);
        });
    }
    {
        let port = Rc::clone(port);
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_close_undo_tree(move || {
            port.perform(UiAction::CloseUndoTree);
            refresh_undo(&weak, &port, false);
        });
    }
    {
        let weak = slint::ComponentHandle::as_weak(ui);
        port.set_diagnostics_export_sink(Some(DiagnosticsExportSink::new(std::sync::Arc::new(
            move |export| {
                if let Err(error) = weak.upgrade_in_event_loop(move |ui| {
                    show_diagnostics_export_receipt(&ui, &export);
                }) {
                    eprintln!(
                        "[yeban-app] 诊断包导出回执无法送到 UI 线程（{error}）；回执仍在端口的槽里"
                    );
                }
            },
        ))));
    }
    {
        let port_default = Rc::clone(port);
        let weak_default = slint::ComponentHandle::as_weak(ui);
        ui.on_export_diagnostics(move || {
            let _outcome = port_default.perform(UiAction::ExportDiagnostics {
                include_project: false,
            });
            if let Some(ui) = weak_default.upgrade() {
                report_notice(&ui, "正在导出诊断包…", false);
            }
        });
        let port_with_project = Rc::clone(port);
        let weak_with_project = slint::ComponentHandle::as_weak(ui);
        ui.on_export_diagnostics_include_project(move || {
            let _outcome = port_with_project.perform(UiAction::ExportDiagnostics {
                include_project: true,
            });
            if let Some(ui) = weak_with_project.upgrade() {
                report_notice(&ui, "正在导出诊断包…", false);
            }
        });
    }
    {
        let port = Rc::clone(port);
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_undo_step(move || {
            let outcome = port.perform(UiAction::Undo);
            if let Some((status, receipt)) = undo_refusal_feedback("undo", &outcome) {
                if let Some(ui) = weak.upgrade() {
                    ui.set_module_status(slint::SharedString::from(status));
                    apply_module_receipt(&ui, &receipt, false);
                }
                refresh_undo(&weak, &port, false);
                return;
            }
            if outcome.changed()
                && let Some(ui) = weak.upgrade()
            {
                restore_clip_selection_for_history(&ui, &port);
            }
            refresh_undo(&weak, &port, true);
        });
    }
    {
        let port = Rc::clone(port);
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_redo_step(move || {
            let outcome = port.perform(UiAction::Redo);
            if let Some((status, receipt)) = undo_refusal_feedback("redo", &outcome) {
                if let Some(ui) = weak.upgrade() {
                    ui.set_module_status(slint::SharedString::from(status));
                    apply_module_receipt(&ui, &receipt, false);
                }
                refresh_undo(&weak, &port, false);
                return;
            }
            if outcome.changed()
                && let Some(ui) = weak.upgrade()
            {
                restore_clip_selection_for_history(&ui, &port);
            }
            refresh_undo(&weak, &port, true);
        });
    }
    {
        let port = Rc::clone(port);
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_undo_node_selected(move |node_index: i32| {
            let target = ok_or_return!(usize::try_from(node_index));
            let display = port.display();
            if target > display.undone + display.undoable {
                return;
            }
            if target == display.undone {
                return;
            }
            let action = if target > display.undone {
                UiAction::UndoMany(target - display.undone)
            } else {
                UiAction::RedoMany(display.undone - target)
            };
            port.perform(action);
            refresh_undo(&weak, &port, true);
        });
    }
    {
        let port = Rc::clone(port);
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_revert_to_last_commit(move || {
            port.perform(UiAction::Undo);
            refresh_undo(&weak, &port, true);
        });
    }
    {
        let port = Rc::clone(port);
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_undo_switch_branch(move |branch_name: slint::SharedString| {
            let mut graph = port.graph();
            let target = branch_name.as_str().trim();
            match switch_undo_branch(&mut graph, target) {
                Ok(_head) => {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_branch_name(target.into());
                        report_notice(&ui, &format!("已切换撤销分支至：{target}"), false);
                    }
                    refresh_undo(&weak, &port, true);
                }
                Err(error) => {
                    if let Some(ui) = weak.upgrade() {
                        report_notice(&ui, &format!("切换分支失败：{error}"), true);
                    }
                }
            }
        });
    }
}

/// `[UI-NOTE-003]` §3.3 工具矩阵的**点击**接线（台账 R16）。
pub fn wire_tool_select(ui: &MainWindow, undo: Option<Rc<UndoPort>>) {
    let weak = slint::ComponentHandle::as_weak(ui);
    ui.on_tool_selected(move |tool_index: i32| {
        let ui = upgrade_ui!(weak);
        let digit = ok_or_return!(u8::try_from(tool_index));
        let tool = some_or_return!(crate::input::Tool::from_digit(digit));
        let _ = apply_action(&ui, undo.as_ref(), None, Action::SelectTool(tool));
    });
}

/// ⭐ 铅笔拒绝写入时给用户看的**逐字原因**（`#166`）：展示轨上没有覆盖该位置的片段。
pub const PENCIL_NO_CLIP_ON_DISPLAYED_TRACK_REASON: &str =
    "当前显示的轨上没有覆盖该位置的片段，未写入音符";

/// 铅笔拒绝的逐字原因：点击位置吸附不出计划（不在卷帘的音高范围内）。
pub const PENCIL_NO_PLAN_REASON: &str = "该位置不在卷帘的音符范围内，未写入音符";

/// 铅笔拒绝的逐字原因：工程里没有可显示的音轨（与 [`crate::bridge::display_track`] 同一条规则）。
pub const PENCIL_NO_DISPLAYED_TRACK_REASON: &str = "工程里没有可显示的音轨，未写入音符";

/// 铅笔拒绝的逐字原因：工程无法投影（拍号 / 缩放退化）。
pub const PENCIL_NO_PROJECTION_REASON: &str = "工程无法投影（拍号非法），未写入音符";

/// 铅笔拒绝的逐字原因：同一 `(pitch, tick)` 已有音符（`T-FIX-583`）。
pub const PENCIL_NOTE_ALREADY_EXISTS_REASON: &str =
    "该 (pitch, tick) 已有音符，铅笔不会重复创建；已保留原音符";

/// 铅笔在已有音符上单击后写进 `roll-edit-status` 的**正向**回执（`T-FIX-583`）：
pub const PENCIL_EXISTING_NOTE_SELECTED_STATUS: &str =
    "该位置已有音符，铅笔不重复创建（单击与选择工具一样只改选区）";

/// 铅笔点击被拒绝的**结构化**原因（纯函数返回值 ⇒ 界面能选一句逐字文本，⛔ 不靠猜）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PencilRefusal {
    /// 当前工具不是铅笔（数字键 2）—— 这次"拒绝"不是用户手势的失败，⛔ 不产生可见文本。
    NotPencil,
    /// 工程投影失败（拍号 / 缩放退化）。
    NoProjection,
    /// 点击位置吸附不出计划（不在卷帘的音高范围内）。
    NoPlan,
    /// 工程里没有可显示的音轨。
    NoDisplayedTrack,
    /// ⭐ 展示轨上没有覆盖该 tick 的片段（⛔ 不回退到别的轨）。
    NoClipOnDisplayedTrack,
    /// `T-FIX-583`：同一 `(pitch, tick)` 已有音符（⛔ 不再 AddNote）。
    NoteAlreadyExists,
}

impl PencilRefusal {
    /// 给用户看的逐字原因；`None` = 这次拒绝不该产生用户可见文本（工具门）。
    #[must_use]
    pub const fn reason(self) -> Option<&'static str> {
        match self {
            Self::NotPencil => None,
            Self::NoProjection => Some(PENCIL_NO_PROJECTION_REASON),
            Self::NoPlan => Some(PENCIL_NO_PLAN_REASON),
            Self::NoDisplayedTrack => Some(PENCIL_NO_DISPLAYED_TRACK_REASON),
            Self::NoClipOnDisplayedTrack => Some(PENCIL_NO_CLIP_ON_DISPLAYED_TRACK_REASON),
            Self::NoteAlreadyExists => Some(PENCIL_NOTE_ALREADY_EXISTS_REASON),
        }
    }
}

/// `[UI-NOTE-003]` 卷帘的**编辑入口**（目前只接铅笔）：把一次点击变成**可撤销**的模型操作。
#[must_use]
pub fn pencil_op_for(
    project: &yeban_model::YebanProjectV1,
    scroll_x: f32,
    x: f32,
    y: f32,
    grid_ticks: u64,
    active_tool: i32,
) -> Option<yeban_model::ops::Op> {
    pencil_attempt_for(project, scroll_x, x, y, grid_ticks, active_tool).ok()
}

/// 同 [`pencil_op_for`]，但把**拒绝的原因**结构化返回 —— 界面据此写可见反馈（`#166`）。
pub fn pencil_attempt_for(
    project: &yeban_model::YebanProjectV1,
    scroll_x: f32,
    x: f32,
    y: f32,
    grid_ticks: u64,
    active_tool: i32,
) -> Result<yeban_model::ops::Op, PencilRefusal> {
    pencil_attempt_for_selected(project, None, scroll_x, x, y, grid_ticks, active_tool)
}

/// ⭐ 任务单 `#192`：铅笔寻址的**唯一**实现 —— 轨由 [`crate::bridge::display_track`]
pub fn pencil_attempt_for_selected(
    project: &yeban_model::YebanProjectV1,
    selected: Option<&str>,
    scroll_x: f32,
    x: f32,
    y: f32,
    grid_ticks: u64,
    active_tool: i32,
) -> Result<yeban_model::ops::Op, PencilRefusal> {
    pencil_attempt_for_selected_with_base(
        project,
        selected,
        scroll_x,
        x,
        y,
        grid_ticks,
        active_tool,
        crate::bridge::PITCH_LANE_BASE,
    )
}

/// Variant of [`pencil_attempt_for_selected`] using a caller-supplied piano-roll base MIDI pitch.
#[allow(clippy::too_many_arguments)]
pub fn pencil_attempt_for_selected_with_base(
    project: &yeban_model::YebanProjectV1,
    selected: Option<&str>,
    scroll_x: f32,
    x: f32,
    y: f32,
    grid_ticks: u64,
    active_tool: i32,
    base_pitch: u8,
) -> Result<yeban_model::ops::Op, PencilRefusal> {
    if active_tool != i32::from(PENCIL_TOOL_DIGIT) {
        return Err(PencilRefusal::NotPencil);
    }
    crate::bridge::bar_length_ticks(project.time_signature)
        .map_err(|_| PencilRefusal::NoProjection)?;
    let plan = crate::bridge::pencil_plan_for_zoom(
        crate::bridge::DEFAULT_TICKS_PER_PIXEL,
        yeban_model::ids::PPQ,
        scroll_x,
        x,
        y,
        grid_ticks,
        base_pitch,
    )
    .ok_or(PencilRefusal::NoPlan)?;
    let track =
        crate::bridge::display_track(project, selected).ok_or(PencilRefusal::NoDisplayedTrack)?;
    let triples: Vec<(u64, u64, yeban_model::EntityId)> = track
        .clips
        .values()
        .map(|placement| {
            (
                placement.start_tick,
                placement.duration_ticks,
                placement.clip_id,
            )
        })
        .collect();
    let clip_id = crate::bridge::clip_at_tick(&triples, plan.start_tick)
        .ok_or(PencilRefusal::NoClipOnDisplayedTrack)?;
    let placement_start = triples
        .iter()
        .rev()
        .find_map(|(start_tick, duration_ticks, candidate_clip_id)| {
            let end = start_tick.saturating_add(*duration_ticks);
            (*candidate_clip_id == clip_id
                && plan.start_tick >= *start_tick
                && plan.start_tick < end)
                .then_some(*start_tick)
        })
        .unwrap_or(0);
    let mut local_plan = plan;
    local_plan.start_tick = plan.start_tick.saturating_sub(placement_start);
    Ok(crate::bridge::plan_to_add_note(
        local_plan,
        track.id,
        clip_id,
        yeban_model::EntityId::new(),
    ))
}

/// 为指定 MIDI 轨道补充最小可发声链路：若既无非旁通内置乐器也无 SFZ 绑定，则插入一台内置
pub(super) fn ensure_track_instrument_ops(
    project: &yeban_model::YebanProjectV1,
    track_id: yeban_model::EntityId,
) -> Vec<yeban_model::ops::Op> {
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    if track.kind != yeban_model::project::TrackKind::Midi {
        return Vec::new();
    }
    let has_instrument = track.sampler.is_some()
        || track.devices.iter().any(|device| {
            !device.bypassed && device.kind == yeban_model::project::DeviceKind::InternalInstrument
        });
    let mut ops = Vec::new();
    if !has_instrument {
        ops.push(yeban_model::ops::Op::InsertDevice {
            track_id,
            slot_index: 0,
            device: crate::bridge::builtin_instrument_device(),
        });
    }
    if let Some(master) = project
        .tracks
        .get(&project.master_bus_track_id)
        .filter(|t| t.kind == yeban_model::project::TrackKind::Master)
    {
        let has_outgoing = project
            .routing_graph
            .edges
            .values()
            .any(|edge| edge.source_node == track_id);
        if !has_outgoing {
            if !project.routing_graph.nodes.contains(&track_id) {
                ops.push(yeban_model::ops::Op::AddRoutingNode { node: track_id });
            }
            if !project.routing_graph.nodes.contains(&master.id) {
                ops.push(yeban_model::ops::Op::AddRoutingNode { node: master.id });
            }
            ops.push(yeban_model::ops::Op::ConnectRouting {
                edge: yeban_model::project::RoutingEdge {
                    id: yeban_model::EntityId::new(),
                    source_node: track_id,
                    destination_node: master.id,
                    kind: yeban_model::project::RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            });
        }
    }
    ops
}

pub(super) struct AutoRollNoteInsert {
    pub(super) ops: Vec<yeban_model::ops::Op>,
    pub(super) track_id: yeban_model::EntityId,
    pub(super) placement_id: yeban_model::EntityId,
    pub(super) track_created: bool,
    pub(super) clip_created: bool,
}

pub(super) fn bar_aligned_clip_duration(end_tick: u64, bar_ticks: u64, min_duration: u64) -> u64 {
    let bars = end_tick.max(1).div_ceil(bar_ticks.max(1)).max(1);
    bars.saturating_mul(bar_ticks.max(1))
        .max(min_duration)
        .max(1)
}

pub(super) fn track_midi_clip_placements<'a>(
    project: &yeban_model::YebanProjectV1,
    track: &'a yeban_model::project::TrackV3,
) -> Vec<&'a yeban_model::project::ClipPlacement> {
    track
        .clips
        .values()
        .filter(|placement| {
            matches!(
                project
                    .clip_pool
                    .get(&placement.clip_id)
                    .map(|entry| &entry.content),
                Some(yeban_model::project::ClipContent::Midi { .. })
            )
        })
        .collect()
}

/// 构造“保证可在当前工程写入音符”的原子 `Op` 批次：
pub(super) fn build_roll_note_insert_ops(
    project: &yeban_model::YebanProjectV1,
    selected_track: Option<&str>,
    selected_clip: Option<&str>,
    note: yeban_model::MidiNote,
) -> Result<AutoRollNoteInsert, &'static str> {
    let start_tick = note.start_tick;
    let end_tick = note.start_tick.saturating_add(note.duration_ticks.max(1));
    let bar_ticks = crate::bridge::bar_length_ticks(yeban_model::bar_grid::time_signature_at_tick(
        project.time_signature,
        &project.time_signature_map,
        start_tick,
    ))
    .map_err(|_| "[编曲] 写入音符失败：拍号网格不可用，无法换算小节长度")?
    .max(1);
    let min_default_duration = bar_ticks.saturating_mul(crate::bridge::CLIP_CREATE_BARS);

    let displayed = crate::bridge::display_track(project, selected_track);
    if let Some(track) = displayed
        && track.kind == yeban_model::project::TrackKind::Midi
    {
        let midi_placements = track_midi_clip_placements(project, track);
        let preferred_covering = selected_clip
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .and_then(|id| clip_placement_for(project, id))
            .filter(|(clip_track_id, _, placement)| {
                *clip_track_id == track.id
                    && matches!(
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .map(|entry| &entry.content),
                        Some(yeban_model::project::ClipContent::Midi { .. })
                    )
            })
            .map(|(_, _, placement)| placement);

        if let Some(placement) = preferred_covering.filter(|placement| {
            let p_end = placement
                .start_tick
                .saturating_add(placement.duration_ticks);
            start_tick >= placement.start_tick && start_tick < p_end
        }) {
            let mut local_note = note;
            local_note.start_tick = start_tick.saturating_sub(placement.start_tick);
            let mut ops = ensure_track_instrument_ops(project, track.id);
            ops.push(yeban_model::ops::Op::AddNote {
                track_id: track.id,
                clip_id: placement.clip_id,
                note: local_note,
            });
            return Ok(AutoRollNoteInsert {
                ops,
                track_id: track.id,
                placement_id: placement.id,
                track_created: false,
                clip_created: false,
            });
        }

        if let Some(placement) = midi_placements.iter().copied().find(|placement| {
            let p_end = placement
                .start_tick
                .saturating_add(placement.duration_ticks);
            start_tick >= placement.start_tick && start_tick < p_end
        }) {
            let mut local_note = note;
            local_note.start_tick = start_tick.saturating_sub(placement.start_tick);
            let mut ops = ensure_track_instrument_ops(project, track.id);
            ops.push(yeban_model::ops::Op::AddNote {
                track_id: track.id,
                clip_id: placement.clip_id,
                note: local_note,
            });
            return Ok(AutoRollNoteInsert {
                ops,
                track_id: track.id,
                placement_id: placement.id,
                track_created: false,
                clip_created: false,
            });
        }

        let all_placements: Vec<&yeban_model::project::ClipPlacement> =
            track.clips.values().collect();
        let covered_by_non_midi = all_placements.iter().any(|placement| {
            let p_end = placement
                .start_tick
                .saturating_add(placement.duration_ticks);
            start_tick >= placement.start_tick && start_tick < p_end
        });
        if !covered_by_non_midi {
            let next_after_start = all_placements
                .iter()
                .filter(|placement| placement.start_tick > start_tick)
                .map(|placement| placement.start_tick)
                .min();
            let prev_end_before_start = all_placements
                .iter()
                .filter(|placement| placement.start_tick <= start_tick)
                .map(|placement| {
                    placement
                        .start_tick
                        .saturating_add(placement.duration_ticks)
                })
                .max()
                .unwrap_or(0);

            if let Some(placement) = midi_placements.iter().copied().find(|placement| {
                placement.start_tick == 0
                    && !all_placements
                        .iter()
                        .any(|other| other.id != placement.id && other.start_tick <= start_tick)
                    && prev_end_before_start <= placement.duration_ticks
            }) {
                let desired_duration =
                    bar_aligned_clip_duration(end_tick, bar_ticks, placement.duration_ticks);
                let target_duration = next_after_start.map_or(desired_duration, |limit| {
                    desired_duration.min(limit).max(placement.duration_ticks)
                });
                let mut ops = ensure_track_instrument_ops(project, track.id);
                if target_duration > placement.duration_ticks {
                    ops.push(yeban_model::ops::Op::SetClipPlacementDuration {
                        track_id: track.id,
                        placement_id: placement.id,
                        old_duration_ticks: placement.duration_ticks,
                        new_duration_ticks: target_duration,
                    });
                }
                let mut local_note = note;
                local_note.start_tick = start_tick.saturating_sub(placement.start_tick);
                ops.push(yeban_model::ops::Op::AddNote {
                    track_id: track.id,
                    clip_id: placement.clip_id,
                    note: local_note,
                });
                return Ok(AutoRollNoteInsert {
                    ops,
                    track_id: track.id,
                    placement_id: placement.id,
                    track_created: false,
                    clip_created: false,
                });
            }

            let clip_start = prev_end_before_start;
            let clip_id = yeban_model::EntityId::new();
            let placement_id = yeban_model::EntityId::new();
            let desired_span = bar_aligned_clip_duration(
                end_tick.saturating_sub(clip_start),
                bar_ticks,
                min_default_duration,
            );
            let desired_end = clip_start.saturating_add(desired_span);
            let capped_end = next_after_start
                .map_or(desired_end, |limit| desired_end.min(limit))
                .max(start_tick.saturating_add(1));
            let duration_ticks = capped_end.saturating_sub(clip_start).max(1);
            let clip = yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: crate::bridge::new_clip_name(project),
                content: yeban_model::project::ClipContent::Midi {
                    notes: std::collections::BTreeMap::new(),
                },
            };
            let placement = yeban_model::project::ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: clip_start,
                duration_ticks,
                loop_config: yeban_model::project::LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            };
            let mut ops = ensure_track_instrument_ops(project, track.id);
            ops.push(yeban_model::ops::Op::AddClip { clip });
            ops.push(yeban_model::ops::Op::AddClipPlacement {
                track_id: track.id,
                placement,
            });
            let mut local_note = note;
            local_note.start_tick = start_tick.saturating_sub(clip_start);
            ops.push(yeban_model::ops::Op::AddNote {
                track_id: track.id,
                clip_id,
                note: local_note,
            });
            return Ok(AutoRollNoteInsert {
                ops,
                track_id: track.id,
                placement_id,
                track_created: false,
                clip_created: true,
            });
        }
    }

    let mut ops = crate::bridge::track_create_ops(project, crate::bridge::NewTrackKind::Midi)?;
    let new_track_id = ops
        .iter()
        .find_map(|op| match op {
            yeban_model::ops::Op::AddTrack { track, .. } => Some(track.id),
            _ => None,
        })
        .ok_or("建轨结果缺少 AddTrack")?;
    let clip_id = yeban_model::EntityId::new();
    let placement_id = yeban_model::EntityId::new();
    let duration_ticks = bar_aligned_clip_duration(end_tick, bar_ticks, min_default_duration);
    ops.push(yeban_model::ops::Op::AddClip {
        clip: yeban_model::project::ClipPoolEntry {
            id: clip_id,
            name: crate::bridge::new_clip_name(project),
            content: yeban_model::project::ClipContent::Midi {
                notes: std::collections::BTreeMap::new(),
            },
        },
    });
    ops.push(yeban_model::ops::Op::AddClipPlacement {
        track_id: new_track_id,
        placement: yeban_model::project::ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks,
            loop_config: yeban_model::project::LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    });
    ops.push(yeban_model::ops::Op::AddNote {
        track_id: new_track_id,
        clip_id,
        note,
    });
    Ok(AutoRollNoteInsert {
        ops,
        track_id: new_track_id,
        placement_id,
        track_created: true,
        clip_created: true,
    })
}

pub(super) fn auto_pencil_ops_for_selected_with_base(
    project: &yeban_model::YebanProjectV1,
    selected_track: Option<&str>,
    selected_clip: Option<&str>,
    scroll_x: f32,
    pos: (f32, f32),
    grid_ticks: u64,
    base_pitch: u8,
) -> Result<(AutoRollNoteInsert, u8), PencilRefusal> {
    crate::bridge::bar_length_ticks(project.time_signature)
        .map_err(|_| PencilRefusal::NoProjection)?;
    let plan = crate::bridge::pencil_plan_for_zoom(
        crate::bridge::DEFAULT_TICKS_PER_PIXEL,
        yeban_model::ids::PPQ,
        scroll_x,
        pos.0,
        pos.1,
        grid_ticks,
        base_pitch,
    )
    .ok_or(PencilRefusal::NoPlan)?;
    let pitch = plan.pitch;
    let note = yeban_model::MidiNote::new(
        yeban_model::EntityId::new(),
        plan.start_tick,
        plan.pitch,
        plan.duration_ticks,
    );
    let inserted = build_roll_note_insert_ops(project, selected_track, selected_clip, note)
        .map_err(|_| PencilRefusal::NoDisplayedTrack)?;
    let target_add = inserted.ops.iter().find_map(|op| match op {
        yeban_model::ops::Op::AddNote { clip_id, note, .. } => Some((clip_id, note)),
        _ => None,
    });
    if let Some((target_clip_id, added_note)) = target_add
        && let Some(entry) = project.clip_pool.get(target_clip_id)
        && let Some(notes) = entry.content.notes()
        && notes.values().any(|existing| {
            existing.pitch == added_note.pitch && existing.start_tick == added_note.start_tick
        })
    {
        return Err(PencilRefusal::NoteAlreadyExists);
    }
    Ok((inserted, pitch))
}

pub(super) fn auto_insert_status_message(inserted: &AutoRollNoteInsert) -> Option<&'static str> {
    if inserted.track_created {
        Some("已自动新建 MIDI 轨与片段并写入音符")
    } else if inserted.clip_created {
        Some("已自动新建 MIDI 片段并写入音符")
    } else {
        None
    }
}

pub(super) fn sync_roll_target_selection(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    inserted: &AutoRollNoteInsert,
) {
    let track_id_str = inserted.track_id.to_canonical_string();
    let placement_id_str = inserted.placement_id.to_canonical_string();
    if inserted.track_created || selected_track_id(ui).as_deref() != Some(track_id_str.as_str()) {
        ui.set_selected_track_id(track_id_str.into());
    }
    let current_clip = ui.get_selected_clip_ulid().to_string();
    let current_clip_trimmed = current_clip.trim();
    let current_clip_belongs_to_target = !current_clip_trimmed.is_empty()
        && clip_placement_for(project, current_clip_trimmed).is_some_and(
            |(clip_track_id, _, placement)| {
                clip_track_id == inserted.track_id
                    && matches!(
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .map(|entry| &entry.content),
                        Some(yeban_model::project::ClipContent::Midi { .. })
                    )
            },
        );
    if inserted.track_created
        || inserted.clip_created
        || (!current_clip_trimmed.is_empty() && !current_clip_belongs_to_target)
    {
        apply_clip_selection(
            ui,
            std::slice::from_ref(&placement_id_str),
            placement_id_str.as_str(),
        );
    }
}

/// `T-FIX-677`：从铅笔刚生成的 op 批里取**新音符**的身份。
pub(super) fn drawn_note_ulid(inserted: &AutoRollNoteInsert) -> Option<String> {
    inserted.ops.iter().find_map(|op| match op {
        yeban_model::ops::Op::AddNote { note, .. } => Some(note.id.to_canonical_string()),
        _ => None,
    })
}

/// `T-FIX-677`：铅笔提交成功后，把新音符写成**唯一**选区（裸单击语义：替换）。
pub(super) fn select_drawn_note(ui: &MainWindow, inserted: &AutoRollNoteInsert) {
    let note_id = some_or_return!(drawn_note_ulid(inserted));
    let ids: Vec<slint::SharedString> = vec![note_id.as_str().into()];
    set_selected_ulids_in_place(ui, ids);
    ui.set_selected_note_count(1);
}

pub(super) fn commit_roll_auto_draw(
    ui: &MainWindow,
    port: &UndoPort,
    x: f32,
    y: f32,
    width: f32,
    scroll: f32,
) {
    let selected_track = selected_track_id(ui);
    let selected_clip = ui.get_selected_clip_ulid().to_string();
    let snap = roll_snap_ticks_from_ui(ui);
    let base_pitch = roll_base_pitch(ui);
    let Some(plan) = port.with_project(|project| {
        auto_pencil_ops_for_selected_with_base(
            project,
            selected_track.as_deref(),
            Some(selected_clip.as_str()),
            scroll,
            (x, y),
            snap,
            base_pitch,
        )
    }) else {
        return;
    };
    match plan {
        Ok((inserted, pitch)) => {
            if port
                .commit_ops(now_ms(), "pencil: add note", inserted.ops.clone())
                .is_err()
            {
                report_roll_edit_rejected(ui, "建音符被拒：模型拒绝了这一次提交（工程未改）");
                return;
            }
            let _ = port.with_project(|updated_project| {
                sync_roll_target_selection(ui, updated_project, &inserted);
            });
            if (ui.get_roll_scroll_x() - scroll).abs() > f32::EPSILON {
                ui.set_roll_scroll_x(scroll);
            }
            select_drawn_note(ui, &inserted);
            apply_undo(ui, port);
            reproject_roll(ui, port, width, scroll);
            if let Some(notice) = auto_insert_status_message(&inserted) {
                ui.set_roll_edit_status(notice.into());
                update_toast(ui, notice);
            } else {
                ui.set_roll_edit_status("".into());
            }
            ui.invoke_piano_key_audition(
                midi_pitch_name(pitch).into(),
                roll_row_for_pitch(ui, pitch),
            );
        }
        Err(refusal) => {
            if let Some(reason) = refusal.reason() {
                report_roll_edit_rejected(ui, reason);
            }
        }
    }
}

/// 铅笔工具的**数字键值**（与 `active-tool` 及 `Tool::from_digit` 同一口径）。
pub const PENCIL_TOOL_DIGIT: u8 = 2;

/// 缺省吸附网格（tick）：1/16 = 240。
pub const ROLL_SNAP_GRID_TICKS: u64 = 240;

/// 卷帘网格音符值：下标 0..=6 对应 1/1 .. 1/64（PPQ 960）。
pub const ROLL_GRID_NOTE_COUNT: usize = 7;

/// 卷帘网格修饰（直 / 附点 / 三连音）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollGridMode {
    /// 均分（直）：音符值原样。
    Straight,
    /// 附点：音符值 ×3⁄2。
    Dotted,
    /// 三连音：音符值 ×2⁄3。
    Triplet,
}

impl RollGridMode {
    /// 视图态里的下标（0 直 / 1 附点 / 2 三连音）⇒ 修饰；越界 ⇒ `None`。
    #[must_use]
    pub fn from_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::Straight),
            1 => Some(Self::Dotted),
            2 => Some(Self::Triplet),
            _ => None,
        }
    }

    /// 修饰对音符值的比例：直 ×1 / 附点 ×3⁄2 / 三连音 ×2⁄3。
    #[must_use]
    pub fn factor(self) -> (u64, u64) {
        match self {
            Self::Straight => (1, 1),
            Self::Dotted => (3, 2),
            Self::Triplet => (2, 3),
        }
    }
}

/// **唯一**的音乐单位 → tick 换算（卷帘吸附与量化共用）。
#[must_use]
pub fn roll_grid_ticks_for(note_index: i32, mode: Option<RollGridMode>) -> u64 {
    let index = usize::try_from(note_index)
        .ok()
        .filter(|v| *v < ROLL_GRID_NOTE_COUNT)
        .unwrap_or(4);
    let base = 3840_u64 >> index;
    let (num, den) = mode.unwrap_or(RollGridMode::Straight).factor();
    (base * num) / den
}

/// 从窗口的**视图态**读当前网格（界面下标非法时按缺省 1/16 直）。
#[must_use]
pub fn roll_grid_ticks_from_ui(ui: &MainWindow) -> u64 {
    roll_grid_ticks_for(
        ui.get_roll_grid_note(),
        RollGridMode::from_index(ui.get_roll_grid_mode()),
    )
}

/// 吸附开关生效后的编辑网格：关 ⇒ `0`（`bridge::snap_tick` 的"不吸附"哨兵）。
#[must_use]
pub const fn roll_snap_ticks_for(grid_ticks: u64, enabled: bool) -> u64 {
    if enabled { grid_ticks } else { 0 }
}

/// 窗口当前吸附开关下的编辑网格（唯一读点）。
#[must_use]
pub fn roll_snap_ticks_from_ui(ui: &MainWindow) -> u64 {
    roll_snap_ticks_for(roll_grid_ticks_from_ui(ui), ui.get_roll_snap_enabled())
}

/// 卷帘横向网格的**基础细分**：PPQ 四等分再逐次减半，保证始终是 2 的幂。
#[must_use]
pub fn roll_grid_base_ticks(ppq: u64, beat_ticks: u64) -> u64 {
    if ppq == 0 || beat_ticks == 0 {
        return 0;
    }
    let mut base = (ppq / 4).max(1);
    while base > 1 && base.saturating_mul(4) > beat_ticks {
        base /= 2;
    }
    base
}

/// 当前缩放下的**细分步长**（tick）：始终是 [`roll_grid_base_ticks`] 的 2 的幂倍，
#[must_use]
pub fn roll_grid_step_ticks(ppq: u64, beat_ticks: u64, ticks_per_pixel: u64) -> u64 {
    if ticks_per_pixel == 0 {
        return 0;
    }
    let base = roll_grid_base_ticks(ppq, beat_ticks);
    if base == 0 {
        return 0;
    }
    let mut step = base;
    for _ in 0..32 {
        let px = crate::bridge::tick_to_px(step, ticks_per_pixel)
            .map(u64::from)
            .unwrap_or(u64::MAX);
        if px >= 8 {
            break;
        }
        step = step.saturating_mul(2);
        if step == 0 {
            return 0;
        }
    }
    step
}

/// 可见网格的第一条线的绝对 tick（`scroll_x` 像素 → tick 后按 `step_ticks` 向下取整）。
#[must_use]
pub fn roll_grid_first_tick(scroll_x: f32, ticks_per_pixel: u64, step_ticks: u64) -> u64 {
    if step_ticks == 0 || ticks_per_pixel == 0 || !scroll_x.is_finite() {
        return 0;
    }
    let px = scroll_x.max(0.0);
    if px > u32::MAX as f32 {
        return 0;
    }
    let tick = crate::bridge::px_to_tick(px as u32, ticks_per_pixel).unwrap_or(0);
    (tick / step_ticks) * step_ticks
}

/// 网格选择回调的唯一落点：校验下标、写视图态、同步派生的 tick 读数。
pub fn apply_roll_grid_selection(ui: &MainWindow, note_index: i32, mode_index: i32) {
    let mode = some_or_return!(RollGridMode::from_index(mode_index));
    if usize::try_from(note_index)
        .ok()
        .is_none_or(|index| index >= ROLL_GRID_NOTE_COUNT)
    {
        return;
    }
    ui.set_roll_grid_note(note_index);
    ui.set_roll_grid_mode(mode_index);
    ui.set_roll_grid_ticks(i32::try_from(roll_grid_ticks_for(note_index, Some(mode))).unwrap_or(0));
}

/// 卷帘网格选择的两条回调接线（产品进程与无头装配共用）。
pub fn wire_roll_grid(ui: &MainWindow) {
    let loaded = crate::settings::load();
    let initial_note = loaded
        .roll_grid_note
        .unwrap_or_else(|| ui.get_roll_grid_note());
    let initial_mode = loaded
        .roll_grid_mode
        .unwrap_or_else(|| ui.get_roll_grid_mode());
    if loaded.roll_grid_note.is_some() || loaded.roll_grid_mode.is_some() {
        apply_roll_grid_selection(ui, initial_note, initial_mode);
    }
    if let Some(percent) = loaded
        .track_height_percent
        .and_then(|percent| u32::try_from(percent).ok())
        .filter(|percent| *percent > 0)
    {
        super::tracks_mixer::set_track_height_percent(ui, percent);
    }
    if let Some(ticks_per_pixel) = loaded
        .roll_ticks_per_pixel
        .and_then(|ticks| u64::try_from(ticks).ok())
        .filter(|ticks| *ticks > 0)
    {
        super::tracks_mixer::set_roll_ticks_per_pixel(ui, ticks_per_pixel);
    }
    if let Some(mono) = loaded.control_room_mono {
        ui.set_control_room_mono(mono);
    }
    let weak = ui.as_weak();
    ui.on_roll_grid_note_picked(move |note_index: i32| {
        let ui = upgrade_ui!(weak);
        let mode = ui.get_roll_grid_mode();
        apply_roll_grid_selection(&ui, note_index, mode);
        let _ = crate::settings::update(|settings| {
            settings.roll_grid_note = Some(note_index);
            settings.roll_grid_mode = Some(mode);
        });
    });
    let weak = ui.as_weak();
    ui.on_roll_grid_mode_picked(move |mode_index: i32| {
        let ui = upgrade_ui!(weak);
        let note = ui.get_roll_grid_note();
        apply_roll_grid_selection(&ui, note, mode_index);
        let _ = crate::settings::update(|settings| {
            settings.roll_grid_note = Some(note);
            settings.roll_grid_mode = Some(mode_index);
        });
    });
    let weak = ui.as_weak();
    ui.on_roll_snap_toggle(move || {
        let ui = upgrade_ui!(weak);
        ui.set_roll_snap_enabled(!ui.get_roll_snap_enabled());
        ui.set_roll_edit_status("".into());
    });
}

/// 当前 UNIX 毫秒（提交时间戳）。溢出与时钟倒退都夹到 `0` / `u64::MAX`，**不 panic**。
pub fn now_ms() -> u64 {
    yeban_model::project::now_unix_ms()
}

/// `[UI-NOTE-003]` 把"选中的音符身份"解析成待提交的 **`Op::DeleteNote` 集合**（纯函数, 有判据）。
#[must_use]
pub fn delete_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
) -> Vec<yeban_model::ops::Op> {
    collect_selected_note_ops(
        project,
        selected_ulids,
        |track_id, clip_id, note_id, note| yeban_model::ops::Op::DeleteNote {
            track_id,
            clip_id,
            note_id,
            previous_note: note.clone(),
        },
    )
}

/// 按片段池键序 → 音符键序遍历选中的音符并生成领域操作（`delete_ops_for` 与
pub(super) fn collect_selected_note_ops(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
    mut build: impl FnMut(
        yeban_model::EntityId,
        yeban_model::EntityId,
        yeban_model::EntityId,
        &yeban_model::MidiNote,
    ) -> yeban_model::ops::Op,
) -> Vec<yeban_model::ops::Op> {
    use std::collections::{BTreeMap, BTreeSet};
    let targets: BTreeSet<yeban_model::EntityId> = selected_ulids
        .iter()
        .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut owner: BTreeMap<yeban_model::EntityId, yeban_model::EntityId> = BTreeMap::new();
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(*track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    let mut ops = Vec::new();
    for (clip_id, entry) in &project.clip_pool {
        let notes = some_or_continue!(entry.content.notes());
        if targets.len().saturating_mul(8) < notes.len() {
            for &note_id in &targets {
                let Some(note) = notes.get(&note_id) else {
                    continue;
                };
                let track_id = some_or_continue!(owner.get(clip_id).copied().or(fallback_track));
                ops.push(build(track_id, *clip_id, note_id, note));
            }
        } else {
            for (note_id, note) in notes {
                if !targets.contains(note_id) {
                    continue;
                }
                let track_id = some_or_continue!(owner.get(clip_id).copied().or(fallback_track));
                ops.push(build(track_id, *clip_id, *note_id, note));
            }
        }
    }
    ops
}

/// `[UI-NOTE-003]` 剪刀的**左键单击**：把指针下那**一颗**音符沿吸附网格竖线切成两半
#[must_use]
pub fn split_ops_for(
    project: &yeban_model::YebanProjectV1,
    note_ulid: &str,
    split_tick: u64,
) -> Vec<yeban_model::ops::Op> {
    let note_id = ok_or_return!(note_ulid.parse::<yeban_model::EntityId>(), Vec::new());
    let Some((clip_id, track_id, _velocity)) = note_identity_for(project, note_id) else {
        return Vec::new();
    };
    yeban_model::note_ops::split_note_ops(project, track_id, clip_id, note_id, split_tick)
}

/// `[UI-NOTE-003]` 把"选中的音符身份"解析成待提交的 **`Op::AddNote` 副本集合**（纯函数, 有判据）。
#[must_use]
pub fn duplicate_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
    grid_ticks: u64,
) -> Vec<yeban_model::ops::Op> {
    collect_selected_note_ops(
        project,
        selected_ulids,
        |track_id, clip_id, _note_id, note| {
            let mut copy = note.clone();
            copy.id = yeban_model::EntityId::new();
            copy.start_tick = note.start_tick.saturating_add(grid_ticks);
            yeban_model::ops::Op::AddNote {
                track_id,
                clip_id,
                note: copy,
            }
        },
    )
}

/// `Cmd/Ctrl+Alt+方向`：一格混音微调的**幅度**（音量 1.0 dB / 声相 0.1，唯一换算点）。
#[must_use]
pub fn mixer_nudge_delta_for(param: crate::input::MixerParam, direction: i8) -> f32 {
    use crate::input::MixerParam;
    let step = match param {
        MixerParam::Volume => 1.0,
        MixerParam::Pan => 0.1,
    };
    step * f32::from(direction.signum())
}

/// `Cmd/Ctrl+Alt+方向`：把"选中轨 + 动哪一格 + 往哪个方向"解析成待提交的
#[must_use]
pub fn mixer_nudge_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_track_id: &str,
    param: crate::input::MixerParam,
    direction: i8,
) -> Vec<yeban_model::ops::Op> {
    use crate::input::MixerParam;
    let track_id = ok_or_return!(
        selected_track_id.parse::<yeban_model::EntityId>(),
        Vec::new()
    );
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let (old_val, new_val, target) = match param {
        MixerParam::Volume => {
            let old_val = track.volume_db;
            (
                old_val,
                (old_val + mixer_nudge_delta_for(param, direction))
                    .clamp(crate::bridge::FADER_MIN_DB, crate::bridge::FADER_MAX_DB),
                yeban_model::AutomationTarget::TrackVolume { track_id },
            )
        }
        MixerParam::Pan => {
            let old_val = track.pan;
            (
                old_val,
                (old_val + mixer_nudge_delta_for(param, direction)).clamp(-1.0, 1.0),
                yeban_model::AutomationTarget::TrackPan { track_id },
            )
        }
    };
    if new_val.to_bits() == old_val.to_bits() {
        return Vec::new();
    }
    vec![yeban_model::Op::SetParam {
        target,
        old_val,
        new_val,
    }]
}

/// `M` / `S`：把**选中轨**的静音 / 独奏拨到反面 ⇒ **一条** `Op::SetTrackMute` / `SetTrackSolo`。
#[must_use]
pub fn toggle_track_switch_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_track_id: &str,
    switch: MixerSwitch,
) -> Vec<yeban_model::ops::Op> {
    let track_id = ok_or_return!(
        selected_track_id.parse::<yeban_model::EntityId>(),
        Vec::new()
    );
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let op = match switch {
        MixerSwitch::Mute => yeban_model::Op::SetTrackMute {
            track_id,
            old_mute: track.mute,
            new_mute: !track.mute,
        },
        MixerSwitch::Solo => yeban_model::Op::SetTrackSolo {
            track_id,
            old_solo: track.solo,
            new_solo: !track.solo,
        },
    };
    vec![op]
}

/// Ø：把**一轨**的极性反转拨到反面 ⇒ **一条** `Op::SetTrackPolarity`（T-FIX-2012329）。
#[must_use]
pub fn toggle_track_polarity_ops_for(
    project: &yeban_model::YebanProjectV1,
    track_id_str: &str,
) -> Vec<yeban_model::ops::Op> {
    let track_id = ok_or_return!(track_id_str.parse::<yeban_model::EntityId>(), Vec::new());
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let old_invert = track.invert_polarity.unwrap_or(false);
    vec![yeban_model::Op::SetTrackPolarity {
        track_id,
        old_invert,
        new_invert: !old_invert,
    }]
}

/// `[UI-NOTE-005]` §3.5 项 1–2：一档**步长 + 方向** ⇒ `(delta_tick, delta_pitch)`（唯一换算）。
#[must_use]
pub fn nudge_delta_for(step: crate::input::NudgeStep, direction: i8) -> (i64, i8) {
    nudge_delta_for_with_grid(step, direction, ROLL_SNAP_GRID_TICKS)
}

/// 同 [`nudge_delta_for`]，但网格由调用方给（卷帘视图态的当前网格）。
#[must_use]
pub fn nudge_delta_for_with_grid(
    step: crate::input::NudgeStep,
    direction: i8,
    grid_ticks: u64,
) -> (i64, i8) {
    use crate::input::NudgeStep;
    let sign = i64::from(direction.signum());
    match step {
        NudgeStep::Grid => (sign * i64::try_from(grid_ticks).unwrap_or(i64::MAX), 0),
        NudgeStep::Tick => (sign, 0),
        NudgeStep::Semitone => (0, direction.signum()),
        NudgeStep::Octave => (0, direction.signum() * 12),
    }
}

/// `[UI-NOTE-005]` §3.5 项 1–2：把"选中的音符身份 + 一档位移"解析成待提交的
#[must_use]
pub fn nudge_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
    delta_tick: i64,
    delta_pitch: i8,
) -> Vec<yeban_model::ops::Op> {
    use std::collections::{BTreeMap, BTreeSet};
    let targets: BTreeSet<yeban_model::EntityId> = selected_ulids
        .iter()
        .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut owner: BTreeMap<yeban_model::EntityId, yeban_model::EntityId> = BTreeMap::new();
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(*track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    let mut hits: Vec<(
        yeban_model::EntityId,
        yeban_model::EntityId,
        yeban_model::EntityId,
        u64,
        u8,
    )> = Vec::new();
    let mut min_tick = u64::MAX;
    let mut max_tick = 0_u64;
    let mut min_pitch = u8::MAX;
    let mut max_pitch = 0_u8;
    for (clip_id, entry) in &project.clip_pool {
        let notes = some_or_continue!(entry.content.notes());
        for (note_id, note) in notes {
            if !targets.contains(note_id) {
                continue;
            }
            let track_id = some_or_continue!(owner.get(clip_id).copied().or(fallback_track));
            min_tick = min_tick.min(note.start_tick);
            max_tick = max_tick.max(note.start_tick);
            min_pitch = min_pitch.min(note.pitch);
            max_pitch = max_pitch.max(note.pitch);
            hits.push((*clip_id, track_id, *note_id, note.start_tick, note.pitch));
        }
    }
    if hits.is_empty() {
        return Vec::new();
    }
    let feasible_tick = clamp_tick_delta(min_tick, max_tick, delta_tick);
    let feasible_pitch = clamp_pitch_delta(min_pitch, max_pitch, delta_pitch);
    if feasible_tick == 0 && feasible_pitch == 0 {
        return Vec::new();
    }
    hits.into_iter()
        .map(
            |(clip_id, track_id, note_id, start_tick, pitch)| yeban_model::ops::Op::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick: feasible_tick,
                delta_pitch: feasible_pitch,
                from_start_tick: Some(start_tick),
                from_pitch: Some(pitch),
            },
        )
        .collect()
}

/// tick 增量的**组夹紧**：把 `delta` 收到"`min_tick + Δ ≥ 0` 且 `max_tick + Δ ≤ u64::MAX`"。
#[must_use]
pub(super) fn clamp_tick_delta(min_tick: u64, max_tick: u64, delta: i64) -> i64 {
    if delta < 0 {
        let lowest = i128::from(min_tick) + i128::from(delta);
        if lowest >= 0 {
            return delta;
        }
        return i64::try_from(-i128::from(min_tick)).unwrap_or(0);
    }
    if delta > 0 {
        let room = u128::from(u64::MAX) - u128::from(max_tick);
        let want = u128::try_from(delta).unwrap_or(u128::MAX);
        if want <= room {
            return delta;
        }
        return i64::try_from(room).unwrap_or(0);
    }
    0
}

/// 音高增量的**组夹紧**：把 `delta` 收到"`min_pitch + Δ ≥ 0` 且 `max_pitch + Δ ≤ 127`"。
#[must_use]
pub(super) fn clamp_pitch_delta(min_pitch: u8, max_pitch: u8, delta: i8) -> i8 {
    let lower = -i16::from(min_pitch);
    let upper = 127 - i16::from(max_pitch);
    let clamped = i16::from(delta).clamp(lower, upper);
    i8::try_from(clamped).unwrap_or(0)
}

/// `[UI-NOTE-005]` §3 项 3：`Shift+←/→` 的一档时值增量（**唯一**换算）。
#[must_use]
pub fn resize_duration_delta_for(direction: i8) -> i64 {
    resize_duration_delta_for_with_grid(direction, ROLL_SNAP_GRID_TICKS)
}

/// 同 [`resize_duration_delta_for`]，但网格由调用方给（卷帘视图态的当前网格）。
#[must_use]
pub fn resize_duration_delta_for_with_grid(direction: i8, grid_ticks: u64) -> i64 {
    i64::from(direction.signum()) * i64::try_from(grid_ticks).unwrap_or(i64::MAX)
}

/// `[UI-NOTE-005]` §3 项 3：把"选中的音符身份 + 一档时值增量"解析成待提交的
#[must_use]
pub fn resize_duration_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
    delta_ticks: i64,
) -> Vec<yeban_model::ops::Op> {
    use std::collections::{BTreeMap, BTreeSet};
    if delta_ticks == 0 {
        return Vec::new();
    }
    let targets: BTreeSet<yeban_model::EntityId> = selected_ulids
        .iter()
        .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut owner: BTreeMap<yeban_model::EntityId, yeban_model::EntityId> = BTreeMap::new();
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(*track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    let mut ops = Vec::new();
    for (clip_id, entry) in &project.clip_pool {
        let notes = some_or_continue!(entry.content.notes());
        for (note_id, note) in notes {
            if !targets.contains(note_id) {
                continue;
            }
            let track_id = some_or_continue!(owner.get(clip_id).copied().or(fallback_track));
            let wanted = i128::from(note.duration_ticks) + i128::from(delta_ticks);
            let new_duration_ticks = u64::try_from(wanted.max(1)).unwrap_or(u64::MAX);
            if new_duration_ticks == note.duration_ticks {
                continue;
            }
            ops.push(yeban_model::ops::Op::SetNoteTiming {
                track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_start_tick: note.start_tick,
                old_duration_ticks: note.duration_ticks,
                new_start_tick: note.start_tick,
                new_duration_ticks,
            });
        }
    }
    ops
}

/// `[UI-NOTE-003]` 把卷帘的点击接到**撤销端口**上（工具矩阵的编辑语义）。
pub fn wire_roll_edit(ui: &MainWindow, port: &Rc<UndoPort>) {
    let Some(Ok(view)) = port.with_project(ViewState::from_project) else {
        return;
    };
    let view = Rc::new(view);
    let roll_cache: RollViewCache = Rc::new(RefCell::new(None));
    install_roll_click(
        ui,
        Rc::clone(&view),
        Some(Rc::clone(port)),
        Rc::clone(&roll_cache),
    );
    install_roll_note_drag(
        ui,
        Rc::clone(&view),
        Some(Rc::clone(port)),
        Rc::clone(&roll_cache),
    );
    install_roll_scroll(ui, Rc::clone(&view), Some(Rc::clone(port)));

    let weak = ui.as_weak();
    ui.on_piano_note_velocity_set_value({
        let w = weak.clone();
        let port = Rc::clone(port);
        let view = Rc::clone(&view);
        move |index, text| {
            let ui = try_upgrade_ui!(w);
            let new_vel = match parse_velocity_text(text.as_str()) {
                Ok(value) => value,
                Err(reason) => {
                    report_roll_edit_rejected(&ui, &reason);
                    return;
                }
            };
            if !port.has_project() {
                report_roll_edit_rejected(&ui, "力度调整被拒：没有可编辑的工程");
                return;
            }
            let Some(ui_id) = index.checked_add(1) else {
                report_roll_edit_rejected(&ui, "力度调整被拒：力度柱下标越界");
                return;
            };
            let borrowed: &ViewState = &view;
            let Some(note_ref) =
                port.with_project(|project| aether_note_ref(&ui, borrowed, project, ui_id))
            else {
                report_roll_edit_rejected(&ui, "力度调整被拒：没有可编辑的工程");
                return;
            };
            let Some((track_id, clip_id, note_id, note)) = note_ref else {
                report_roll_edit_rejected(&ui, "力度调整被拒：没有可改动的对象（音符身份已失效）");
                return;
            };
            if new_vel == note.velocity {
                ui.set_velocity_number_text(note.velocity.to_string().into());
                return;
            }
            if port
                .commit_ops(
                    now_ms(),
                    "a11y: set note velocity",
                    vec![yeban_model::Op::ModifyNoteVelocity {
                        track_id,
                        clip_id,
                        note_id,
                        old_vel: note.velocity,
                        new_vel,
                    }],
                )
                .is_err()
            {
                report_roll_edit_rejected(&ui, "力度调整被拒：模型拒绝了这一次提交（工程未改）");
                return;
            }
            clear_own_rejection_status(&ui);
            ui.set_velocity_number_text(new_vel.to_string().into());
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            let scroll = ui.get_roll_scroll_x();
            reproject_roll(&ui, &port, width, scroll);
        }
    });

    ui.on_piano_note_velocity_text({
        let w = weak.clone();
        let port = Rc::clone(port);
        move |text| {
            let ui = try_upgrade_ui!(w);
            let new_vel = match parse_velocity_text(text.as_str()) {
                Ok(value) => value,
                Err(reason) => {
                    report_roll_edit_rejected(&ui, &reason);
                    return;
                }
            };
            if !port.has_project() {
                report_roll_edit_rejected(&ui, "力度调整被拒：没有可编辑的工程");
                return;
            }
            let selected = selected_note_ulids(&ui);
            if selected.len() != 1 {
                let reason = if selected.is_empty() {
                    "请先选中一颗音符，再输入力度"
                } else {
                    "力度数值一次只能作用于一颗音符：请只选中一颗"
                };
                report_roll_edit_rejected(&ui, reason);
                return;
            }
            let Ok(note_id) = selected[0].parse::<yeban_model::EntityId>() else {
                report_roll_edit_rejected(&ui, "力度调整被拒：选中的音符身份无法解析");
                return;
            };
            let Some(identity_opt) =
                port.with_project(|project| note_identity_for(project, note_id))
            else {
                report_roll_edit_rejected(&ui, "力度调整被拒：没有可编辑的工程");
                return;
            };
            let Some((clip_id, track_id, old_vel)) = identity_opt else {
                report_roll_edit_rejected(&ui, "力度调整被拒：选中的音符已不存在");
                return;
            };
            if new_vel == old_vel {
                ui.set_velocity_number_text(old_vel.to_string().into());
                return;
            }
            if port
                .commit_ops(
                    now_ms(),
                    "numeric: set note velocity",
                    vec![yeban_model::Op::ModifyNoteVelocity {
                        track_id,
                        clip_id,
                        note_id,
                        old_vel,
                        new_vel,
                    }],
                )
                .is_err()
            {
                report_roll_edit_rejected(&ui, "力度调整被拒：模型拒绝了这一次提交（工程未改）");
                return;
            }
            clear_own_rejection_status(&ui);
            ui.set_velocity_number_text(new_vel.to_string().into());
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            let scroll = ui.get_roll_scroll_x();
            reproject_roll(&ui, &port, width, scroll);
        }
    });

    on_ui!(ui, on_note_channel_step, as_weak weak, port, move |step: i32| {
        let ui = try_upgrade_ui!(weak);
        if step == 0 {
            return;
        }
        if !port.has_project() {
            return;
        }
        let selected: Vec<String> = {
            use slint::Model as _;
            ui.get_selected_ulids()
                .iter()
                .map(|id| id.to_string())
                .collect()
        };
        if selected.is_empty() {
            ui.set_roll_edit_status(crate::tr!("先选中音符，再改通道").into());
            return;
        }
        let Some(ops) = port.with_project(|project| {
            let mut ops = Vec::new();
            for raw in &selected {
                let note_id = ok_or_continue!(raw.parse::<yeban_model::EntityId>());
                let Some((clip_id, track_id, _)) = note_identity_for(project, note_id) else {
                    continue;
                };
                let Some(Some(note)) = project
                    .clip_pool
                    .get(&clip_id)
                    .and_then(|entry| entry.content.notes())
                    .map(|notes| notes.get(&note_id))
                else {
                    continue;
                };
                let current = i32::from(note.channel.unwrap_or(0));
                let next = (current + step).clamp(0, 15);
                let next = ok_or_continue!(u8::try_from(next));
                if note.channel == Some(next) {
                    continue;
                }
                let mut changed = note.clone();
                changed.channel = Some(next);
                ops.push(yeban_model::Op::DeleteNote {
                    track_id,
                    clip_id,
                    note_id,
                    previous_note: note.clone(),
                });
                ops.push(yeban_model::Op::AddNote {
                    track_id,
                    clip_id,
                    note: changed,
                });
            }
            ops
        }) else {
            return;
        };
        if ops.is_empty() {
            ui.set_roll_edit_status(crate::tr!("通道已到 0..=15 边界（或音符已不存在）").into());
            return;
        }
        if port.commit_ops(now_ms(), "set note channel", ops).is_err() {
            report_rejected(&ui, "音符通道");
            return;
        }
        refresh_undo_window(&ui, &port, true);
    });
}

/// 框选命中（ISS-MWTFLI5C-10E44F）：矩形与音符矩形**相交**即命中（rubberband 口径），
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn roll_marquee_hits(
    view: &ViewState,
    scroll_x: f32,
    viewport_width: f32,
    start: (f32, f32),
    end: (f32, f32),
    note_height: f32,
    clip_scope: Option<&str>,
    base_pitch: u8,
) -> Vec<String> {
    let left_edge = scroll_x.max(0.0);
    let min_x = start.0.min(end.0);
    let max_x = start.0.max(end.0);
    let min_y = start.1.min(end.1);
    let max_y = start.1.max(end.1);
    let max_pitch = base_pitch
        .saturating_add((crate::bridge::PITCH_LANE_COUNT - 1) as u8)
        .min(127);
    let mut hits = Vec::new();
    for index in view.notes_visible_in(scroll_x, viewport_width) {
        let note = &view.notes[index];
        if note.pitch > max_pitch {
            continue;
        }
        if clip_scope.is_some_and(|scope| note.clip_id.as_ref() != scope) {
            continue;
        }
        let left = note.x - left_edge;
        let right = left + note.width;
        let note_y = if base_pitch == crate::bridge::PITCH_LANE_BASE {
            note.y
        } else {
            crate::bridge::pitch_lane_y_with_base(note.pitch, base_pitch)
        };
        if right >= min_x && left <= max_x && note_y + note_height >= min_y && note_y <= max_y {
            hits.push(note.id.as_str().to_owned());
        }
    }
    hits
}

/// T-FIX-1130：卷帘纵向专用缩放（`roll-y-zoom`，1.0..=2.0）。
pub(super) fn roll_y_zoom(ui: &MainWindow) -> f32 {
    ui.get_roll_y_zoom().clamp(1.0, 2.0)
}

/// 卷帘纵向专用缩放的唯一步进（按钮与 `Cmd/Ctrl+↑/↓` 共用）。
pub(super) fn step_roll_y_zoom(ui: &MainWindow, zoom_in: bool) {
    let current = roll_y_zoom(ui);
    let next = if zoom_in {
        (current + 0.25).min(2.0)
    } else {
        (current - 0.25).max(1.0)
    };
    ui.set_roll_y_zoom(next);
}

/// 绘制帧 → 卷帘网格局部坐标：表头/标尺由 `painted_to_host` 扣掉，纵向再按
pub(super) fn roll_painted_to_host(ui: &MainWindow, x: f32, y: f32) -> (f32, f32) {
    let (x, y) = crate::bridge::painted_to_host(x, y);
    (x, y / roll_y_zoom(ui))
}

/// `[UI-NOTE-003]` 卷帘点击的**唯一派发器**（`src/**` 里 `ui.on_clicked(` 只有这一处写者）。
pub(super) fn note_channel_of(
    project: &yeban_model::YebanProjectV1,
    note_id: yeban_model::EntityId,
) -> Option<Option<u8>> {
    let (clip_id, _, _) = note_identity_for(project, note_id)?;
    project
        .clip_pool
        .get(&clip_id)?
        .content
        .notes()?
        .get(&note_id)
        .map(|note| note.channel)
}

/// 当前界面**实际注入**的音符身份（`note-ulids`）—— 选中标志必须与它同索引集。
pub(super) fn drawn_note_ulids(ui: &MainWindow) -> Vec<String> {
    use slint::Model as _;
    ui.get_note_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

/// 按 `(revision_key, roll_ticks_per_pixel)` 缓存卷帘点击/框选/拖拽所需的 `ViewState`，
/// 避免每次鼠标按下/抬起都整份 clone 工程并重算全部音符几何。
#[allow(clippy::type_complexity)]
pub(super) type RollViewCache = Rc<RefCell<Option<(Option<String>, u64, Rc<ViewState>)>>>;

pub(super) fn cached_roll_view(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    fallback: &Rc<ViewState>,
    cache: &RollViewCache,
) -> Rc<ViewState> {
    let tpp = crate::bridge::clamp_ticks_per_pixel(
        u64::try_from(ui.get_roll_ticks_per_pixel()).unwrap_or(1),
    );
    let key = port.and_then(|port| port.revision_key());
    if let Some((cached_key, cached_tpp, view)) = cache.borrow().as_ref()
        && *cached_key == key
        && *cached_tpp == tpp
    {
        return Rc::clone(view);
    }
    let view = port
        .and_then(|port| {
            port.with_project(|project| ViewState::from_project_with_zoom(project, tpp).ok())
                .flatten()
        })
        .map_or_else(|| Rc::clone(fallback), Rc::new);
    *cache.borrow_mut() = Some((key, tpp, Rc::clone(&view)));
    view
}

pub(super) fn install_roll_click(
    ui: &MainWindow,
    fallback_view: Rc<ViewState>,
    port: Option<Rc<UndoPort>>,
    roll_cache: RollViewCache,
) {
    let selection = Rc::new(RefCell::new(crate::input::Selection::new()));
    {
        use slint::Model as _;
        let mut sel = selection.borrow_mut();
        for id in ui.get_selected_ulids().iter() {
            sel.insert(id.as_str());
        }
    }
    let weak = ui.as_weak();
    let weak_for_marquee = weak.clone();
    let selection_for_marquee = Rc::clone(&selection);
    let port_for_marquee = port.clone();
    let fallback_for_marquee = Rc::clone(&fallback_view);
    let cache_for_marquee = Rc::clone(&roll_cache);
    let dispatch: Rc<dyn Fn(f32, f32, bool, bool)> = Rc::new(
        move |x: f32, y: f32, double_click: bool, additive: bool| {
            let ui = upgrade_ui!(weak);
            ui.set_last_edit_surface("roll".into());
            if ui.get_note_drag_active() && ui.get_note_drag_ulid().is_empty() {
                clear_note_drag(&ui);
            }
            {
                use slint::Model as _;
                let mut sel = selection.borrow_mut();
                sel.clear();
                for id in ui.get_selected_ulids().iter() {
                    sel.insert(id.as_str());
                }
            }
            let scroll = ui.get_roll_scroll_x();
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            let painted = (x, y);
            if painted.0 >= 0.0
                && painted.0 < crate::bridge::ROLL_KEY_COLUMN_WIDTH_PX
                && painted.1 >= crate::bridge::ROLL_HEADER_HEIGHT_PX
            {
                let lane = ((painted.1 - crate::bridge::ROLL_HEADER_HEIGHT_PX)
                    / (crate::bridge::PITCH_LANE_HEIGHT_PX * roll_y_zoom(&ui)))
                .floor() as i32;
                if let Some(pitch) =
                    crate::bridge::pitch_for_roll_row_with_base(lane, roll_base_pitch(&ui))
                {
                    ui.invoke_piano_key_audition(
                        midi_pitch_name(pitch).into(),
                        roll_row_for_pitch(&ui, pitch),
                    );
                } else {
                    ui.set_module_status(crate::tr!("试听: 行号超出可发声范围").into());
                    ui.set_module_status_succeeded(false);
                }
                return;
            }
            let (x, y) = roll_painted_to_host(&ui, x, y);
            let cached_view = cached_roll_view(&ui, port.as_ref(), &fallback_view, &roll_cache);
            let view: &ViewState = &cached_view;
            let scope = roll_scope(&ui, view);
            let mut hit = view.hit_test_visible_scoped_with_base(
                scroll,
                width,
                x,
                y,
                NOTE_HEIGHT_PX,
                scope,
                roll_base_pitch(&ui),
            );
            let velocity_tool = u8::try_from(ui.get_active_tool())
                .ok()
                .and_then(crate::input::Tool::from_digit)
                .is_some_and(|tool| tool.click() == crate::input::ToolClick::SelectVelocity);
            if hit.is_none() && velocity_tool {
                hit =
                    velocity_bar_at(&ui, view, painted.0, painted.1).filter(|&index| match scope {
                        Some(scope) => view.notes[index].clip_id.as_ref() == scope,
                        None => true,
                    });
            }
            let drawn = drawn_note_ulids(&ui);
            if let Some(index) = hit {
                let hit_id = view.notes[index].id;
                let visible_hit = drawn.iter().any(|id| id == &hit_id);
                if !visible_hit {
                    hit = None;
                }
            }
            let (selected_count, selected_ids, note_flags) = {
                let mut sel = selection.borrow_mut();
                match hit {
                    Some(index) if additive => {
                        let id = &view.notes[index].id;
                        if sel.contains(id) {
                            sel.remove(id);
                        } else {
                            sel.insert(id);
                        }
                    }
                    Some(index) => sel.select_only(&view.notes[index].id),
                    None if additive => {}
                    None => sel.clear(),
                }
                let count = i32::try_from(sel.len()).unwrap_or(i32::MAX);
                let ids: Vec<slint::SharedString> =
                    sel.iter().map(|id| id.as_str().into()).collect();
                let selected: Vec<String> = sel.iter().cloned().collect();
                let flags = crate::input::flags_for_ids(&selected, &drawn);
                (count, ids, flags)
            };
            ui.set_selected_note_count(selected_count);
            set_selected_ulids_in_place(&ui, selected_ids);
            if !update_bool_model_in_place(&ui.get_note_selected(), &note_flags) {
                ui.set_note_selected(slint::ModelRc::new(slint::VecModel::from(note_flags)));
            }
            super::refresh_roll_dense_bitmap(&ui);
            publish_status_bar(&ui, view);
            let channel_status = if selected_count == 1 {
                use slint::Model as _;
                ui.get_selected_ulids()
                    .iter()
                    .next()
                    .and_then(|raw| raw.to_string().parse::<yeban_model::EntityId>().ok())
                    .and_then(|id| {
                        port.as_ref().and_then(|port| {
                            port.with_project(|p| note_channel_of(p, id)).flatten()
                        })
                    })
                    .map_or_else(String::new, |channel| match channel {
                        Some(channel) => crate::trf!("通道 {}（右键可改）", channel),
                        None => crate::tr!("通道 跟随轨道（右键可改）"),
                    })
            } else {
                String::new()
            };
            ui.set_roll_edit_status(channel_status.into());
            let active_tool = ui.get_active_tool();
            let tool = some_or_return!(
                u8::try_from(active_tool)
                    .ok()
                    .and_then(crate::input::Tool::from_digit)
            );
            match tool.click() {
                crate::input::ToolClick::SelectOrClear => {
                    if !double_click && let Some(index) = hit {
                        let pitch = view.notes[index].pitch;
                        ui.invoke_piano_key_audition(
                            midi_pitch_name(pitch).into(),
                            roll_row_for_pitch(&ui, pitch),
                        );
                    } else if !double_click && hit.is_none() {
                        let hint = crate::tr!("选择工具：双击画音符，或按 2 切换铅笔工具");
                        ui.set_roll_edit_status(hint.clone().into());
                        update_toast(&ui, hint);
                    } else if double_click
                        && hit.is_none()
                        && let Some(port) = port.as_ref()
                    {
                        let lane_top = ui.get_roll_velocity_lane_top();
                        if !(lane_top > 0.0 && y >= lane_top) {
                            commit_roll_auto_draw(&ui, port, x, y, width, scroll);
                        }
                    }
                }
                crate::input::ToolClick::DrawNote => {
                    if let Some(index) = hit {
                        let pitch = view.notes[index].pitch;
                        ui.set_roll_edit_status(
                            crate::i18n::tr(PENCIL_EXISTING_NOTE_SELECTED_STATUS).into(),
                        );
                        ui.invoke_piano_key_audition(
                            midi_pitch_name(pitch).into(),
                            roll_row_for_pitch(&ui, pitch),
                        );
                        return;
                    }
                    let Some(port) = port.as_ref() else {
                        return;
                    };
                    commit_roll_auto_draw(&ui, port, x, y, width, scroll);
                }
                crate::input::ToolClick::DeleteNote => {
                    let (Some(port), Some(index)) = (port.as_ref(), hit) else {
                        return;
                    };
                    let note_id = view.notes[index].id.as_str().to_owned();
                    let Some(ops) =
                        port.with_project(|project| delete_ops_for(project, &[note_id]))
                    else {
                        return;
                    };
                    if ops.is_empty() {
                        report_roll_edit_rejected(
                            &ui,
                            "删除没有生效：没有可删除的对象（音符身份已失效，可能已被删除）",
                        );
                        return;
                    }
                    if port
                        .commit_ops(now_ms(), "eraser: delete note", ops)
                        .is_err()
                    {
                        report_roll_edit_rejected(
                            &ui,
                            "删除被拒：模型拒绝了这一次提交（工程未改）",
                        );
                        return;
                    }
                    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(Vec::<
                        slint::SharedString,
                    >::new(
                    ))));
                    ui.set_selected_note_count(0);
                    selection.borrow_mut().clear();
                    reproject_roll(&ui, port, width, scroll);
                }
                crate::input::ToolClick::SplitNote => {
                    let (Some(port), Some(index)) = (port.as_ref(), hit) else {
                        return;
                    };
                    let split_tick = view.snapped_tick_at(scroll, x, roll_snap_ticks_from_ui(&ui));
                    let note_clip_id = view.notes[index].clip_id.as_ref();
                    let note_id = view.notes[index].id.as_str();
                    let selected_clip = ui.get_selected_clip_ulid();
                    let selected_track = ui.get_selected_track_id();
                    let Some(split_result) = port.with_project(|project| {
                        let placement_start =
                            <yeban_model::EntityId as std::str::FromStr>::from_str(note_clip_id)
                                .ok()
                                .map(|cid| {
                                    let selected_placement_start =
                                        <yeban_model::EntityId as std::str::FromStr>::from_str(
                                            selected_clip.as_str(),
                                        )
                                        .ok()
                                        .and_then(|pid| {
                                            project.tracks.values().find_map(|track| {
                                                track
                                                    .clips
                                                    .get(&pid)
                                                    .filter(|p| p.clip_id == cid)
                                                    .map(|p| p.start_tick)
                                            })
                                        });
                                    selected_placement_start
                                        .or_else(|| {
                                            crate::bridge::display_track(
                                                project,
                                                Some(selected_track.as_str()),
                                            )
                                            .and_then(
                                                |track| {
                                                    track
                                                        .clips
                                                        .values()
                                                        .filter(|p| p.clip_id == cid)
                                                        .map(|p| p.start_tick)
                                                        .min()
                                                },
                                            )
                                        })
                                        .or_else(|| {
                                            project
                                                .tracks
                                                .values()
                                                .flat_map(|track| track.clips.values())
                                                .filter(|p| p.clip_id == cid)
                                                .map(|p| p.start_tick)
                                                .min()
                                        })
                                        .unwrap_or(0)
                                })
                                .unwrap_or(0);
                        let local_split_tick = split_tick.checked_sub(placement_start)?;
                        Some(split_ops_for(project, note_id, local_split_tick))
                    }) else {
                        return;
                    };
                    let Some(ops) = split_result else {
                        report_roll_edit_rejected(
                            &ui,
                            "切分没有生效：切分点越界，没有可切分的对象",
                        );
                        return;
                    };
                    if ops.is_empty() {
                        report_roll_edit_rejected(
                            &ui,
                            "切分没有生效：切分点不在音符内部，没有可切分的对象",
                        );
                        return;
                    }
                    if port.commit_ops(now_ms(), "knife: split note", ops).is_err() {
                        report_roll_edit_rejected(
                            &ui,
                            "切分被拒：模型拒绝了这一次提交（工程未改）",
                        );
                        return;
                    }
                    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(Vec::<
                        slint::SharedString,
                    >::new(
                    ))));
                    ui.set_selected_note_count(0);
                    selection.borrow_mut().clear();
                    reproject_roll(&ui, port, width, scroll);
                }
                crate::input::ToolClick::SelectVelocity => {
                    if !double_click {
                        return;
                    }
                    let (Some(port), Some(index)) = (port.as_ref(), hit) else {
                        return;
                    };
                    let selected = selected_note_ulids(&ui);
                    let note_id = view.notes[index].id.as_str();
                    let Some(vel_plan) = port.with_project(|project| {
                        let ops = velocity_restore_default_ops_for(project, note_id, &selected);
                        if ops.is_empty() {
                            let resolves = note_id
                                .parse::<yeban_model::EntityId>()
                                .ok()
                                .and_then(|id| note_identity_for(project, id));
                            let reason = match resolves {
                                Some((_, _, old_vel))
                                    if old_vel == yeban_model::music::DEFAULT_VELOCITY =>
                                {
                                    "力度恢复没有生效：已是默认力度 100，没有可改动的对象"
                                }
                                _ => {
                                    "力度恢复没有生效：没有可改动的对象（音符身份已失效，可能已被删除）"
                                }
                            };
                            Err(reason)
                        } else {
                            Ok(ops)
                        }
                    }) else {
                        return;
                    };
                    let ops = match vel_plan {
                        Ok(ops) => ops,
                        Err(reason) => {
                            report_roll_edit_rejected(&ui, reason);
                            return;
                        }
                    };
                    if port
                        .commit_ops(now_ms(), "velocity: restore default", ops)
                        .is_err()
                    {
                        report_roll_edit_rejected(
                            &ui,
                            "力度恢复被拒：模型拒绝了这一次提交（工程未改）",
                        );
                        return;
                    }
                    reproject_roll(&ui, port, width, scroll);
                }
            }
        },
    );
    {
        let dispatch = Rc::clone(&dispatch);
        ui.on_clicked(move |x, y, additive| dispatch(x, y, false, additive));
    }
    {
        let dispatch = Rc::clone(&dispatch);
        ui.on_double_clicked(move |x, y| dispatch(x, y, true, false));
    }
    {
        let weak = weak_for_marquee;
        let selection = selection_for_marquee;
        let port = port_for_marquee;
        let fallback = fallback_for_marquee;
        let roll_cache = cache_for_marquee;
        ui.on_roll_marquee(move |x1, y1, x2, y2, additive, subtractive| {
            let ui = try_upgrade_ui!(weak);
            ui.set_last_edit_surface("roll".into());
            {
                use slint::Model as _;
                let mut sel = selection.borrow_mut();
                sel.clear();
                for id in ui.get_selected_ulids().iter() {
                    sel.insert(id.as_str());
                }
            }
            let (x1, y1) = roll_painted_to_host(&ui, x1, y1);
            let (x2, y2) = roll_painted_to_host(&ui, x2, y2);
            if port.as_ref().is_none_or(|p| !p.has_project()) {
                return;
            }
            let view = cached_roll_view(&ui, port.as_ref(), &fallback, &roll_cache);
            let scroll = ui.get_roll_scroll_x();
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            let scope = roll_scope(&ui, &view);
            let mut hits = roll_marquee_hits(
                &view,
                scroll,
                width,
                (x1, y1),
                (x2, y2),
                NOTE_HEIGHT_PX,
                scope,
                roll_base_pitch(&ui),
            );
            let drawn = drawn_note_ulids(&ui);
            // 只保留**当前实际绘制**的音符：无片段作用域时 hit-test 仍会扫全工程，
            // 其它轨/未绘制片段的音符不能进入框选，否则状态栏数量会虚高。
            let drawn_set: std::collections::HashSet<&str> =
                drawn.iter().map(String::as_str).collect();
            hits.retain(|id| drawn_set.contains(id.as_str()));
            let (count, ids, flags) = {
                let mut sel = selection.borrow_mut();
                if subtractive {
                    for id in &hits {
                        sel.remove(id);
                    }
                } else {
                    if !additive {
                        sel.clear();
                    }
                    for id in &hits {
                        sel.insert(id);
                    }
                }
                let count = i32::try_from(sel.len()).unwrap_or(i32::MAX);
                let ids: Vec<slint::SharedString> =
                    sel.iter().map(|id| id.as_str().into()).collect();
                let selected: Vec<String> = sel.iter().cloned().collect();
                let flags = crate::input::flags_for_ids(&selected, &drawn);
                (count, ids, flags)
            };
            ui.set_selected_note_count(count);
            set_selected_ulids_in_place(&ui, ids);
            if !update_bool_model_in_place(&ui.get_note_selected(), &flags) {
                ui.set_note_selected(slint::ModelRc::new(slint::VecModel::from(flags)));
            }
            super::refresh_roll_dense_bitmap(&ui);
            publish_status_bar(&ui, &view);
        });
    }
}

/// `[UI-NOTE-003]` 一次指针拖动在**宿主帧**下解析出的音符位移：`(delta_tick, delta_pitch)`。
#[must_use]
pub fn note_move_delta_for(
    view: &ViewState,
    scroll_x: f32,
    origin: (f32, f32),
    current: (f32, f32),
    grid_ticks: u64,
) -> Option<(i64, i8)> {
    let lane_top = crate::bridge::NOTE_INSET_Y_PX;
    let lane_bottom = lane_top + crate::bridge::PITCH_LANE_HEIGHT_PX * 127.0;
    let clamp_lane_y = |y: f32| {
        if y.is_finite() {
            y.clamp(lane_top, lane_bottom)
        } else {
            lane_top
        }
    };
    let origin_lane = crate::bridge::lane_at_y_unbounded(clamp_lane_y(origin.1))?;
    let current_lane = crate::bridge::lane_at_y_unbounded(clamp_lane_y(current.1))?;
    let origin_tick = view.snapped_tick_at(scroll_x, origin.0, grid_ticks);
    let current_tick = view.snapped_tick_at(scroll_x, current.0, grid_ticks);
    let delta_tick = i64::try_from(current_tick).ok()? - i64::try_from(origin_tick).ok()?;
    let delta_pitch = i8::try_from(origin_lane - current_lane).ok()?;
    Some((delta_tick, delta_pitch))
}

/// `[UI-NOTE-003]` 音符身份 ⇒ `(clip_id, track_id, 该音符**当前**力度)`（**唯一**的身份解析，
pub(super) fn note_identity_for(
    project: &yeban_model::YebanProjectV1,
    note_id: yeban_model::EntityId,
) -> Option<(yeban_model::EntityId, yeban_model::EntityId, u8)> {
    let mut owner: std::collections::BTreeMap<yeban_model::EntityId, yeban_model::EntityId> =
        std::collections::BTreeMap::new();
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(*track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    for (clip_id, entry) in &project.clip_pool {
        let notes = some_or_continue!(entry.content.notes());
        let note = some_or_continue!(notes.get(&note_id));
        let track_id = owner.get(clip_id).copied().or(fallback_track)?;
        return Some((*clip_id, track_id, note.velocity));
    }
    None
}

/// `[UI-NOTE-003]` 把"被拖动音符的身份 + 位移"解析成**待提交的 `Op::MoveNote`**（纯函数）。
#[must_use]
pub fn move_note_op_for(
    project: &yeban_model::YebanProjectV1,
    note_ulid: &str,
    delta_tick: i64,
    delta_pitch: i8,
) -> Option<yeban_model::ops::Op> {
    let note_id = note_ulid.parse::<yeban_model::EntityId>().ok()?;
    let (clip_id, track_id, _velocity) = note_identity_for(project, note_id)?;
    let current = project.note(&clip_id, &note_id).ok()?;
    Some(yeban_model::ops::Op::MoveNote {
        track_id,
        clip_id,
        note_id,
        delta_tick,
        delta_pitch,
        from_start_tick: Some(current.start_tick),
        from_pitch: Some(current.pitch),
    })
}

/// ⭐ T-FIX-358（T-FIX-599 重贴）：把"音符编辑后的末端"与所在摆放区间对账，必要时产出一条
#[must_use]
pub fn note_bounds_extension_op_for(
    project: &yeban_model::YebanProjectV1,
    track_id: yeban_model::EntityId,
    clip_id: yeban_model::EntityId,
    note_end_tick: u64,
) -> Option<yeban_model::ops::Op> {
    yeban_midi::import::placement_extension(project, track_id, clip_id, note_end_tick).2
}

/// ⭐ T-FIX-358（T-FIX-599 重贴）：键盘 nudge / 批量移动 / 时长缩放后，按选区音符的
#[must_use]
pub fn clip_extension_ops_for_notes(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
    delta_tick: i64,
    delta_duration: i64,
) -> Vec<yeban_model::ops::Op> {
    use std::collections::{BTreeMap, BTreeSet};
    let targets: BTreeSet<yeban_model::EntityId> = selected_ulids
        .iter()
        .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut owner: BTreeMap<yeban_model::EntityId, yeban_model::EntityId> = BTreeMap::new();
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(*track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    let mut max_end: BTreeMap<(yeban_model::EntityId, yeban_model::EntityId), u64> =
        BTreeMap::new();
    for (clip_id, entry) in &project.clip_pool {
        let notes = some_or_continue!(entry.content.notes());
        if targets.len() * 8 < notes.len() {
            // 选区远小于剪辑音符数（如十万音符里移 1 颗）：直接按 BTreeMap 键 O(K log N) 查找，
            // 避免线性扫描整张十万音符表。
            for note_id in &targets {
                let Some(note) = notes.get(note_id) else {
                    continue;
                };
                let track_id = some_or_continue!(owner.get(clip_id).copied().or(fallback_track));
                let start = (i128::from(note.start_tick) + i128::from(delta_tick)).max(0);
                let duration =
                    (i128::from(note.duration_ticks) + i128::from(delta_duration)).max(0);
                let end = u64::try_from(start.saturating_add(duration)).unwrap_or(u64::MAX);
                let key = (track_id, *clip_id);
                max_end
                    .entry(key)
                    .and_modify(|v| *v = (*v).max(end))
                    .or_insert(end);
            }
        } else {
            for (note_id, note) in notes {
                if !targets.contains(note_id) {
                    continue;
                }
                let track_id = some_or_continue!(owner.get(clip_id).copied().or(fallback_track));
                let start = (i128::from(note.start_tick) + i128::from(delta_tick)).max(0);
                let duration =
                    (i128::from(note.duration_ticks) + i128::from(delta_duration)).max(0);
                let end = u64::try_from(start.saturating_add(duration)).unwrap_or(u64::MAX);
                let key = (track_id, *clip_id);
                max_end
                    .entry(key)
                    .and_modify(|v| *v = (*v).max(end))
                    .or_insert(end);
            }
        }
    }
    let mut ops = Vec::new();
    for ((track_id, clip_id), end) in max_end {
        if let Some(ext) = note_bounds_extension_op_for(project, track_id, clip_id, end) {
            ops.push(ext);
        }
    }
    ops
}

/// 卷帘**移动臂**的 op 构造点：单颗拖动 = 一条 `Op::MoveNote`；**整选区拖动** =
#[must_use]
pub fn note_drag_move_ops_for(
    project: &yeban_model::YebanProjectV1,
    dragged_ulid: &str,
    selected_ulids: &[String],
    delta_tick: i64,
    delta_pitch: i8,
) -> Vec<yeban_model::ops::Op> {
    let grouped = selected_ulids.len() > 1 && selected_ulids.iter().any(|id| id == dragged_ulid);
    if grouped {
        return nudge_ops_for(project, selected_ulids, delta_tick, delta_pitch);
    }
    move_note_op_for(project, dragged_ulid, delta_tick, delta_pitch)
        .into_iter()
        .collect()
}

/// 卷帘**改时值臂**的 op 构造点：对**选区**里每颗音符各发一条 `Op::SetNoteTiming`。
#[must_use]
pub fn note_drag_resize_ops_for(
    project: &yeban_model::YebanProjectV1,
    dragged_ulid: &str,
    selected_ulids: &[String],
    delta_tick: i64,
    min_duration_ticks: u64,
) -> Vec<yeban_model::ops::Op> {
    use std::collections::BTreeSet;
    let grouped = selected_ulids.len() > 1 && selected_ulids.iter().any(|id| id == dragged_ulid);
    let targets: BTreeSet<yeban_model::EntityId> = if grouped {
        selected_ulids
            .iter()
            .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
            .collect()
    } else {
        dragged_ulid
            .parse::<yeban_model::EntityId>()
            .ok()
            .into_iter()
            .collect()
    };
    if delta_tick == 0 {
        return Vec::new();
    }
    let mut owner: std::collections::BTreeMap<yeban_model::EntityId, yeban_model::EntityId> =
        std::collections::BTreeMap::new();
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(*track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    let mut found: Vec<(
        yeban_model::EntityId,
        yeban_model::EntityId,
        &yeban_model::MidiNote,
    )> = Vec::with_capacity(targets.len());
    for (&clip_id, entry) in &project.clip_pool {
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        if targets.len() * 8 < notes.len() {
            for &note_id in &targets {
                if let Some(note) = notes.get(&note_id) {
                    found.push((note_id, clip_id, note));
                }
            }
        } else {
            for (&note_id, note) in notes {
                if targets.contains(&note_id) {
                    found.push((note_id, clip_id, note));
                }
            }
        }
    }
    found.sort_unstable_by_key(|(note_id, _, _)| *note_id);
    let mut ops = Vec::with_capacity(found.len());
    for (note_id, clip_id, existing) in found {
        let Some(track_id) = owner.get(&clip_id).copied().or(fallback_track) else {
            continue;
        };
        let minimum = i64::try_from(min_duration_ticks.max(1)).unwrap_or(i64::MAX);
        let new_duration_i64 = i64::try_from(existing.duration_ticks)
            .unwrap_or(i64::MAX)
            .saturating_add(delta_tick)
            .max(minimum);
        let new_duration_ticks = ok_or_continue!(u64::try_from(new_duration_i64));
        if new_duration_ticks == existing.duration_ticks {
            continue;
        }
        ops.push(yeban_model::ops::Op::SetNoteTiming {
            track_id,
            clip_id,
            note_id,
            old_start_tick: existing.start_tick,
            old_duration_ticks: existing.duration_ticks,
            new_start_tick: existing.start_tick,
            new_duration_ticks,
        });
    }
    ops
}

/// 当前卷帘选区的身份集（`selected-ulids` 是选区唯一事实源，⛔ 不读第二份状态）。
pub(super) fn selected_note_ulids(ui: &MainWindow) -> Vec<String> {
    use slint::Model as _;
    ui.get_selected_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

/// `[UI-NOTE-003]` 把"被拖动音符的身份 + **目标力度**"解析成**待提交的
#[must_use]
pub fn velocity_op_for(
    project: &yeban_model::YebanProjectV1,
    note_ulid: &str,
    new_vel: u8,
) -> Option<yeban_model::ops::Op> {
    let note_id = note_ulid.parse::<yeban_model::EntityId>().ok()?;
    let (clip_id, track_id, old_vel) = note_identity_for(project, note_id)?;
    if old_vel == new_vel {
        return None;
    }
    Some(yeban_model::ops::Op::ModifyNoteVelocity {
        track_id,
        clip_id,
        note_id,
        old_vel,
        new_vel,
    })
}

/// 多选力度批量拖拽里被钳制到限值的音符计数（上限 127 / 下限 0 分开记）。
/// 已在限值上、拖拽又越过限值的音符也计入：它虽无 op，相对差仍被压缩，
/// 披露时不能漏报（T-FIX-2021401）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct VelocityClampCounts {
    pub at_max: usize,
    pub at_min: usize,
}

/// 钳制发生时的响亮披露文案（状态栏 + toast 共用）；未钳制返回 `None`，
/// 不得误报。单次拖拽 delta 只有一个符号，上下限至多一侧非零。
#[must_use]
pub fn velocity_clamp_disclosure(counts: VelocityClampCounts) -> Option<String> {
    if counts.at_max > 0 {
        Some(crate::trf!(
            "力度批量调整：{} 个音符已钳制到上限 127，相对力度差已被压缩",
            counts.at_max
        ))
    } else if counts.at_min > 0 {
        Some(crate::trf!(
            "力度批量调整：{} 个音符已钳制到下限 0，相对力度差已被压缩",
            counts.at_min
        ))
    } else {
        None
    }
}

/// 力度拖动臂的组批构造点：把**同一个相对 delta** 加到选区每颗音符。
#[must_use]
pub fn velocity_drag_ops_for(
    project: &yeban_model::YebanProjectV1,
    dragged_ulid: &str,
    selected_ulids: &[String],
    delta: i16,
) -> Vec<yeban_model::ops::Op> {
    velocity_drag_outcome_for(project, dragged_ulid, selected_ulids, delta).0
}

/// 同 [`velocity_drag_ops_for`]，另带多选批量拖拽的钳制计数供披露；
/// 单选拖拽不计数（钳制披露只针对批量相对差压缩）。
#[must_use]
pub fn velocity_drag_outcome_for(
    project: &yeban_model::YebanProjectV1,
    dragged_ulid: &str,
    selected_ulids: &[String],
    delta: i16,
) -> (Vec<yeban_model::ops::Op>, VelocityClampCounts) {
    use std::collections::BTreeSet;
    let grouped = selected_ulids.len() > 1 && selected_ulids.iter().any(|id| id == dragged_ulid);
    let targets: BTreeSet<yeban_model::EntityId> = if grouped {
        selected_ulids
            .iter()
            .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
            .collect()
    } else {
        dragged_ulid
            .parse::<yeban_model::EntityId>()
            .ok()
            .into_iter()
            .collect()
    };
    let low = 0_i32;
    let high = i32::from(yeban_model::music::MIDI_VELOCITY_MAX);
    if targets.is_empty() {
        return (Vec::new(), VelocityClampCounts::default());
    }
    let mut owner: std::collections::BTreeMap<yeban_model::EntityId, yeban_model::EntityId> =
        std::collections::BTreeMap::new();
    for (&track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    let mut found: Vec<(yeban_model::EntityId, yeban_model::EntityId, u8)> =
        Vec::with_capacity(targets.len());
    for (&clip_id, entry) in &project.clip_pool {
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        if targets.len() * 8 < notes.len() {
            for &note_id in &targets {
                if let Some(note) = notes.get(&note_id) {
                    found.push((note_id, clip_id, note.velocity));
                }
            }
        } else {
            for (&note_id, note) in notes {
                if targets.contains(&note_id) {
                    found.push((note_id, clip_id, note.velocity));
                }
            }
        }
    }
    found.sort_unstable_by_key(|(note_id, _, _)| *note_id);
    let mut ops = Vec::with_capacity(found.len());
    let mut clamps = VelocityClampCounts::default();
    for (note_id, clip_id, old_vel) in found {
        let raw_vel = i32::from(old_vel) + i32::from(delta);
        let Some(track_id) = owner.get(&clip_id).copied().or(fallback_track) else {
            continue;
        };
        if grouped {
            if raw_vel > high {
                clamps.at_max += 1;
            } else if raw_vel < low {
                clamps.at_min += 1;
            }
        }
        let new_vel = raw_vel.clamp(low, high) as u8;
        if new_vel == old_vel {
            continue;
        }
        ops.push(yeban_model::ops::Op::ModifyNoteVelocity {
            track_id,
            clip_id,
            note_id,
            old_vel,
            new_vel,
        });
    }
    (ops, clamps)
}

/// 力度双击的组批构造点：把选区每颗恢复到 [`yeban_model::music::DEFAULT_VELOCITY`]。
#[must_use]
pub fn velocity_restore_default_ops_for(
    project: &yeban_model::YebanProjectV1,
    hit_ulid: &str,
    selected_ulids: &[String],
) -> Vec<yeban_model::ops::Op> {
    use std::collections::BTreeSet;
    let grouped = selected_ulids.len() > 1 && selected_ulids.iter().any(|id| id == hit_ulid);
    let targets: BTreeSet<yeban_model::EntityId> = if grouped {
        selected_ulids
            .iter()
            .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
            .collect()
    } else {
        hit_ulid
            .parse::<yeban_model::EntityId>()
            .ok()
            .into_iter()
            .collect()
    };
    if targets.is_empty() {
        return Vec::new();
    }
    let default_vel = yeban_model::music::DEFAULT_VELOCITY;
    let mut owner: std::collections::BTreeMap<yeban_model::EntityId, yeban_model::EntityId> =
        std::collections::BTreeMap::new();
    for (&track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            owner.entry(placement.clip_id).or_insert(track_id);
        }
    }
    let fallback_track = project.tracks.keys().next().copied();
    let mut found: Vec<(yeban_model::EntityId, yeban_model::EntityId, u8)> =
        Vec::with_capacity(targets.len());
    for (&clip_id, entry) in &project.clip_pool {
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        if targets.len() * 8 < notes.len() {
            for &note_id in &targets {
                if let Some(note) = notes.get(&note_id) {
                    found.push((note_id, clip_id, note.velocity));
                }
            }
        } else {
            for (&note_id, note) in notes {
                if targets.contains(&note_id) {
                    found.push((note_id, clip_id, note.velocity));
                }
            }
        }
    }
    found.sort_unstable_by_key(|(note_id, _, _)| *note_id);
    let mut ops = Vec::with_capacity(found.len());
    for (note_id, clip_id, old_vel) in found {
        let Some(track_id) = owner.get(&clip_id).copied().or(fallback_track) else {
            continue;
        };
        if old_vel == default_vel {
            continue;
        }
        ops.push(yeban_model::ops::Op::ModifyNoteVelocity {
            track_id,
            clip_id,
            note_id,
            old_vel,
            new_vel: default_vel,
        });
    }
    ops
}

/// 移动手势的**草稿清零**（松手提交之后 / `Escape` / 指针离开窗口三条路径共用）。
pub(super) fn clear_note_drag(ui: &MainWindow) {
    ui.set_note_drag_active(false);
    ui.set_roll_dense_ghost_visible(false);
    ui.set_note_drag_resize(false);
    ui.set_note_drag_ulid("".into());
    ui.set_note_drag_origin_x(0.0);
    ui.set_note_drag_origin_y(0.0);
    ui.set_note_drag_preview_dx(0.0);
    ui.set_note_drag_preview_dy(0.0);
}

/// 卷帘**已绘制音符**的命中：直接读 UI 的音符模型，坐标已是宿主帧。
/// 这条快速路径避免指针按下时整份重建 `ViewState`，也天然排除未绘制的幽灵音符。
/// 与 [`ViewState::hit_test_visible`] 共用 [`crate::bridge::pick_note_hit`] 的
/// 命中规则（T-FIX-2016007），点击选中与拖拽起手不得分裂。
pub(super) fn drawn_note_hit_at(ui: &MainWindow, x: f32, y: f32) -> Option<(usize, String)> {
    use slint::Model as _;
    let positions = ui.get_note_positions();
    let widths = ui.get_note_widths();
    let ys = ui.get_note_ys();
    let ulids = ui.get_note_ulids();
    let count = positions
        .row_count()
        .min(widths.row_count())
        .min(ys.row_count())
        .min(ulids.row_count());
    // T-FIX-2020310：positions 是基准帧坐标，有效左沿须加平移偏移。
    let pan_offset = ui.get_note_pan_offset();
    let mut candidates = Vec::with_capacity(count);
    for index in 0..count {
        let left = positions.row_data(index)? + pan_offset;
        let width = widths.row_data(index)?;
        let top = ys.row_data(index)?;
        candidates.push((index, left, width, top, NOTE_HEIGHT_PX));
    }
    let hit = crate::bridge::pick_note_hit(candidates, x, y)?;
    Some((hit, ulids.row_data(hit)?.to_string()))
}

/// 密集总览位图模式下的轻量拖动幽灵：仅一个矩形覆盖层，不改基础位图/模型。
fn sync_roll_dense_ghost(ui: &MainWindow) {
    use slint::Model as _;
    if !ui.get_roll_dense_bitmap()
        || !ui.get_note_drag_active()
        || ui.get_note_drag_ulid().is_empty()
    {
        ui.set_roll_dense_ghost_visible(false);
        return;
    }
    let id = ui.get_note_drag_ulid().to_string();
    let ulids = ui.get_note_ulids();
    let mut found = None;
    for i in 0..ulids.row_count() {
        if ulids.row_data(i).is_some_and(|u| u.as_str() == id.as_str()) {
            let pos = ui.get_note_positions().row_data(i).unwrap_or(0.0);
            let width = ui.get_note_widths().row_data(i).unwrap_or(0.0);
            let y = ui.get_note_ys().row_data(i).unwrap_or(0.0);
            found = Some((pos, width, y));
            break;
        }
    }
    let Some((pos, width, y)) = found else {
        ui.set_roll_dense_ghost_visible(false);
        return;
    };
    let z = roll_y_zoom(ui);
    let x = 12.0 + pos + ui.get_note_pan_offset() + ui.get_note_drag_preview_dx();
    let gy = y * z + ui.get_note_drag_preview_dy() * z;
    ui.set_roll_dense_ghost_x(x);
    ui.set_roll_dense_ghost_y(gy);
    ui.set_roll_dense_ghost_width(width);
    ui.set_roll_dense_ghost_height(10.0 * z);
    ui.set_roll_dense_ghost_visible(true);
}

/// 指针按下：判断这一按**是不是**移动音符（工具门 + 已绘制命中），是则**接管**并记下起点。
pub(super) fn begin_note_drag(ui: &MainWindow, x: f32, y: f32) -> bool {
    let tool = some_or_return!(
        u8::try_from(ui.get_active_tool())
            .ok()
            .and_then(crate::input::Tool::from_digit),
        false
    );
    if !matches!(
        tool.drag(),
        crate::input::ToolDrag::MoveNote | crate::input::ToolDrag::ResizeDuration
    ) {
        return false;
    }
    let (x, y) = roll_painted_to_host(ui, x, y);
    let Some((index, note_id)) = drawn_note_hit_at(ui, x, y) else {
        return false;
    };
    use slint::Model as _;
    let left =
        ui.get_note_positions().row_data(index).unwrap_or_default() + ui.get_note_pan_offset();
    let width = ui.get_note_widths().row_data(index).unwrap_or_default();
    let tool_resize = matches!(tool.drag(), crate::input::ToolDrag::ResizeDuration);
    let tail_resize = note_tail_hit(x, left, width, NOTE_TAIL_RESIZE_GRAB_PX);
    ui.set_note_drag_resize(tool_resize || tail_resize);
    ui.set_note_drag_ulid(note_id.into());
    ui.set_note_drag_origin_x(x);
    ui.set_note_drag_origin_y(y);
    ui.set_note_drag_preview_dx(0.0);
    ui.set_note_drag_preview_dy(0.0);
    ui.set_note_drag_active(true);
    sync_roll_dense_ghost(ui);
    true
}

/// 拖动中的**草稿**：把位移换算成界面上的预览像素（宿主算，界面只取属性）。
pub(super) fn preview_note_drag(ui: &MainWindow, fallback_view: &ViewState, x: f32, y: f32) {
    if !ui.get_note_drag_active() || ui.get_note_drag_ulid().is_empty() {
        return;
    }
    let (x, y) = roll_painted_to_host(ui, x, y);
    let scroll = ui.get_roll_scroll_x();
    let origin = (ui.get_note_drag_origin_x(), ui.get_note_drag_origin_y());
    let Some((delta_tick, delta_pitch)) = note_move_delta_for(
        fallback_view,
        scroll,
        origin,
        (x, y),
        roll_snap_ticks_from_ui(ui),
    ) else {
        return;
    };
    let is_resize = ui.get_note_drag_resize();
    let ticks_per_pixel = roll_ticks_per_pixel(ui).max(1);
    #[allow(clippy::cast_precision_loss)]
    let dx = delta_tick as f32 / ticks_per_pixel as f32;
    #[allow(clippy::cast_precision_loss)]
    let dy = if is_resize {
        0.0
    } else {
        -(delta_pitch as f32) * crate::bridge::PITCH_LANE_HEIGHT_PX
    };
    let prev_dy = ui.get_note_drag_preview_dy();
    #[allow(clippy::cast_possible_truncation)]
    let prev_delta_pitch = (-prev_dy / crate::bridge::PITCH_LANE_HEIGHT_PX).round() as i32;
    ui.set_note_drag_preview_dx(dx);
    ui.set_note_drag_preview_dy(dy);
    sync_roll_dense_ghost(ui);
    if !is_resize && i32::from(delta_pitch) != prev_delta_pitch {
        let note_ulid = ui.get_note_drag_ulid().to_string();
        if let Some(note) = fallback_view.notes.iter().find(|n| n.id == note_ulid) {
            let preview_pitch =
                (i32::from(note.pitch) + i32::from(delta_pitch)).clamp(0, 127) as u8;
            ui.invoke_piano_key_audition_preview(
                midi_pitch_name(preview_pitch).into(),
                roll_row_for_pitch(ui, preview_pitch),
            );
        }
    }
}

/// 松手：**至多一次**原子提交（位移没跨过网格 ⇒ 一次都没有）。
pub(super) fn commit_note_drag(
    ui: &MainWindow,
    fallback_view: &ViewState,
    port: Option<&Rc<UndoPort>>,
    x: f32,
    y: f32,
) {
    if !ui.get_note_drag_active() {
        return;
    }
    let note = ui.get_note_drag_ulid().to_string();
    let origin = (ui.get_note_drag_origin_x(), ui.get_note_drag_origin_y());
    let is_resize = ui.get_note_drag_resize();
    clear_note_drag(ui);
    let (x, y) = roll_painted_to_host(ui, x, y);
    let scroll = ui.get_roll_scroll_x();
    let Some((delta_tick, delta_pitch)) = note_move_delta_for(
        fallback_view,
        scroll,
        origin,
        (x, y),
        roll_snap_ticks_from_ui(ui),
    ) else {
        return;
    };
    if is_resize {
        let port = some_or_return!(port);
        let selected = selected_note_ulids(ui);
        let snap = roll_snap_ticks_from_ui(ui);
        let Some((ops, resolves_present)) = port.with_project(|project| {
            let mut ops = note_drag_resize_ops_for(project, &note, &selected, delta_tick, snap);
            ops.extend(clip_extension_ops_for_notes(
                project, &selected, 0, delta_tick,
            ));
            let resolves_present = if ops.is_empty() && delta_tick != 0 {
                let dragged_id = note.parse::<yeban_model::EntityId>().ok();
                dragged_id
                    .and_then(|id| note_identity_for(project, id))
                    .and_then(|(clip_id, _, _)| project.clip_pool.get(&clip_id))
                    .and_then(|entry| entry.content.notes())
                    .and_then(|notes| dragged_id.and_then(|id| notes.get(&id)))
                    .is_some()
            } else {
                false
            };
            (ops, resolves_present)
        }) else {
            return;
        };
        if ops.is_empty() {
            if delta_tick != 0 {
                let reason = if resolves_present {
                    "时值调整没有生效：没有可改动的对象（已到最小时值下限）"
                } else {
                    "时值调整没有生效：没有可改动的对象（音符身份已失效，可能已被删除）"
                };
                report_roll_edit_rejected(ui, reason);
            }
            return;
        }
        let label = if ops.len() > 1 {
            "pencil: resize note durations"
        } else {
            "pencil: resize note duration"
        };
        if port.commit_ops(now_ms(), label, ops).is_err() {
            report_roll_edit_rejected(ui, "时值调整被拒：模型拒绝了这一次提交（工程未改）");
            return;
        }
        clear_own_rejection_status(ui);
        let width = slint::ComponentHandle::window(ui).size().width as f32;
        reproject_roll(ui, port, width, scroll);
        return;
    }
    if delta_tick == 0 && delta_pitch == 0 {
        return;
    }
    let port = some_or_return!(port);
    if note.is_empty() {
        return;
    }
    let selected = selected_note_ulids(ui);
    let Some(ops) = port.with_project(|project| {
        let mut ops = note_drag_move_ops_for(project, &note, &selected, delta_tick, delta_pitch);
        ops.extend(clip_extension_ops_for_notes(
            project, &selected, delta_tick, 0,
        ));
        ops
    }) else {
        return;
    };
    if ops.is_empty() {
        report_roll_edit_rejected(ui, roll_note_drag_identity_message(current_language()));
        return;
    }
    let label = if ops.len() > 1 {
        "select: move notes"
    } else {
        "select: move note"
    };
    if port.commit_ops(now_ms(), label, ops).is_err() {
        report_roll_edit_rejected(ui, roll_note_drag_bounds_message(current_language()));
        return;
    }
    clear_own_rejection_status(ui);
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    reproject_roll(ui, port, width, scroll);
}

/// `Escape` / `PointerEventKind.cancel` 的收尾：**丢弃**草稿（⛔ 不提交），预览位移清零。
pub fn cancel_note_drag(ui: &MainWindow) -> bool {
    if !ui.get_note_drag_active() {
        return false;
    }
    clear_note_drag(ui);
    true
}

/// 指针的**绘制帧** y ⇒ **车道内** y（0 = 力度车道顶沿）。
pub(super) fn velocity_lane_y(ui: &MainWindow, painted_y: f32) -> Option<f32> {
    let lane_y = painted_y - ui.get_roll_velocity_lane_top();
    lane_y.is_finite().then_some(lane_y)
}

/// 力度臂的**唯一命中口径**：`(x, y)`（**绘制帧**）落在哪一根可拖的力度柱上。
pub(super) fn velocity_bar_at(ui: &MainWindow, view: &ViewState, x: f32, y: f32) -> Option<usize> {
    let scroll = ui.get_roll_scroll_x();
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let lane_y = velocity_lane_y(ui, y)?;
    // velocity=0 的柱有最小高度标记与命中区（T-FIX-2021402），同样可抓：
    // 不得再按 velocity>0 过滤，否则从 0 向上拖永远进不了拖拽。
    view.velocity_bar_hit_test(
        scroll,
        width,
        x,
        lane_y,
        crate::bridge::VelocityLaneGeometry::roll_velocity_lane(),
    )
}

/// Where a Velocity tool drag grabbed: inside the bottom velocity lane
/// (lane-local Y) or on a note bar in the grid (painted Y). The grab Y is
/// kept so the drag delta comes from pointer displacement, preserving the
/// grab offset inside the bar instead of snapping the bar top to the pointer.
#[derive(Debug, Clone, Copy)]
pub(super) enum VelocityDragOrigin {
    Lane(f32),
    Grid(f32),
}

thread_local! {
    static VELOCITY_DRAG_ORIGIN: std::cell::Cell<Option<VelocityDragOrigin>> =
        const { std::cell::Cell::new(None) };
}

/// Unclamped velocity delta of a vertical note-grid drag (1px = 1 velocity).
/// Dragging upward (`current_y < origin_y`) increases velocity. Kept
/// unclamped so a multi-selection reaches its limits regardless of which
/// note was grabbed; each target note clamps when the delta is applied.
pub(super) fn velocity_grid_drag_delta(origin_y: f32, current_y: f32) -> i32 {
    (origin_y - current_y).round() as i32
}

/// Computes the adjusted MIDI velocity from a vertical note-grid drag.
/// Dragging upward (`current_y < origin_y`) increases velocity; clamped to `1..=127`.
pub(super) fn velocity_from_grid_drag(start_vel: u8, origin_y: f32, current_y: f32) -> u8 {
    let delta = velocity_grid_drag_delta(origin_y, current_y);
    (i32::from(start_vel) + delta).clamp(1, i32::from(yeban_model::music::MIDI_VELOCITY_MAX)) as u8
}

/// Unclamped velocity delta of a velocity-lane drag, from grab-point
/// displacement (see `VelocityLaneGeometry::velocity_drag_delta`).
pub(super) fn velocity_lane_drag_delta(grab_lane_y: f32, current_lane_y: f32) -> Option<i32> {
    crate::bridge::VelocityLaneGeometry::roll_velocity_lane()
        .velocity_drag_delta(grab_lane_y, current_lane_y)
}

/// Grabbed note's velocity during a velocity-lane drag; clamped to `0..=127`.
/// Zero displacement returns `start_vel` unchanged wherever inside the bar
/// the pointer grabbed it.
pub(super) fn velocity_from_lane_drag(start_vel: u8, grab_lane_y: f32, current_lane_y: f32) -> u8 {
    let delta = velocity_lane_drag_delta(grab_lane_y, current_lane_y).unwrap_or(0);
    (i32::from(start_vel) + delta).clamp(0, i32::from(yeban_model::music::MIDI_VELOCITY_MAX)) as u8
}

/// 力度手势的**草稿清零**（松手提交之后 / `Escape` / 指针离开窗口三条路径共用）。
pub(super) fn clear_velocity_drag(ui: &MainWindow) {
    VELOCITY_DRAG_ORIGIN.with(|cell| cell.set(None));
    ui.set_velocity_drag_active(false);
    ui.set_note_drag_ulid("".into());
    ui.set_note_drag_preview_velocity(0.0);
    ui.set_velocity_drag_origin(0);
}

/// 指针按下：判断这一按**是不是**拖力度柱（工具门 + 柱命中），是则**接管**并写下草稿起点。
pub(super) fn begin_velocity_drag(
    ui: &MainWindow,
    fallback_view: &Rc<ViewState>,
    port: Option<&Rc<UndoPort>>,
    roll_cache: &RollViewCache,
    x: f32,
    y: f32,
) -> bool {
    let tool = some_or_return!(
        u8::try_from(ui.get_active_tool())
            .ok()
            .and_then(crate::input::Tool::from_digit),
        false
    );
    if tool.drag() != crate::input::ToolDrag::AdjustVelocity {
        return false;
    }
    let view = cached_roll_view(ui, port, fallback_view, roll_cache);
    if let Some(index) = velocity_bar_at(ui, &view, x, y) {
        let note = &view.notes[index];
        let grab_lane_y = some_or_return!(velocity_lane_y(ui, y), false);
        VELOCITY_DRAG_ORIGIN.with(|cell| cell.set(Some(VelocityDragOrigin::Lane(grab_lane_y))));
        ui.set_note_drag_ulid(note.id.as_str().into());
        ui.set_note_drag_preview_velocity(note.velocity_normalized);
        ui.set_velocity_drag_origin(i32::from(note.velocity));
        ui.set_velocity_drag_active(true);
        return true;
    }
    // Also allow dragging directly on a note in the piano roll grid when Tool 4
    // (Velocity) is active (ISS-MY4EGIOY-5C7746).
    let (hx, hy) = roll_painted_to_host(ui, x, y);
    let Some((_, note_id)) = drawn_note_hit_at(ui, hx, hy) else {
        return false;
    };
    let vel = view
        .notes
        .iter()
        .find(|n| n.id.as_str() == note_id)
        .map(|n| n.velocity)
        .or_else(|| {
            port.and_then(|p| {
                p.with_project(|proj| {
                    note_id
                        .parse()
                        .ok()
                        .and_then(|id| note_identity_for(proj, id))
                        .map(|(_, _, v)| v)
                })
                .flatten()
            })
        })
        .unwrap_or(0);
    if vel == 0 {
        return false;
    }
    VELOCITY_DRAG_ORIGIN.with(|cell| cell.set(Some(VelocityDragOrigin::Grid(y))));
    ui.set_note_drag_ulid(note_id.into());
    ui.set_note_drag_preview_velocity(
        f32::from(vel) / f32::from(yeban_model::music::MIDI_VELOCITY_MAX),
    );
    ui.set_velocity_drag_origin(i32::from(vel));
    ui.set_velocity_drag_active(true);
    true
}

/// 拖动中的**草稿**：把指针 y 换算成界面上的柱高（宿主算，界面只取归一化值）。
pub(super) fn preview_velocity_drag(ui: &MainWindow, y: f32) {
    if !ui.get_velocity_drag_active() {
        return;
    }
    let start_vel = u8::try_from(ui.get_velocity_drag_origin()).unwrap_or(0);
    let velocity = match VELOCITY_DRAG_ORIGIN.with(|cell| cell.get()) {
        Some(VelocityDragOrigin::Grid(origin_y)) => velocity_from_grid_drag(start_vel, origin_y, y),
        Some(VelocityDragOrigin::Lane(grab_lane_y)) => {
            let lane_y = some_or_return!(velocity_lane_y(ui, y));
            velocity_from_lane_drag(start_vel, grab_lane_y, lane_y)
        }
        None => start_vel,
    };
    ui.set_note_drag_preview_velocity(
        f32::from(velocity) / f32::from(yeban_model::music::MIDI_VELOCITY_MAX),
    );
}

/// 松手：**至多一次**原子 `Op::ModifyNoteVelocity`（结果与按下时的力度相同 ⇒ 一次都没有）。
pub(super) fn commit_velocity_drag(ui: &MainWindow, port: Option<&Rc<UndoPort>>, _x: f32, y: f32) {
    if !ui.get_velocity_drag_active() {
        return;
    }
    let note = ui.get_note_drag_ulid().to_string();
    let start_vel = u8::try_from(ui.get_velocity_drag_origin()).unwrap_or(0);
    let selected = selected_note_ulids(ui);
    let origin = VELOCITY_DRAG_ORIGIN.with(|cell| cell.get());
    clear_velocity_drag(ui);
    // Apply the unclamped displacement delta to the whole selection: deriving
    // it from the grabbed note's clamped target would make the result depend
    // on which bar was grabbed and cap the selection short of its limits.
    let (delta, new_vel) = match origin {
        Some(VelocityDragOrigin::Grid(origin_y)) => (
            velocity_grid_drag_delta(origin_y, y),
            velocity_from_grid_drag(start_vel, origin_y, y),
        ),
        Some(VelocityDragOrigin::Lane(grab_lane_y)) => {
            let lane_y = some_or_return!(velocity_lane_y(ui, y));
            (
                some_or_return!(velocity_lane_drag_delta(grab_lane_y, lane_y)),
                velocity_from_lane_drag(start_vel, grab_lane_y, lane_y),
            )
        }
        None => (0, start_vel),
    };
    let port = some_or_return!(port);
    if note.is_empty() {
        return;
    }
    let delta = i16::try_from(delta.clamp(-1000, 1000)).unwrap_or(0);
    let Some((ops, clamps, resolves)) = port.with_project(|project| {
        let (ops, clamps) = velocity_drag_outcome_for(project, &note, &selected, delta);
        let resolves = if ops.is_empty() {
            note.parse::<yeban_model::EntityId>()
                .ok()
                .and_then(|id| note_identity_for(project, id))
        } else {
            None
        };
        (ops, clamps, resolves)
    }) else {
        return;
    };
    let clamp_disclosure = velocity_clamp_disclosure(clamps);
    if ops.is_empty() {
        // 全选区已在限值上时没有 op，但钳制确实发生了：披露钳制本身，
        // 不能只报通用的「没有变化」把相对差压缩藏起来。
        if let Some(disclosure) = clamp_disclosure {
            ui.set_roll_edit_status(disclosure.clone().into());
            report_notice(ui, &disclosure, true);
            return;
        }
        let reason = match resolves {
            Some((_, _, old_vel)) if old_vel == new_vel => {
                "力度调整没有生效：力度没有变化，没有可改动的对象"
            }
            _ => "力度调整没有生效：没有可改动的对象（音符身份已失效，可能已被删除）",
        };
        report_roll_edit_rejected(ui, reason);
        return;
    }
    if port
        .commit_ops(now_ms(), "velocity: adjust note velocity", ops)
        .is_err()
    {
        report_roll_edit_rejected(ui, "力度调整被拒：模型拒绝了这一次提交（工程未改）");
        return;
    }
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let scroll = ui.get_roll_scroll_x();
    reproject_roll(ui, port, width, scroll);
    // 批量钳制不得静默压缩相对差：状态栏 + toast 响亮披露受影响音数与限值；
    // 未钳制时维持原有「成功清掉自己旧拒绝文案」行为，不误报。
    if let Some(disclosure) = clamp_disclosure {
        ui.set_roll_edit_status(disclosure.clone().into());
        report_notice(ui, &disclosure, true);
    } else {
        clear_own_rejection_status(ui);
    }
}

/// `Escape` / `PointerEventKind.cancel` 的收尾：**丢弃**力度草稿（⛔ 不提交）。
pub fn cancel_velocity_drag(ui: &MainWindow) -> bool {
    if !ui.get_velocity_drag_active() {
        return false;
    }
    clear_velocity_drag(ui);
    true
}

/// 一次剪刀/橡皮拖拽里被扫到的一颗音符（**屏幕几何 + 工程 tick 跨度**）。
#[derive(Debug, Clone)]
pub(super) struct RollSweepHit {
    pub(super) ulid: String,
    pub(super) left: f32,
    pub(super) right: f32,
    pub(super) start_tick: u64,
    pub(super) end_tick: u64,
}

/// 线段与轴对齐矩形是否相交（Liang–Barsky，含边界）。
pub(super) fn segment_intersects_rect(
    start: (f32, f32),
    end: (f32, f32),
    rect: (f32, f32, f32, f32),
) -> bool {
    let (x0, y0) = start;
    let (x1, y1) = end;
    let (min_x, min_y, max_x, max_y) = rect;
    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
        return false;
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let p = [-dx, dx, -dy, dy];
    let q = [x0 - min_x, max_x - x0, y0 - min_y, max_y - y0];
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;
    for i in 0..4 {
        if p[i] == 0.0 {
            if q[i] < 0.0 {
                return false;
            }
        } else {
            let r = q[i] / p[i];
            if p[i] < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

/// 拖拽路径（起点→终点）扫到的**当前可见**音符。
pub(super) fn roll_sweep_hits(
    ui: &MainWindow,
    view: &ViewState,
    start: (f32, f32),
    end: (f32, f32),
) -> Vec<RollSweepHit> {
    let scroll = ui.get_roll_scroll_x();
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let scope = roll_scope(ui, view);
    let pitch_range = roll_visible_pitch_window(ui);
    let visible = view.visible_notes_scoped(scroll, width, scope, Some(pitch_range));
    let mut hits = Vec::new();
    for index in 0..visible.ulids.len() {
        let left = visible.positions[index];
        let right = left + visible.widths[index].max(1.0);
        let top = visible.ys[index];
        let bottom = top + NOTE_HEIGHT_PX;
        if !segment_intersects_rect(start, end, (left, top, right, bottom)) {
            continue;
        }
        let Some(note) = view
            .notes
            .iter()
            .find(|note| note.id == visible.ulids[index])
        else {
            continue;
        };
        let end_tick = some_or_continue!(note.start_tick.checked_add(note.duration_ticks));
        hits.push(RollSweepHit {
            ulid: note.id.as_str().to_owned(),
            left,
            right,
            start_tick: note.start_tick,
            end_tick,
        });
    }
    hits
}

/// 剪刀拖拽对一颗被扫到的音符取**切点 tick**。
///
/// `snap_ticks` 为调用方传来的当前吸附网格（与单击切分同一
/// [`roll_snap_ticks_from_ui`] 读点）：吸附开时按当前网格切，吸附关时为 0、
/// 即原始 tick；边界夹紧步长取 `snap_ticks.max(1)`（吸附关时 1 tick，
/// 保持扫切既有“边界向内挪一档”规则）。
pub(super) fn knife_split_tick_for(
    view: &ViewState,
    scroll: f32,
    start: (f32, f32),
    end: (f32, f32),
    hit: &RollSweepHit,
    snap_ticks: u64,
) -> Option<u64> {
    let cut_x = if end.0 > hit.left + 0.5 && end.0 < hit.right - 0.5 {
        end.0
    } else {
        let lo = start.0.min(end.0).max(hit.left);
        let hi = start.0.max(end.0).min(hit.right);
        if hi <= lo {
            return None;
        }
        (lo + hi) / 2.0
    };
    if !cut_x.is_finite() {
        return None;
    }
    let step = snap_ticks.max(1);
    let mut tick = view.snapped_tick_at(scroll, cut_x, snap_ticks);
    if tick <= hit.start_tick {
        tick = hit.start_tick.saturating_add(step);
    }
    if tick >= hit.end_tick {
        tick = hit.end_tick.saturating_sub(step);
    }
    (tick > hit.start_tick && tick < hit.end_tick).then_some(tick)
}

#[cfg(test)]
mod knife_split_tick_for_tests {
    use super::{RollSweepHit, ViewState, knife_split_tick_for};

    /// 1 tick / 逻辑像素的投影：横坐标 px 与 tick 一一对应。
    fn view_one_tick_per_pixel() -> ViewState {
        ViewState::from_project_with_zoom(&yeban_model::YebanProjectV1::default(), 1)
            .expect("空工程必须能投影")
    }

    fn hit(start_tick: u64, end_tick: u64) -> RollSweepHit {
        RollSweepHit {
            ulid: "test-note".to_string(),
            left: start_tick as f32,
            right: end_tick as f32,
            start_tick,
            end_tick,
        }
    }

    /// T-FIX-2016262 F8：吸附开 + 非默认网格（1/8 = 480）时扫切粒度等于该网格。
    #[test]
    fn snap_on_non_default_grid_sweep_uses_current_grid() {
        let view = view_one_tick_per_pixel();
        let hit = hit(0, 1920);
        // x=600：480 网格吸附到 480；固定 240 会给出 720。
        assert_eq!(
            knife_split_tick_for(&view, 0.0, (0.0, 0.0), (600.0, 0.0), &hit, 480),
            Some(480)
        );
    }

    /// T-FIX-2016262 F8：吸附关时扫切取原始 tick，与单击切分同语义。
    #[test]
    fn snap_off_sweep_uses_raw_tick_like_click_split() {
        let view = view_one_tick_per_pixel();
        let hit = hit(0, 1920);
        // x=601：不吸附，原始 tick；固定 240 会给出 720。
        assert_eq!(
            knife_split_tick_for(&view, 0.0, (0.0, 0.0), (601.0, 0.0), &hit, 0),
            Some(601)
        );
        assert_eq!(
            knife_split_tick_for(&view, 0.0, (0.0, 0.0), (600.0, 0.0), &hit, 0),
            Some(600)
        );
    }

    /// T-FIX-2016262 F8：默认网格（1/16 = 240）时行为不变。
    #[test]
    fn default_grid_sweep_behavior_unchanged() {
        let view = view_one_tick_per_pixel();
        let hit = hit(0, 1920);
        assert_eq!(
            knife_split_tick_for(&view, 0.0, (0.0, 0.0), (600.0, 0.0), &hit, 240),
            Some(720)
        );
    }

    /// T-FIX-2016262 F8：吸附开、非默认网格时边界夹紧按当前网格。
    #[test]
    fn snap_on_non_default_grid_clamps_by_current_grid() {
        let view = view_one_tick_per_pixel();
        let hit = hit(0, 960);
        // x=950：480 网格吸附到 960（≥ end），按当前网格退回 end-480=480；
        // 固定 240 会给出 end-240=720。
        assert_eq!(
            knife_split_tick_for(&view, 0.0, (0.0, 0.0), (950.0, 0.0), &hit, 480),
            Some(480)
        );
    }

    /// T-FIX-2016262 F8：吸附关时边界夹紧步长为 1 tick（扫切既有规则的最小步长）。
    #[test]
    fn snap_off_boundary_clamps_by_one_tick() {
        let view = view_one_tick_per_pixel();
        let hit = hit(0, 960);
        // x=0.6：原始 tick 0 落在起点，挪入 1 tick；固定 240 会给出 240。
        assert_eq!(
            knife_split_tick_for(&view, 0.0, (0.0, 0.0), (0.6, 0.0), &hit, 0),
            Some(1)
        );
    }
}

/// 剪刀/橡皮擦的**按下接管**：工具门 + 有可投影工程。
pub(super) fn begin_sweep_drag(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    x: f32,
    y: f32,
) -> bool {
    let port = some_or_return!(port, false);
    if !port.has_project() {
        return false;
    }
    let tool = some_or_return!(
        u8::try_from(ui.get_active_tool())
            .ok()
            .and_then(crate::input::Tool::from_digit),
        false
    );
    if !matches!(
        tool.drag(),
        crate::input::ToolDrag::SliceAcross | crate::input::ToolDrag::EraseSweep
    ) {
        return false;
    }
    if !port
        .with_project(|project| crate::bridge::bar_length_ticks(project.time_signature).is_ok())
        .unwrap_or(false)
    {
        return false;
    }
    let (x, y) = roll_painted_to_host(ui, x, y);
    ui.set_note_drag_ulid("".into());
    ui.set_note_drag_origin_x(x);
    ui.set_note_drag_origin_y(y);
    ui.set_note_drag_preview_dx(0.0);
    ui.set_note_drag_preview_dy(0.0);
    ui.set_note_drag_active(true);
    true
}

/// 清空音符选区（剪刀/橡皮提交后原文身份已不存在；不清会把幽灵 id 留给下一次 Delete）。
pub(super) fn clear_note_selection(ui: &MainWindow) {
    ui.set_selected_note_count(0);
    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(Vec::<
        SharedString,
    >::new())));
    ui.set_note_selected(slint::ModelRc::new(slint::VecModel::from(
        Vec::<bool>::new(),
    )));
    super::refresh_roll_dense_bitmap(ui);
}

/// 剪刀/橡皮拖拽松手：**至多一次**批提交。
pub(super) fn commit_sweep_drag(ui: &MainWindow, port: Option<&Rc<UndoPort>>, x: f32, y: f32) {
    if !ui.get_note_drag_active() || !ui.get_note_drag_ulid().is_empty() {
        return;
    }
    let Some(tool) = u8::try_from(ui.get_active_tool())
        .ok()
        .and_then(crate::input::Tool::from_digit)
    else {
        clear_note_drag(ui);
        return;
    };
    if !matches!(
        tool.drag(),
        crate::input::ToolDrag::SliceAcross | crate::input::ToolDrag::EraseSweep
    ) {
        return;
    }
    let start = (ui.get_note_drag_origin_x(), ui.get_note_drag_origin_y());
    let end = roll_painted_to_host(ui, x, y);
    clear_note_drag(ui);
    let Some(port) = port else {
        let reason = "剪刀/橡皮拖拽被拒：没有撤销端口，工程未改动";
        ui.set_roll_edit_status(reason.into());
        update_toast(ui, reason);
        return;
    };
    let scroll = ui.get_roll_scroll_x();
    let tpp = roll_ticks_per_pixel(ui);
    let is_knife = tool.drag() == crate::input::ToolDrag::SliceAcross;
    let Some(planned) = port.with_project(|project| {
        let fresh = ok_or_return!(
            ViewState::from_project_with_zoom(project, tpp),
            Err("剪刀/橡皮拖拽被拒：工程投影失败")
        );
        let view = &fresh;
        let hits = roll_sweep_hits(ui, view, start, end);
        if hits.is_empty() {
            return Err(if is_knife {
                "剪刀拖拽：没有扫到可切分的音符（工程未改动）"
            } else {
                "橡皮擦拖拽：没有扫到可删除的音符（工程未改动）"
            });
        }
        let (ops, label, success) = if is_knife {
            let mut ops = Vec::new();
            for hit in &hits {
                let split_tick = some_or_continue!(knife_split_tick_for(
                    view,
                    scroll,
                    start,
                    end,
                    hit,
                    roll_snap_ticks_from_ui(ui)
                ));
                ops.extend(split_ops_for(project, &hit.ulid, split_tick));
            }
            let label = if ops.len() > 3 {
                "knife: split notes across drag"
            } else {
                "knife: split note across drag"
            };
            let success = format!("剪刀：已切分 {} 个音符", ops.len() / 3);
            (ops, label, success)
        } else {
            let ids: Vec<String> = hits.iter().map(|hit| hit.ulid.clone()).collect();
            let ops = delete_ops_for(project, &ids);
            let deleted = ops.len();
            (
                ops,
                "eraser: sweep delete notes",
                format!("橡皮擦：已删除 {deleted} 个音符"),
            )
        };
        Ok((hits, ops, label, success))
    }) else {
        let reason = "剪刀/橡皮拖拽被拒：当前没有可编辑工程";
        ui.set_roll_edit_status(reason.into());
        update_toast(ui, reason);
        return;
    };
    let (hits, ops, label, success) = match planned {
        Ok(v) => v,
        Err(reason) => {
            ui.set_roll_edit_status(reason.into());
            update_toast(ui, reason);
            return;
        }
    };
    if ops.is_empty() {
        let reason = if is_knife {
            format!(
                "剪刀拖拽：扫到 {} 个音符，但没有严格落在音符内部的切点（音符太短或切点压边界，工程未改动）",
                hits.len()
            )
        } else {
            "橡皮擦拖拽：扫到音符但身份已失效（工程未改动）".to_owned()
        };
        ui.set_roll_edit_status(reason.clone().into());
        update_toast(ui, reason);
        return;
    }
    let op_count = ops.len();
    if port.commit_ops(now_ms(), label, ops).is_err() {
        let reason = if is_knife {
            "剪刀拖拽切分被拒：模型拒绝（前沿工程已变，未重试）"
        } else {
            "橡皮擦拖拽删除被拒：模型拒绝（前沿工程已变，未重试）"
        };
        ui.set_roll_edit_status(reason.into());
        update_toast(ui, reason);
        return;
    }
    clear_note_selection(ui);
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    reproject_roll(ui, port, width, scroll);
    let reason = if is_knife {
        success
    } else {
        format!("橡皮擦：已删除 {op_count} 个音符")
    };
    ui.set_roll_edit_status(reason.clone().into());
    update_toast(ui, reason);
}

/// `[UI-NOTE-003]` 卷帘拖拽四条回调的接线（本文件是唯一实现，**两条臂共用**）。
pub(super) fn install_roll_note_drag(
    ui: &MainWindow,
    fallback_view: Rc<ViewState>,
    port: Option<Rc<UndoPort>>,
    roll_cache: RollViewCache,
) {
    let weak = ui.as_weak();
    ui.on_note_drag_grab({
        let weak = weak.clone();
        let view = Rc::clone(&fallback_view);
        let port = port.clone();
        let roll_cache = Rc::clone(&roll_cache);
        move |x, y, lane_top| {
            let ui = upgrade_ui!(weak, false);
            ui.set_roll_velocity_lane_top(lane_top);
            begin_note_drag(&ui, x, y)
                || begin_velocity_drag(&ui, &view, port.as_ref(), &roll_cache, x, y)
                || begin_sweep_drag(&ui, port.as_ref(), x, y)
        }
    });
    ui.on_note_drag_move({
        let weak = weak.clone();
        let view = Rc::clone(&fallback_view);
        move |x, y| {
            let ui = upgrade_ui!(weak);
            preview_note_drag(&ui, &view, x, y);
            preview_velocity_drag(&ui, y);
        }
    });
    ui.on_note_drag_release({
        let weak = weak.clone();
        let view = Rc::clone(&fallback_view);
        let port = port.clone();
        move |x, y| {
            let ui = upgrade_ui!(weak);
            commit_sweep_drag(&ui, port.as_ref(), x, y);
            commit_note_drag(&ui, &view, port.as_ref(), x, y);
            commit_velocity_drag(&ui, port.as_ref(), x, y);
        }
    });
    on_ui!(ui, on_note_drag_cancel, weak, move || {
        let ui = upgrade_ui!(weak);
        cancel_note_drag(&ui);
        cancel_velocity_drag(&ui);
    });
}

/// 剪辑拖动的原始像素位移 ⇒ 未钳位 tick 增量（纯函数）。
#[must_use]
pub(super) fn clip_drag_raw_delta_ticks(delta_px: f32, ticks_per_pixel: u64) -> i64 {
    if !delta_px.is_finite() {
        return 0;
    }
    let ticks_per_pixel = ticks_per_pixel.max(1);
    #[allow(clippy::cast_precision_loss)]
    let scaled = f64::from(delta_px) * ticks_per_pixel as f64;
    #[allow(clippy::cast_possible_truncation)]
    {
        scaled.round() as i64
    }
}

/// 同轨摆放区间重叠的唯一判定（半开区间 `[start, end)`）：选中摆放提示与拖拽落点守卫共用。
#[must_use]
pub(super) fn clip_overlap_interval(
    a_start: u64,
    a_duration: u64,
    b_start: u64,
    b_duration: u64,
) -> Option<(u64, u64)> {
    let start = a_start.max(b_start);
    let end = a_start
        .saturating_add(a_duration)
        .min(b_start.saturating_add(b_duration));
    (start < end).then_some((start, end))
}

/// 剪辑拖动的**目标起点**（纯函数）：像素位移 ⇒ 按给定网格吸附后的起点 tick。
#[must_use]
pub fn clip_drag_target_tick_with_grid(
    start_tick: u64,
    delta_px: f32,
    ticks_per_pixel: u64,
    grid_ticks: u64,
) -> u64 {
    if !delta_px.is_finite() {
        return start_tick;
    }
    let delta_ticks = clip_drag_raw_delta_ticks(delta_px, ticks_per_pixel);
    let target = (i128::from(start_tick) + i128::from(delta_ticks)).max(0);
    let target = u64::try_from(target).unwrap_or(u64::MAX);
    crate::bridge::snap_tick(target, grid_ticks)
}

/// 旧入口（固定 1/16 网格）保留给既有判据 / 非 UI 调用方；生产剪辑拖动改走
#[must_use]
pub fn clip_drag_target_tick(start_tick: u64, delta_px: f32, ticks_per_pixel: u64) -> u64 {
    clip_drag_target_tick_with_grid(start_tick, delta_px, ticks_per_pixel, ROLL_SNAP_GRID_TICKS)
}

/// 编排层当前吸附网格（唯一读点）：关闭吸附 ⇒ `0`（自由拖动）；
#[must_use]
pub fn arr_snap_ticks_from_ui(ui: &MainWindow) -> u64 {
    roll_snap_ticks_for(
        roll_grid_ticks_for(ui.get_arr_grid_note(), None),
        ui.get_arr_snap_enabled(),
    )
}

/// 剪辑拖动的**预览位移**（纯函数）：吸附后的起点差换算回逻辑像素（界面直接乘 `1px`）。
#[must_use]
pub fn clip_drag_preview_dx_px(start_tick: u64, target_tick: u64, ticks_per_pixel: u64) -> f32 {
    let ticks_per_pixel = ticks_per_pixel.max(1);
    #[allow(clippy::cast_precision_loss)]
    let start = start_tick as f64;
    #[allow(clippy::cast_precision_loss)]
    let target = target_tick as f64;
    #[allow(clippy::cast_precision_loss)]
    let scale = ticks_per_pixel as f64;
    #[allow(clippy::cast_possible_truncation)]
    let px = ((target - start) / scale) as f32;
    px
}

/// 摆放身份 ⇒ `(track_id, placement_id, 摆放本身)`（**唯一**的身份解析）。
pub(super) fn clip_placement_for<'p>(
    project: &'p yeban_model::YebanProjectV1,
    placement_ulid: &str,
) -> Option<(EntityId, EntityId, &'p yeban_model::project::ClipPlacement)> {
    let placement_id = placement_ulid.parse::<EntityId>().ok()?;
    project.tracks.iter().find_map(|(track_id, track)| {
        track
            .clips
            .get(&placement_id)
            .map(|placement| (*track_id, placement_id, placement))
    })
}

/// 选中片段 → 检查器「片段级」组文案（名字 / 所属轨 / 起始小节 / 长度）。
#[must_use]
pub(super) fn region_card_text(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
) -> Option<(String, String)> {
    let (track_id, _placement_id, placement) = clip_placement_for(project, placement_ulid)?;
    let grid = crate::bridge::TimecodeGrid::from_time_signature(
        project.time_signature.numerator,
        project.time_signature.denominator,
    )?;
    let track_name = project.tracks.get(&track_id)?.name.trim();
    if track_name.is_empty() {
        return None;
    }
    let name = project
        .clip_pool
        .get(&placement.clip_id)
        .map(|entry| entry.name.clone())
        .unwrap_or_default();
    let start_bar = placement.start_tick / grid.ticks_per_bar() + 1;
    let len_beats = placement.duration_ticks as f32 / grid.ticks_per_beat() as f32;
    Some((
        name,
        format!("{track_name} · 第 {start_bar} 小节 · {len_beats:.1} 拍"),
    ))
}

/// 多选（`region-count > 1`）时的片段卡文案：**只说数量，不冒充归属**。
#[must_use]
pub(super) fn region_card_multi_text(count: usize, lang: crate::cli::Language) -> (String, String) {
    // T-FIX-2016563 / 裁决3527 F-04：多选摘要原先硬编码中文，改走九语词表。
    let title = crate::l9!(lang;
        "多选".to_string();
        "Multiple selection".to_string();
        "Sélection multiple".to_string();
        "Selección múltiple".to_string();
        "Seleção múltipla".to_string();
        "複数選択".to_string();
        "다중 선택".to_string();
        "Множественный выбор".to_string();
        "Mehrfachauswahl".to_string());
    let detail = crate::l9!(lang;
        format!("已选 {count} 个片段 · 逐条轨名与位置见编曲区");
        format!("{count} clips selected · track names and positions are listed in the arrangement");
        format!("{count} clips sélectionnés · noms de pistes et positions dans l'arrangement");
        format!("{count} fragmentos seleccionados · nombres de pista y posiciones en el arreglo");
        format!("{count} clipes selecionados · nomes de trilha e posições no arranjo");
        format!("{count} 個のクリップを選択中 · 各トラック名と位置はアレンジ画面を参照");
        format!("클립 {count}개 선택됨 · 트랙 이름과 위치는 편곡 화면 참조");
        format!("Выбрано фрагментов: {count} · имена дорожек и позиции — в аранжировке");
        format!("{count} Clips ausgewählt · Spurnamen und Positionen im Arrangement"));
    (title, detail)
}

/// 选中音频片段的弹性参数投影（T-FIX-2005297）。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RegionAudioTransformView {
    /// 是否是音频片段（MIDI / 找不到 ⇒ false，整块参数入口不出现）。
    pub(super) available: bool,
    /// 拉伸比标签（`1.00×`）。
    pub(super) stretch_label: String,
    /// 音高标签（中文 `+0 音分`；单位走词表 `tr!("音分")` 翻译，T-FIX-2016496）。
    pub(super) pitch_label: String,
}

/// 投影选中片段的 `(stretch_ratio, pitch_shift_cents)`；非音频/失效 ⇒ 不可用。
pub(super) fn region_audio_transform_view(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
) -> RegionAudioTransformView {
    let unavailable = RegionAudioTransformView {
        available: false,
        stretch_label: String::new(),
        pitch_label: String::new(),
    };
    let Some((_track_id, _placement_id, placement)) = clip_placement_for(project, placement_ulid)
    else {
        return unavailable;
    };
    let entry = some_or_return!(project.clip_pool.get(&placement.clip_id), unavailable);
    let transform = some_or_return!(entry.content.audio_transform(), unavailable);
    RegionAudioTransformView {
        available: true,
        stretch_label: format!("{:.2}×", transform.stretch_ratio),
        pitch_label: format!("{:+.0} {}", transform.pitch_shift_cents, crate::tr!("音分")),
    }
}

/// 片段淡值投影（T-FIX-2002201）：给检查器片段卡一个**显式 fade**读数，
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RegionFadeView {
    /// 只有音频片段才有可渲染的淡入淡出（MIDI 上不摆假开关）。
    pub(super) available: bool,
    pub(super) fade_in_ticks: Option<u64>,
    pub(super) fade_out_ticks: Option<u64>,
    pub(super) hard_overlap: bool,
    pub(super) hint: String,
}

/// 纯函数：选中摆放 ⇒ 片段卡 fade 读数与重叠提示。
#[must_use]
pub(super) fn region_fade_view(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
) -> RegionFadeView {
    let empty = RegionFadeView {
        available: false,
        fade_in_ticks: None,
        fade_out_ticks: None,
        hard_overlap: false,
        hint: String::new(),
    };
    let Some((track_id, _placement_id, placement)) = clip_placement_for(project, placement_ulid)
    else {
        return empty;
    };
    let entry = some_or_return!(project.clip_pool.get(&placement.clip_id), empty);
    if !matches!(
        entry.content,
        yeban_model::project::ClipContent::Audio { .. }
    ) {
        return empty;
    }
    let track = some_or_return!(project.tracks.get(&track_id), empty);
    // T-FIX-2019924（审计 R1805-2 F1）：显式门与重叠候选必须与淡窗规划器
    // 同口径——三条渲染路径都先排除静音摆放、只规划音频摆放；唯一显式淡
    // 落在静音或 MIDI 摆放时不得称「自动交叉淡化已启用」，与 MIDI 片段
    // 重叠也不报交叉淡化。
    let audible_audio = |candidate: &yeban_model::project::ClipPlacement| {
        project.placement_is_audible(candidate)
            && project
                .clip_pool
                .get(&candidate.clip_id)
                .is_some_and(|other| {
                    matches!(
                        other.content,
                        yeban_model::project::ClipContent::Audio { .. }
                    )
                })
    };
    // 包含式重叠（内层整段落在外层内且先结束）被规划器跳过、内层结束处
    // 硬切：复用 clip_fade_containment_notices 单定义判定，检查器提示改
    // 硬切口径并给出 duck 建议，不称已启用。
    if let Some(notice) = clip_fade_containment_notices(project, Some(track_id))
        .into_iter()
        .find(|notice| {
            notice.inner_placement_id == placement.id || notice.outer_placement_id == placement.id
        })
    {
        return RegionFadeView {
            available: true,
            fade_in_ticks: placement.fade_in_ticks,
            fade_out_ticks: placement.fade_out_ticks,
            hard_overlap: true,
            hint: notice.display(),
        };
    }
    let track_has_explicit_fade = track.clips.values().any(|candidate| {
        audible_audio(candidate)
            && (candidate.fade_in_ticks.is_some() || candidate.fade_out_ticks.is_some())
    });
    let overlap = track
        .clips
        .values()
        .filter(|candidate| candidate.id != placement.id && audible_audio(candidate))
        .find_map(|candidate| {
            clip_overlap_interval(
                placement.start_tick,
                placement.duration_ticks,
                candidate.start_tick,
                candidate.duration_ticks,
            )
            .map(|(start, end)| (candidate, start, end))
        });
    let (hard_overlap, hint) = match overlap {
        Some((candidate, start, end)) => {
            let name = project
                .clip_pool
                .get(&candidate.clip_id)
                .map(|other| other.name.clone())
                .unwrap_or_default();
            if track_has_explicit_fade {
                (
                    false,
                    crate::trf!(
                        "与「{}」重叠 {}–{} tick：自动交叉淡化已启用",
                        name,
                        start,
                        end
                    ),
                )
            } else {
                (
                    true,
                    crate::trf!(
                        "与「{}」重叠 {}–{} tick：当前为硬叠加（轨道上还没有显式 fade）",
                        name,
                        start,
                        end
                    ),
                )
            }
        }
        None => (false, String::new()),
    };
    RegionFadeView {
        available: true,
        fade_in_ticks: placement.fade_in_ticks,
        fade_out_ticks: placement.fade_out_ticks,
        hard_overlap,
        hint,
    }
}

/// 淡值读数：`None` 显示“无”，`Some(n)` 显示 `n tick`（⛔ 不把 0 当无）。
#[must_use]
pub(super) fn region_fade_label(ticks: Option<u64>) -> String {
    ticks.map_or_else(|| "无".to_owned(), |value| format!("{value} tick"))
}

/// 片段循环区间的只读投影（T-FIX-2004312）：给检查器一个**真实**的开关与区间读数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RegionLoopView {
    pub(super) available: bool,
    pub(super) enabled: bool,
    pub(super) state_label: String,
    pub(super) start_label: String,
    pub(super) end_label: String,
}

/// 纯函数：选中摆放 ⇒ 片段卡循环读数。
#[must_use]
pub(super) fn region_loop_view(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
) -> RegionLoopView {
    let empty = RegionLoopView {
        available: false,
        enabled: false,
        state_label: String::new(),
        start_label: String::new(),
        end_label: String::new(),
    };
    let Some((_track_id, _placement_id, placement)) = clip_placement_for(project, placement_ulid)
    else {
        return empty;
    };
    let config = placement.loop_config;
    let has_range =
        config.start_tick < config.end_tick && config.end_tick <= placement.duration_ticks;
    let has_invalid_range = !has_range && (config.start_tick != 0 || config.end_tick != 0);
    let state_label = if config.enabled {
        if has_range {
            format!("开启 · {}–{} tick", config.start_tick, config.end_tick)
        } else {
            "开启 · 区间非法".to_owned()
        }
    } else if has_range {
        format!("关闭 · 区间 {}–{} tick", config.start_tick, config.end_tick)
    } else if has_invalid_range {
        "关闭 · 区间非法".to_owned()
    } else {
        "关闭 · 无区间".to_owned()
    };
    RegionLoopView {
        available: true,
        enabled: config.enabled,
        state_label,
        start_label: format!("{} tick", config.start_tick),
        end_label: format!("{} tick", config.end_tick),
    }
}

/// GUI「循环开/关」⇒ [`ClipLoopEdit`]：只读现有 `enabled`，不猜区间。
pub(super) fn gui_clip_loop_toggle_edit(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
) -> Result<ClipLoopEdit, String> {
    let (_track_id, _placement_id, placement) = clip_placement_for(project, placement_ulid)
        .ok_or_else(|| format!("片段 `{placement_ulid}` 不存在"))?;
    Ok(if placement.loop_config.enabled {
        ClipLoopEdit::Off
    } else {
        ClipLoopEdit::On
    })
}

/// GUI「前一半」⇒ Range(0, duration/2)：4 小节片段在 4/4 下正好两小节。
pub(super) fn gui_clip_loop_half_edit(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
) -> Result<ClipLoopEdit, String> {
    let (_track_id, _placement_id, placement) = clip_placement_for(project, placement_ulid)
        .ok_or_else(|| format!("片段 `{placement_ulid}` 不存在"))?;
    let end_tick = placement.duration_ticks / 2;
    if end_tick == 0 {
        return Err(format!(
            "片段 `{placement_ulid}` 时值 {} tick 太短，前一半为 0 tick，无法设置循环区间",
            placement.duration_ticks
        ));
    }
    Ok(ClipLoopEdit::Range {
        start_tick: 0,
        end_tick,
    })
}

/// GUI 起/终点步进 ⇒ Range：越界（减到 0 以下）显式 Err，⛔ 不 saturating 钳位。
pub(super) fn gui_clip_loop_step_edit(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
    edge: &str,
    delta_ticks: i64,
) -> Result<ClipLoopEdit, String> {
    let (_track_id, _placement_id, placement) = clip_placement_for(project, placement_ulid)
        .ok_or_else(|| format!("片段 `{placement_ulid}` 不存在"))?;
    let config = placement.loop_config;
    let (side, current) = match edge {
        "start" => ("起点", config.start_tick),
        "end" => ("终点", config.end_tick),
        other => {
            return Err(format!("循环步进：未知端点 `{other}`（只认 start/end）"));
        }
    };
    let requested = if delta_ticks < 0 {
        current
            .checked_sub(delta_ticks.unsigned_abs())
            .ok_or_else(|| format!("片段 `{placement_ulid}` 的循环{side}不能小于 0 tick"))?
    } else {
        current
            .checked_add(u64::try_from(delta_ticks).unwrap_or(u64::MAX))
            .ok_or_else(|| format!("片段 `{placement_ulid}` 的循环{side}溢出"))?
    };
    let (start_tick, end_tick) = if edge == "start" {
        (requested, config.end_tick)
    } else {
        (config.start_tick, requested)
    };
    Ok(ClipLoopEdit::Range {
        start_tick,
        end_tick,
    })
}

/// GUI 循环编辑的统一提交口：只走 [`clip_loop_ops_for_many`] 这一个 op 构造点。
pub(super) fn apply_gui_clip_loop_edit(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    placement_ulid: &str,
    edit: ClipLoopEdit,
    action: &str,
) {
    let Some(ops_res) = port.with_project(|project| {
        clip_loop_ops_for_many(project, &[placement_ulid.to_owned()], edit)
    }) else {
        report_notice(ui, &format!("{action}没有生效：没有打开工程"), true);
        return;
    };
    let ops = match ops_res {
        Ok(ops) => ops,
        Err(reason) => {
            eprintln!("[yeban-app] {action}被拒绝：{reason}");
            report_notice(ui, &format!("{action}没有生效：{reason}"), true);
            refresh_undo_window(ui, port, true);
            return;
        }
    };
    if !ops.is_empty() && port.commit_ops(now_ms(), action, ops).is_err() {
        report_rejected(ui, action);
    }
    refresh_undo_window(ui, port, true);
}

/// 检查器片段卡循环区间的宿主接线（T-FIX-2004312）：开关 / 前一半 / 起终步进。
pub fn wire_clip_loop(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_clip_loop_toggle, weak, port, move || {
        let ui = upgrade_ui!(weak);
        if !port.has_project() {
            report_notice(&ui, "循环开关没有生效：没有打开工程", true);
            return;
        }
        if ui.get_region_count() > 1 {
            report_notice(&ui, "请选择一个片段编辑循环区间", true);
            return;
        }
        let selected = ui.get_selected_clip_ulid().to_string();
        let Some(edit_res) =
            port.with_project(|project| gui_clip_loop_toggle_edit(project, selected.as_str()))
        else {
            report_notice(&ui, "循环开关没有生效：没有打开工程", true);
            return;
        };
        let edit = match edit_res {
            Ok(edit) => edit,
            Err(reason) => {
                eprintln!("[yeban-app] 循环开关被拒绝：{reason}");
                report_notice(&ui, &format!("循环开关没有生效：{reason}"), true);
                return;
            }
        };
        apply_gui_clip_loop_edit(&ui, &port, selected.as_str(), edit, "循环开关");
    });
    on_ui!(ui, on_clip_loop_half, weak, port, move || {
        let ui = upgrade_ui!(weak);
        if !port.has_project() {
            report_notice(&ui, "循环前一半没有生效：没有打开工程", true);
            return;
        }
        if ui.get_region_count() > 1 {
            report_notice(&ui, "请选择一个片段编辑循环区间", true);
            return;
        }
        let selected = ui.get_selected_clip_ulid().to_string();
        let Some(edit_res) =
            port.with_project(|project| gui_clip_loop_half_edit(project, selected.as_str()))
        else {
            report_notice(&ui, "循环前一半没有生效：没有打开工程", true);
            return;
        };
        let edit = match edit_res {
            Ok(edit) => edit,
            Err(reason) => {
                eprintln!("[yeban-app] 循环前一半被拒绝：{reason}");
                report_notice(&ui, &format!("循环前一半没有生效：{reason}"), true);
                return;
            }
        };
        apply_gui_clip_loop_edit(&ui, &port, selected.as_str(), edit, "设置循环前一半");
    });
    on_ui!(
        ui,
        on_clip_loop_step,
        weak,
        port,
        move |edge: SharedString, delta_ticks: i32| {
            let ui = upgrade_ui!(weak);
            if !port.has_project() {
                report_notice(&ui, "循环步进没有生效：没有打开工程", true);
                return;
            }
            if ui.get_region_count() > 1 {
                report_notice(&ui, "请选择一个片段编辑循环区间", true);
                return;
            }
            let selected = ui.get_selected_clip_ulid().to_string();
            let Some(edit_res) = port.with_project(|project| {
                gui_clip_loop_step_edit(
                    project,
                    selected.as_str(),
                    edge.as_str(),
                    i64::from(delta_ticks),
                )
            }) else {
                report_notice(&ui, "循环步进没有生效：没有打开工程", true);
                return;
            };
            let edit = match edit_res {
                Ok(edit) => edit,
                Err(reason) => {
                    eprintln!("[yeban-app] 循环步进被拒绝：{reason}");
                    report_notice(&ui, &format!("循环步进没有生效：{reason}"), true);
                    return;
                }
            };
            apply_gui_clip_loop_edit(&ui, &port, selected.as_str(), edit, "循环步进");
        }
    );
}

/// 把选中片段投影到检查器「片段级」组（名字 / 起始小节 / 长度）。
pub(super) fn apply_region_card(
    ui: &MainWindow,
    text: Option<(String, String)>,
    fade: RegionFadeView,
    loop_view: RegionLoopView,
    transform_view: RegionAudioTransformView,
) {
    let Some((title, detail)) = text else {
        clear_region_card(ui);
        return;
    };
    ui.set_region_title(title.into());
    ui.set_region_detail(detail.into());
    ui.set_region_count(1);
    ui.set_has_region(true);
    ui.set_region_fade_available(fade.available);
    ui.set_region_fade_in_label(region_fade_label(fade.fade_in_ticks).into());
    ui.set_region_fade_out_label(region_fade_label(fade.fade_out_ticks).into());
    ui.set_region_hard_overlap(fade.hard_overlap);
    ui.set_region_overlap_hint(fade.hint.into());
    ui.set_region_loop_available(loop_view.available);
    ui.set_region_loop_enabled(loop_view.enabled);
    ui.set_region_loop_state_label(loop_view.state_label.into());
    ui.set_region_loop_start_label(loop_view.start_label.into());
    ui.set_region_loop_end_label(loop_view.end_label.into());
    ui.set_audio_transform_available(transform_view.available);
    ui.set_audio_stretch_label(transform_view.stretch_label.into());
    ui.set_audio_pitch_label(transform_view.pitch_label.into());
}

pub(super) fn fill_region_card(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
) {
    let text = region_card_text(project, placement_ulid);
    let fade = region_fade_view(project, placement_ulid);
    let loop_view = region_loop_view(project, placement_ulid);
    let transform_view = region_audio_transform_view(project, placement_ulid);
    apply_region_card(ui, text, fade, loop_view, transform_view);
}

/// 多选时把检查器「片段级」组如实写成「N 个片段」（T-FIX-2004311 判据 2）。
pub(super) fn fill_region_card_multi(ui: &MainWindow, count: usize) {
    let (title, detail) = region_card_multi_text(count, current_language());
    ui.set_region_title(title.into());
    ui.set_region_detail(detail.into());
    ui.set_region_count(i32::try_from(count).unwrap_or(i32::MAX));
    ui.set_has_region(true);
    ui.set_region_fade_available(false);
    ui.set_region_fade_in_label("".into());
    ui.set_region_fade_out_label("".into());
    ui.set_region_hard_overlap(false);
    ui.set_region_overlap_hint("".into());
    clear_region_loop_card(ui);
    ui.set_audio_transform_available(false);
    ui.set_audio_stretch_label("".into());
    ui.set_audio_pitch_label("".into());
}

/// 清空检查器「片段级」组（删片段 / 换工程 / 选中失效时调用）。
pub(super) fn reset_session_view_state_for_project_switch(ui: &MainWindow) {
    clear_clip_selection_history();
    ui.set_cycle_enabled(false);
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(0);
    ui.set_cycle_range_readout("—".into());
    ui.set_cycle_range_readout_width(48.0);
    ui.set_selected_clip_ulid("".into());
    ui.set_selected_clip_ulids(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
    ui.set_selected_ulids(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
    ui.set_selected_note_count(0);
    ui.set_selected_track_has_automation(false);
    refresh_timeline_block_selected(ui);
    clear_region_card(ui);
}

pub(super) fn clear_region_card(ui: &MainWindow) {
    ui.set_has_region(false);
    ui.set_region_title("".into());
    ui.set_region_detail("".into());
    ui.set_region_count(0);
    ui.set_region_fade_available(false);
    ui.set_region_fade_in_label("".into());
    ui.set_region_fade_out_label("".into());
    ui.set_region_hard_overlap(false);
    ui.set_region_overlap_hint("".into());
    clear_region_loop_card(ui);
    ui.set_audio_transform_available(false);
    ui.set_audio_stretch_label("".into());
    ui.set_audio_pitch_label("".into());
}

pub(super) fn clear_region_loop_card(ui: &MainWindow) {
    ui.set_region_loop_available(false);
    ui.set_region_loop_enabled(false);
    ui.set_region_loop_state_label("".into());
    ui.set_region_loop_start_label("".into());
    ui.set_region_loop_end_label("".into());
}

/// 选中剪辑的身份 ⇒ 待提交的 `Op::RemoveClipPlacement`（剪辑删除的**唯一** op 构造点）。
#[must_use]
pub fn clip_delete_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
) -> Vec<yeban_model::ops::Op> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Vec::new();
    };
    vec![yeban_model::ops::Op::RemoveClipPlacement {
        track_id,
        placement_id,
        previous_placement: *placement,
        previous_cue: project.placement_cues.get(&placement_id).cloned(),
    }]
}

/// 选中集 ⇒ 待提交的 `Op::RemoveClipPlacement` 批（多选删除的 op 构造点）。
#[must_use]
pub fn clip_delete_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
) -> Vec<yeban_model::ops::Op> {
    let mut ops = Vec::new();
    for ulid in ulids {
        ops.extend(clip_delete_ops_for(project, ulid));
    }
    ops
}

/// 选中集 ⇒ 待提交的 `Op::MoveClipPlacement` 批（多选平移的 op 构造点）。
#[must_use]
pub fn clip_move_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
    delta_ticks: i64,
) -> Vec<yeban_model::ops::Op> {
    let mut targets: Vec<(
        yeban_model::EntityId,
        yeban_model::EntityId,
        yeban_model::ClipPlacement,
    )> = Vec::new();
    let mut earliest = u64::MAX;
    for ulid in ulids {
        let Some((track_id, placement_id, placement)) = clip_placement_for(project, ulid) else {
            continue;
        };
        earliest = earliest.min(placement.start_tick);
        targets.push((track_id, placement_id, *placement));
    }
    if targets.is_empty() || delta_ticks == 0 {
        return Vec::new();
    }
    let delta = if delta_ticks < 0 {
        let floor = i64::try_from(earliest).unwrap_or(i64::MAX);
        delta_ticks.max(-floor)
    } else {
        delta_ticks
    };
    if delta == 0 {
        return Vec::new();
    }
    targets
        .into_iter()
        .filter_map(|(track_id, placement_id, placement)| {
            let next = i64::try_from(placement.start_tick)
                .unwrap_or(i64::MAX)
                .saturating_add(delta);
            let new_start_tick = u64::try_from(next).ok()?;
            (new_start_tick != placement.start_tick).then_some(
                yeban_model::ops::Op::MoveClipPlacement {
                    track_id,
                    placement_id,
                    old_start_tick: placement.start_tick,
                    new_start_tick,
                },
            )
        })
        .collect()
}

/// ⭐ T-FIX-767：卷帘**作用域**的纯函数展开（与 `roll_scope()` 同源）。
/// T-FIX-2016879：作用域判定只定义这一处，量化/人性化/清除微时值共用；
/// 未选中片段（空 ulid 或 ulid 不存在）一律响亮拒绝，绝不展开到全工程。
pub(super) type ScopeNoteGroup<'a> = (
    yeban_model::EntityId,
    yeban_model::EntityId,
    &'a std::collections::BTreeMap<yeban_model::EntityId, yeban_model::MidiNote>,
);

pub(super) fn scope_note_groups<'a>(
    project: &'a yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
) -> Result<Vec<ScopeNoteGroup<'a>>, &'static str> {
    let Some((track_id, _, placement)) = clip_placement_for(project, selected_clip_ulid) else {
        return Err("未选中片段：请先选中片段");
    };
    let notes = some_or_return!(
        project
            .clip_pool
            .get(&placement.clip_id)
            .and_then(|entry| entry.content.notes()),
        Err("选中的片段不是 MIDI 片段")
    );
    Ok(vec![(track_id, placement.clip_id, notes)])
}

/// 选中剪辑的人性化 op（纯函数；判据可直接喂合成工程逐条对账）。
pub fn humanize_clip_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    seed: u64,
    time_jitter_ticks: u64,
    velocity_jitter: u8,
    selected_note_ids: Option<&std::collections::BTreeSet<yeban_model::EntityId>>,
) -> Result<Vec<yeban_model::ops::Op>, &'static str> {
    let mut ops = Vec::new();
    for (track_id, clip_id, notes) in scope_note_groups(project, selected_clip_ulid)? {
        let effective_seed = yeban_model::clip_ops::derive_track_seed(seed, &track_id);
        for (index, (note_id, note)) in notes.iter().enumerate() {
            if let Some(ids) = selected_note_ids
                && !ids.is_empty()
                && !ids.contains(note_id)
            {
                continue;
            }
            let (micro, velocity) = yeban_model::clip_ops::humanize_note(
                note,
                effective_seed,
                index,
                time_jitter_ticks,
                velocity_jitter,
            );
            ops.push(yeban_model::ops::Op::SetNoteExpression {
                track_id,
                clip_id,
                note_id: *note_id,
                old_probability: note.probability,
                old_ratchet: note.ratchet,
                old_micro_timing_ticks: note.micro_timing_ticks,
                new_probability: note.probability,
                new_ratchet: note.ratchet,
                new_micro_timing_ticks: Some(micro),
            });
            ops.push(yeban_model::ops::Op::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id: *note_id,
                old_vel: note.velocity,
                new_vel: velocity,
            });
        }
    }
    Ok(ops)
}

/// 选中剪辑的量化 op（纯函数；判据可直接喂合成工程逐条对账）。
pub fn quantize_clip_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    grid_ticks: u64,
    strength_permille: u16,
    selected_note_ids: Option<&std::collections::BTreeSet<yeban_model::EntityId>>,
) -> Result<Vec<yeban_model::ops::Op>, &'static str> {
    quantize_clip_ops_for_with_swing(
        project,
        selected_clip_ulid,
        grid_ticks,
        strength_permille,
        0,
        selected_note_ids,
    )
}

/// 同 [`quantize_clip_ops_for`]，多一个 `swing_permille`（0..=1000）。
pub fn quantize_clip_ops_for_with_swing(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    grid_ticks: u64,
    strength_permille: u16,
    swing_permille: u16,
    selected_note_ids: Option<&std::collections::BTreeSet<yeban_model::EntityId>>,
) -> Result<Vec<yeban_model::ops::Op>, &'static str> {
    let mut ops = Vec::new();
    for (track_id, clip_id, notes) in scope_note_groups(project, selected_clip_ulid)? {
        for (note_id, note) in notes.iter() {
            if let Some(ids) = selected_note_ids
                && !ids.is_empty()
                && !ids.contains(note_id)
            {
                continue;
            }
            let snapped = quantize_tick_with_swing(
                note.start_tick,
                grid_ticks,
                strength_permille,
                swing_permille,
            );
            if snapped != note.start_tick {
                ops.push(yeban_model::ops::Op::SetNoteTiming {
                    track_id,
                    clip_id,
                    note_id: *note_id,
                    old_start_tick: note.start_tick,
                    old_duration_ticks: note.duration_ticks,
                    new_start_tick: snapped,
                    new_duration_ticks: note.duration_ticks,
                });
            }
            let scaled = yeban_model::clip_ops::quantize_micro_timing(
                note.micro_timing_ticks,
                strength_permille,
            );
            if scaled != note.micro_timing_ticks {
                ops.push(yeban_model::ops::Op::SetNoteExpression {
                    track_id,
                    clip_id,
                    note_id: *note_id,
                    old_probability: note.probability,
                    old_ratchet: note.ratchet,
                    old_micro_timing_ticks: note.micro_timing_ticks,
                    new_probability: note.probability,
                    new_ratchet: note.ratchet,
                    new_micro_timing_ticks: scaled,
                });
            }
        }
    }
    Ok(ops)
}

/// 选中剪辑的「清除微时值」op（纯函数；判据可直接喂合成工程逐条对账）。
pub fn clear_micro_timing_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    selected_note_ids: Option<&std::collections::BTreeSet<yeban_model::EntityId>>,
) -> Result<Vec<yeban_model::ops::Op>, &'static str> {
    let mut ops = Vec::new();
    for (track_id, clip_id, notes) in scope_note_groups(project, selected_clip_ulid)? {
        for (note_id, note) in notes.iter() {
            if let Some(ids) = selected_note_ids
                && !ids.is_empty()
                && !ids.contains(note_id)
            {
                continue;
            }
            if note.micro_timing_ticks.is_some() {
                ops.push(yeban_model::ops::Op::SetNoteExpression {
                    track_id,
                    clip_id,
                    note_id: *note_id,
                    old_probability: note.probability,
                    old_ratchet: note.ratchet,
                    old_micro_timing_ticks: note.micro_timing_ticks,
                    new_probability: note.probability,
                    new_ratchet: note.ratchet,
                    new_micro_timing_ticks: None,
                });
            }
        }
    }
    Ok(ops)
}

/// 带摇摆的量化落点（纯函数；唯一实现在
/// [`yeban_model::clip_ops::quantize_tick_with_swing`]，与 MCP 同口径）。
#[must_use]
pub fn quantize_tick_with_swing(
    start: u64,
    grid_ticks: u64,
    strength_permille: u16,
    swing_permille: u16,
) -> u64 {
    yeban_model::clip_ops::quantize_tick_with_swing(
        start,
        grid_ticks,
        strength_permille,
        swing_permille,
    )
}

/// 剪辑删除的结果分类：区分「根本没有选中剪辑」与「选了但陈旧 / 被模型拒绝」，
pub(super) enum ClipDeleteOutcome {
    NotApplicable,
    Stale,
    Refused,
    Deleted,
}

/// `Delete` / `Backspace` 落到**编曲视图选中的剪辑**上（`D-UI-15`）：一次原子提交、一步撤销。
pub(super) fn delete_selected_clip_placement(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
) -> ClipDeleteOutcome {
    if !ui.get_arrangement_view() {
        return ClipDeleteOutcome::NotApplicable;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return ClipDeleteOutcome::NotApplicable;
    }
    let ops = some_or_return!(
        port.with_project(|project| clip_delete_ops_for_many(project, &selected)),
        ClipDeleteOutcome::NotApplicable
    );
    if ops.is_empty() {
        report_notice(
            ui,
            "删除片段没有生效：选中的剪辑不在工程里（陈旧选中），工程没有变化。",
            true,
        );
        return ClipDeleteOutcome::Stale;
    }
    let deleted = ops.len();
    // T-FIX-2020598：被删摆放带 placement cue 时 toast 披露（cue 随摆放
    // 同事务移除、不留 orphan，撤销可恢复），不再静默。
    let removed_cues = ops
        .iter()
        .filter(|op| {
            matches!(
                op,
                yeban_model::ops::Op::RemoveClipPlacement {
                    previous_cue: Some(_),
                    ..
                }
            )
        })
        .count();
    if port.commit_ops(now_ms(), "delete clip", ops).is_err() {
        report_rejected(ui, "删除片段");
        return ClipDeleteOutcome::Refused;
    }
    cancel_clip_drag(ui);
    cancel_clip_trim(ui);
    cancel_clip_fade_drag(ui);
    apply_clip_selection(ui, &[], "");
    clear_region_card(ui);
    refresh_undo_window(ui, port, true);
    report_notice(
        ui,
        &clip_delete_receipt_in(current_language(), deleted, removed_cues),
        false,
    );
    ClipDeleteOutcome::Deleted
}

/// 片段删除回执的唯一文案入口（T-FIX-2021436）：toast 与底栏共用
/// `report_notice` 同一串，必须按当前界面语言查九语词表；含 placement
/// cue 时保留 cue 数量披露，中文源串与旧文案逐字一致。
#[must_use]
pub(super) fn clip_delete_receipt_in(
    lang: crate::cli::Language,
    deleted: usize,
    removed_cues: usize,
) -> String {
    if removed_cues > 0 {
        crate::i18n::trf_in(
            lang,
            "已删除 {} 个片段（含 {} 条 placement cue，已随片段移除，Ctrl+Z 可撤销）",
            &[deleted.to_string(), removed_cues.to_string()],
        )
    } else {
        crate::i18n::trf_in(lang, "已删除 {} 个片段", &[deleted.to_string()])
    }
}

#[cfg(test)]
mod clip_delete_receipt_tests {
    use super::clip_delete_receipt_in;
    use crate::cli::Language;

    /// T-FIX-2021436：多选删除含 placement cue 的回执在 en 显示英文且
    /// 保留 cue 数量，zh 逐字不变，无 cue 分支同样本地化。
    #[test]
    fn clip_delete_receipt_localizes_and_discloses_cue_count() {
        assert_eq!(
            clip_delete_receipt_in(Language::ZhCn, 3, 2),
            "已删除 3 个片段（含 2 条 placement cue，已随片段移除，Ctrl+Z 可撤销）"
        );
        assert_eq!(
            clip_delete_receipt_in(Language::EnUs, 3, 2),
            "Deleted 3 clips (including 2 placement cues, removed with the clips; Ctrl+Z to undo)"
        );
        assert_eq!(
            clip_delete_receipt_in(Language::ZhCn, 3, 0),
            "已删除 3 个片段"
        );
        assert_eq!(
            clip_delete_receipt_in(Language::EnUs, 3, 0),
            "Deleted 3 clips"
        );
        for lang in Language::ALL {
            let text = clip_delete_receipt_in(lang, 3, 2);
            assert!(text.contains('3') && text.contains('2'), "{lang:?}: {text}");
            if lang != Language::ZhCn && lang != Language::JaJp {
                assert!(
                    !text.contains("已删除"),
                    "{lang:?} must not fall back to Chinese: {text}"
                );
            }
        }
    }
}

/// 选中剪辑的身份 ⇒ 待提交的复制 op 对（`AddClip` + `AddClipPlacement`）+ 新摆放身份
#[must_use]
pub fn duplicate_clip_placement_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
) -> Option<(Vec<yeban_model::ops::Op>, String)> {
    let (track_id, _placement_id, placement) = clip_placement_for(project, selected_clip_ulid)?;
    let clip_entry = project.clip_pool.get(&placement.clip_id)?;
    let new_clip_id = yeban_model::EntityId::new();
    let new_content = match &clip_entry.content {
        yeban_model::project::ClipContent::Midi { notes } => {
            let mut new_notes = std::collections::BTreeMap::new();
            for note in notes.values() {
                let mut note_copy = note.clone();
                note_copy.id = yeban_model::EntityId::new();
                new_notes.insert(note_copy.id, note_copy);
            }
            yeban_model::project::ClipContent::Midi { notes: new_notes }
        }
        yeban_model::project::ClipContent::Audio {
            asset,
            gain_db,
            stretch_ratio,
            pitch_shift_cents,
            reverse,
            pan,
            send_db,
        } => yeban_model::project::ClipContent::Audio {
            asset: asset.clone(),
            gain_db: *gain_db,
            stretch_ratio: *stretch_ratio,
            pitch_shift_cents: *pitch_shift_cents,
            reverse: *reverse,
            pan: *pan,
            send_db: *send_db,
        },
    };
    let new_clip_entry = yeban_model::project::ClipPoolEntry {
        id: new_clip_id,
        name: format!("{} (Copy)", clip_entry.name),
        content: new_content,
    };
    let new_placement = yeban_model::project::ClipPlacement {
        id: yeban_model::EntityId::new(),
        clip_id: new_clip_id,
        start_tick: placement
            .start_tick
            .saturating_add(placement.duration_ticks),
        duration_ticks: placement.duration_ticks,
        loop_config: placement.loop_config,
        muted: placement.muted,
        solo: placement.solo,
        offset_samples: placement.offset_samples,
        fade_in_ticks: placement.fade_in_ticks,
        fade_out_ticks: placement.fade_out_ticks,
        source_start_samples: placement.source_start_samples,
    };
    let new_id = new_placement.id.to_string();
    let new_placement_id = new_placement.id;
    let mut ops = vec![
        yeban_model::ops::Op::AddClip {
            clip: new_clip_entry,
        },
        yeban_model::ops::Op::AddClipPlacement {
            track_id,
            placement: new_placement,
        },
    ];
    // T-FIX-2020598：duplicate 同样联动 placement cue（编号与原件相同，
    // 调用方 toast 披露请按需改号）。
    if let Some(cue) = project.placement_cues.get(&placement.id) {
        ops.push(yeban_model::ops::Op::SetClipPlacementCue {
            track_id,
            placement_id: new_placement_id,
            old_cue: None,
            new_cue: Some(cue.clone()),
        });
    }
    Some((ops, new_id))
}

/// 合并同一轨道上**首尾相接**的若干 MIDI 摆放为一条（T-FIX-2003634）。
#[must_use]
pub fn merge_clip_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulids: &[String],
) -> Option<(Vec<yeban_model::ops::Op>, String)> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut selected = Vec::new();
    let mut seen = BTreeSet::new();
    for ulid in selected_clip_ulids {
        if !seen.insert(ulid.clone()) {
            continue;
        }
        let (track_id, placement_id, placement) = clip_placement_for(project, ulid)?;
        selected.push((track_id, placement_id, *placement));
    }
    if selected.len() < 2 {
        return None;
    }
    let track_id = selected[0].0;
    if selected.iter().any(|(track, _, _)| *track != track_id) {
        return None;
    }
    selected.sort_by(|a, b| {
        a.2.start_tick
            .cmp(&b.2.start_tick)
            .then_with(|| a.1.cmp(&b.1))
    });

    let first_clip_id = selected[0].2.clip_id;
    let first_is_audio = project
        .clip_pool
        .get(&first_clip_id)
        .is_some_and(|e| matches!(e.content, yeban_model::project::ClipContent::Audio { .. }));
    if first_is_audio {
        // Adjacent same-source audio clips (e.g. split right half carrying source_start_samples):
        // merge by extending the first placement's duration and removing the trailing placements.
        let mut cursor = selected[0].2.start_tick;
        for (_, _, placement) in &selected {
            placement.validate().ok()?;
            if placement.clip_id != first_clip_id
                || placement.start_tick != cursor
                || placement.loop_config.enabled
                || !project.placement_is_audible(placement)
                || placement.offset_samples.is_some()
                || placement.fade_in_ticks.is_some()
                || placement.fade_out_ticks.is_some()
            {
                return None;
            }
            cursor = placement.start_tick.checked_add(placement.duration_ticks)?;
        }
        let merged_duration = cursor.checked_sub(selected[0].2.start_tick)?;
        let keep_id = selected[0].2.id;
        let old_duration = selected[0].2.duration_ticks;
        let mut ops = Vec::with_capacity(selected.len());
        for (tid, pid, placement) in selected.iter().skip(1) {
            ops.push(yeban_model::ops::Op::RemoveClipPlacement {
                track_id: *tid,
                placement_id: *pid,
                previous_placement: *placement,
                previous_cue: project.placement_cues.get(pid).cloned(),
            });
        }
        ops.push(yeban_model::ops::Op::SetClipPlacementDuration {
            track_id,
            placement_id: keep_id,
            old_duration_ticks: old_duration,
            new_duration_ticks: merged_duration,
        });
        return Some((ops, keep_id.to_string()));
    }

    let merged_start = selected[0].2.start_tick;
    let mut cursor = merged_start;
    let mut merged_notes = BTreeMap::new();
    let mut merged_name = String::new();
    for (index, (_, _, placement)) in selected.iter().enumerate() {
        placement.validate().ok()?;
        if placement.start_tick != cursor
            || placement.loop_config.enabled
            || !project.placement_is_audible(placement)
            || placement.offset_samples.is_some()
            || placement.fade_in_ticks.is_some()
            || placement.fade_out_ticks.is_some()
            || placement.source_start_samples.is_some()
        {
            return None;
        }
        let entry = project.clip_pool.get(&placement.clip_id)?;
        let yeban_model::project::ClipContent::Midi { notes } = &entry.content else {
            return None;
        };
        if index == 0 {
            merged_name.clone_from(&entry.name);
        }
        for note in notes.values() {
            let absolute = placement.start_tick.checked_add(note.start_tick)?;
            let mut moved = note.clone();
            moved.id = yeban_model::EntityId::new();
            moved.start_tick = absolute.checked_sub(merged_start)?;
            merged_notes.insert(moved.id, moved);
        }
        cursor = placement.start_tick.checked_add(placement.duration_ticks)?;
    }
    let merged_duration = cursor.checked_sub(merged_start)?;
    let new_clip_id = yeban_model::EntityId::new();
    let new_clip = yeban_model::project::ClipPoolEntry {
        id: new_clip_id,
        name: format!("{merged_name} (Merged)"),
        content: yeban_model::project::ClipContent::Midi {
            notes: merged_notes,
        },
    };
    let new_placement = yeban_model::project::ClipPlacement {
        id: yeban_model::EntityId::new(),
        clip_id: new_clip_id,
        start_tick: merged_start,
        duration_ticks: merged_duration,
        loop_config: yeban_model::project::LoopConfig::default(),
        muted: false,
        solo: selected[0].2.solo,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    let new_id = new_placement.id.to_string();
    let old_placements: Vec<yeban_model::project::ClipPlacement> = selected
        .iter()
        .map(|(_, _, placement)| *placement)
        .collect();
    let previous_cues = old_placements
        .iter()
        .filter_map(|placement| {
            project
                .placement_cues
                .get(&placement.id)
                .map(|cue| (placement.id, cue.clone()))
        })
        .collect();
    let ops = vec![yeban_model::ops::Op::MergeClipPlacements {
        track_id,
        old_placements,
        new_placement,
        new_clip,
        previous_cues,
    }];
    Some((ops, new_id))
}

/// `Cmd/Ctrl+D` 落到编曲视图选中的剪辑上：原位向后复制一份相同的摆放（Logic Pro 对齐）。
pub(super) fn duplicate_selected_clip_placement(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return false;
    }
    let (ops, new_ids) = some_or_return!(
        port.with_project(|project| {
            let mut ops = Vec::new();
            let mut new_ids = Vec::new();
            for ulid in &selected {
                if let Some((mut one, new_id)) = duplicate_clip_placement_ops_for(project, ulid) {
                    ops.append(&mut one);
                    new_ids.push(new_id);
                }
            }
            (ops, new_ids)
        }),
        false
    );
    if ops.is_empty() {
        report_notice(
            ui,
            "复制片段没有生效：选中的剪辑不在工程里（陈旧选中），工程没有变化。",
            true,
        );
        return false;
    }
    if port
        .commit_ops(now_ms(), "duplicate clip placement", ops)
        .is_err()
    {
        report_rejected(ui, "复制片段");
        return false;
    }
    let primary = new_ids.first().cloned().unwrap_or_default();
    apply_clip_selection(ui, &new_ids, &primary);
    refresh_undo_window(ui, port, true);
    true
}

/// 菜单「合并相邻片段」的提交臂：一次 `commit_ops`、一步撤销，选区迁到合并件。
pub(super) fn merge_selected_clip_placements(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    let selected = selected_clip_ulids_or_primary(ui);
    let Some((ops, new_id)) = port
        .with_project(|project| merge_clip_ops_for(project, &selected))
        .flatten()
    else {
        report_rejected(ui, "合并片段");
        return false;
    };
    if port
        .commit_ops(now_ms(), "merge clip placements", ops)
        .is_err()
    {
        report_rejected(ui, "合并片段");
        return false;
    }
    apply_clip_selection(ui, std::slice::from_ref(&new_id), &new_id);
    refresh_undo_window(ui, port, true);
    true
}

thread_local! {
    /// ⭐ T-FIX-521：用户点击主控电平条 ⇒ **请求清过载锁存**（下一跳 [`pump_meters`] 执行）。
    pub(super) static METER_OVER_CLEAR_REQUESTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 片段剪贴板单条载荷：片段池条目、来源摆放、来源轨身份与联动 placement cue。
pub(super) type ClipClipboardEntry = (
    yeban_model::project::ClipPoolEntry,
    yeban_model::project::ClipPlacement,
    // T-FIX-2020528：来源轨身份，粘贴按相对轨偏移落点。
    yeban_model::EntityId,
    // T-FIX-2020598：来源摆放的 placement cue，粘贴时联动复制到新摆放。
    Option<yeban_model::PlacementCue>,
);

thread_local! {
    /// 进程内片段剪贴板：**一组** `ClipPoolEntry`（含音符）＋ 来源摆放，
    /// 以及来源工程采样率 Hz（T-FIX-2021230：跨工程粘贴换算/披露用）。
    pub(super) static CLIP_CLIPBOARD: std::cell::RefCell<
        Option<(Vec<ClipClipboardEntry>, u32)>,
    > =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// 进程内**音符**剪贴板：一组完整 `MidiNote`（含 `pitch` / `velocity` /
    pub(super) static NOTE_CLIPBOARD: std::cell::RefCell<Option<Vec<yeban_model::MidiNote>>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// 进程内**自动化**剪贴板：选中轨全部泳道的点集（T-FIX-2016159）。
    /// 与音符/片段剪贴板互斥：复制任一类即清空其余两类（见 `paste_route`）。
    pub(super) static AUTOMATION_CLIPBOARD: std::cell::RefCell<
        Option<yeban_model::automation_clipboard::AutomationClipboard>,
    > = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// 剪辑拖动的**组快照**：按下时那一刻选区集里每条摆放的（音轨，摆放身份，起点 tick）。
    pub(super) static CLIP_DRAG_GROUP: std::cell::RefCell<
        Vec<(
            yeban_model::EntityId,
            yeban_model::EntityId,
            u64,
        )>,
    > = const { std::cell::RefCell::new(Vec::new()) };
}

/// 分轨导出目录：**用户可预期、且不会被系统清理**的固定位置。
pub fn stems_output_dir() -> std::path::PathBuf {
    // Windows 才有 `Documents\Yeban\stems` 这个落点；macOS / Linux 一律走临时目录 ——
    // 只按 `USERPROFILE` 是否存在分支会让在 Linux 上设了该变量的用户被带到一个手册
    // 承诺「不会发生」的目录（九语 ch08 的固定目录段就是这么写的）。
    if cfg!(windows)
        && let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return std::path::Path::new(&profile)
            .join("Documents")
            .join("Yeban")
            .join("stems");
    }
    std::env::temp_dir().join("yeban-stems")
}

/// 固定分轨目录，且**先建出来**再交给文件夹选择器。
///
/// rfd 在 Windows 上按 `SHCreateItemFromParsingName` 解析 `in_directory` 的路径，
/// 目录不存在时它直接跳过 `SetFolder`，选择器于是打开在系统默认位置 —— 与九语 ch08
/// 「在固定默认目录打开，你也可以另选文件夹」的承诺相反。macOS / Linux 的实现同样
/// 只在目录存在时用得上这个起点。因此起点目录的创建是选择器调用前的**前置条件**，
/// 失败必须由调用方响亮报告，不能静默地让选择器落到别处。
pub fn ensure_stems_output_dir() -> std::io::Result<std::path::PathBuf> {
    let dir = stems_output_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// 分轨导出要传给后端的 `project_path`（T-FIX-422，相对 SFZ 的解析根＋护栏基准）。
#[must_use]
pub fn stems_project_path(engine: &EngineHost) -> std::path::PathBuf {
    engine
        .project_path()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        })
}

/// 剪贴板三键的**用户可见回执**（键盘与菜单共用一条，⛔ 不再静默）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClipboardVerb {
    /// `Ctrl+C` / 菜单「复制片段」。
    Copy,
    /// `Ctrl+V` / 菜单「粘贴片段」。
    Paste,
    /// `Ctrl+X` / 菜单「剪切片段」。
    Cut,
}

/// 写一条剪贴板回执。`ok == false` 时给出**可执行**的下一步，而不是只说失败。
pub fn report_clipboard(ui: &MainWindow, verb: ClipboardVerb, ok: bool) {
    let (verb_word, hint) = match verb {
        ClipboardVerb::Copy => ("复制", "先选中一个片段再按 Ctrl+C"),
        ClipboardVerb::Paste => ("粘贴", "先在编曲区选中目标轨、把播放头挪到落点"),
        ClipboardVerb::Cut => ("剪切", "先选中一个片段再按 Ctrl+X"),
    };
    let text = if ok {
        format!("[剪贴板] 已{verb_word}片段")
    } else {
        format!("[剪贴板] {verb_word}未生效：{hint}")
    };
    eprintln!("[yeban-app] toast: {text}");
    crate::toast::notify(ui, text.clone(), false);
    ui.set_show_floating_toast(true);
    let applied = ui.get_toast_message();
    if applied.as_str() == text {
        eprintln!("[yeban-app] toast 现值 = {applied}（写入生效）");
    } else {
        eprintln!("[yeban-app] toast 现值 = {applied}（⚠ 与期望 {text:?} 不一致）");
    }
}

/// T-FIX-2020934：冻结轨片段复制/剪切的披露载荷（冻结轨名与片段标签）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FrozenClipboardDisclosure {
    pub track_names: Vec<String>,
    pub clip_labels: Vec<String>,
}

/// 选集里落在冻结轨上的片段 ⇢ 冻结披露；无冻结片段时返回 `None`。
pub(super) fn frozen_clip_selection_disclosure(
    project: &yeban_model::YebanProjectV1,
    selected: &[String],
) -> Option<FrozenClipboardDisclosure> {
    let mut disclosure = FrozenClipboardDisclosure {
        track_names: Vec::new(),
        clip_labels: Vec::new(),
    };
    for ulid in selected {
        let Some((track_id, _, placement)) = clip_placement_for(project, ulid) else {
            continue;
        };
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        if !track.frozen.unwrap_or(false) {
            continue;
        }
        if !disclosure.track_names.contains(&track.name) {
            disclosure.track_names.push(track.name.clone());
        }
        let clip_name = project
            .clip_pool
            .get(&placement.clip_id)
            .map_or("?", |entry| entry.name.as_str());
        let label = format!("{clip_name} [{}]", track.name);
        if !disclosure.clip_labels.contains(&label) {
            disclosure.clip_labels.push(label);
        }
    }
    (!disclosure.track_names.is_empty()).then_some(disclosure)
}

/// UI 选区对应的冻结片段披露（供 `clip-copy` 菜单与派发层复用）。
pub(super) fn frozen_clip_selection_for_ui(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
) -> Option<FrozenClipboardDisclosure> {
    let selected = selected_clip_ulids_or_primary(ui);
    frozen_clip_selection_disclosure(project, &selected)
}

/// 粘贴落点里命中冻结目标轨的片段 ⇢ 冻结披露；无冻结目标时返回 `None`。
pub(super) fn frozen_clip_paste_disclosure(
    entries: &[ClipClipboardEntry],
    project: &yeban_model::YebanProjectV1,
    anchor_track_id: yeban_model::EntityId,
) -> Option<FrozenClipboardDisclosure> {
    let display_tracks = clipboard_paste_display_tracks(project);
    let targets = clipboard_paste_target_tracks(entries, &display_tracks, anchor_track_id).ok()?;
    let mut disclosure = FrozenClipboardDisclosure {
        track_names: Vec::new(),
        clip_labels: Vec::new(),
    };
    for ((entry, _, _, _), (track_id, _)) in entries.iter().zip(targets.iter()) {
        let Some(track) = project.tracks.get(track_id) else {
            continue;
        };
        if !track.frozen.unwrap_or(false) {
            continue;
        }
        if !disclosure.track_names.contains(&track.name) {
            disclosure.track_names.push(track.name.clone());
        }
        let label = format!("{} [{}]", entry.name, track.name);
        if !disclosure.clip_labels.contains(&label) {
            disclosure.clip_labels.push(label);
        }
    }
    (!disclosure.track_names.is_empty()).then_some(disclosure)
}

/// 复制被冻结轨拒绝的可见回执（设置 module-status 与错误 toast）。
pub(super) fn report_clipboard_copy_frozen(
    ui: &MainWindow,
    disclosure: &FrozenClipboardDisclosure,
) {
    let text = crate::trf!(
        "复制片段被拒：{} 轨已冻结，冻结轨上的片段（{}）不能复制；整组均未复制，请先解冻该轨再复制",
        disclosure.track_names.join("、"),
        disclosure.clip_labels.join("、")
    );
    report_notice(ui, &text, true);
}

/// 剪切被冻结轨拒绝的可见回执。
pub(super) fn report_clipboard_cut_frozen(ui: &MainWindow, disclosure: &FrozenClipboardDisclosure) {
    let text = crate::trf!(
        "剪切片段被拒：{} 轨已冻结，冻结轨上的片段（{}）不能剪切；整组均未剪切，请先解冻该轨再剪切",
        disclosure.track_names.join("、"),
        disclosure.clip_labels.join("、")
    );
    report_notice(ui, &text, true);
}

/// 粘贴命中冻结目标轨的可见回执。
pub(super) fn report_clipboard_paste_frozen(
    ui: &MainWindow,
    disclosure: &FrozenClipboardDisclosure,
) {
    let text = crate::trf!(
        "粘贴片段被拒：目标轨 {} 已冻结，片段（{}）不能粘贴到冻结轨，请先解冻该轨再粘贴（工程未改动）",
        disclosure.track_names.join("、"),
        disclosure.clip_labels.join("、")
    );
    report_notice(ui, &text, true);
}

/// 剪贴板为空时的粘贴回执：不得误报「先选目标轨/挪播放头」。
pub(super) fn report_clipboard_paste_empty(ui: &MainWindow) {
    let text = crate::tr!("粘贴未生效：剪贴板里没有已复制的片段，请先选中片段按 Ctrl+C");
    report_notice(ui, &text, true);
}

/// 把选中片段复制到进程内剪贴板。返回 `false` = 没选中 / 读不到 / 含冻结轨片段（不写入）。
pub fn clipboard_copy_selected(ui: &MainWindow, project: &yeban_model::YebanProjectV1) -> bool {
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return false;
    }
    if frozen_clip_selection_disclosure(project, &selected).is_some() {
        return false;
    }
    let primary = ui.get_selected_clip_ulid().to_string();
    let mut copied = Vec::new();
    for ulid in &selected {
        let Some((track_id, _, placement)) = clip_placement_for(project, ulid) else {
            continue;
        };
        let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
        copied.push((
            entry.clone(),
            *placement,
            track_id,
            project.placement_cues.get(&placement.id).cloned(),
        ));
    }
    // T-FIX-2020528：主选中条目排首位，粘贴时以其来源轨为相对轨锚点。
    if let Some(pos) = copied
        .iter()
        .position(|(_, placement, _, _)| placement.id.to_string() == primary)
    {
        let anchor = copied.remove(pos);
        copied.insert(0, anchor);
    }
    if copied.is_empty() {
        return false;
    }
    CLIP_CLIPBOARD.with(|cell| {
        *cell.borrow_mut() = Some((copied, project.sample_rate().hz()));
    });
    NOTE_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    AUTOMATION_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    ui.set_clipboard_has_clip(true);
    ui.set_clipboard_has_notes(false);
    ui.set_clipboard_has_automation(false);
    true
}

/// 跨工程粘贴的资产校验（裁决 3683 F-01）：剪贴板是进程内 `thread_local`，
/// 音频片段只带资产哈希、不迁移源工程的资产元数据/字节。目标工程
/// `assets` 缺该哈希时粘贴出的片段会在保存时被 `MissingAsset` 拒绝，故
/// 粘贴前先查。返回第一个缺失的资产哈希；MIDI 片段无资产引用，永不命中。
#[must_use]
pub fn clipboard_paste_missing_audio_asset(
    entries: &[(
        yeban_model::project::ClipPoolEntry,
        yeban_model::project::ClipPlacement,
        yeban_model::EntityId,
        Option<yeban_model::PlacementCue>,
    )],
    assets: &std::collections::BTreeMap<
        yeban_model::AssetHash,
        yeban_model::project::AssetMetadata,
    >,
) -> Option<yeban_model::AssetHash> {
    entries
        .iter()
        .find_map(|(entry, _, _, _)| match &entry.content {
            yeban_model::project::ClipContent::Audio { asset, .. }
                if !assets.contains_key(asset) =>
            {
                Some(asset.clone())
            }
            _ => None,
        })
}

/// 缺资产拒绝的用户可见原因（GUI 各粘贴路径共用同一文案）。
pub fn report_clipboard_paste_missing_asset(ui: &MainWindow, asset: &yeban_model::AssetHash) {
    report_rejected_with_reason(
        ui,
        "粘贴片段",
        &format!("目标工程缺少该音频资产（{asset}），请先在目标工程导入同一音频资产后再粘贴"),
    );
}

/// 跨工程粘贴的采样偏移换算（T-FIX-2021230，纯函数）：`offset_samples`
/// 是来源工程采样率下的帧数，原样落到不同采样率的目标工程会被按目标率
/// 重新解释、时序静默偏移；按目标/来源比例换算保持时长语义，钳到
/// `offset_samples` 合法上限。来源/目标任一未知（0）或同率时原样返回。
#[must_use]
pub fn clipboard_paste_rescale_offset_samples(
    offset: Option<i32>,
    source_hz: u32,
    target_hz: u32,
) -> Option<i32> {
    let offset = offset?;
    if source_hz == 0 || target_hz == 0 || source_hz == target_hz {
        return Some(offset);
    }
    let scaled = (f64::from(offset) * f64::from(target_hz) / f64::from(source_hz)).round();
    let max = f64::from(yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES);
    Some(scaled.clamp(-max, max) as i32)
}

/// 跨工程粘贴采样率不一致的披露文案（T-FIX-2021230，纯函数）：同率、
/// 任一未知，或既无音频条目也无采样偏移（不一致无可闻/时序影响）时
/// `None`；否则点名两率与后果（重采样 / 偏移换算），不再静默接受。
#[must_use]
pub fn clipboard_paste_sample_rate_disclosure(
    source_hz: u32,
    target_hz: u32,
    has_audio: bool,
    has_offset: bool,
) -> Option<String> {
    if source_hz == 0 || target_hz == 0 || source_hz == target_hz || (!has_audio && !has_offset) {
        return None;
    }
    let mut consequences = Vec::new();
    if has_audio {
        consequences.push("音频将按目标采样率重采样");
    }
    if has_offset {
        consequences.push("片段采样偏移已按比例换算");
    }
    Some(format!(
        "来源工程采样率 {source_hz} Hz 与目标工程 {target_hz} Hz 不一致：{}",
        consequences.join("，")
    ))
}

/// 粘贴前就地换算一组条目的采样偏移并给出披露文案（T-FIX-2021230）；
/// 披露由调用方并入成功回执（本函数只改条目副本，不动剪贴板原件，
/// 重复粘贴仍按来源率换算）。
pub(super) fn clipboard_paste_prepare_entries(
    entries: &mut [ClipClipboardEntry],
    source_hz: u32,
    target_hz: u32,
) -> Option<String> {
    let has_audio = entries.iter().any(|(entry, _, _, _)| {
        matches!(
            entry.content,
            yeban_model::project::ClipContent::Audio { .. }
        )
    });
    let has_offset = entries
        .iter()
        .any(|(_, placement, _, _)| placement.offset_samples.is_some_and(|offset| offset != 0));
    for (_, placement, _, _) in entries.iter_mut() {
        placement.offset_samples =
            clipboard_paste_rescale_offset_samples(placement.offset_samples, source_hz, target_hz);
    }
    clipboard_paste_sample_rate_disclosure(source_hz, target_hz, has_audio, has_offset)
}

/// 一组剪贴板条目 ⇒ 待提交 ops（纯函数，有判据）：先做跨工程资产校验，
/// 任一音频条目的资产不在目标工程 `assets` 中即整组拒绝
/// （`Err(缺失哈希)`，不产出任何 ops、不建片段）；校验通过后按来源起点
/// 排序、以 `anchor_tick` 为落点逐条生成 ops。返回 (ops, 新摆放身份集)。
/// 粘贴 ops 构造的整组拒绝原因（不产出任何 ops）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPasteError {
    /// 跨工程音频资产缺失（裁决 3683 F-01）。
    MissingAsset(yeban_model::AssetHash),
    /// T-FIX-2020528：相对轨偏移落到轨道范围之外。
    TrackOutOfRange,
    /// T-FIX-2021229：片段内容类型与目标轨类型不符（MIDI 片段落到
    /// 音频/辅助/主总线轨，或音频片段落到 MIDI/辅助/主总线轨）。
    TrackKindMismatch {
        /// 片段内容要求的轨道类型（Midi / Audio）。
        clip_kind: yeban_model::project::TrackKind,
        /// 实际落点轨道类型。
        track_kind: yeban_model::project::TrackKind,
    },
}

/// 显示序轨道 ⇒ (id, 类型) 列表（粘贴落点解析与类型校验共用）。
#[must_use]
pub fn clipboard_paste_display_tracks(
    project: &yeban_model::YebanProjectV1,
) -> Vec<(yeban_model::EntityId, yeban_model::project::TrackKind)> {
    project
        .display_track_ids()
        .into_iter()
        .filter_map(|id| project.tracks.get(&id).map(|track| (id, track.kind)))
        .collect()
}

/// 片段内容要求的轨道类型：MIDI 片段只落 MIDI 轨，音频片段只落音频轨。
fn paste_clip_track_kind(
    entry: &yeban_model::project::ClipPoolEntry,
) -> yeban_model::project::TrackKind {
    match entry.content {
        yeban_model::project::ClipContent::Midi { .. } => yeban_model::project::TrackKind::Midi,
        yeban_model::project::ClipContent::Audio { .. } => yeban_model::project::TrackKind::Audio,
    }
}

/// 每条剪贴板条目的落点轨（id + 类型），与 `entries` 同序：首条来源轨
/// 对齐锚点轨、其余保持相对轨偏移（T-FIX-2020528）；来源轨不在显示序
/// 里（跨工程粘贴）时全部落到锚点轨。锚点不在显示序里或任一相对落点
/// 越界 ⇒ `TrackOutOfRange` 整组拒绝。
fn clipboard_paste_target_tracks(
    entries: &[(
        yeban_model::project::ClipPoolEntry,
        yeban_model::project::ClipPlacement,
        yeban_model::EntityId,
        Option<yeban_model::PlacementCue>,
    )],
    display_tracks: &[(yeban_model::EntityId, yeban_model::project::TrackKind)],
    anchor_track_id: yeban_model::EntityId,
) -> Result<Vec<(yeban_model::EntityId, yeban_model::project::TrackKind)>, ClipboardPasteError> {
    let anchor_index = display_tracks
        .iter()
        .position(|(id, _)| *id == anchor_track_id)
        .ok_or(ClipboardPasteError::TrackOutOfRange)?;
    let anchor_source_index = entries
        .first()
        .and_then(|(_, _, source, _)| display_tracks.iter().position(|(id, _)| id == source));
    let mut targets = Vec::with_capacity(entries.len());
    for (_, _, source, _) in entries {
        let Some(anchor_source) = anchor_source_index else {
            targets.push(display_tracks[anchor_index]);
            continue;
        };
        let Some(source_index) = display_tracks.iter().position(|(id, _)| id == source) else {
            return Err(ClipboardPasteError::TrackOutOfRange);
        };
        let target = anchor_index as i64 + (source_index as i64 - anchor_source as i64);
        let index = usize::try_from(target)
            .ok()
            .filter(|index| *index < display_tracks.len())
            .ok_or(ClipboardPasteError::TrackOutOfRange)?;
        targets.push(display_tracks[index]);
    }
    Ok(targets)
}

/// 第一条与落点轨类型不符的条目（clip_kind, track_kind）；派发层据此
/// 不以通用「粘贴未生效」回执覆盖具体拒绝原因（T-FIX-2021229）。
#[must_use]
pub fn clipboard_paste_kind_mismatch(
    entries: &[(
        yeban_model::project::ClipPoolEntry,
        yeban_model::project::ClipPlacement,
        yeban_model::EntityId,
        Option<yeban_model::PlacementCue>,
    )],
    display_tracks: &[(yeban_model::EntityId, yeban_model::project::TrackKind)],
    anchor_track_id: yeban_model::EntityId,
) -> Option<(
    yeban_model::project::TrackKind,
    yeban_model::project::TrackKind,
)> {
    let targets = clipboard_paste_target_tracks(entries, display_tracks, anchor_track_id).ok()?;
    entries
        .iter()
        .zip(targets)
        .find_map(|((entry, _, _, _), (_, track_kind))| {
            let clip_kind = paste_clip_track_kind(entry);
            (clip_kind != track_kind).then_some((clip_kind, track_kind))
        })
}

/// 类型不符拒绝的用户可见原因（GUI/TUI 共用同一文案）。
#[must_use]
pub fn clipboard_paste_kind_mismatch_reason(
    clip_kind: yeban_model::project::TrackKind,
    track_kind: yeban_model::project::TrackKind,
) -> String {
    let clip_label = match clip_kind {
        yeban_model::project::TrackKind::Midi => "MIDI 片段",
        _ => "音频片段",
    };
    let track_label = match track_kind {
        yeban_model::project::TrackKind::Midi => "MIDI 轨",
        yeban_model::project::TrackKind::Audio => "音频轨",
        yeban_model::project::TrackKind::AuxReturn => "辅助返回轨",
        yeban_model::project::TrackKind::Master => "主总线轨",
    };
    let need_label = match clip_kind {
        yeban_model::project::TrackKind::Midi => "MIDI 轨",
        _ => "音频轨",
    };
    format!("{clip_label}不能粘贴到{track_label}，请先选中一条{need_label}再粘贴")
}

/// T-FIX-2020996：为复制出的 placement cue 分配工程内唯一编号；非空编号才受
/// 唯一性约束，冲突时依次尝试 `<原号>-2`、`<原号>-3`…，并同步写入本批 used。
fn unique_placement_cue_number(
    project: &yeban_model::YebanProjectV1,
    used: &mut std::collections::BTreeSet<String>,
    original: &str,
) -> String {
    let mut candidate = original.to_owned();
    let mut suffix = 2u32;
    loop {
        let key = yeban_model::PlacementCue::number_uniqueness_key(&candidate);
        let taken = match key.as_deref() {
            Some(key) => {
                used.contains(key)
                    || project.placement_cues.values().any(|cue| {
                        yeban_model::PlacementCue::number_uniqueness_key(&cue.number).as_deref()
                            == Some(key)
                    })
            }
            None => false,
        };
        if !taken {
            if let Some(key) = key {
                used.insert(key);
            }
            return candidate;
        }
        candidate = format!("{original}-{suffix}");
        suffix += 1;
    }
}

/// 一组剪贴板条目 ⇒ 待提交 ops：资产校验 + 相对轨落点（见上）。
pub fn clipboard_paste_ops_for_entries(
    entries: &[(
        yeban_model::project::ClipPoolEntry,
        yeban_model::project::ClipPlacement,
        yeban_model::EntityId,
        Option<yeban_model::PlacementCue>,
    )],
    assets: &std::collections::BTreeMap<
        yeban_model::AssetHash,
        yeban_model::project::AssetMetadata,
    >,
    display_tracks: &[(yeban_model::EntityId, yeban_model::project::TrackKind)],
    anchor_track_id: yeban_model::EntityId,
    anchor_tick: u64,
) -> Result<(Vec<yeban_model::ops::Op>, Vec<yeban_model::EntityId>), ClipboardPasteError> {
    clipboard_paste_ops_for_entries_with_cues(
        entries,
        assets,
        display_tracks,
        anchor_track_id,
        anchor_tick,
        None,
    )
    .map(|(ops, ids, _)| (ops, ids))
}

type ClipboardPasteOpsWithCues = (
    Vec<yeban_model::ops::Op>,
    Vec<yeban_model::EntityId>,
    Vec<(String, String)>,
);

fn clipboard_paste_ops_for_entries_with_cues(
    entries: &[(
        yeban_model::project::ClipPoolEntry,
        yeban_model::project::ClipPlacement,
        yeban_model::EntityId,
        Option<yeban_model::PlacementCue>,
    )],
    assets: &std::collections::BTreeMap<
        yeban_model::AssetHash,
        yeban_model::project::AssetMetadata,
    >,
    display_tracks: &[(yeban_model::EntityId, yeban_model::project::TrackKind)],
    anchor_track_id: yeban_model::EntityId,
    anchor_tick: u64,
    project: Option<&yeban_model::YebanProjectV1>,
) -> Result<ClipboardPasteOpsWithCues, ClipboardPasteError> {
    if let Some(missing) = clipboard_paste_missing_audio_asset(entries, assets) {
        return Err(ClipboardPasteError::MissingAsset(missing));
    }
    // T-FIX-2020528 相对轨落点 + T-FIX-2021229 落点轨类型校验：任一条目
    // 内容类型与落点轨类型不符即整组拒绝，不产出任何 ops（跨工程粘贴
    // 时来源轨不在显示序里、全部落锚点轨，同样校验锚点轨类型）。
    let targets = clipboard_paste_target_tracks(entries, display_tracks, anchor_track_id)?;
    if let Some((clip_kind, track_kind)) =
        clipboard_paste_kind_mismatch(entries, display_tracks, anchor_track_id)
    {
        return Err(ClipboardPasteError::TrackKindMismatch {
            clip_kind,
            track_kind,
        });
    }
    let mut sorted: Vec<_> = entries.iter().zip(targets).collect();
    sorted.sort_by_key(|((_, placement, _, _), _)| placement.start_tick);
    let first_start = sorted
        .first()
        .map(|((_, placement, _, _), _)| placement.start_tick)
        .unwrap_or(0);
    let mut ops = Vec::new();
    let mut new_ids = Vec::new();
    let mut renumbered = Vec::new();
    let mut used = std::collections::BTreeSet::new();
    for ((entry, base, _, cue), (track_id, _)) in sorted {
        let start_tick = anchor_tick.saturating_add(base.start_tick.saturating_sub(first_start));
        let cue_copy = cue.as_ref().map(|cue| {
            let mut copy = cue.clone();
            if let Some(project) = project {
                let allocated = unique_placement_cue_number(project, &mut used, &cue.number);
                if allocated != cue.number {
                    renumbered.push((cue.number.clone(), allocated.clone()));
                }
                copy.number = allocated;
            }
            copy
        });
        let (mut entry_ops, placement_id) =
            clipboard_paste_ops_for_entry(entry, base, track_id, start_tick, cue_copy.as_ref());
        new_ids.push(placement_id);
        ops.append(&mut entry_ops);
    }
    Ok((ops, new_ids, renumbered))
}

thread_local! {
    static LAST_PASTED_CUE_RENUMBERS: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 粘贴到**当前选中轨**的播放头位置（**一步**撤销）。返回 `false` = 无剪贴板/无目标轨。
pub fn clipboard_paste(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> bool {
    let (mut entries, source_hz) =
        some_or_return!(CLIP_CLIPBOARD.with(|cell| cell.borrow().clone()), false);
    if entries.is_empty() {
        return false;
    }
    // T-FIX-2021230：跨工程采样率不一致时换算采样偏移；披露由派发层
    // 并入成功回执（此处 toast 会被派发层覆盖）。
    let _ = clipboard_paste_prepare_entries(&mut entries, source_hz, project.sample_rate().hz());
    // 缺资产先于目标轨校验响亮拒绝：派发层据同一谓词决定不以通用
    // 「粘贴未生效」toast 覆盖这里的具体原因。
    if let Some(missing) = clipboard_paste_missing_audio_asset(&entries, &project.assets) {
        report_clipboard_paste_missing_asset(ui, &missing);
        return false;
    }
    let track_id = some_or_return!(
        selected_track_id(ui).and_then(|s| s.parse::<yeban_model::EntityId>().ok()),
        false
    );
    if track_id == project.master_bus_track_id || !project.tracks.contains_key(&track_id) {
        return false;
    }
    if let Some(disclosure) = frozen_clip_paste_disclosure(&entries, project, track_id) {
        report_clipboard_paste_frozen(ui, &disclosure);
        return false;
    }
    let (ops, new_ids, renumbered_cues) = match clipboard_paste_ops_for_entries_with_cues(
        &entries,
        &project.assets,
        &clipboard_paste_display_tracks(project),
        track_id,
        playhead_tick(ui),
        Some(project),
    ) {
        Ok(built) => built,
        Err(ClipboardPasteError::MissingAsset(missing)) => {
            report_clipboard_paste_missing_asset(ui, &missing);
            return false;
        }
        Err(ClipboardPasteError::TrackOutOfRange) => {
            report_rejected_with_reason(
                ui,
                "粘贴片段",
                "相对轨偏移超出轨道范围，请先选中更靠上的轨道再粘贴",
            );
            return false;
        }
        Err(ClipboardPasteError::TrackKindMismatch {
            clip_kind,
            track_kind,
        }) => {
            report_rejected_with_reason(
                ui,
                "粘贴片段",
                &clipboard_paste_kind_mismatch_reason(clip_kind, track_kind),
            );
            return false;
        }
    };
    if ops.is_empty() {
        return false;
    }
    if port.commit_ops(now_ms(), "paste clip", ops).is_err() {
        return false;
    }
    LAST_PASTED_CUE_RENUMBERS.with(|slot| *slot.borrow_mut() = renumbered_cues);
    let new_ids: Vec<String> = new_ids.iter().map(ToString::to_string).collect();
    let primary = new_ids.first().cloned().unwrap_or_default();
    apply_clip_selection(ui, &new_ids, &primary);
    refresh_undo_window(ui, port, true);
    true
}

/// 菜单/快捷键共用的**派发**：按当前卷帘选区决定音符或片段（T-FIX-972）。
pub fn clipboard_copy_from_context(ui: &MainWindow, project: &yeban_model::YebanProjectV1) -> bool {
    if selected_note_ids_for_ops(ui).is_some() {
        let count = clipboard_copy_notes(ui, project);
        report_note_clipboard(ui, NoteClipboardVerb::Copy, count);
        return count > 0;
    }
    if let Some(disclosure) = frozen_clip_selection_for_ui(ui, project) {
        report_clipboard_copy_frozen(ui, &disclosure);
        return false;
    }
    if clipboard_copy_selected(ui, project) {
        report_clipboard(ui, ClipboardVerb::Copy, true);
        return true;
    }
    // T-FIX-2020545 / ISS-MY9V42IZ-921960：选集非空但全部已不在工程里
    // （如复制后撤销）时响亮拒绝并清空选集，绝不静默改复制自动化。
    let stale_selection = selected_clip_ulids_or_primary(ui);
    if !stale_selection.is_empty()
        && stale_selection
            .iter()
            .all(|ulid| clip_placement_for(project, ulid).is_none())
    {
        ui.set_selected_clip_ulids(strings(&[]));
        ui.set_selected_clip_ulid("".into());
        refresh_timeline_block_selected(ui);
        report_rejected_with_reason(
            ui,
            "复制片段",
            "选中的片段已不在工程里（可能已被撤销），选集已清空，未复制任何内容",
        );
        return false;
    }
    // 无音符/片段选区时回落自动化：复制选中轨的全部泳道点集（T-FIX-2016159）。
    // 选中轨无自动化点时 `clipboard_copy_automation` 返回 0，仍走片段失败回执。
    if clipboard_copy_automation(ui, project) > 0 {
        return true;
    }
    report_clipboard(ui, ClipboardVerb::Copy, false);
    false
}

/// 粘贴走音符分支、自动化分支还是片段分支（T-FIX-2015984，ISS-MXFM3IFC-B0727C；
/// 自动化分支由 T-FIX-2016159 追加）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PasteRoute {
    /// 粘贴音符剪贴板里的音符。
    Notes,
    /// 粘贴自动化剪贴板里的曲线点集。
    Automation,
    /// 粘贴片段剪贴板里的片段。
    Clip,
}

/// 粘贴分支的**唯一判据**（纯函数，T-FIX-2015984）：音符分支只有在其剪贴板
/// 非空时才能粘出东西；旧口径仅凭“卷帘里有音符选区”就进音符分支，剪贴板
/// 为空时会直接失败返回、永远够不着片段粘贴——Ctrl+V 在片段已复制时仍无
/// 效果。选区不参与本判据：无选区但音符剪贴板非空时仍走音符分支（既有行
/// 为），有选区但音符剪贴板为空时一律回落片段分支。
/// T-FIX-2016159 追加自动化分支：三类剪贴板互斥（复制任一类清空其余两类），
/// 但判据仍按音符 > 自动化 > 片段的固定优先级分流——双非空（理论上不应
/// 出现）时保持旧行为（音符优先），自动化非空时进自动化分支。
#[must_use]
pub fn paste_route(
    note_clipboard_non_empty: bool,
    automation_clipboard_non_empty: bool,
) -> PasteRoute {
    if note_clipboard_non_empty {
        PasteRoute::Notes
    } else if automation_clipboard_non_empty {
        PasteRoute::Automation
    } else {
        PasteRoute::Clip
    }
}

#[cfg(test)]
mod paste_route_tests {
    use super::{PasteRoute, paste_route};

    #[test]
    fn empty_note_clipboard_always_falls_back_to_clip_paste() {
        // ISS-MXFM3IFC-B0727C：仅有音符选区、音符剪贴板为空时，Ctrl+V 不得
        // 直接失败，必须回落片段粘贴。
        assert_eq!(paste_route(false, false), PasteRoute::Clip);
    }

    #[test]
    fn non_empty_note_clipboard_takes_note_branch() {
        assert_eq!(paste_route(true, false), PasteRoute::Notes);
    }

    #[test]
    fn non_empty_automation_clipboard_takes_automation_branch() {
        // T-FIX-2016159：音符剪贴板为空、自动化剪贴板非空时走自动化分支。
        assert_eq!(paste_route(false, true), PasteRoute::Automation);
    }

    #[test]
    fn note_branch_wins_when_both_clipboards_non_empty() {
        // 三类剪贴板互斥，双非空理论上不应出现；一旦出现保持旧行为（音符优先）。
        assert_eq!(paste_route(true, true), PasteRoute::Notes);
    }
}

#[cfg(test)]
mod clipboard_paste_asset_tests {
    use super::{
        ClipboardPasteError, clipboard_paste_missing_audio_asset, clipboard_paste_ops_for_entries,
        clipboard_paste_prepare_entries, clipboard_paste_rescale_offset_samples,
        clipboard_paste_sample_rate_disclosure,
    };
    use std::collections::BTreeMap;
    use yeban_model::project::{
        AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, MediaKind, TrackKind,
    };
    use yeban_model::{AssetHash, EntityId};

    fn placement(clip_id: EntityId) -> ClipPlacement {
        ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks: 960,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        }
    }

    fn audio_entry(
        asset: AssetHash,
    ) -> (
        ClipPoolEntry,
        ClipPlacement,
        EntityId,
        Option<yeban_model::PlacementCue>,
    ) {
        let entry = ClipPoolEntry {
            id: EntityId::new(),
            name: "跨工程音频".to_owned(),
            content: ClipContent::Audio {
                asset,
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        };
        let base = placement(entry.id);
        (entry, base, EntityId::new(), None)
    }

    fn midi_entry() -> (
        ClipPoolEntry,
        ClipPlacement,
        EntityId,
        Option<yeban_model::PlacementCue>,
    ) {
        let entry = ClipPoolEntry {
            id: EntityId::new(),
            name: "MIDI 片段".to_owned(),
            content: ClipContent::Midi {
                notes: BTreeMap::new(),
            },
        };
        let base = placement(entry.id);
        (entry, base, EntityId::new(), None)
    }

    fn assets_with(hash: &AssetHash) -> BTreeMap<AssetHash, AssetMetadata> {
        BTreeMap::from([(
            hash.clone(),
            AssetMetadata {
                hash: hash.clone(),
                original_path: "imported.wav".to_owned(),
                byte_len: 4,
                media_kind: MediaKind::Audio,
                license: "test".to_owned(),
                frames: None,
                sample_rate: None,
            },
        )])
    }

    #[test]
    fn missing_asset_audio_paste_is_rejected_without_ops() {
        // 裁决 3683 F-01：工程 A 复制的音频片段粘到无该资产的工程 B，
        // 必须整组拒绝且不产出任何 ops（调用方无从建片段）。
        let hash = AssetHash::of_bytes(b"source-project-audio");
        let entries = vec![audio_entry(hash.clone())];
        let assets = BTreeMap::new();
        assert_eq!(
            clipboard_paste_missing_audio_asset(&entries, &assets),
            Some(hash.clone())
        );
        let track = entries[0].2;
        let result = clipboard_paste_ops_for_entries(
            &entries,
            &assets,
            &[(track, TrackKind::Audio)],
            track,
            960,
        );
        assert_eq!(result.err(), Some(ClipboardPasteError::MissingAsset(hash)));
    }

    #[test]
    fn present_asset_audio_paste_succeeds() {
        let hash = AssetHash::of_bytes(b"source-project-audio");
        let entries = vec![audio_entry(hash.clone())];
        let assets = assets_with(&hash);
        assert_eq!(clipboard_paste_missing_audio_asset(&entries, &assets), None);
        let track = entries[0].2;
        let (ops, new_ids) = clipboard_paste_ops_for_entries(
            &entries,
            &assets,
            &[(track, TrackKind::Audio)],
            track,
            960,
        )
        .expect("资产在位时粘贴应成功");
        assert_eq!(ops.len(), 2, "AddClip + AddClipPlacement");
        assert_eq!(new_ids.len(), 1);
        let yeban_model::ops::Op::AddClip { clip } = &ops[0] else {
            panic!("首步应为 AddClip，实测 {:?}", ops[0]);
        };
        assert!(
            matches!(&clip.content, ClipContent::Audio { asset, .. } if *asset == hash),
            "粘贴副本应引用同一资产哈希"
        );
    }

    #[test]
    fn midi_paste_is_unaffected_by_missing_assets() {
        let entries = vec![midi_entry()];
        let assets = BTreeMap::new();
        assert_eq!(clipboard_paste_missing_audio_asset(&entries, &assets), None);
        let track = entries[0].2;
        let (ops, new_ids) = clipboard_paste_ops_for_entries(
            &entries,
            &assets,
            &[(track, TrackKind::Midi)],
            track,
            960,
        )
        .expect("MIDI 粘贴不受资产校验影响");
        assert_eq!(ops.len(), 2);
        assert_eq!(new_ids.len(), 1);
    }

    #[test]
    fn cross_track_paste_keeps_relative_track_offset() {
        // T-FIX-2020528：锚点（首条）来源轨对齐选中轨，其余保持相对偏移；
        // 偏移落到轨道范围之外整组拒绝。
        let track_a = EntityId::new();
        let track_b = EntityId::new();
        let track_c = EntityId::new();
        let display = [
            (track_a, TrackKind::Midi),
            (track_b, TrackKind::Midi),
            (track_c, TrackKind::Midi),
        ];
        let mut first = midi_entry();
        first.2 = track_a;
        let mut second = midi_entry();
        second.2 = track_b;
        let entries = vec![first, second];
        let (ops, _) =
            clipboard_paste_ops_for_entries(&entries, &BTreeMap::new(), &display, track_b, 0)
                .expect("相对轨粘贴应成功");
        let targets: Vec<EntityId> = ops
            .iter()
            .filter_map(|op| match op {
                yeban_model::ops::Op::AddClipPlacement { track_id, .. } => Some(*track_id),
                _ => None,
            })
            .collect();
        assert_eq!(targets, vec![track_b, track_c]);
        let out_of_range =
            clipboard_paste_ops_for_entries(&entries, &BTreeMap::new(), &display, track_c, 0);
        assert_eq!(
            out_of_range.err(),
            Some(ClipboardPasteError::TrackOutOfRange)
        );
    }

    #[test]
    fn paste_copies_placement_cue_to_new_placement() {
        // T-FIX-2020598：含 placement cue 的片段粘贴后，新摆放必须带同一
        // cue（SetClipPlacementCue 指向新摆放 id），不再静默丢失。
        let mut entry = midi_entry();
        entry.3 = Some(yeban_model::PlacementCue {
            name: "Opening".to_owned(),
            number: "A1".to_owned(),
            notes: "stage left".to_owned(),
            standby: true,
        });
        let track = entry.2;
        let entries = vec![entry];
        let (ops, new_ids) = clipboard_paste_ops_for_entries(
            &entries,
            &BTreeMap::new(),
            &[(track, TrackKind::Midi)],
            track,
            960,
        )
        .expect("带 cue 粘贴应成功");
        assert_eq!(
            ops.len(),
            3,
            "AddClip + AddClipPlacement + SetClipPlacementCue"
        );
        let yeban_model::ops::Op::SetClipPlacementCue {
            placement_id,
            old_cue,
            new_cue,
            ..
        } = &ops[2]
        else {
            panic!("第三步应为 SetClipPlacementCue，实测 {:?}", ops[2]);
        };
        assert_eq!(*placement_id, new_ids[0]);
        assert_eq!(*old_cue, None);
        let cue = new_cue.as_ref().expect("cue 必须联动复制");
        assert_eq!(cue.number, "A1");
        assert_eq!(cue.name, "Opening");
        assert_eq!(cue.notes, "stage left");
        assert!(cue.standby);
    }

    #[test]
    fn cross_project_paste_rescales_offset_and_discloses_rate_mismatch() {
        // T-FIX-2021230：44.1k 工程复制（offset 441 帧 = 10ms）粘到 48k
        // 工程，偏移须换算为 480 帧保持时长，且回执披露两率不一致。
        assert_eq!(
            clipboard_paste_rescale_offset_samples(Some(441), 44_100, 48_000),
            Some(480)
        );
        assert_eq!(
            clipboard_paste_rescale_offset_samples(Some(-441), 44_100, 48_000),
            Some(-480)
        );
        assert_eq!(
            clipboard_paste_rescale_offset_samples(None, 44_100, 48_000),
            None
        );
        assert_eq!(
            clipboard_paste_rescale_offset_samples(Some(441), 48_000, 48_000),
            Some(441)
        );
        assert_eq!(
            clipboard_paste_rescale_offset_samples(Some(441), 0, 48_000),
            Some(441)
        );
        // 换算超合法上限时钳到上限，不产出会被模型拒绝的摆放。
        assert_eq!(
            clipboard_paste_rescale_offset_samples(Some(4_800), 44_100, 192_000),
            Some(4_800)
        );
        let disclosure = clipboard_paste_sample_rate_disclosure(44_100, 48_000, true, true)
            .expect("不一致且有音频/偏移时必须披露");
        assert!(disclosure.contains("44100"), "{disclosure}");
        assert!(disclosure.contains("48000"), "{disclosure}");
        assert!(disclosure.contains("重采样"), "{disclosure}");
        assert_eq!(
            clipboard_paste_sample_rate_disclosure(48_000, 48_000, true, true),
            None
        );
        assert_eq!(
            clipboard_paste_sample_rate_disclosure(44_100, 48_000, false, false),
            None
        );
        let offset_only = clipboard_paste_sample_rate_disclosure(44_100, 48_000, false, true)
            .expect("仅偏移时也须披露换算");
        assert!(!offset_only.contains("重采样"), "{offset_only}");
        // 端到端：prepare 换算后 builder 产出的摆放带换算后偏移。
        let hash = AssetHash::of_bytes(b"source-project-audio");
        let mut entries = vec![audio_entry(hash.clone())];
        entries[0].1.offset_samples = Some(441);
        let assets = assets_with(&hash);
        let disclosure = clipboard_paste_prepare_entries(&mut entries, 44_100, 48_000);
        assert!(disclosure.is_some());
        let track = entries[0].2;
        let (ops, _) = clipboard_paste_ops_for_entries(
            &entries,
            &assets,
            &[(track, yeban_model::project::TrackKind::Audio)],
            track,
            960,
        )
        .expect("资产在位时粘贴应成功");
        let yeban_model::ops::Op::AddClipPlacement { placement, .. } = &ops[1] else {
            panic!("第二步应为 AddClipPlacement，实测 {:?}", ops[1]);
        };
        assert_eq!(placement.offset_samples, Some(480));
    }

    #[test]
    fn mixed_group_with_one_missing_asset_is_rejected_wholly() {
        // 混合组任一音频缺资产即整组拒绝，不部分粘贴 MIDI 条目。
        let hash = AssetHash::of_bytes(b"source-project-audio");
        let entries = vec![midi_entry(), audio_entry(hash.clone())];
        let track = entries[0].2;
        let result = clipboard_paste_ops_for_entries(
            &entries,
            &BTreeMap::new(),
            &[(track, TrackKind::Midi)],
            track,
            960,
        );
        assert_eq!(result.err(), Some(ClipboardPasteError::MissingAsset(hash)));
    }

    #[test]
    fn midi_clip_paste_onto_audio_track_is_rejected_without_ops() {
        // T-FIX-2021229：跨工程复制的 MIDI 片段粘到音频轨必须整组拒绝，
        // 不产出任何 ops（旧行为直接落盘成音频轨上的 MIDI 片段）。
        let entries = vec![midi_entry()];
        let anchor = EntityId::new();
        let result = clipboard_paste_ops_for_entries(
            &entries,
            &BTreeMap::new(),
            &[(anchor, TrackKind::Audio)],
            anchor,
            960,
        );
        assert_eq!(
            result.err(),
            Some(ClipboardPasteError::TrackKindMismatch {
                clip_kind: TrackKind::Midi,
                track_kind: TrackKind::Audio,
            })
        );
    }

    #[test]
    fn audio_clip_paste_onto_midi_track_is_rejected_without_ops() {
        // T-FIX-2021229 反向：资产在位的音频片段粘到 MIDI 轨同样拒绝。
        let hash = AssetHash::of_bytes(b"source-project-audio");
        let entries = vec![audio_entry(hash.clone())];
        let assets = assets_with(&hash);
        let anchor = EntityId::new();
        let result = clipboard_paste_ops_for_entries(
            &entries,
            &assets,
            &[(anchor, TrackKind::Midi)],
            anchor,
            960,
        );
        assert_eq!(
            result.err(),
            Some(ClipboardPasteError::TrackKindMismatch {
                clip_kind: TrackKind::Audio,
                track_kind: TrackKind::Midi,
            })
        );
    }

    #[test]
    fn relative_offset_landing_on_wrong_kind_rejects_whole_group() {
        // T-FIX-2021229：相对轨偏移使第二条落到音频轨时整组拒绝，
        // 第一条（落点合法）也不部分粘贴。
        let track_a = EntityId::new();
        let track_b = EntityId::new();
        let track_c = EntityId::new();
        let display = [
            (track_a, TrackKind::Midi),
            (track_b, TrackKind::Midi),
            (track_c, TrackKind::Audio),
        ];
        let mut first = midi_entry();
        first.2 = track_a;
        let mut second = midi_entry();
        second.2 = track_b;
        let entries = vec![first, second];
        let result =
            clipboard_paste_ops_for_entries(&entries, &BTreeMap::new(), &display, track_b, 0);
        assert_eq!(
            result.err(),
            Some(ClipboardPasteError::TrackKindMismatch {
                clip_kind: TrackKind::Midi,
                track_kind: TrackKind::Audio,
            })
        );
    }
}

/// 菜单/快捷键共用的粘贴派发：音符剪贴板非空 ⇒ 音符；自动化剪贴板非空 ⇒
/// 自动化；否则片段（T-FIX-2015984：仅有音符选区、音符剪贴板为空时回落片段，
/// 不再直接失败；T-FIX-2016159 追加自动化分支）。
pub fn clipboard_paste_from_context(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> bool {
    match paste_route(
        note_clipboard_has_content(),
        automation_clipboard_has_content(),
    ) {
        PasteRoute::Notes => {
            let count = clipboard_paste_notes(ui, port, project);
            if count > 0 {
                report_note_clipboard(ui, NoteClipboardVerb::Paste, count);
            } else {
                report_note_paste_failure(ui, note_paste_failure_reason(project, ui));
            }
            count > 0
        }
        PasteRoute::Automation => clipboard_paste_automation(ui, port, project) > 0,
        PasteRoute::Clip => {
            let ok = clipboard_paste(ui, port, project);
            let cue_renumbers = if ok {
                LAST_PASTED_CUE_RENUMBERS.with(|slot| slot.borrow().clone())
            } else {
                Vec::new()
            };
            // 缺资产拒绝已由 clipboard_paste 给出具体原因，不以通用回执覆盖。
            let missing_asset = !ok
                && CLIP_CLIPBOARD.with(|cell| {
                    cell.borrow().as_ref().is_some_and(|(entries, _)| {
                        clipboard_paste_missing_audio_asset(entries, &project.assets).is_some()
                    })
                });
            // 类型不符拒绝已由 clipboard_paste 给出具体原因，同样不覆盖。
            let kind_mismatch = !ok
                && selected_track_id(ui)
                    .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
                    .is_some_and(|anchor| {
                        CLIP_CLIPBOARD.with(|cell| {
                            cell.borrow().as_ref().is_some_and(|(entries, _)| {
                                clipboard_paste_kind_mismatch(
                                    entries,
                                    &clipboard_paste_display_tracks(project),
                                    anchor,
                                )
                                .is_some()
                            })
                        })
                    });
            let frozen_target = !ok
                && selected_track_id(ui)
                    .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
                    .is_some_and(|anchor| {
                        CLIP_CLIPBOARD.with(|cell| {
                            cell.borrow().as_ref().is_some_and(|(entries, _)| {
                                frozen_clip_paste_disclosure(entries, project, anchor).is_some()
                            })
                        })
                    });
            let clipboard_empty = CLIP_CLIPBOARD.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .is_none_or(|(entries, _)| entries.is_empty())
            });
            if !missing_asset && !kind_mismatch && !frozen_target {
                if !ok && clipboard_empty {
                    report_clipboard_paste_empty(ui);
                    return false;
                }
                // T-FIX-2020598：粘贴联动复制了 placement cue 时披露条数
                // 与编号与原件相同这一事实，请按需改号。
                let pasted_cues = if ok {
                    CLIP_CLIPBOARD.with(|cell| {
                        cell.borrow().as_ref().map_or(0, |(entries, _)| {
                            entries
                                .iter()
                                .filter(|(_, _, _, cue)| cue.is_some())
                                .count()
                        })
                    })
                } else {
                    0
                };
                // T-FIX-2021230：采样率不一致披露并入成功回执，不静默接受。
                let rate_disclosure = if ok {
                    CLIP_CLIPBOARD.with(|cell| {
                        cell.borrow().as_ref().and_then(|(entries, source_hz)| {
                            clipboard_paste_sample_rate_disclosure(
                                *source_hz,
                                project.sample_rate().hz(),
                                entries.iter().any(|(entry, _, _, _)| {
                                    matches!(
                                        entry.content,
                                        yeban_model::project::ClipContent::Audio { .. }
                                    )
                                }),
                                entries.iter().any(|(_, placement, _, _)| {
                                    placement.offset_samples.is_some_and(|offset| offset != 0)
                                }),
                            )
                        })
                    })
                } else {
                    None
                };
                let renumber_disclosure = if cue_renumbers.is_empty() {
                    String::new()
                } else {
                    let pairs: Vec<String> = cue_renumbers
                        .iter()
                        .take(6)
                        .map(|(old, new)| format!("{old}→{new}"))
                        .collect();
                    let more = if cue_renumbers.len() > 6 { "…" } else { "" };
                    format!("，已自动重编号：{}{more}", pairs.join("、"))
                };
                match (pasted_cues > 0, rate_disclosure) {
                    (true, Some(disclosure)) => report_notice(
                        ui,
                        &format!(
                            "[剪贴板] 已粘贴片段（含 {pasted_cues} 条 placement cue{renumber_disclosure}；{disclosure}）"
                        ),
                        false,
                    ),
                    (true, None) => report_notice(
                        ui,
                        &format!(
                            "[剪贴板] 已粘贴片段（含 {pasted_cues} 条 placement cue{renumber_disclosure}）"
                        ),
                        false,
                    ),
                    (false, Some(disclosure)) => {
                        report_notice(ui, &format!("[剪贴板] 已粘贴片段（{disclosure}）"), false)
                    }
                    (false, None) => report_clipboard(ui, ClipboardVerb::Paste, ok),
                }
            }
            ok
        }
    }
}

/// 菜单/快捷键共用的剪切派发：与复制同一选区口径（音符 → 片段 → 自动化）；
/// 无音符/片段选区且选中轨有自动化点时剪切自动化点集（T-FIX-2019394）。
pub fn clipboard_cut_from_context(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> bool {
    if selected_note_ids_for_ops(ui).is_some() {
        let count = clipboard_cut_notes(ui, port, project);
        report_note_clipboard(ui, NoteClipboardVerb::Cut, count);
        return count > 0;
    }
    if let Some(disclosure) =
        frozen_clip_selection_disclosure(project, &selected_clip_ulids_or_primary(ui))
    {
        report_clipboard_cut_frozen(ui, &disclosure);
        return false;
    }
    if clipboard_cut(ui, port, project) {
        report_clipboard(ui, ClipboardVerb::Cut, true);
        return true;
    }
    // 片段未剪成（无片段选区）时回落自动化：剪切回执已由该分支给出。
    if clipboard_cut_automation(ui, port, project) > 0 {
        return true;
    }
    report_clipboard(ui, ClipboardVerb::Cut, false);
    false
}

/// 粘贴的一条摆放 ⇒ 待提交的 `AddClip` ＋ `AddClipPlacement`（纯函数，有判据）。
#[must_use]
pub fn clipboard_paste_ops_for_entry(
    entry: &yeban_model::project::ClipPoolEntry,
    base: &yeban_model::project::ClipPlacement,
    track_id: yeban_model::EntityId,
    start_tick: u64,
    cue: Option<&yeban_model::PlacementCue>,
) -> (Vec<yeban_model::ops::Op>, yeban_model::EntityId) {
    let new_clip_id = yeban_model::EntityId::new();
    let content = match &entry.content {
        yeban_model::project::ClipContent::Midi { notes } => {
            let mut fresh = std::collections::BTreeMap::new();
            for note in notes.values() {
                let mut copy = note.clone();
                copy.id = yeban_model::EntityId::new();
                fresh.insert(copy.id, copy);
            }
            yeban_model::project::ClipContent::Midi { notes: fresh }
        }
        yeban_model::project::ClipContent::Audio {
            asset,
            gain_db,
            stretch_ratio,
            pitch_shift_cents,
            reverse,
            pan,
            send_db,
        } => yeban_model::project::ClipContent::Audio {
            asset: asset.clone(),
            gain_db: *gain_db,
            stretch_ratio: *stretch_ratio,
            pitch_shift_cents: *pitch_shift_cents,
            reverse: *reverse,
            pan: *pan,
            send_db: *send_db,
        },
    };
    let new_entry = yeban_model::project::ClipPoolEntry {
        id: new_clip_id,
        name: entry.name.clone(),
        content,
    };
    let placement = yeban_model::project::ClipPlacement {
        id: yeban_model::EntityId::new(),
        clip_id: new_clip_id,
        start_tick,
        duration_ticks: base.duration_ticks,
        loop_config: base.loop_config,
        muted: false,
        solo: false,
        offset_samples: base.offset_samples,
        fade_in_ticks: base.fade_in_ticks,
        fade_out_ticks: base.fade_out_ticks,
        source_start_samples: base.source_start_samples,
    };
    let placement_id = placement.id;
    let mut ops = vec![
        yeban_model::ops::Op::AddClip { clip: new_entry },
        yeban_model::ops::Op::AddClipPlacement {
            track_id,
            placement,
        },
    ];
    // T-FIX-2020598：placement cue 随片段联动复制到新摆放（编号与原件
    // 相同，调用方 toast 披露请按需改号），不再静默丢失。
    if let Some(cue) = cue {
        ops.push(yeban_model::ops::Op::SetClipPlacementCue {
            track_id,
            placement_id,
            old_cue: None,
            new_cue: Some(cue.clone()),
        });
    }
    (ops, placement_id)
}

/// 剪切 = 复制 + 删除（**一次**撤销同时回滚两者）。
pub fn clipboard_cut(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> bool {
    let selected = selected_clip_ulids_or_primary(ui);
    if frozen_clip_selection_disclosure(project, &selected).is_some() {
        return false;
    }
    if !clipboard_copy_selected(ui, project) {
        return false;
    }
    let ops = clip_delete_ops_for_many(project, &selected);
    if ops.is_empty() {
        return false;
    }
    if port.commit_ops(now_ms(), "cut clip", ops).is_err() {
        return false;
    }
    apply_clip_selection(ui, &[], "");
    clear_region_card(ui);
    refresh_undo_window(ui, port, true);
    true
}

/// 把**卷帘音符选区**解析成完整音符副本（复制 / 剪切共用）。
#[must_use]
pub fn note_clipboard_notes_for(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
) -> Vec<yeban_model::MidiNote> {
    use std::collections::BTreeSet;
    let targets: BTreeSet<yeban_model::EntityId> = selected_ulids
        .iter()
        .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut notes = Vec::new();
    let mut seen: BTreeSet<yeban_model::EntityId> = BTreeSet::new();
    for entry in project.clip_pool.values() {
        let clip_notes = some_or_continue!(entry.content.notes());
        for (note_id, note) in clip_notes {
            if targets.contains(note_id) && seen.insert(*note_id) {
                notes.push(note.clone());
            }
        }
    }
    notes
}

/// 剪切载荷 = 完整音符副本 ＋ 待提交的 `DeleteNote` 批。
#[must_use]
pub fn note_cut_payload_for(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
) -> (Vec<yeban_model::MidiNote>, Vec<yeban_model::ops::Op>) {
    let notes = note_clipboard_notes_for(project, selected_ulids);
    if notes.is_empty() {
        return (Vec::new(), Vec::new());
    }
    (notes, delete_ops_for(project, selected_ulids))
}

/// 音符粘贴：把剪贴板里的音符整组落到**目标 MIDI 片段**的播放头处（纯函数，有判据）。
pub fn note_paste_ops_for(
    project: &yeban_model::YebanProjectV1,
    clipboard: &[yeban_model::MidiNote],
    target_clip_ulid: &str,
    playhead_tick: u64,
) -> (Vec<yeban_model::ops::Op>, Vec<yeban_model::EntityId>) {
    if clipboard.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Some((track_id, _, placement)) = clip_placement_for(project, target_clip_ulid) else {
        return (Vec::new(), Vec::new());
    };
    let entry = some_or_return!(
        project.clip_pool.get(&placement.clip_id),
        (Vec::new(), Vec::new())
    );
    if !matches!(
        &entry.content,
        yeban_model::project::ClipContent::Midi { .. }
    ) {
        return (Vec::new(), Vec::new());
    }
    let clip_start = placement.start_tick;
    let clip_end = clip_start.saturating_add(placement.duration_ticks);
    if playhead_tick < clip_start || playhead_tick >= clip_end {
        return (Vec::new(), Vec::new());
    }
    let base_local = playhead_tick.saturating_sub(clip_start);
    let anchor = clipboard
        .iter()
        .map(|note| note.start_tick)
        .min()
        .unwrap_or(0);
    let mut ops = Vec::with_capacity(clipboard.len());
    let mut ids = Vec::with_capacity(clipboard.len());
    for note in clipboard {
        let mut copy = note.clone();
        copy.id = yeban_model::EntityId::new();
        copy.start_tick = base_local.saturating_add(note.start_tick.saturating_sub(anchor));
        ids.push(copy.id);
        ops.push(yeban_model::ops::Op::AddNote {
            track_id,
            clip_id: placement.clip_id,
            note: copy,
        });
    }
    (ops, ids)
}

/// [`NoteClipboardVerb`] 的**唯一**用户可见出口（键盘 / 菜单共用，⛔ 不静默）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NoteClipboardVerb {
    /// `Cmd/Ctrl+C` 且卷帘有音符选区。
    Copy,
    /// `Cmd/Ctrl+V` 且音符剪贴板非空。
    Paste,
    /// `Cmd/Ctrl+X` 且卷帘有音符选区。
    Cut,
}

/// 写一条**音符**剪贴板回执：成功带数量，失败给可执行的下一步。
pub fn report_note_clipboard(ui: &MainWindow, verb: NoteClipboardVerb, count: usize) {
    let (verb_word, hint) = match verb {
        NoteClipboardVerb::Copy => ("复制", "先在卷帘里选中音符再按 Ctrl+C"),
        NoteClipboardVerb::Paste => (
            "粘贴",
            "播放头不在选中的 MIDI 片段内，先在片段内定位播放头后重试",
        ),
        NoteClipboardVerb::Cut => ("剪切", "先在卷帘里选中音符再按 Ctrl+X"),
    };
    let text = if count == 0 {
        format!("[剪贴板] {verb_word}音符未生效：{hint}")
    } else {
        format!("[剪贴板] 已{verb_word} {count} 个音符")
    };
    eprintln!("[yeban-app] toast: {text}");
    crate::toast::notify(ui, text, false);
    ui.set_show_floating_toast(true);
}

/// ⭐ T-FIX-970：音符粘贴失败的可诊断原因（⛔ 不再把两件事合并成一句）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotePasteFailure {
    /// 没有选中可粘贴的 MIDI 片段。
    NoTargetClip,
    /// 播放头不在选中片段的 `[start, end)` 内 —— 给一键定位入口。
    PlayheadOutsideClip,
    /// 剪贴板与目标都合法但模型拒绝 —— ⛔ 不误报成"剪贴板为空"。
    Rejected,
}

/// 失败原因 → 面向用户的提示（纯函数，判据钉两分支文案不同且可诊断）。
#[must_use]
pub fn note_paste_failure_text(reason: NotePasteFailure) -> &'static str {
    match reason {
        NotePasteFailure::NoTargetClip => "未选中 MIDI 片段：先在卷帘里选中一个 MIDI 片段再粘贴",
        NotePasteFailure::PlayheadOutsideClip => {
            "播放头不在选中的 MIDI 片段内：点「定位到片段起点」后即可粘贴"
        }
        NotePasteFailure::Rejected => "模型拒绝粘贴：请检查片段长度或音符位置后重试",
    }
}

/// 从工程与界面现读出粘贴失败原因（唯一事实源：选中摆放 + 播放头）。
#[must_use]
pub fn note_paste_failure_reason(
    project: &yeban_model::YebanProjectV1,
    ui: &MainWindow,
) -> NotePasteFailure {
    let target = ui.get_selected_clip_ulid().to_string();
    let Some((_, _, placement)) = clip_placement_for(project, target.trim()) else {
        return NotePasteFailure::NoTargetClip;
    };
    let entry = some_or_return!(
        project.clip_pool.get(&placement.clip_id),
        NotePasteFailure::NoTargetClip
    );
    if !matches!(
        &entry.content,
        yeban_model::project::ClipContent::Midi { .. }
    ) {
        return NotePasteFailure::NoTargetClip;
    }
    let clip_start = placement.start_tick;
    let clip_end = clip_start.saturating_add(placement.duration_ticks);
    let playhead = playhead_tick(ui);
    if playhead < clip_start || playhead >= clip_end {
        return NotePasteFailure::PlayheadOutsideClip;
    }
    NotePasteFailure::Rejected
}

/// 失败回执：按原因分岔 + 越界时挂一键定位入口。错误级 ⇒ 不自动消失，动作键留得住。
pub fn report_note_paste_failure(ui: &MainWindow, reason: NotePasteFailure) {
    let text = format!("[剪贴板] 粘贴未生效：{}", note_paste_failure_text(reason));
    eprintln!("[yeban-app] toast: {text}");
    crate::toast::notify(ui, text, true);
    ui.set_show_floating_toast(true);
    let locate = reason == NotePasteFailure::PlayheadOutsideClip;
    ui.set_toast_action_visible(locate);
    ui.set_toast_action_label(if locate {
        crate::tr!("定位到片段起点").into()
    } else {
        "".into()
    });
}

/// 选中片段起点 tick —— 「定位到片段起点」动作的唯一落点（纯函数宿主侧现读）。
#[must_use]
pub fn note_paste_locate_tick(
    project: &yeban_model::YebanProjectV1,
    ui: &MainWindow,
) -> Option<u64> {
    let target = ui.get_selected_clip_ulid().to_string();
    let (_, _, placement) = clip_placement_for(project, target.trim())?;
    Some(placement.start_tick)
}

/// 音符剪贴板是否非空（派发时决定 Paste 走音符还是片段）。
#[must_use]
pub fn note_clipboard_has_content() -> bool {
    NOTE_CLIPBOARD.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|notes| !notes.is_empty())
    })
}

/// 自动化剪贴板是否非空（派发时决定 Paste 是否走自动化分支）。
#[must_use]
pub fn automation_clipboard_has_content() -> bool {
    AUTOMATION_CLIPBOARD.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|payload| !payload.is_empty())
    })
}

/// 同步「选中轨是否有可复制的自动化点」进界面（T-FIX-2019831）：编辑菜单
/// 复制/剪切的自动化回落可用态与标题档位只读该位；判据与复制载荷共用
/// [`yeban_model::automation_clipboard::track_has_automation_points`]，不另写
/// 一份条件。心跳每跳调用，值变才写（不破坏空闲不重绘）。
pub fn sync_selected_track_has_automation(ui: &MainWindow, project: &yeban_model::YebanProjectV1) {
    let has = selected_track_id(ui)
        .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
        .is_some_and(|track_id| {
            yeban_model::automation_clipboard::track_has_automation_points(project, track_id)
        });
    if ui.get_selected_track_has_automation() != has {
        ui.set_selected_track_has_automation(has);
    }
}

/// 复制选中轨的全部自动化泳道点集到自动化剪贴板；返回复制点数（`0` = 选中轨
/// 不存在 / 是主总线轨 / 没有任何带点的泳道）。复制即清空音符/片段剪贴板
/// （三类剪贴板互斥，见 `paste_route`）。
pub fn clipboard_copy_automation(ui: &MainWindow, project: &yeban_model::YebanProjectV1) -> usize {
    let Some(track_id) =
        selected_track_id(ui).and_then(|s| s.parse::<yeban_model::EntityId>().ok())
    else {
        return 0;
    };
    let Some(payload) =
        yeban_model::automation_clipboard::automation_copy_payload(project, track_id)
    else {
        return 0;
    };
    let lanes = payload.lanes.len();
    let points = payload.point_count();
    store_automation_clipboard(ui, payload);
    report_automation_clipboard(ui, lanes, points);
    points
}

/// T-FIX-2019394：把自动化载荷放进自动化槽并清空音符/片段槽、同步三类
/// `clipboard_has_*` 状态位（复制与剪切共用，互斥口径只定义一次）。
fn store_automation_clipboard(
    ui: &MainWindow,
    payload: yeban_model::automation_clipboard::AutomationClipboard,
) {
    AUTOMATION_CLIPBOARD.with(|cell| *cell.borrow_mut() = Some(payload));
    NOTE_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    CLIP_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    ui.set_clipboard_has_automation(true);
    ui.set_clipboard_has_notes(false);
    ui.set_clipboard_has_clip(false);
}

/// 剪切选中轨的全部自动化泳道点集（T-FIX-2019394，与复制同口径）：先按
/// [`automation_copy_payload`] 取载荷、提交 [`automation_cut_ops`] 删源点
/// （整批一次提交 = 一步撤销），成功后才把载荷放进自动化槽并回执。
///
/// 返回剪切的点数；`0` = 无选中轨 / 主总线轨 / 该轨没有自动化点 / 提交被拒
/// （失败原因响亮提示，既有剪贴板内容保持不变）。
pub fn clipboard_cut_automation(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> usize {
    let Some(track_id) =
        selected_track_id(ui).and_then(|s| s.parse::<yeban_model::EntityId>().ok())
    else {
        return 0;
    };
    let Some(payload) =
        yeban_model::automation_clipboard::automation_copy_payload(project, track_id)
    else {
        return 0;
    };
    let lanes = payload.lanes.len();
    let points = payload.point_count();
    let ops = yeban_model::automation_clipboard::automation_cut_ops(&payload);
    if ops.is_empty() {
        return 0;
    }
    if port.commit_ops(now_ms(), "cut automation", ops).is_err() {
        report_rejected(ui, "剪切自动化");
        return 0;
    }
    store_automation_clipboard(ui, payload);
    refresh_undo_window(ui, port, true);
    crate::help::refresh_active_lesson(ui, port);
    report_automation_cut(ui, lanes, points);
    points
}

/// `clipboard_cut_automation` 的 `UndoPort` 版（Batch 17 #4：先读规划释放借用，再提交防 `RefCell` 双借 panic）。
pub fn clipboard_cut_automation_from_port(ui: &MainWindow, port: &Rc<UndoPort>) -> usize {
    let Some(track_id) =
        selected_track_id(ui).and_then(|s| s.parse::<yeban_model::EntityId>().ok())
    else {
        return 0;
    };
    let Some(payload) = port
        .with_project(|project| {
            yeban_model::automation_clipboard::automation_copy_payload(project, track_id)
        })
        .flatten()
    else {
        return 0;
    };
    let lanes = payload.lanes.len();
    let points = payload.point_count();
    let ops = yeban_model::automation_clipboard::automation_cut_ops(&payload);
    if ops.is_empty() {
        return 0;
    }
    if port.commit_ops(now_ms(), "cut automation", ops).is_err() {
        report_rejected(ui, "剪切自动化");
        return 0;
    }
    store_automation_clipboard(ui, payload);
    refresh_undo_window(ui, port, true);
    crate::help::refresh_active_lesson(ui, port);
    report_automation_cut(ui, lanes, points);
    points
}

/// 粘贴自动化剪贴板到当前选中轨的播放头（**一次**提交 = 一步撤销；同 tick
/// 已有点先删后贴）。返回已粘贴点数；`0` = 无剪贴板 / 无目标轨 / 全部拒绝
/// （拒绝原因已由 toast 提示）。
pub fn clipboard_paste_automation(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> usize {
    let Some(payload) = AUTOMATION_CLIPBOARD.with(|cell| cell.borrow().clone()) else {
        return 0;
    };
    let Some(track_id) =
        selected_track_id(ui).and_then(|s| s.parse::<yeban_model::EntityId>().ok())
    else {
        report_clipboard(ui, ClipboardVerb::Paste, false);
        return 0;
    };
    if track_id == project.master_bus_track_id || !project.tracks.contains_key(&track_id) {
        report_clipboard(ui, ClipboardVerb::Paste, false);
        return 0;
    }
    let plan = yeban_model::automation_clipboard::automation_paste_ops(
        project,
        &payload,
        track_id,
        playhead_tick(ui),
    );
    if plan.ops.is_empty() {
        report_automation_paste_refused(ui, project, &track_id, &plan.refused);
        return 0;
    }
    if port
        .commit_ops(now_ms(), "paste automation", plan.ops)
        .is_err()
    {
        report_rejected(ui, "粘贴自动化");
        return 0;
    }
    let pasted_points: usize = plan.pasted.iter().map(|(_, count)| count).sum();
    report_automation_paste(ui, project, &track_id, pasted_points, &plan.refused);
    refresh_undo_window(ui, port, true);
    crate::help::refresh_active_lesson(ui, port);
    pasted_points
}

/// `clipboard_paste_automation` 的 `UndoPort` 版（`Action::PasteClipboard` 用；
/// Batch 17 #4：所有 `project` 只读规划都在 `with_project` 内完成并在提交前释放 `RefCell` 借用，
/// 彻底消除 `undo.rs:872` 的 `RefCell already borrowed` 崩溃）。
pub fn clipboard_paste_automation_from_port(ui: &MainWindow, port: &Rc<UndoPort>) -> usize {
    let Some(payload) = AUTOMATION_CLIPBOARD.with(|cell| cell.borrow().clone()) else {
        return 0;
    };
    let Some(track_id) =
        selected_track_id(ui).and_then(|s| s.parse::<yeban_model::EntityId>().ok())
    else {
        report_clipboard(ui, ClipboardVerb::Paste, false);
        return 0;
    };
    let playhead = playhead_tick(ui);
    enum Planned {
        InvalidTarget,
        Refused,
        Ready {
            ops: Vec<yeban_model::ops::Op>,
            pasted_points: usize,
            refused: Vec<yeban_model::automation_clipboard::AutomationPasteRefusal>,
        },
    }
    let Some(planned) = port.with_project(|project| {
        if track_id == project.master_bus_track_id || !project.tracks.contains_key(&track_id) {
            return Planned::InvalidTarget;
        }
        let plan = yeban_model::automation_clipboard::automation_paste_ops(
            project, &payload, track_id, playhead,
        );
        if plan.ops.is_empty() {
            report_automation_paste_refused(ui, project, &track_id, &plan.refused);
            return Planned::Refused;
        }
        let pasted_points: usize = plan.pasted.iter().map(|(_, count)| count).sum();
        Planned::Ready {
            ops: plan.ops,
            pasted_points,
            refused: plan.refused,
        }
    }) else {
        return 0;
    };
    match planned {
        Planned::InvalidTarget => {
            report_clipboard(ui, ClipboardVerb::Paste, false);
            0
        }
        Planned::Refused => 0,
        Planned::Ready {
            ops,
            pasted_points,
            refused,
        } => {
            if port.commit_ops(now_ms(), "paste automation", ops).is_err() {
                report_rejected(ui, "粘贴自动化");
                return 0;
            }
            let _ = port.with_project(|project| {
                report_automation_paste(ui, project, &track_id, pasted_points, &refused);
            });
            refresh_undo_window(ui, port, true);
            crate::help::refresh_active_lesson(ui, port);
            pasted_points
        }
    }
}

/// 自动化复制回执：泳道数与点数（九语，`l9!`）。
pub(super) fn report_automation_clipboard(ui: &MainWindow, lanes: usize, points: usize) {
    let lang = current_language();
    let text = crate::l9!(lang;
        format!("[剪贴板] 已复制自动化曲线：{lanes} 条泳道、{points} 个点");
        format!("[Clipboard] Copied automation curves: {points} points on {lanes} lanes");
        format!("[Presse-papiers] Courbes d'automatisation copiées : {points} points sur {lanes} pistes");
        format!("[Portapapeles] Curvas de automatización copiadas: {points} puntos en {lanes} carriles");
        format!("[Área de transferência] Curvas de automação copiadas: {points} pontos em {lanes} faixas");
        format!("[クリップボード] オートメーションカーブをコピーしました：{lanes} レーン、{points} ポイント");
        format!("[클립보드] 오토메이션 커브를 복사했습니다: {lanes}개 레인, {points}개 포인트");
        format!("[Буфер обмена] Скопированы кривые автоматизации: {points} точек на {lanes} дорожках");
        format!("[Zwischenablage] Automationskurven kopiert: {points} Punkte auf {lanes} Spuren"));
    eprintln!("[yeban-app] toast: {text}");
    crate::toast::notify(ui, text, false);
    ui.set_show_floating_toast(true);
}

/// 自动化剪切回执：泳道数与点数（九语，`l9!`）。T-FIX-2019394。
pub(super) fn report_automation_cut(ui: &MainWindow, lanes: usize, points: usize) {
    let lang = current_language();
    let text = crate::l9!(lang;
        format!("[剪贴板] 已剪切自动化曲线：{lanes} 条泳道、{points} 个点");
        format!("[Clipboard] Cut automation curves: {points} points on {lanes} lanes");
        format!("[Presse-papiers] Courbes d'automatisation coupées : {points} points sur {lanes} pistes");
        format!("[Portapapeles] Curvas de automatización cortadas: {points} puntos en {lanes} carriles");
        format!("[Área de transferência] Curvas de automação cortadas: {points} pontos em {lanes} faixas");
        format!("[クリップボード] オートメーションカーブを切り取りました：{lanes} レーン、{points} ポイント");
        format!("[클립보드] 오토메이션 커브를 잘라냈습니다: {lanes}개 레인, {points}개 포인트");
        format!("[Буфер обмена] Вырезаны кривые автоматизации: {points} точек на {lanes} дорожках");
        format!("[Zwischenablage] Automationskurven ausgeschnitten: {points} Punkte auf {lanes} Spuren"));
    eprintln!("[yeban-app] toast: {text}");
    crate::toast::notify(ui, text, false);
    ui.set_show_floating_toast(true);
}

/// 被拒绝泳道的九语标签（目标短名 + 原因；按原因分组，`；`/`, ` 连接）。
pub(super) fn automation_refusal_text(
    project: &yeban_model::YebanProjectV1,
    dest_track_id: &yeban_model::EntityId,
    refused: &[yeban_model::automation_clipboard::AutomationPasteRefusal],
) -> String {
    use yeban_model::automation_clipboard::AutomationPasteRefusalKind;
    let lang = current_language();
    let Some(track) = project.tracks.get(dest_track_id) else {
        return String::new();
    };
    let separator = match lang {
        crate::cli::Language::ZhCn | crate::cli::Language::JaJp => "、",
        _ => ", ",
    };
    let mut parts: Vec<String> = Vec::new();
    for kind in [
        AutomationPasteRefusalKind::CrossTrackUnsupported,
        AutomationPasteRefusalKind::TargetNotApplicable,
    ] {
        let labels: Vec<String> = refused
            .iter()
            .filter(|refusal| refusal.kind == kind)
            .map(|refusal| {
                // Use the source track referenced by the refusal target so DeviceParam
                // labels match the refused source slot instead of the destination track.
                let label_track = project
                    .tracks
                    .get(&refusal.target.track_id())
                    .unwrap_or(track);
                crate::automation::target_label_in(label_track, &refusal.target, lang)
            })
            .collect();
        if labels.is_empty() {
            continue;
        }
        let joined = labels.join(separator);
        let reason = match kind {
            AutomationPasteRefusalKind::CrossTrackUnsupported => crate::l9!(lang;
                format!("跨轨不支持：{joined}");
                format!("not supported across tracks: {joined}");
                format!("non pris en charge entre pistes : {joined}");
                format!("no compatible entre pistas: {joined}");
                format!("não suportado entre faixas: {joined}");
                format!("トラック間では対応していません：{joined}");
                format!("트랙 간에는 지원되지 않습니다: {joined}");
                format!("не поддерживается между дорожками: {joined}");
                format!("zwischen Spuren nicht unterstützt: {joined}")),
            AutomationPasteRefusalKind::TargetNotApplicable => crate::l9!(lang;
                format!("目标轨无对应目标：{joined}");
                format!("no matching target on destination track: {joined}");
                format!("aucune cible correspondante sur la piste de destination : {joined}");
                format!("sin destino equivalente en la pista de destino: {joined}");
                format!("sem destino correspondente na faixa de destino: {joined}");
                format!("貼り付け先トラックに対応するターゲットがありません：{joined}");
                format!("대상 트랙에 해당하는 대상이 없습니다: {joined}");
                format!("нет соответствующей цели на целевой дорожке: {joined}");
                format!("kein passendes Ziel auf der Zielspur: {joined}")),
        };
        parts.push(reason);
    }
    parts.join("；")
}

/// 自动化粘贴成功回执：已粘贴点数；部分拒绝时追加未粘贴的泳道与原因。
pub(super) fn report_automation_paste(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    dest_track_id: &yeban_model::EntityId,
    pasted_points: usize,
    refused: &[yeban_model::automation_clipboard::AutomationPasteRefusal],
) {
    let lang = current_language();
    let mut text = crate::l9!(lang;
        format!("[剪贴板] 已粘贴 {pasted_points} 个自动化点");
        format!("[Clipboard] Pasted {pasted_points} automation points");
        format!("[Presse-papiers] {pasted_points} points d'automatisation collés");
        format!("[Portapapeles] {pasted_points} puntos de automatización pegados");
        format!("[Área de transferência] {pasted_points} pontos de automação colados");
        format!("[クリップボード] {pasted_points} 個のオートメーションポイントを貼り付けました");
        format!("[클립보드] 오토메이션 포인트 {pasted_points}개를 붙여넣었습니다");
        format!("[Буфер обмена] Вставлено {pasted_points} точек автоматизации");
        format!("[Zwischenablage] {pasted_points} Automationspunkte eingefügt"));
    if !refused.is_empty() {
        let detail = automation_refusal_text(project, dest_track_id, refused);
        let note = crate::l9!(lang;
            format!("；未粘贴：{detail}");
            format!("; not pasted: {detail}");
            format!(" ; non collé : {detail}");
            format!("; no pegado: {detail}");
            format!("; não colado: {detail}");
            format!("；貼り付けできませんでした：{detail}");
            format!("; 붙여넣지 못했습니다: {detail}");
            format!("; не вставлено: {detail}");
            format!("; nicht eingefügt: {detail}"));
        text.push_str(&note);
    }
    eprintln!("[yeban-app] toast: {text}");
    crate::toast::notify(ui, text, false);
    ui.set_show_floating_toast(true);
}

/// 自动化粘贴全部拒绝时的回执（无 ops 提交，不走 `report_rejected`）。
pub(super) fn report_automation_paste_refused(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    dest_track_id: &yeban_model::EntityId,
    refused: &[yeban_model::automation_clipboard::AutomationPasteRefusal],
) {
    let lang = current_language();
    let detail = automation_refusal_text(project, dest_track_id, refused);
    let text = crate::l9!(lang;
        format!("[剪贴板] 自动化未粘贴：{detail}");
        format!("[Clipboard] Automation not pasted: {detail}");
        format!("[Presse-papiers] Automatisation non collée : {detail}");
        format!("[Portapapeles] Automatización no pegada: {detail}");
        format!("[Área de transferência] Automação não colada: {detail}");
        format!("[クリップボード] オートメーションを貼り付けできませんでした：{detail}");
        format!("[클립보드] 오토메이션을 붙여넣지 못했습니다: {detail}");
        format!("[Буфер обмена] Автоматизация не вставлена: {detail}");
        format!("[Zwischenablage] Automation nicht eingefügt: {detail}"));
    eprintln!("[yeban-app] toast: {text}");
    crate::toast::notify(ui, text, false);
    ui.set_show_floating_toast(true);
}

/// 复制卷帘音符选区到音符剪贴板；返回复制个数（`0` = 无有效选区）。
pub fn clipboard_copy_notes(ui: &MainWindow, project: &yeban_model::YebanProjectV1) -> usize {
    let selected = some_or_return!(selected_note_ids_for_ops(ui), 0);
    let selected: Vec<String> = selected.iter().map(ToString::to_string).collect();
    let notes = note_clipboard_notes_for(project, &selected);
    if notes.is_empty() {
        return 0;
    }
    let count = notes.len();
    NOTE_CLIPBOARD.with(|cell| *cell.borrow_mut() = Some(notes));
    CLIP_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    AUTOMATION_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    ui.set_clipboard_has_notes(true);
    ui.set_clipboard_has_clip(false);
    ui.set_clipboard_has_automation(false);
    count
}

/// 粘贴音符剪贴板到当前选中 MIDI 片段的播放头（**一次**提交 = 一步撤销）。
pub fn clipboard_paste_notes(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> usize {
    let notes = some_or_return!(NOTE_CLIPBOARD.with(|cell| cell.borrow().clone()), 0);
    let target = ui.get_selected_clip_ulid().to_string();
    let (ops, ids) = note_paste_ops_for(project, &notes, target.trim(), playhead_tick(ui));
    if ops.is_empty() {
        return 0;
    }
    if port.commit_ops(now_ms(), "paste notes", ops).is_err() {
        report_rejected(ui, "粘贴音符");
        return 0;
    }
    let selected: Vec<slint::SharedString> = ids
        .iter()
        .map(|id| id.to_canonical_string().into())
        .collect();
    let count = i32::try_from(selected.len()).unwrap_or(i32::MAX);
    set_selected_ulids_in_place(ui, selected);
    ui.set_selected_note_count(count);
    refresh_undo_window(ui, port, true);
    crate::help::refresh_active_lesson(ui, port);
    ids.len()
}

/// 剪切音符 = 复制到音符剪贴板 ＋ 一次 `DeleteNote` 批（一步撤销同时回滚两者）。
pub fn clipboard_cut_notes(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
) -> usize {
    let selected = some_or_return!(selected_note_ids_for_ops(ui), 0);
    let selected: Vec<String> = selected.iter().map(ToString::to_string).collect();
    let (notes, ops) = note_cut_payload_for(project, &selected);
    if notes.is_empty() || ops.is_empty() {
        return 0;
    }
    if port.commit_ops(now_ms(), "cut notes", ops).is_err() {
        report_rejected(ui, "剪切音符");
        return 0;
    }
    let count = notes.len();
    NOTE_CLIPBOARD.with(|cell| *cell.borrow_mut() = Some(notes));
    CLIP_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    AUTOMATION_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
    ui.set_clipboard_has_notes(true);
    ui.set_clipboard_has_clip(false);
    ui.set_clipboard_has_automation(false);
    let cleared: Vec<slint::SharedString> = Vec::new();
    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(cleared)));
    ui.set_selected_note_count(0);
    refresh_undo_window(ui, port, true);
    crate::help::refresh_active_lesson(ui, port);
    count
}

/// 切分右半片段的稳定名称：剥掉尾部历史 `(Part N)` 链取根名，右半按序号递增。
///
/// 反复切分同一片段时不再递归追加 ` (Part 2)`，名称长度保持与切分次数无关（T-FIX-2020268）。
#[must_use]
fn split_right_clip_name(current: &str) -> String {
    let mut root = current;
    let mut next_part = 2u64;
    let mut saw_part = false;
    while let Some(open) = root
        .strip_suffix(')')
        .and_then(|trimmed| trimmed.rfind(" (Part "))
    {
        let digits = &root[open + " (Part ".len()..root.len() - 1];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        let Ok(part) = digits.parse::<u64>() else {
            break;
        };
        if !saw_part {
            next_part = part.saturating_add(1);
            saw_part = true;
        }
        root = &root[..open];
    }
    if saw_part && root.is_empty() {
        return format!("Part {next_part}");
    }
    format!("{root} (Part {next_part})")
}

/// 选中剪辑的身份 + 切分点 ⇒ 待提交的**切分 op 组合**（纯函数，有判据）。
#[must_use]
pub fn clip_split_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    split_tick: u64,
) -> Option<(Vec<yeban_model::ops::Op>, String)> {
    let (track_id, _placement_id, placement) = clip_placement_for(project, selected_clip_ulid)?;
    let clip_start = placement.start_tick;
    let clip_end = placement
        .start_tick
        .saturating_add(placement.duration_ticks);
    if split_tick <= clip_start || split_tick >= clip_end {
        return None;
    }
    let left_duration = split_tick.saturating_sub(clip_start);
    let right_duration = clip_end.saturating_sub(split_tick);
    if left_duration == 0 || right_duration == 0 {
        return None;
    }
    let clip_entry = project.clip_pool.get(&placement.clip_id)?;

    let shorten_delta = -((placement.duration_ticks.saturating_sub(left_duration)) as i64);
    let mut ops = clip_duration_ops_for(project, selected_clip_ulid, shorten_delta);
    if ops.is_empty() {
        return None;
    }
    if placement.fade_in_ticks.is_some() || placement.fade_out_ticks.is_some() {
        let new_fade_in = placement
            .fade_in_ticks
            .filter(|fade| *fade > 0)
            .map(|fade| fade.min(left_duration));
        ops.insert(
            0,
            yeban_model::ops::Op::SetClipPlacementFade {
                track_id,
                placement_id: _placement_id,
                old_fade_in_ticks: placement.fade_in_ticks,
                old_fade_out_ticks: placement.fade_out_ticks,
                new_fade_in_ticks: new_fade_in,
                new_fade_out_ticks: None,
            },
        );
    }

    let right_source_start = match &clip_entry.content {
        yeban_model::project::ClipContent::Audio { .. } => {
            let split_delta_frames = project
                .tempo()
                .frames_between_ticks(
                    placement.start_tick,
                    split_tick,
                    yeban_model::PPQ,
                    project.audio_config.sample_rate.hz(),
                )
                .unwrap_or(0);
            let source = placement
                .source_start_samples
                .unwrap_or(0)
                .saturating_add(split_delta_frames);
            (source != 0).then_some(source)
        }
        yeban_model::project::ClipContent::Midi { .. } => None,
    };
    let right_clip_id = yeban_model::EntityId::new();
    let (right_content, note_ops) = match &clip_entry.content {
        yeban_model::project::ClipContent::Midi { notes } => {
            let mut right_notes = std::collections::BTreeMap::new();
            let mut n_ops = Vec::new();
            for (&nid, note) in notes {
                if note.start_tick >= left_duration {
                    n_ops.push(yeban_model::ops::Op::DeleteNote {
                        track_id,
                        clip_id: placement.clip_id,
                        note_id: nid,
                        previous_note: note.clone(),
                    });
                    let mut r_note = note.clone();
                    r_note.id = yeban_model::EntityId::new();
                    r_note.start_tick = note.start_tick - left_duration;
                    right_notes.insert(r_note.id, r_note);
                } else if note.start_tick + note.duration_ticks > left_duration {
                    let left_dur = left_duration - note.start_tick;
                    let right_dur = (note.start_tick + note.duration_ticks) - left_duration;
                    n_ops.push(yeban_model::ops::Op::SetNoteTiming {
                        track_id,
                        clip_id: placement.clip_id,
                        note_id: nid,
                        old_start_tick: note.start_tick,
                        old_duration_ticks: note.duration_ticks,
                        new_start_tick: note.start_tick,
                        new_duration_ticks: left_dur,
                    });
                    let mut r_note = note.clone();
                    r_note.id = yeban_model::EntityId::new();
                    r_note.start_tick = 0;
                    r_note.duration_ticks = right_dur;
                    right_notes.insert(r_note.id, r_note);
                }
            }
            (
                yeban_model::project::ClipContent::Midi { notes: right_notes },
                n_ops,
            )
        }
        yeban_model::project::ClipContent::Audio {
            asset,
            gain_db,
            stretch_ratio,
            pitch_shift_cents,
            ..
        } => (
            yeban_model::project::ClipContent::Audio {
                asset: asset.clone(),
                gain_db: *gain_db,
                stretch_ratio: *stretch_ratio,
                pitch_shift_cents: *pitch_shift_cents,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
            Vec::new(),
        ),
    };

    ops.extend(note_ops);

    let right_entry = yeban_model::project::ClipPoolEntry {
        id: right_clip_id,
        name: split_right_clip_name(&clip_entry.name),
        content: right_content,
    };
    ops.push(yeban_model::ops::Op::AddClip { clip: right_entry });

    let right_placement = yeban_model::project::ClipPlacement {
        id: yeban_model::EntityId::new(),
        clip_id: right_clip_id,
        start_tick: split_tick,
        duration_ticks: right_duration,
        loop_config: placement.loop_config,
        muted: placement.muted,
        solo: placement.solo,
        offset_samples: placement.offset_samples,
        fade_in_ticks: None,
        fade_out_ticks: placement
            .fade_out_ticks
            .filter(|fade| *fade > 0)
            .map(|fade| fade.min(right_duration)),
        source_start_samples: right_source_start,
    };
    let new_right_id = right_placement.id.to_string();
    ops.push(yeban_model::ops::Op::AddClipPlacement {
        track_id,
        placement: right_placement,
    });

    Some((ops, new_right_id))
}

/// 选中集 ⇒ 待提交的切分 op 批 + 每条右半的新摆放身份（多选切分的 op 构造点）。
#[must_use]
pub fn clip_split_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
    split_tick: u64,
) -> (Vec<yeban_model::ops::Op>, Vec<String>) {
    let mut ops = Vec::new();
    let mut new_right_ids = Vec::new();
    for ulid in ulids {
        if let Some((mut one, new_right_id)) = clip_split_ops_for(project, ulid, split_tick) {
            ops.append(&mut one);
            new_right_ids.push(new_right_id);
        }
    }
    (ops, new_right_ids)
}

/// `Cmd/Ctrl+T` 在播放头位置切分选中的剪辑（Logic Pro 对齐）。
pub(super) fn split_selected_clip_at_playhead(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return false;
    }
    let tick = playhead_tick(ui);
    let (ops, new_right_ids) = some_or_return!(
        port.with_project(|project| clip_split_ops_for_many(project, &selected, tick)),
        false
    );
    if ops.is_empty() {
        return false;
    }
    if port
        .commit_ops(now_ms(), "split clip at playhead", ops)
        .is_err()
    {
        report_rejected(ui, "切分片段");
        return false;
    }
    let primary = new_right_ids.first().cloned().unwrap_or_default();
    apply_clip_selection(ui, &new_right_ids, &primary);
    refresh_undo_window(ui, port, true);
    true
}

/// 选中剪辑的身份 ⇒ 待提交的 `Op::SetClipPlacementMuted`（剪辑静音的**唯一** op 构造点）。
#[must_use]
pub fn clip_mute_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
) -> Vec<yeban_model::ops::Op> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Vec::new();
    };
    vec![yeban_model::ops::Op::SetClipPlacementMuted {
        track_id,
        placement_id,
        old_muted: placement.muted,
        new_muted: !placement.muted,
    }]
}

/// 选中集 ⇒ 待提交的 `Op::SetClipPlacementMuted` 批（多选静音的 op 构造点）。
#[must_use]
pub fn clip_mute_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
) -> Vec<yeban_model::ops::Op> {
    let mut ops = Vec::new();
    for ulid in ulids {
        ops.extend(clip_mute_ops_for(project, ulid));
    }
    ops
}
/// 选中剪辑的身份 ⇒ 待提交的 `Op::SetClipPlacementSolo`（片段独奏的 op 构造点）。
#[must_use]
pub fn clip_solo_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
) -> Vec<yeban_model::ops::Op> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Vec::new();
    };
    vec![yeban_model::ops::Op::SetClipPlacementSolo {
        track_id,
        placement_id,
        old_solo: placement.solo,
        new_solo: !placement.solo,
    }]
}

/// 选中集 ⇒ 待提交的 `Op::SetClipPlacementSolo` 批（多选独奏的 op 构造点）。
#[must_use]
pub fn clip_solo_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
) -> Vec<yeban_model::ops::Op> {
    let mut ops = Vec::new();
    for ulid in ulids {
        ops.extend(clip_solo_ops_for(project, ulid));
    }
    ops
}

/// 编曲片段右键「独奏片段」：对选中集逐个翻转 solo，一次原子提交、一步撤销。
pub(super) fn toggle_selected_clip_solo(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    if !ui.get_arrangement_view() {
        return false;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return false;
    }
    let ops = some_or_return!(
        port.with_project(|project| clip_solo_ops_for_many(project, &selected)),
        false
    );
    if ops.is_empty() {
        report_notice(
            ui,
            "独奏片段没有生效：选中的剪辑不在工程里（陈旧选中），工程没有变化。",
            true,
        );
        return false;
    }
    if port.commit_ops(now_ms(), "solo clip", ops).is_err() {
        report_rejected(ui, "独奏片段");
        return false;
    }
    refresh_undo_window(ui, port, true);
    true
}

/// `Cmd/Ctrl+M` 落到**编曲视图选中的剪辑**上（`D-UI-16`）：一次原子提交、一步撤销。
pub(super) fn toggle_selected_clip_mute(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    if !ui.get_arrangement_view() {
        return false;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return false;
    }
    let ops = some_or_return!(
        port.with_project(|project| clip_mute_ops_for_many(project, &selected)),
        false
    );
    if ops.is_empty() {
        report_notice(
            ui,
            "静音片段没有生效：选中的剪辑不在工程里（陈旧选中），工程没有变化。",
            true,
        );
        return false;
    }
    if port.commit_ops(now_ms(), "mute clip", ops).is_err() {
        report_rejected(ui, "静音片段");
        return false;
    }
    refresh_undo_window(ui, port, true);
    true
}

/// 多选裁剪的**批构造**：逐条复用 [`clip_duration_ops_for`]（⛔ 不另写一份时长算法），
#[must_use]
pub fn clip_duration_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
    delta_ticks: i64,
) -> Vec<yeban_model::ops::Op> {
    let mut ops = Vec::new();
    for ulid in ulids {
        ops.extend(clip_duration_ops_for(project, ulid, delta_ticks));
    }
    ops
}

/// 片段循环配置的三种编辑意图（`:clipedit loop` 与未来 GUI loop 手柄共用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipLoopEdit {
    /// 关闭循环；起止区间原样保留，便于再次打开。
    Off,
    /// 用现有区间重新打开；现有区间必须已经在 `1..=duration` 内。
    On,
    /// 设置摆放相对区间并打开循环。
    Range {
        /// 循环起点（摆放相对 tick）。
        start_tick: u64,
        /// 循环终点（摆放相对 tick，必须 > 起点且 <= 摆放时值）。
        end_tick: u64,
    },
}

/// 选中片段集 ⇒ 待提交的 `Op::SetClipPlacementLoop` 批（循环编辑的唯一 op 构造点）。
pub fn clip_loop_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
    edit: ClipLoopEdit,
) -> Result<Vec<yeban_model::ops::Op>, String> {
    if ulids.is_empty() {
        return Err("没有选中片段".to_owned());
    }
    let mut ops = Vec::new();
    for ulid in ulids {
        let (track_id, placement_id, placement) =
            clip_placement_for(project, ulid).ok_or_else(|| format!("片段 `{ulid}` 不存在"))?;
        let old = placement.loop_config;
        let new = match edit {
            ClipLoopEdit::Off => yeban_model::project::LoopConfig {
                enabled: false,
                ..old
            },
            ClipLoopEdit::On => {
                if old.start_tick >= old.end_tick {
                    return Err(format!(
                        "片段 `{ulid}` 还没有合法循环区间（{}..{}）；先 :clipedit loop <start> <end>",
                        old.start_tick, old.end_tick
                    ));
                }
                if old.end_tick > placement.duration_ticks {
                    return Err(format!(
                        "片段 `{ulid}` 的循环区间 {}..{} 超出摆放时值 {} tick",
                        old.start_tick, old.end_tick, placement.duration_ticks
                    ));
                }
                yeban_model::project::LoopConfig {
                    enabled: true,
                    ..old
                }
            }
            ClipLoopEdit::Range {
                start_tick,
                end_tick,
            } => {
                if start_tick >= end_tick {
                    return Err(format!(
                        "片段 `{ulid}` 的循环区间非法：start {start_tick} 必须小于 end {end_tick}"
                    ));
                }
                if end_tick > placement.duration_ticks {
                    return Err(format!(
                        "片段 `{ulid}` 的循环区间 {}..{} 超出摆放时值 {} tick",
                        start_tick, end_tick, placement.duration_ticks
                    ));
                }
                yeban_model::project::LoopConfig {
                    enabled: true,
                    start_tick,
                    end_tick,
                }
            }
        };
        if new == old {
            continue;
        }
        if let Err(error) = new.validate() {
            return Err(format!("片段 `{ulid}` 的循环配置被模型拒绝：{error}"));
        }
        ops.push(yeban_model::ops::Op::SetClipPlacementLoop {
            track_id,
            placement_id,
            old_loop_config: old,
            new_loop_config: new,
        });
    }
    Ok(ops)
}

/// 一条"包含式重叠 ⇒ 无 XF"的用户面读数（T-FIX-2002200 / `ISS-MX334QPF-93CC33`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipFadeContainmentNotice {
    /// 重叠所在的轨道身份。
    pub track_id: EntityId,
    /// 轨道显示名。
    pub track_name: String,
    /// 外侧摆放身份（整段包住内层的那一条）。
    pub outer_placement_id: EntityId,
    /// 外侧片段显示名。
    pub outer_clip_name: String,
    /// 内侧摆放身份（整段落在外层、且先结束的那一条）。
    pub inner_placement_id: EntityId,
    /// 内侧片段显示名。
    pub inner_clip_name: String,
    /// 内层起点（tick，含）。
    pub start_tick: u64,
    /// 内层终点（tick，不含）—— 这里就是硬切发生的位置。
    pub end_tick: u64,
}

impl ClipFadeContainmentNotice {
    /// 唯一一份用户文案：点名轨/片段/硬切位置，并给出 duck 这个下一步。
    /// T-FIX-2019924：文案走 i18n 词表单定义（八份词表同步），GUI 检查器
    /// 提示、GUI toast 与 TUI 共用同一份，不再硬编码中文。
    #[must_use]
    pub fn display(&self) -> String {
        crate::trf!(
            "无 XF：轨「{}」的「{}」{}..{} tick 整段落在「{}」内且先结束，不做自动交叉淡化（内层结束处硬切）；需要压外层请用 duck 包络/音量自动化",
            self.track_name,
            self.inner_clip_name,
            self.start_tick,
            self.end_tick,
            self.outer_clip_name
        )
    }
}

/// 扫描工程（或单条轨道）的音频摆放，交出所有"包含式重叠且内层先结束"的读数。
#[must_use]
pub fn clip_fade_containment_notices(
    project: &YebanProjectV1,
    track: Option<EntityId>,
) -> Vec<ClipFadeContainmentNotice> {
    let per_tick = yeban_engine::synth::samples_per_tick(project.bpm, project.sample_rate().hz());
    let mut notices = Vec::new();
    for (&track_id, track_ref) in &project.tracks {
        if track.is_some_and(|only| only != track_id) {
            continue;
        }
        let mut entries: Vec<(EntityId, u64, u64, yeban_model::clip_fade::ClipFadeInterval)> =
            Vec::new();
        if !project.track_is_audible(track_id) {
            continue;
        }
        for placement in track_ref.clips.values() {
            if !project.placement_is_audible(placement) {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
            if !matches!(
                entry.content,
                yeban_model::project::ClipContent::Audio { .. }
            ) {
                continue;
            }
            let start_tick = placement.start_tick;
            let end_tick = start_tick.saturating_add(placement.duration_ticks.max(1));
            let tick_frame = |tick: u64| {
                i64::try_from(yeban_engine::synth::tick_to_sample(tick, per_tick).unwrap_or(0))
                    .unwrap_or(i64::MAX)
            };
            let offset = i64::from(placement.offset_samples.unwrap_or(0));
            let start = tick_frame(start_tick).saturating_add(offset).max(0);
            let end = tick_frame(end_tick)
                .saturating_add(offset)
                .max(0)
                .max(start.saturating_add(1));
            let span = u64::try_from(end - start).unwrap_or(0);
            let fade_frames = |from_tick: u64, to_tick: u64| {
                u64::try_from(tick_frame(to_tick).saturating_sub(tick_frame(from_tick)))
                    .unwrap_or(0)
                    .min(span)
            };
            let fade_in = placement.fade_in_ticks.map_or(0, |ticks| {
                fade_frames(start_tick, start_tick.saturating_add(ticks))
            });
            let fade_out = placement.fade_out_ticks.map_or(0, |ticks| {
                fade_frames(
                    start_tick.saturating_add(placement.duration_ticks.saturating_sub(ticks)),
                    start_tick.saturating_add(placement.duration_ticks),
                )
            });
            entries.push((
                placement.id,
                start_tick,
                end_tick,
                yeban_model::clip_fade::ClipFadeInterval {
                    start: u64::try_from(start).unwrap_or(0),
                    end: u64::try_from(end).unwrap_or(0),
                    fade_in_frames: fade_in,
                    fade_out_frames: fade_out,
                    explicit: placement.fade_in_ticks.is_some()
                        || placement.fade_out_ticks.is_some(),
                },
            ));
        }
        entries.sort_by_key(|(_, start, _, _)| *start);
        let intervals: Vec<yeban_model::clip_fade::ClipFadeInterval> = entries
            .iter()
            .map(|(_, _, _, interval)| *interval)
            .collect();
        let plan = yeban_model::clip_fade::plan_fade_windows(&intervals);
        for overlap in plan.containment_overlaps() {
            let Some((inner_id, start_tick, end_tick, _)) = entries.get(overlap.inner) else {
                continue;
            };
            let Some((outer_id, _, _, _)) = entries.get(overlap.outer) else {
                continue;
            };
            let clip_name = |placement_id: EntityId| {
                track_ref
                    .clips
                    .get(&placement_id)
                    .and_then(|placement| project.clip_pool.get(&placement.clip_id))
                    .map_or_else(
                        || "未命名片段".to_owned(),
                        |entry| {
                            if entry.name.trim().is_empty() {
                                "未命名片段".to_owned()
                            } else {
                                entry.name.clone()
                            }
                        },
                    )
            };
            notices.push(ClipFadeContainmentNotice {
                track_id,
                track_name: track_ref.name.clone(),
                outer_placement_id: *outer_id,
                outer_clip_name: clip_name(*outer_id),
                inner_placement_id: *inner_id,
                inner_clip_name: clip_name(*inner_id),
                start_tick: *start_tick,
                end_tick: *end_tick,
            });
        }
    }
    notices
}

/// T-FIX-2019924（审计 R1805-2 F1）：GUI 淡值编辑后把选中片段所在轨的
/// 包含式硬切读数响亮呈现为 toast——复用 `clip_fade_containment_notices`
/// 单定义判定（与 TUI/MCP 同口径），多处时点名总数，不静默丢弃其余。
/// 无包含式重叠时不打扰（成功回执由调用方照常呈现）。
pub(super) fn report_clip_fade_containment_notices(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    placement_ulid: &str,
    clamp_notice: Option<&str>,
) {
    let containment = port
        .with_project(|project| {
            let (track_id, _placement_id, _placement) =
                clip_placement_for(project, placement_ulid)?;
            let notices = clip_fade_containment_notices(project, Some(track_id));
            let first = notices.first()?;
            Some(if notices.len() > 1 {
                crate::trf!(
                    "{}（本轨共 {} 处包含式重叠）",
                    first.display(),
                    notices.len()
                )
            } else {
                first.display()
            })
        })
        .flatten();
    let mut parts = Vec::with_capacity(2);
    if let Some(clamp) = clamp_notice {
        parts.push(clamp.to_owned());
    }
    if let Some(containment) = containment {
        parts.push(containment);
    }
    if parts.is_empty() {
        return;
    }
    report_notice(ui, &parts.join("；"), false);
}

/// 片段淡入/淡出的一侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipFadeSide {
    /// 淡入。
    In,
    /// 淡出。
    Out,
}

/// 选中片段集 ⇒ 待提交的 `Op::SetClipPlacementFade` 批（淡值编辑的唯一 op 构造点）。
pub fn clip_fade_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
    side: ClipFadeSide,
    ticks: Option<u64>,
) -> Result<Vec<yeban_model::ops::Op>, String> {
    if ulids.is_empty() {
        return Err("没有选中片段".to_owned());
    }
    if ticks == Some(0) {
        return Err("淡值时值必须 > 0；清除淡入淡出请用 `off`".to_owned());
    }
    let mut ops = Vec::new();
    for ulid in ulids {
        let (track_id, placement_id, placement) =
            clip_placement_for(project, ulid).ok_or_else(|| format!("片段 `{ulid}` 不存在"))?;
        let entry = some_or_return!(
            project.clip_pool.get(&placement.clip_id),
            Err(format!("片段 `{ulid}` 指向的池条目不存在"))
        );
        if !matches!(
            entry.content,
            yeban_model::project::ClipContent::Audio { .. }
        ) {
            return Err(format!(
                "片段 `{ulid}` 是 MIDI 片段：淡入淡出只对音频片段渲染，MIDI 上不加假开关"
            ));
        }
        let (new_in, new_out) = match side {
            ClipFadeSide::In => (ticks, placement.fade_out_ticks),
            ClipFadeSide::Out => (placement.fade_in_ticks, ticks),
        };
        let fade_in = new_in.unwrap_or(0);
        let fade_out = new_out.unwrap_or(0);
        if fade_in > placement.duration_ticks
            || fade_out > placement.duration_ticks
            || fade_in.saturating_add(fade_out) > placement.duration_ticks
        {
            return Err(format!(
                "片段 `{ulid}` 的淡化越界：in {fade_in} + out {fade_out} = {} tick > 时值 {} tick",
                fade_in.saturating_add(fade_out),
                placement.duration_ticks
            ));
        }
        if new_in == placement.fade_in_ticks && new_out == placement.fade_out_ticks {
            continue;
        }
        ops.push(yeban_model::ops::Op::SetClipPlacementFade {
            track_id,
            placement_id,
            old_fade_in_ticks: placement.fade_in_ticks,
            old_fade_out_ticks: placement.fade_out_ticks,
            new_fade_in_ticks: new_in,
            new_fade_out_ticks: new_out,
        });
    }
    Ok(ops)
}

/// GUI fade 步进（tick）：1/8 拍 @ 960 PPQ（`PPQ = 960`，120 tick = 1/8 拍）。
pub const CLIP_FADE_STEP_TICKS: u64 = 120;

/// 一次 fade 步进/拖动请求的结果：请求值、片段可用上限与实际落盘值。
/// 钳位时由 [`clip_fade_clamp_disclosure`] 生成响亮披露，不得静默截断。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipFadeStepOutcome {
    /// 实际落盘的淡值（`None` = 清除）。
    pub ticks: Option<u64>,
    /// 请求的淡值（未钳位前的饱和结果）。
    pub requested_ticks: u64,
    /// 片段可用上限（时值减去另一侧淡值）。
    pub cap_ticks: u64,
}

/// 钳位发生时的披露文案；未越界返回 `None`，不得误报。
#[must_use]
pub fn clip_fade_clamp_disclosure(
    side: ClipFadeSide,
    outcome: ClipFadeStepOutcome,
) -> Option<String> {
    if outcome.requested_ticks <= outcome.cap_ticks {
        return None;
    }
    let side_word = match side {
        ClipFadeSide::In => crate::tr!("淡入"),
        ClipFadeSide::Out => crate::tr!("淡出"),
    };
    Some(crate::trf!(
        "{}已钳位至 {} tick（片段可用上限 {} tick，请求 {} tick）",
        side_word,
        outcome.ticks.unwrap_or(0),
        outcome.cap_ticks,
        outcome.requested_ticks
    ))
}

/// 选中摆放 + 一侧 + 步进 ⇒ 新的淡值（`None` = 清除）与钳位事实。
pub(super) fn clip_fade_step_ticks(
    project: &yeban_model::YebanProjectV1,
    placement_ulid: &str,
    side: ClipFadeSide,
    delta_ticks: i64,
) -> Result<ClipFadeStepOutcome, String> {
    let (_track_id, _placement_id, placement) = clip_placement_for(project, placement_ulid)
        .ok_or_else(|| format!("片段 `{placement_ulid}` 不存在"))?;
    let (current, other) = match side {
        ClipFadeSide::In => (
            placement.fade_in_ticks.unwrap_or(0),
            placement.fade_out_ticks.unwrap_or(0),
        ),
        ClipFadeSide::Out => (
            placement.fade_out_ticks.unwrap_or(0),
            placement.fade_in_ticks.unwrap_or(0),
        ),
    };
    let requested = if delta_ticks < 0 {
        current.saturating_sub(delta_ticks.unsigned_abs())
    } else {
        current.saturating_add(u64::try_from(delta_ticks).unwrap_or(u64::MAX))
    };
    let cap = placement.duration_ticks.saturating_sub(other);
    let clamped = requested.min(cap);
    Ok(ClipFadeStepOutcome {
        ticks: (clamped > 0).then_some(clamped),
        requested_ticks: requested,
        cap_ticks: cap,
    })
}

/// T-FIX-2005389 / ISS-MYBNTJH0-5654AA：把手拖动的位移 → 淡值结果
/// （纯函数，判据可直接钉；含钳位请求事实供松手披露）。
pub fn clip_fade_ticks_for_drag(
    project: &yeban_model::YebanProjectV1,
    clip_ulid: &str,
    side: ClipFadeSide,
    delta_x: f32,
    ticks_per_pixel: u64,
) -> Option<ClipFadeStepOutcome> {
    if !delta_x.is_finite() {
        return None;
    }
    let delta_ticks = (f64::from(delta_x) * ticks_per_pixel as f64).round() as i64;
    clip_fade_step_ticks(project, clip_ulid, side, delta_ticks).ok()
}

/// 检查器片段卡 fade 的宿主接线（T-FIX-2002201）：步进 / 清除都只走
pub fn wire_clip_fade(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(
        ui,
        on_clip_fade_step,
        weak,
        port,
        move |side: SharedString, delta_ticks: i32| {
            let ui = upgrade_ui!(weak);
            let side = match side.as_str() {
                "in" => ClipFadeSide::In,
                "out" => ClipFadeSide::Out,
                other => {
                    eprintln!("[yeban-app] fade 步进：未知侧 `{other}`（只认 in/out）");
                    return;
                }
            };
            let selected = selected_clip_ulids_or_primary(&ui);
            let Some(primary) = selected.first().cloned() else {
                crate::etr!("[yeban-app] fade 步进：没有选中片段");
                return;
            };
            let Some(ops_res) = port.with_project(|project| {
                let outcome =
                    clip_fade_step_ticks(project, primary.as_str(), side, i64::from(delta_ticks))?;
                let ops = clip_fade_ops_for_many(project, &selected, side, outcome.ticks)?;
                Ok::<_, String>((ops, clip_fade_clamp_disclosure(side, outcome)))
            }) else {
                eprintln!("[yeban-app] fade 步进：权威会话此刻没有活跃工程");
                return;
            };
            let (ops, clamp_notice) = match ops_res {
                Ok(pair) => pair,
                Err(reason) => {
                    eprintln!("[yeban-app] fade 步进被拒绝：{reason}");
                    report_rejected(&ui, "淡化片段");
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            let committed = !ops.is_empty();
            if committed && port.commit_ops(now_ms(), "fade clip", ops).is_err() {
                report_rejected(&ui, "淡化片段");
            }
            refresh_undo_window(&ui, &port, true);
            if committed || clamp_notice.is_some() {
                report_clip_fade_containment_notices(&ui, &port, &primary, clamp_notice.as_deref());
            }
        }
    );
    on_ui!(
        ui,
        on_clip_fade_clear,
        weak,
        port,
        move |side: SharedString| {
            let ui = upgrade_ui!(weak);
            let side = match side.as_str() {
                "in" => ClipFadeSide::In,
                "out" => ClipFadeSide::Out,
                other => {
                    eprintln!("[yeban-app] fade 清除：未知侧 `{other}`（只认 in/out）");
                    return;
                }
            };
            let selected = selected_clip_ulids_or_primary(&ui);
            let Some(primary) = selected.first().cloned() else {
                crate::etr!("[yeban-app] fade 清除：没有选中片段");
                return;
            };
            let Some(ops_res) =
                port.with_project(|project| clip_fade_ops_for_many(project, &selected, side, None))
            else {
                eprintln!("[yeban-app] fade 清除：权威会话此刻没有活跃工程");
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(reason) => {
                    eprintln!("[yeban-app] fade 清除被拒绝：{reason}");
                    report_rejected(&ui, "清除淡化");
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            let committed = !ops.is_empty();
            if committed && port.commit_ops(now_ms(), "clear clip fade", ops).is_err() {
                report_rejected(&ui, "清除淡化");
            }
            refresh_undo_window(&ui, &port, true);
            if committed {
                report_clip_fade_containment_notices(&ui, &port, &primary, None);
            }
        }
    );
}

/// 检查器「弹性 · 拉伸 / 音高」的唯一 GUI 写入口（T-FIX-2005297）。
pub fn wire_clip_audio_transform(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(
        ui,
        on_clip_audio_transform_step,
        weak,
        port,
        move |side: SharedString, delta_steps: i32| {
            let ui = upgrade_ui!(weak);
            let selected = ui.get_selected_clip_ulid().to_string();
            let Some(resolved) = port.with_project(|project| {
                let Some((_track_id, _placement_id, placement)) =
                    clip_placement_for(project, selected.as_str())
                else {
                    return Err("弹性参数没有生效：没有可解析的选中片段");
                };
                let entry = some_or_return!(
                    project.clip_pool.get(&placement.clip_id),
                    Err("弹性参数没有生效：片段不在片段池里")
                );
                let old = some_or_return!(
                    entry.content.audio_transform(),
                    Err("弹性参数只作用于音频片段（当前是 MIDI）")
                );
                Ok((placement.clip_id, old))
            }) else {
                eprintln!("[yeban-app] 弹性参数：权威会话此刻没有活跃工程");
                return;
            };
            let (clip_id, old) = match resolved {
                Ok(v) => v,
                Err(msg) => {
                    report_notice(&ui, msg, true);
                    return;
                }
            };
            let (new_stretch, new_pitch) = match side.as_str() {
                "stretch" => {
                    let old_percent = (old.stretch_ratio * 100.0).round() as i32;
                    let new_percent = old_percent
                        .saturating_add(delta_steps.saturating_mul(5))
                        .clamp(25, 400);
                    (new_percent as f32 / 100.0, old.pitch_shift_cents)
                }
                "pitch" => {
                    let old_cents = old.pitch_shift_cents.round() as i32;
                    let new_cents = old_cents
                        .saturating_add(delta_steps.saturating_mul(10))
                        .clamp(-1200, 1200);
                    (old.stretch_ratio, new_cents as f32)
                }
                other => {
                    eprintln!("[yeban-app] 弹性参数：未知侧 `{other}`（只认 stretch/pitch）");
                    return;
                }
            };
            if new_stretch.to_bits() == old.stretch_ratio.to_bits()
                && new_pitch.to_bits() == old.pitch_shift_cents.to_bits()
            {
                return;
            }
            let op = yeban_model::ops::Op::SetClipAudioTransform {
                clip_id,
                old_stretch_ratio: old.stretch_ratio,
                old_pitch_shift_cents: old.pitch_shift_cents,
                new_stretch_ratio: new_stretch,
                new_pitch_shift_cents: new_pitch,
            };
            if let Err(error) = port.commit_ops(now_ms(), "set clip audio transform", vec![op]) {
                eprintln!("[yeban-app] 弹性参数被拒绝：{error}");
                report_notice(&ui, &format!("弹性参数没有生效：{error}"), true);
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

/// 多选毫秒微移的**批构造**：逐条复用 [`clip_ms_nudge_ops_for`]，整批一次提交、一步撤销。
#[must_use]
pub fn clip_ms_nudge_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
    step_ms: f32,
    direction: i8,
) -> Vec<yeban_model::ops::Op> {
    let mut ops = Vec::new();
    for ulid in ulids {
        ops.extend(clip_ms_nudge_ops_for(project, ulid, step_ms, direction));
    }
    ops
}

/// 选中剪辑的身份 ＋ 一档增量 ⇒ 待提交的 `Op::SetClipPlacementDuration`
#[must_use]
pub fn clip_duration_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    delta_ticks: i64,
) -> Vec<yeban_model::ops::Op> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Vec::new();
    };
    let old_duration_ticks = placement.duration_ticks;
    let step = delta_ticks.unsigned_abs();
    let new_duration_ticks = if delta_ticks < 0 {
        old_duration_ticks.saturating_sub(step).max(1)
    } else {
        old_duration_ticks.saturating_add(step)
    };
    if new_duration_ticks == old_duration_ticks {
        return Vec::new();
    }
    vec![yeban_model::ops::Op::SetClipPlacementDuration {
        track_id,
        placement_id,
        old_duration_ticks,
        new_duration_ticks,
    }]
}

/// 片段裁剪的一侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipTrimEdge {
    /// 左缘：同时前移起点、缩短时值、推进音频素材内起点，并重排 MIDI 音符。
    Start,
    /// 右缘：只缩短时值（并收窄放不下的淡值）。
    End,
}

/// 裁剪后的淡值：单侧 ≤ 新时值，且 `fade_in + fade_out <= 新时值`。
pub(super) fn clip_trim_fade_values(
    placement: &yeban_model::project::ClipPlacement,
    edge: ClipTrimEdge,
    trimmed_ticks: u64,
    new_duration_ticks: u64,
) -> (Option<u64>, Option<u64>) {
    let mut fade_in = placement.fade_in_ticks.filter(|ticks| *ticks > 0);
    let mut fade_out = placement.fade_out_ticks.filter(|ticks| *ticks > 0);
    if edge == ClipTrimEdge::Start {
        fade_in = fade_in
            .map(|ticks| ticks.saturating_sub(trimmed_ticks))
            .filter(|ticks| *ticks > 0);
    }
    fade_in = fade_in
        .map(|ticks| ticks.min(new_duration_ticks))
        .filter(|ticks| *ticks > 0);
    fade_out = fade_out
        .map(|ticks| ticks.min(new_duration_ticks))
        .filter(|ticks| *ticks > 0);
    let used = fade_in.unwrap_or(0);
    if used.saturating_add(fade_out.unwrap_or(0)) > new_duration_ticks {
        let available = new_duration_ticks.saturating_sub(used);
        fade_out = fade_out
            .map(|ticks| ticks.min(available))
            .filter(|ticks| *ticks > 0);
    }
    (fade_in, fade_out)
}

/// 选中片段 ＋ 一侧 ＋ 裁掉的时值 ⇒ 待提交的裁剪 op 批（纯函数）。
#[must_use]
pub fn clip_trim_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    edge: ClipTrimEdge,
    trimmed_ticks: u64,
) -> Vec<yeban_model::ops::Op> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Vec::new();
    };
    let old_duration_ticks = placement.duration_ticks;
    if trimmed_ticks == 0 || old_duration_ticks <= 1 {
        return Vec::new();
    }
    let trimmed = trimmed_ticks.min(old_duration_ticks - 1);
    let new_duration_ticks = old_duration_ticks - trimmed;
    let mut ops = Vec::new();

    let (new_fade_in, new_fade_out) =
        clip_trim_fade_values(placement, edge, trimmed, new_duration_ticks);
    if new_fade_in != placement.fade_in_ticks || new_fade_out != placement.fade_out_ticks {
        ops.push(yeban_model::ops::Op::SetClipPlacementFade {
            track_id,
            placement_id,
            old_fade_in_ticks: placement.fade_in_ticks,
            old_fade_out_ticks: placement.fade_out_ticks,
            new_fade_in_ticks: new_fade_in,
            new_fade_out_ticks: new_fade_out,
        });
    }

    let shorten = -i64::try_from(trimmed).unwrap_or(i64::MAX);
    ops.extend(clip_duration_ops_for(project, selected_clip_ulid, shorten));

    if edge == ClipTrimEdge::End {
        return ops;
    }

    let old_start_tick = placement.start_tick;
    let new_start_tick = old_start_tick.saturating_add(trimmed);
    ops.push(yeban_model::ops::Op::MoveClipPlacement {
        track_id,
        placement_id,
        old_start_tick,
        new_start_tick,
    });

    let entry = some_or_return!(project.clip_pool.get(&placement.clip_id), ops);
    match &entry.content {
        yeban_model::project::ClipContent::Audio { .. } => {
            let delta_frames = project
                .tempo()
                .frames_between_ticks(
                    old_start_tick,
                    new_start_tick,
                    yeban_model::PPQ,
                    project.audio_config.sample_rate.hz(),
                )
                .unwrap_or(0);
            let old_source = placement.source_start_samples;
            let source = old_source.unwrap_or(0).saturating_add(delta_frames);
            let new_source = (source != 0).then_some(source);
            if new_source != old_source {
                ops.push(yeban_model::ops::Op::SetClipPlacementSourceStart {
                    track_id,
                    placement_id,
                    old_source_start_samples: old_source,
                    new_source_start_samples: new_source,
                });
            }
        }
        yeban_model::project::ClipContent::Midi { notes } => {
            for (&note_id, note) in notes {
                let note_end = note.start_tick.saturating_add(note.duration_ticks);
                if note_end <= trimmed {
                    ops.push(yeban_model::ops::Op::DeleteNote {
                        track_id,
                        clip_id: placement.clip_id,
                        note_id,
                        previous_note: note.clone(),
                    });
                } else {
                    let new_start = note.start_tick.saturating_sub(trimmed);
                    let new_duration = if note.start_tick < trimmed {
                        note_end - trimmed
                    } else {
                        note.duration_ticks
                    };
                    if new_start != note.start_tick || new_duration != note.duration_ticks {
                        ops.push(yeban_model::ops::Op::SetNoteTiming {
                            track_id,
                            clip_id: placement.clip_id,
                            note_id,
                            old_start_tick: note.start_tick,
                            old_duration_ticks: note.duration_ticks,
                            new_start_tick: new_start,
                            new_duration_ticks: new_duration,
                        });
                    }
                }
            }
        }
    }
    ops
}

/// 裁剪手势的像素位移 ⇒ `(裁掉的 tick, 新时长 tick)`（纯函数，显式网格版）。
///
/// 生产裁边路径传 `arr_snap_ticks_from_ui`（编排吸附控件唯一读点，关吸附 ⇒
/// `0` 自由落点），与剪辑拖动统一（T-FIX-2018003，审计 573 B1）。
#[must_use]
pub fn clip_trim_target_duration_with_grid(
    start_tick: u64,
    old_duration_ticks: u64,
    edge: ClipTrimEdge,
    delta_px: f32,
    ticks_per_pixel: u64,
    grid_ticks: u64,
) -> (u64, u64) {
    if old_duration_ticks <= 1 {
        return (0, old_duration_ticks);
    }
    match edge {
        ClipTrimEdge::Start => {
            let target =
                clip_drag_target_tick_with_grid(start_tick, delta_px, ticks_per_pixel, grid_ticks)
                    .clamp(
                        start_tick,
                        start_tick.saturating_add(old_duration_ticks - 1),
                    );
            let trimmed = target - start_tick;
            (trimmed, old_duration_ticks - trimmed)
        }
        ClipTrimEdge::End => {
            let old_end = start_tick.saturating_add(old_duration_ticks);
            let target_end =
                clip_drag_target_tick_with_grid(old_end, delta_px, ticks_per_pixel, grid_ticks)
                    .clamp(start_tick.saturating_add(1), old_end);
            let new_duration = target_end - start_tick;
            (old_duration_ticks - new_duration, new_duration)
        }
    }
}

/// 旧入口（固定 1/16 网格）保留给既有判据 / 非 UI 调用方；生产裁边改走
/// [`clip_trim_target_duration_with_grid`] + `arr_snap_ticks_from_ui`。
#[must_use]
pub fn clip_trim_target_duration(
    start_tick: u64,
    old_duration_ticks: u64,
    edge: ClipTrimEdge,
    delta_px: f32,
    ticks_per_pixel: u64,
) -> (u64, u64) {
    clip_trim_target_duration_with_grid(
        start_tick,
        old_duration_ticks,
        edge,
        delta_px,
        ticks_per_pixel,
        ROLL_SNAP_GRID_TICKS,
    )
}

/// `Cmd/Ctrl+Shift+←/→`（±1 ms）/ `Cmd/Ctrl+Shift+Alt+←/→`（±0.1 ms）：把\"选中音频
#[must_use]
pub fn clip_ms_nudge_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    step_ms: f32,
    direction: i8,
) -> Vec<yeban_model::ops::Op> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Vec::new();
    };
    let clip_entry = some_or_return!(project.clip_pool.get(&placement.clip_id), Vec::new());
    if !matches!(
        clip_entry.content,
        yeban_model::project::ClipContent::Audio { .. }
    ) {
        return Vec::new();
    }
    let step = direction.signum();
    if step == 0 {
        return Vec::new();
    }
    let hz = f64::from(project.audio_config.sample_rate.hz());
    #[allow(clippy::cast_possible_truncation)]
    let delta_samples = (f64::from(step_ms) * f64::from(step) * hz / 1000.0).round() as i32;
    let old_offset = placement.offset_samples.unwrap_or(0);
    let new_offset = (old_offset + delta_samples).clamp(
        -yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES,
        yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES,
    );
    if new_offset == old_offset {
        return Vec::new();
    }
    vec![yeban_model::ops::Op::SetClipPlacementOffset {
        track_id,
        placement_id,
        old_offset_samples: old_offset,
        new_offset_samples: new_offset,
    }]
}

/// `Shift+←/→` 落到**编曲视图选中的剪辑摆放**上（`D-UI-17`）：一次原子提交、一步撤销。
pub(super) fn resize_selected_clip_duration(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    delta_ticks: i64,
) -> bool {
    if !ui.get_arrangement_view() {
        return false;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return false;
    }
    let ops = some_or_return!(
        port.with_project(|project| clip_duration_ops_for_many(project, &selected, delta_ticks)),
        false
    );
    if ops.is_empty() {
        return false;
    }
    if port
        .commit_ops(now_ms(), "resize clip duration", ops)
        .is_err()
    {
        report_rejected(ui, "裁剪选中片段");
        return false;
    }
    refresh_undo_window(ui, port, true);
    true
}

/// `Cmd/Ctrl+Shift+←/→` / `Cmd/Ctrl+Shift+Alt+←/→` 落到**编曲视图选中的音频片段**上
pub(super) fn nudge_selected_clip_ms(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    step_ms: f32,
    direction: i8,
) -> bool {
    if !ui.get_arrangement_view() {
        return false;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return false;
    }
    let ops = some_or_return!(
        port.with_project(|project| clip_ms_nudge_ops_for_many(
            project, &selected, step_ms, direction
        )),
        false
    );
    if ops.is_empty() {
        return false;
    }
    if port.commit_ops(now_ms(), "nudge clip by ms", ops).is_err() {
        report_rejected(ui, "微移选中片段");
        return false;
    }
    refresh_undo_window(ui, port, true);
    true
}

/// 音轨在显示顺序里的行下标（`track-ids` 与 `track-ys` 同序同长）。
pub(super) fn track_row_index(ui: &MainWindow, track_id: yeban_model::EntityId) -> Option<usize> {
    let wanted = track_id.to_canonical_string();
    read_strings(&ui.get_track_ids())
        .iter()
        .position(|id| id == &wanted)
}

/// 指针 y 命中的目标行（行空间坐标，与 `track-ys` 同帧）。
pub(super) fn clip_drag_target_row(ui: &MainWindow, y: f32) -> Option<usize> {
    use slint::Model as _;
    if !y.is_finite() {
        return None;
    }
    let tops: Vec<f32> = ui.get_track_ys().iter().collect();
    let heights: Vec<f32> = ui.get_track_heights().iter().collect();
    if tops.is_empty() || tops.len() != heights.len() {
        return None;
    }
    Some(track_index_at_y(&tops, &heights, y))
}

/// 剪辑拖动的**草稿清零**（松手提交之后 / `Escape` / 指针取消三条路径共用）。
pub(super) fn clear_clip_drag(ui: &MainWindow) {
    ui.set_clip_drag_ulid("".into());
    ui.set_clip_drag_origin_x(0.0);
    ui.set_clip_drag_origin_y(0.0);
    ui.set_clip_drag_preview_dx(0.0);
    ui.set_clip_drag_is_group(false);
    ui.set_clip_drag_preview_track_index(-1);
    ui.set_clip_drag_preview_track_y(0.0);
    CLIP_DRAG_GROUP.with(|cell| cell.borrow_mut().clear());
}

/// 拖拽松手后的重投影**延后到下一轮事件循环**：release 回调仍在处理指针 `up`，
/// 同步替换 `timeline-blocks` 模型会销毁正在派发事件的 `TouchArea`；后续快速
/// 手势的 `down` 落不到新实例上，表现为连续拖拽只前两次生效（T-FIX-2016767）。
fn defer_clip_drag_reproject(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            refresh_undo_window(&ui, &port, true);
        }
    });
}

/// 按下那一刻的拖动组：选区集里**包含**这一按的片段 ⇒ 拖整组；否则只拖这一条
pub(super) fn snapshot_clip_drag_group(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    clip_ulid: &str,
) {
    use slint::Model as _;
    let set: Vec<String> = ui
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    let group: Vec<String> = if set.iter().any(|id| id.as_str() == clip_ulid) {
        set
    } else {
        vec![clip_ulid.to_string()]
    };
    let mut snapshot = Vec::new();
    for ulid in &group {
        if let Some((track_id, placement_id, placement)) = clip_placement_for(project, ulid) {
            snapshot.push((track_id, placement_id, placement.start_tick));
        }
    }
    CLIP_DRAG_GROUP.with(|cell| *cell.borrow_mut() = snapshot);
}

/// 指针按下：校验这一按的身份**确实在当前工程里**，是则接管并记下起点。
pub(super) fn begin_clip_drag(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    x: f32,
    y: f32,
) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    let port = some_or_return!(port, false);
    let Some(found) = port.with_project(|project| {
        if clip_placement_for(project, clip_ulid).is_none() {
            return false;
        }
        snapshot_clip_drag_group(ui, project, clip_ulid);
        true
    }) else {
        return false;
    };
    if !found {
        return false;
    }
    ui.invoke_focus_shortcut_layer();
    let group_len = CLIP_DRAG_GROUP.with(|cell| cell.borrow().len());
    ui.set_clip_drag_is_group(group_len > 1);
    let current_sel = selected_clip_ulids_or_primary(ui);
    if !current_sel.iter().any(|id| id == clip_ulid) {
        let one = vec![clip_ulid.to_owned()];
        port.with_project(|project| {
            apply_clip_selection_with_region(ui, &one, clip_ulid, Some(project));
        });
    }
    ui.set_clip_drag_ulid(clip_ulid.into());
    ui.set_clip_drag_origin_x(x);
    ui.set_clip_drag_origin_y(y);
    ui.set_clip_drag_preview_dx(0.0);
    true
}

/// 拖动中的**草稿**：位移 ⇒ 吸附后的预览像素（宿主算，界面只取属性）。
pub(super) fn preview_clip_drag(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    x: f32,
    y: f32,
) {
    if ui.get_clip_drag_ulid().as_str() != clip_ulid {
        return;
    }
    let port = some_or_return!(port);
    let Some(found) = port.with_project(|project| {
        clip_placement_for(project, clip_ulid).map(|(track_id, _, placement)| {
            let frozen_names = CLIP_DRAG_GROUP.with(|cell| {
                let group = cell.borrow();
                let mut track_ids: Vec<yeban_model::EntityId> =
                    group.iter().map(|(track, _, _)| *track).collect();
                if !track_ids.contains(&track_id) {
                    track_ids.push(track_id);
                }
                frozen_track_names_for_ids(project, track_ids)
            });
            (track_id, placement.start_tick, frozen_names)
        })
    }) else {
        return;
    };
    let Some((track_id, start_tick, frozen_names)) = found else {
        ui.set_clip_drag_preview_dx(0.0);
        ui.set_clip_drag_preview_track_index(-1);
        return;
    };
    // T-FIX-2020925：冻结轨在机械位移刚越过拖动阈值时就响亮拒绝，
    // 立即终止拖拽态并保持原位，不显示会回弹的伪位移预览。
    if !frozen_names.is_empty() {
        reject_clip_drag(ui, frozen_clip_drag_reason(&frozen_names));
        clear_clip_drag(ui);
        return;
    }
    let ticks_per_pixel = roll_ticks_per_pixel(ui);
    let target = clip_drag_target_tick_with_grid(
        start_tick,
        x - ui.get_clip_drag_origin_x(),
        ticks_per_pixel,
        arr_snap_ticks_from_ui(ui),
    );
    ui.set_clip_drag_preview_dx(clip_drag_preview_dx_px(start_tick, target, ticks_per_pixel));
    let origin_row = track_row_index(ui, track_id);
    let target_row = clip_drag_target_row(ui, y);
    match (origin_row, target_row) {
        (Some(origin), Some(target)) if target != origin => {
            use slint::Model as _;
            let tops: Vec<f32> = ui.get_track_ys().iter().collect();
            ui.set_clip_drag_preview_track_index(i32::try_from(target).unwrap_or(i32::MAX));
            ui.set_clip_drag_preview_track_y(tops.get(target).copied().unwrap_or(0.0));
        }
        _ => {
            ui.set_clip_drag_preview_track_index(-1);
            ui.set_clip_drag_preview_track_y(0.0);
        }
    }
}
/// 片段编辑（修剪 / 淡值）的**拒绝理由**（T-FIX-636）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipEditRefusal {
    /// 选中身份解析不到摆放。
    NoPlacement,
    /// 目标片段不是音频片段（淡化 / 素材起点只对音频有意义：T-FIX-443 的
    NotAudioClip,
    /// 目标位置不严格落在片段内部（播放头在片段外 ⇒ 无从修剪 / 切分）。
    TargetOutsideClip,
    /// 淡值非法：`Some(0)` 或 `fade_in + fade_out > duration_ticks`
    FadeOutOfRange {
        /// 拒收的淡入。
        fade_in: u64,
        /// 拒收的淡出。
        fade_out: u64,
        /// 当时的片段长度。
        duration: u64,
    },
}

/// 淡值菜单档位（1 拍 / 1 小节 / 清除；另一侧保留现值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipFadeMenu {
    /// 淡入 1 拍（960 tick）。
    InBeat,
    /// 淡出 1 拍。
    OutBeat,
    /// 淡入 1 小节（按当前拍号）。
    InBar,
    /// 淡出 1 小节。
    OutBar,
    /// 移除两端淡化。
    Clear,
}

/// 淡值档位 ⇒（淡入， 淡出）目标值；`Clear` 归 `(None, None)`。
pub fn clip_fade_menu_targets(
    project: &yeban_model::YebanProjectV1,
    menu: ClipFadeMenu,
    placement_start_tick: u64,
    current_fade_in: Option<u64>,
    current_fade_out: Option<u64>,
) -> Result<(Option<u64>, Option<u64>), String> {
    // 「1 小节」按片段起点处生效拍号换算（裁决 4562 B1）；拍号图该处拍号
    // 畸形时响亮拒绝，不静默回退顶层拍号冒充。
    let bar_at_placement_start = || {
        crate::bridge::bar_length_ticks(yeban_model::bar_grid::time_signature_at_tick(
            project.time_signature,
            &project.time_signature_map,
            placement_start_tick,
        ))
        .map_err(|_| "[编曲] 设置淡化失败：拍号网格不可用，无法换算 1 小节长度".to_owned())
    };
    match menu {
        ClipFadeMenu::InBeat => Ok((Some(yeban_model::PPQ), current_fade_out)),
        ClipFadeMenu::OutBeat => Ok((current_fade_in, Some(yeban_model::PPQ))),
        ClipFadeMenu::InBar => Ok((Some(bar_at_placement_start()?), current_fade_out)),
        ClipFadeMenu::OutBar => Ok((current_fade_in, Some(bar_at_placement_start()?))),
        ClipFadeMenu::Clear => Ok((None, None)),
    }
}

/// 选中片段 ⇒ 待提交的 `Op::SetClipPlacementFade`（T-FIX-636 淡值的**用户路径** op 构造点）。
pub fn clip_fade_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    new_fade_in_ticks: Option<u64>,
    new_fade_out_ticks: Option<u64>,
) -> Result<Vec<yeban_model::ops::Op>, ClipEditRefusal> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Err(ClipEditRefusal::NoPlacement);
    };
    let clip_entry = project
        .clip_pool
        .get(&placement.clip_id)
        .ok_or(ClipEditRefusal::NoPlacement)?;
    if !matches!(
        clip_entry.content,
        yeban_model::project::ClipContent::Audio { .. }
    ) {
        return Err(ClipEditRefusal::NotAudioClip);
    }
    let fade_in = new_fade_in_ticks.unwrap_or(0);
    let fade_out = new_fade_out_ticks.unwrap_or(0);
    if new_fade_in_ticks == Some(0) || new_fade_out_ticks == Some(0) {
        return Err(ClipEditRefusal::FadeOutOfRange {
            fade_in,
            fade_out,
            duration: placement.duration_ticks,
        });
    }
    if fade_in > placement.duration_ticks
        || fade_out > placement.duration_ticks
        || fade_in.saturating_add(fade_out) > placement.duration_ticks
    {
        return Err(ClipEditRefusal::FadeOutOfRange {
            fade_in,
            fade_out,
            duration: placement.duration_ticks,
        });
    }
    if new_fade_in_ticks == placement.fade_in_ticks
        && new_fade_out_ticks == placement.fade_out_ticks
    {
        return Ok(Vec::new());
    }
    Ok(vec![yeban_model::ops::Op::SetClipPlacementFade {
        track_id,
        placement_id,
        old_fade_in_ticks: placement.fade_in_ticks,
        old_fade_out_ticks: placement.fade_out_ticks,
        new_fade_in_ticks,
        new_fade_out_ticks,
    }])
}

/// 选中片段 ＋ 修剪边 ＋ 目标 tick ⇒ 待提交的修剪 op 批（T-FIX-636）。
pub fn clip_trim_to_playhead_ops_for(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    edge: ClipTrimEdge,
    target_tick: u64,
) -> Result<Vec<yeban_model::ops::Op>, ClipEditRefusal> {
    let Some((track_id, placement_id, placement)) = clip_placement_for(project, selected_clip_ulid)
    else {
        return Err(ClipEditRefusal::NoPlacement);
    };
    let clip_start = placement.start_tick;
    let clip_end = placement
        .start_tick
        .saturating_add(placement.duration_ticks);
    if target_tick <= clip_start || target_tick >= clip_end {
        return Err(ClipEditRefusal::TargetOutsideClip);
    }
    let is_audio = project
        .clip_pool
        .get(&placement.clip_id)
        .is_some_and(|entry| {
            matches!(
                entry.content,
                yeban_model::project::ClipContent::Audio { .. }
            )
        });
    let mut ops = Vec::new();
    match edge {
        ClipTrimEdge::End => {
            let new_duration = target_tick - clip_start;
            let removed = placement.duration_ticks - new_duration;
            let new_fade_out = placement
                .fade_out_ticks
                .map(|fade| fade.saturating_sub(removed))
                .filter(|fade| *fade > 0);
            if new_fade_out != placement.fade_out_ticks {
                ops.push(yeban_model::ops::Op::SetClipPlacementFade {
                    track_id,
                    placement_id,
                    old_fade_in_ticks: placement.fade_in_ticks,
                    old_fade_out_ticks: placement.fade_out_ticks,
                    new_fade_in_ticks: placement.fade_in_ticks,
                    new_fade_out_ticks: new_fade_out,
                });
            }
            ops.push(yeban_model::ops::Op::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks: placement.duration_ticks,
                new_duration_ticks: new_duration,
            });
        }
        ClipTrimEdge::Start => {
            let delta = target_tick - clip_start;
            let new_duration = clip_end - target_tick;
            if is_audio {
                let new_fade_in = placement
                    .fade_in_ticks
                    .map(|fade| fade.saturating_sub(delta))
                    .filter(|fade| *fade > 0);
                if new_fade_in != placement.fade_in_ticks {
                    ops.push(yeban_model::ops::Op::SetClipPlacementFade {
                        track_id,
                        placement_id,
                        old_fade_in_ticks: placement.fade_in_ticks,
                        old_fade_out_ticks: placement.fade_out_ticks,
                        new_fade_in_ticks: new_fade_in,
                        new_fade_out_ticks: placement.fade_out_ticks,
                    });
                }
                let source_new = project
                    .tempo()
                    .frames_between_ticks(
                        clip_start,
                        target_tick,
                        yeban_model::PPQ,
                        project.audio_config.sample_rate.hz(),
                    )
                    .unwrap_or(0)
                    .saturating_add(placement.source_start_samples.unwrap_or(0));
                let source_new = (source_new != 0).then_some(source_new);
                if source_new != placement.source_start_samples {
                    ops.push(yeban_model::ops::Op::SetClipPlacementSourceStart {
                        track_id,
                        placement_id,
                        old_source_start_samples: placement.source_start_samples,
                        new_source_start_samples: source_new,
                    });
                }
            }
            ops.push(yeban_model::ops::Op::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick: clip_start,
                new_start_tick: target_tick,
            });
            ops.push(yeban_model::ops::Op::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks: placement.duration_ticks,
                new_duration_ticks: new_duration,
            });
        }
    }
    Ok(ops)
}

/// 拒绝理由 ⇒ 人类可读的 toast 行（T-FIX-636：拒绝必须**响亮**，给下一步）。
pub(super) fn clip_edit_refusal_message(refusal: ClipEditRefusal, verb: &str) -> String {
    match refusal {
        ClipEditRefusal::NoPlacement => format!("[编曲] {verb}失败：选中片段不存在"),
        ClipEditRefusal::NotAudioClip => {
            format!("[编曲] {verb}失败：淡化只对音频片段生效（MIDI 片段没有采样）")
        }
        ClipEditRefusal::TargetOutsideClip => {
            format!("[编曲] {verb}失败：播放头不在选中片段内部")
        }
        ClipEditRefusal::FadeOutOfRange {
            fade_in,
            fade_out,
            duration,
        } => format!(
            "[编曲] {verb}失败：淡化 {fade_in}+{fade_out} tick 超过片段长度 {duration} tick"
        ),
    }
}

/// 片段右键菜单「切分于播放头」：先**响亮预检**（选中存在 / 播放头在片段内），
pub(super) fn clip_menu_split(ui: &MainWindow, port: &Rc<UndoPort>) {
    if !port.has_project() {
        update_toast(ui, "[编曲] 切分失败：没有打开的工程");
        return;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        update_toast(ui, "[编曲] 切分失败：先选中一个片段");
        return;
    }
    let tick = playhead_tick(ui);
    let inside = port
        .with_project(|project| {
            clip_placement_for(project, &selected[0]).is_some_and(|(_, _, placement)| {
                tick > placement.start_tick
                    && tick
                        < placement
                            .start_tick
                            .saturating_add(placement.duration_ticks)
            })
        })
        .unwrap_or(false);
    if !inside {
        update_toast(ui, "[编曲] 切分失败：播放头不在选中片段内部");
        return;
    }
    if !split_selected_clip_at_playhead(ui, port) {
        update_toast(ui, "[编曲] 切分失败：片段无法在播放头处切分");
    }
}

/// 片段右键菜单「修剪起点 / 终点至播放头」：拒绝理由逐条上 toast（T-FIX-636）。
pub(super) fn clip_menu_trim(ui: &MainWindow, port: &Rc<UndoPort>, edge: ClipTrimEdge) {
    if !port.has_project() {
        update_toast(ui, "[编曲] 修剪失败：没有打开的工程");
        return;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        update_toast(ui, "[编曲] 修剪失败：先选中一个片段");
        return;
    }
    let tick = playhead_tick(ui);
    let Some(ops_res) = port
        .with_project(|project| clip_trim_to_playhead_ops_for(project, &selected[0], edge, tick))
    else {
        update_toast(ui, "[编曲] 修剪失败：没有打开的工程");
        return;
    };
    match ops_res {
        Err(refusal) => update_toast(ui, clip_edit_refusal_message(refusal, "修剪")),
        Ok(ops) => {
            if port
                .commit_ops(now_ms(), "trim clip edge at playhead", ops)
                .is_err()
            {
                report_rejected(ui, "修剪片段");
                return;
            }
            refresh_undo_window(ui, port, true);
            update_toast(
                ui,
                match edge {
                    ClipTrimEdge::Start => "[编曲] 已把片段起点修剪到播放头",
                    ClipTrimEdge::End => "[编曲] 已把片段终点修剪到播放头",
                },
            );
        }
    }
}

/// 片段右键菜单「淡入 / 淡出 1 拍 / 1 小节 / 移除」：拒绝理由逐条上 toast。
pub(super) fn clip_menu_fade(ui: &MainWindow, port: &Rc<UndoPort>, menu: ClipFadeMenu) {
    if !port.has_project() {
        update_toast(ui, "[编曲] 设置淡化失败：没有打开的工程");
        return;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        update_toast(ui, "[编曲] 设置淡化失败：先选中一个片段");
        return;
    }
    let Some(planned) = port.with_project(|project| {
        let Some((_, _, placement)) = clip_placement_for(project, &selected[0]) else {
            return Err(clip_edit_refusal_message(
                ClipEditRefusal::NoPlacement,
                "设置淡化",
            ));
        };
        let (new_fade_in, new_fade_out) = clip_fade_menu_targets(
            project,
            menu,
            placement.start_tick,
            placement.fade_in_ticks,
            placement.fade_out_ticks,
        )?;
        let (side, ticks) = match menu {
            ClipFadeMenu::InBeat | ClipFadeMenu::InBar => (ClipFadeSide::In, new_fade_in),
            ClipFadeMenu::OutBeat | ClipFadeMenu::OutBar => (ClipFadeSide::Out, new_fade_out),
            ClipFadeMenu::Clear => {
                let mut clear_ops =
                    clip_fade_ops_for_many(project, &selected, ClipFadeSide::In, None)?;
                clear_ops.extend(clip_fade_ops_for_many(
                    project,
                    &selected,
                    ClipFadeSide::Out,
                    None,
                )?);
                return Ok(clear_ops);
            }
        };
        clip_fade_ops_for_many(project, &selected, side, ticks)
    }) else {
        update_toast(ui, "[编曲] 设置淡化失败：没有打开的工程");
        return;
    };
    let ops = match planned {
        Ok(res) => res,
        Err(message) => {
            update_toast(ui, message);
            return;
        }
    };
    let toast_lang = crate::host::current_language();
    let selected_count = selected.len();
    if ops.is_empty() {
        update_toast(
            ui,
            clip_fade_toast_in(toast_lang, menu, selected_count, false),
        );
    } else {
        if port.commit_ops(now_ms(), "set clip fade", ops).is_err() {
            report_rejected(ui, "设置淡化");
            return;
        }
        refresh_undo_window(ui, port, true);
        update_toast(
            ui,
            clip_fade_toast_in(toast_lang, menu, selected_count, true),
        );
        // T-FIX-2019924：包含式硬切提示在成功回执之后呈现，不被覆盖。
        report_clip_fade_containment_notices(ui, port, &selected[0], None);
    }
}

/// 片段淡化菜单的唯一文案入口：多选批量操作必须披露实际作用的选中片段数，
/// 并按当前界面语言查词表（单片段保留原措辞，不出复数措辞）。
#[must_use]
pub(super) fn clip_fade_toast_in(
    lang: crate::cli::Language,
    menu: ClipFadeMenu,
    count: usize,
    applied: bool,
) -> String {
    if !applied {
        return if count > 1 {
            let id = match menu {
                ClipFadeMenu::Clear => "[编曲] {} 个选中片段本来就没有淡化",
                _ => "[编曲] {} 个选中片段的淡值未变",
            };
            crate::i18n::trf_in(lang, id, &[count.to_string()])
        } else {
            let id = match menu {
                ClipFadeMenu::Clear => "[编曲] 选中片段本来就没有淡化",
                _ => "[编曲] 淡值未变",
            };
            crate::i18n::tr_in(lang, id)
        };
    }
    if count > 1 {
        let id = match menu {
            ClipFadeMenu::InBeat | ClipFadeMenu::InBar => "[编曲] 已设置 {} 个选中片段淡入",
            ClipFadeMenu::OutBeat | ClipFadeMenu::OutBar => "[编曲] 已设置 {} 个选中片段淡出",
            ClipFadeMenu::Clear => "[编曲] 已移除 {} 个选中片段淡化",
        };
        return crate::i18n::trf_in(lang, id, &[count.to_string()]);
    }
    let id = match menu {
        ClipFadeMenu::InBeat | ClipFadeMenu::InBar => "[编曲] 已设置选中片段淡入",
        ClipFadeMenu::OutBeat | ClipFadeMenu::OutBar => "[编曲] 已设置选中片段淡出",
        ClipFadeMenu::Clear => "[编曲] 已移除选中片段淡化",
    };
    crate::i18n::tr_in(lang, id)
}

#[cfg(test)]
mod clip_fade_toast_tests {
    use super::{ClipFadeMenu, clip_fade_toast_in};
    use crate::cli::Language;

    /// T-FIX-2020709：批量淡化回执在 zh/en 都披露选中数量；单片段不出复数；
    /// 空操作分支同样按语言与数量本地化。
    #[test]
    fn clip_fade_toast_discloses_batch_count_and_localizes() {
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::InBeat, 2, true),
            "[编曲] 已设置 2 个选中片段淡入"
        );
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::OutBar, 3, true),
            "[编曲] 已设置 3 个选中片段淡出"
        );
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::Clear, 2, true),
            "[编曲] 已移除 2 个选中片段淡化"
        );
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::InBeat, 1, true),
            "[编曲] 已设置选中片段淡入"
        );
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::OutBeat, 1, true),
            "[编曲] 已设置选中片段淡出"
        );
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::Clear, 1, true),
            "[编曲] 已移除选中片段淡化"
        );
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::Clear, 2, false),
            "[编曲] 2 个选中片段本来就没有淡化"
        );
        assert_eq!(
            clip_fade_toast_in(Language::ZhCn, ClipFadeMenu::InBar, 2, false),
            "[编曲] 2 个选中片段的淡值未变"
        );
        assert_eq!(
            clip_fade_toast_in(Language::EnUs, ClipFadeMenu::InBeat, 2, true),
            "[Arrange] Set fade-in on 2 selected clips"
        );
        assert_eq!(
            clip_fade_toast_in(Language::EnUs, ClipFadeMenu::OutBeat, 3, true),
            "[Arrange] Set fade-out on 3 selected clips"
        );
        assert_eq!(
            clip_fade_toast_in(Language::EnUs, ClipFadeMenu::Clear, 2, true),
            "[Arrange] Removed fades from 2 selected clips"
        );
        assert_eq!(
            clip_fade_toast_in(Language::EnUs, ClipFadeMenu::InBeat, 1, true),
            "[Arrange] Set fade-in on selected clips"
        );
        assert_eq!(
            clip_fade_toast_in(Language::EnUs, ClipFadeMenu::InBeat, 2, false),
            "[Arrange] Fade values unchanged for 2 selected clips"
        );
        assert_eq!(
            clip_fade_toast_in(Language::EnUs, ClipFadeMenu::Clear, 2, false),
            "[Arrange] 2 selected clips already had no fade"
        );
    }
}

/// 「峰值归一化（-1 dB）」：按片段峰值把增益调到 -1.0 dBFS，不改音频本体。
pub(super) fn clip_menu_toggle_reverse(ui: &MainWindow, port: &Rc<UndoPort>) {
    let resolved = port.with_project(|project| {
        let selected = selected_clip_ulids_or_primary(ui);
        let primary = match selected.first() {
            Some(primary) => primary,
            None => return Err("[编曲] 先选中一个音频片段".to_owned()),
        };
        let Some((_track_id, _placement_id, placement)) = clip_placement_for(project, primary)
        else {
            return Err("[编曲] 选中的片段已不在工程里".to_owned());
        };
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            return Err("[编曲] 片段内容已不在内容池里".to_owned());
        };
        let yeban_model::project::ClipContent::Audio {
            reverse,
            pan,
            send_db,
            ..
        } = &entry.content
        else {
            return Err("[编曲] 该片段是 MIDI，反转只对音频片段有效".to_owned());
        };
        Ok((placement.clip_id, *reverse, *pan, *send_db))
    });
    let Some(resolved) = resolved else {
        super::project_io::refuse_module_action(
            ui,
            "clip-reverse",
            "no-active-project",
            "[编曲] 切换片段反转失败：没有打开的工程",
        );
        return;
    };
    let (clip_id, old_reverse, old_pan, old_send_db) = match resolved {
        Ok(values) => values,
        Err(message) => {
            super::project_io::refuse_module_action(
                ui,
                "clip-reverse",
                "clip-target-unusable",
                &message,
            );
            return;
        }
    };
    let op = yeban_model::ops::Op::SetClipAudioExtras {
        clip_id,
        old_reverse,
        old_pan,
        old_send_db,
        new_reverse: !old_reverse,
        new_pan: old_pan,
        new_send_db: old_send_db,
    };
    if let Err(error) = port.commit_ops(now_ms(), "toggle clip reverse", vec![op]) {
        super::project_io::refuse_module_action(
            ui,
            "clip-reverse",
            "clip-reverse-apply",
            &format!("[编曲] 切换片段反转失败：{error}"),
        );
        return;
    }
    refresh_undo_window(ui, port, true);
    update_toast(
        ui,
        format!(
            "[编曲] 已{}片段反转",
            if old_reverse { "取消" } else { "启用" }
        ),
    );
}

/// Normalize 规划条目：(clip_id, 现增益, 资产哈希, 素材内起点帧, 窗口帧数)。
pub(super) type NormalizePlanEntry = (EntityId, f32, String, u64, u64);

/// T-FIX-2020545：多选 Normalize 规划（纯函数）：逐选中摆放解析音频
/// 条目（同 clip 去重），无法归一的逐项点名；峰值测量留给调用方。
pub(super) fn normalize_plan_for_selection(
    project: &yeban_model::YebanProjectV1,
    selected: &[String],
) -> (Vec<NormalizePlanEntry>, Vec<String>) {
    let mut plan: Vec<NormalizePlanEntry> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for ulid in selected {
        let Some((_track_id, _placement_id, placement)) = clip_placement_for(project, ulid) else {
            failures.push(format!("片段 `{ulid}` 已不在工程里"));
            continue;
        };
        if !seen.insert(placement.clip_id) {
            continue;
        }
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            failures.push(format!("片段 `{ulid}` 的内容已不在内容池里"));
            continue;
        };
        match &entry.content {
            yeban_model::project::ClipContent::Audio { asset, gain_db, .. } => {
                // T-FIX-2017877 B1：按摆放窗口取峰（与波形绘制同源）。
                let source_frames = yeban_model::time_math::ticks_to_frames(
                    placement.duration_ticks,
                    project.bpm,
                    yeban_model::ids::PPQ,
                    project.audio_config.sample_rate.hz(),
                )
                .unwrap_or(0);
                plan.push((
                    placement.clip_id,
                    *gain_db,
                    asset.0.clone(),
                    placement.source_start_samples.unwrap_or(0),
                    source_frames,
                ));
            }
            yeban_model::project::ClipContent::Midi { .. } => {
                failures.push(format!("片段 `{ulid}` 是 MIDI，峰值归一化只对音频片段有效"));
            }
        }
    }
    (plan, failures)
}

pub(super) fn clip_menu_normalize_peak(ui: &MainWindow, port: &Rc<UndoPort>) {
    // T-FIX-2020545 / ISS-MY9V0QQ1-98BBC3：多选后右键 Normalize 必须
    // 作用于全部选中音频片段（与批量 fade/gain 同口径），一次原子
    // 提交；逐片段峰值各自归一到 -1.0 dBFS，无法归一的（MIDI/静默/
    // 未测峰/已不在工程）逐项点名披露，不静默忽略其余选中片段。
    let selected = selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        super::project_io::refuse_module_action(
            ui,
            "normalize-peak",
            "clip-target-unusable",
            "[编曲] 峰值归一化失败：先选中一个音频片段",
        );
        return;
    }
    let Some(planned) =
        port.with_project(|project| normalize_plan_for_selection(project, &selected))
    else {
        super::project_io::refuse_module_action(
            ui,
            "normalize-peak",
            "no-active-project",
            "[编曲] 峰值归一化失败：没有打开的工程",
        );
        return;
    };
    let (plan, mut failures) = planned;
    let mut ops = Vec::new();
    let mut applied = 0_usize;
    for (clip_id, old_gain_db, asset, source_start_samples, source_frames) in plan {
        let Some(peak) =
            crate::waveform_cache::span_peak(&asset, source_start_samples, source_frames)
        else {
            failures.push(format!(
                "片段 `{clip_id}` 的波形尚未测出（资产缺失或未分析）"
            ));
            continue;
        };
        if !peak.is_finite() || peak <= 0.0 {
            failures.push(format!("片段 `{clip_id}` 是静默源（峰值 0）"));
            continue;
        }
        let Some(new_gain_db) = normalized_gain_db_for_peak(peak) else {
            failures.push(format!("片段 `{clip_id}` 峰值不是有限正数"));
            continue;
        };
        if new_gain_db != old_gain_db {
            ops.push(yeban_model::ops::Op::SetClipGain {
                clip_id,
                old_gain_db,
                new_gain_db,
            });
        }
        applied += 1;
    }
    if applied == 0 {
        super::project_io::refuse_module_action(
            ui,
            "normalize-peak",
            "clip-target-unusable",
            &format!("[编曲] 峰值归一化失败：{}", failures.join("；")),
        );
        return;
    }
    if !ops.is_empty() {
        if let Err(error) = port.commit_ops(now_ms(), "峰值归一化", ops) {
            super::project_io::refuse_module_action(
                ui,
                "normalize-peak",
                "clip-gain-apply",
                &format!("[编曲] 峰值归一化失败：{error}"),
            );
            return;
        }
        refresh_undo_window(ui, port, true);
    }
    if failures.is_empty() {
        update_toast(
            ui,
            format!("[编曲] 已将 {applied} 个选中片段按峰值归一化到 -1.0 dBFS"),
        );
    } else {
        update_toast(
            ui,
            format!(
                "[编曲] 已归一化 {applied} 个选中片段到 -1.0 dBFS；{} 个未处理：{}",
                failures.len(),
                failures.join("；")
            ),
        );
    }
}

/// 编曲区 Ctrl+A：全选当前工程全部片段（与 `ui.get_clip_ulids()` 同源，
/// 与框选/加选共用 `apply_clip_selection_with_region` 唯一写者）。
pub(super) fn select_all_clips_in_arrangement(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
) -> bool {
    use slint::Model as _;
    let all: Vec<String> = ui
        .get_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    if all.is_empty() {
        update_toast(ui, "[编曲] 没有可选中的片段");
        return false;
    }
    let primary = all[0].clone();
    ui.set_last_edit_surface("arrangement".into());
    let apply = |project: Option<&yeban_model::YebanProjectV1>| {
        apply_clip_selection_with_region(ui, &all, &primary, project);
    };
    if let Some(port) = port {
        if port.with_project(|project| apply(Some(project))).is_none() {
            apply(None);
        }
    } else {
        apply(None);
    }
    true
}

/// 多选片段批量增益的唯一规划函数：按摆放解析 clip_pool 条目、去重同一条目，
/// 一次返回全部 `SetClipGain`（单次 commit_ops = 单步撤销）。
pub(super) fn clip_gain_ops_for_many(
    project: &yeban_model::YebanProjectV1,
    ulids: &[String],
    new_gain_db: f32,
) -> Result<(Vec<yeban_model::ops::Op>, Vec<EntityId>), String> {
    if ulids.is_empty() {
        return Err("没有选中片段".to_owned());
    }
    if !new_gain_db.is_finite() {
        return Err("目标增益不是有限数值".to_owned());
    }
    if !(yeban_model::project::CLIP_GAIN_MIN_DB..=yeban_model::project::CLIP_GAIN_MAX_DB)
        .contains(&new_gain_db)
    {
        return Err(format!(
            "目标增益 {new_gain_db:+.2} dB 超出合法范围（{:.2} ~ {:+.2} dB）",
            yeban_model::project::CLIP_GAIN_MIN_DB,
            yeban_model::project::CLIP_GAIN_MAX_DB
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut ops = Vec::new();
    let mut changed = Vec::new();
    for ulid in ulids {
        let (track_id, placement_id, placement) = clip_placement_for(project, ulid)
            .ok_or_else(|| format!("片段 `{ulid}` 已不在工程里"))?;
        if !seen.insert(placement.clip_id) {
            continue;
        }
        let entry = project
            .clip_pool
            .get(&placement.clip_id)
            .ok_or_else(|| format!("片段 `{ulid}` 的内容已不在内容池里"))?;
        let yeban_model::project::ClipContent::Audio { gain_db, .. } = &entry.content else {
            return Err(format!(
                "片段 `{ulid}`（轨 `{track_id}` / 摆放 `{placement_id}`）是 MIDI 片段，增益只对音频片段有效"
            ));
        };
        if *gain_db != new_gain_db {
            ops.push(yeban_model::ops::Op::SetClipGain {
                clip_id: placement.clip_id,
                old_gain_db: *gain_db,
                new_gain_db,
            });
            changed.push(placement.clip_id);
        }
    }
    Ok((ops, changed))
}

/// T-FIX-2020578：增益成功结果必须覆盖上一条错误 toast（离开错误态并把待补显槽
/// 一并收口），否则旧的「设置增益失败」与 `toast_is_error` 会跨成功操作残留成假失败。
fn update_toast_after_success(ui: &MainWindow, message: impl Into<SharedString>) {
    let message: SharedString = message.into();
    // 先关闭旧错误 toast（其 dismiss-toast 会清底栏回执），再写成功回执，
    // 确保底栏与浮层同时落在本次成功结果而不是留给 dismiss 反手清空。
    if ui.get_toast_is_error() {
        crate::toast::dismiss(ui);
    }
    super::project_io::report_notice(ui, message.as_str(), false);
}

/// 片段增益成功 toast 的唯一文案入口（T-FIX-2020948）：全部成功分支
/// 都按同一语言查词表。此前只有超 +6 dB 分支走 `trf!`、其余分支裸写
/// 中文，英文界面下 +3 dB 是中文、+24 dB 整条英文，且超限分支对单片段
/// 也套复数 msgid（"1 selected clips"）。单片段超限改用词表已有的单数
/// msgid，数量大于一才用复数 msgid。
#[must_use]
pub(super) fn clip_gain_success_toast_in(
    lang: crate::cli::Language,
    count: usize,
    new_gain_db: f32,
    single_old_gain: Option<f32>,
    headroom_total: Option<f32>,
) -> String {
    let new_gain = format!("{new_gain_db:+.2}");
    if let Some(total) = headroom_total {
        let total = format!("{total:.1}");
        if count > 1 {
            return crate::i18n::trf_in(
                lang,
                "[编曲] 已将 {} 个选中片段增益设为 {} dB（⚠ 轨道累计增益 +{} dB，超过 +6 dB 削波风险）",
                &[count.to_string(), new_gain, total],
            );
        }
        return crate::i18n::trf_in(
            lang,
            "[编曲] 片段增益已设为 {} dB（⚠ 轨道累计增益 +{} dB，超过 +6 dB 削波风险）",
            &[new_gain, total],
        );
    }
    if count > 1 {
        return crate::i18n::trf_in(
            lang,
            "[编曲] 已将 {} 个选中片段增益设为 {} dB",
            &[count.to_string(), new_gain],
        );
    }
    if let Some(old_gain_db) = single_old_gain {
        return crate::i18n::trf_in(
            lang,
            "[编曲] 片段增益已设为 {} dB（原 {} dB）",
            &[new_gain, format!("{old_gain_db:+.2}")],
        );
    }
    crate::i18n::trf_in(lang, "[编曲] 片段增益已设为 {} dB", &[new_gain])
}

#[cfg(test)]
mod clip_gain_success_toast_tests {
    use super::clip_gain_success_toast_in;
    use crate::cli::Language;

    /// T-FIX-2020948：zh/en 两语言、单片段与多片段、超与未超 +6 dB
    /// 四组合全覆盖；单片段不得出现复数措辞，未超限分支不得残留中文
    /// 硬编码（英文界面下 +3 dB 与 +24 dB 必须同语言）。
    #[test]
    fn clip_gain_toast_localizes_every_branch_with_correct_plural() {
        // 中文、单片段、超限：与未超限的单片段措辞一致，不说「1 个选中片段」。
        assert_eq!(
            clip_gain_success_toast_in(Language::ZhCn, 1, 24.0, Some(-1.5), Some(24.0)),
            "[编曲] 片段增益已设为 +24.00 dB（⚠ 轨道累计增益 +24.0 dB，超过 +6 dB 削波风险）"
        );
        // 中文、多片段、超限。
        assert_eq!(
            clip_gain_success_toast_in(Language::ZhCn, 3, 24.0, None, Some(24.0)),
            "[编曲] 已将 3 个选中片段增益设为 +24.00 dB（⚠ 轨道累计增益 +24.0 dB，超过 +6 dB 削波风险）"
        );
        // 中文、单片段、未超限（带原增益）。
        assert_eq!(
            clip_gain_success_toast_in(Language::ZhCn, 1, 3.0, Some(-1.5), None),
            "[编曲] 片段增益已设为 +3.00 dB（原 -1.50 dB）"
        );
        // 中文、多片段、未超限。
        assert_eq!(
            clip_gain_success_toast_in(Language::ZhCn, 3, 3.0, None, None),
            "[编曲] 已将 3 个选中片段增益设为 +3.00 dB"
        );
        // 英文、单片段、超限：不得出现 "1 selected clips"。
        assert_eq!(
            clip_gain_success_toast_in(Language::EnUs, 1, 24.0, Some(-1.5), Some(24.0)),
            "[Arrange] Clip gain set to +24.00 dB (⚠ cumulative track gain +24.0 dB exceeds +6 dB headroom risk)"
        );
        // 英文、多片段、超限。
        assert_eq!(
            clip_gain_success_toast_in(Language::EnUs, 3, 24.0, None, Some(24.0)),
            "[Arrange] Gain of 3 selected clips set to +24.00 dB (⚠ cumulative track gain +24.0 dB exceeds +6 dB headroom risk)"
        );
        // 英文、单片段、未超限：此前裸写中文，必须落英文词表。
        assert_eq!(
            clip_gain_success_toast_in(Language::EnUs, 1, 3.0, Some(-1.5), None),
            "[Arrange] Clip gain set to +3.00 dB (was -1.50 dB)"
        );
        // 英文、多片段、未超限。
        assert_eq!(
            clip_gain_success_toast_in(Language::EnUs, 3, 3.0, None, None),
            "[Arrange] Gain of 3 selected clips set to +3.00 dB"
        );
    }
}

/// 片段右键「片段增益（dB）」的提交：文本必须解析成**有限** `f32`，否则响亮拒绝。
/// 多选后右键作用全部选中片段，一次原子提交、一步撤销。
pub(super) fn clip_menu_set_gain(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    clip_ulid: &str,
    gain_text: &str,
) {
    let Some(new_gain_db) = parse_clip_gain_db(gain_text) else {
        super::project_io::refuse_module_action(
            ui,
            "clip-gain",
            "gain-not-finite",
            "[编曲] 设置增益失败：请输入有限数值（dB）",
        );
        return;
    };
    let mut selected = selected_clip_ulids_or_primary(ui);
    if !selected.iter().any(|id| id == clip_ulid) {
        selected = vec![clip_ulid.to_owned()];
    }
    let planned =
        port.with_project(|project| clip_gain_ops_for_many(project, &selected, new_gain_db));
    let Some(planned) = planned else {
        super::project_io::refuse_module_action(
            ui,
            "clip-gain",
            "no-active-project",
            "[编曲] 设置增益失败：没有打开的工程",
        );
        return;
    };
    let (ops, changed_clip_ids) = match planned {
        Ok(v) => v,
        Err(msg) => {
            let message = format!("[编曲] 设置增益失败：{msg}");
            super::project_io::refuse_module_action(
                ui,
                "clip-gain",
                "clip-target-unusable",
                &message,
            );
            return;
        }
    };
    if ops.is_empty() {
        update_toast_after_success(ui, crate::tr!("[编曲] 片段增益未变"));
        return;
    }
    let count = selected.len();
    let single_old_gain = (count == 1)
        .then(|| {
            ops.iter().find_map(|op| match op {
                yeban_model::ops::Op::SetClipGain { old_gain_db, .. } => Some(*old_gain_db),
                _ => None,
            })
        })
        .flatten();
    if port.commit_ops(now_ms(), "设置增益", ops).is_err() {
        super::project_io::refuse_module_action(
            ui,
            "clip-gain",
            "clip-gain-apply",
            "[编曲] 设置增益失败：片段身份已变化或模型拒收（工程未变）",
        );
        return;
    }
    refresh_undo_window(ui, port, true);
    let changed: std::collections::HashSet<EntityId> = changed_clip_ids.into_iter().collect();
    let headroom_warn = port
        .with_project(|project| {
            project.tracks.iter().find_map(|(tid, track)| {
                if *tid == project.master_bus_track_id
                    || !track
                        .clips
                        .values()
                        .any(|pl| !pl.muted && changed.contains(&pl.clip_id))
                {
                    return None;
                }
                let auto_max = track
                    .automation_lanes
                    .get(&yeban_model::AutomationTarget::TrackVolume { track_id: *tid })
                    .filter(|l| l.read_enabled)
                    .and_then(|l| {
                        l.points
                            .values()
                            .map(|p| p.value)
                            .filter(|v| v.is_finite())
                            .reduce(f32::max)
                    });
                let total = track
                    .volume_db
                    .max(auto_max.unwrap_or(track.volume_db))
                    .max(0.0)
                    + new_gain_db.max(0.0);
                (total > 6.0).then_some(total)
            })
        })
        .flatten();
    update_toast_after_success(
        ui,
        clip_gain_success_toast_in(
            current_language(),
            count,
            new_gain_db,
            single_old_gain,
            headroom_warn,
        ),
    );
}

/// 拖动落点移动记录：`(源轨, 目标轨, 摆放, 旧起点, 新起点)`。
type ClipDragMove = (
    yeban_model::EntityId,
    yeban_model::EntityId,
    yeban_model::EntityId,
    u64,
    u64,
);

/// 纵向边界判定的抖动容差：首/末轨内的小幅垂直抖动仍视为横向拖动。
const CLIP_DRAG_BOUNDARY_SLOP_PX: f32 = 4.0;

/// 拖拽纵向边界纯判定：任一成员的新行越出 `[0, track_count)`，或指针在
/// 首轨继续上推 / 末轨继续下压而实际行增量未能跟随，均为越界尝试。
pub(super) fn clip_drag_vertical_blocked(
    origin_rows: &[usize],
    track_count: usize,
    pointer_dy: f32,
    row_delta: i64,
) -> bool {
    if origin_rows.is_empty() || track_count == 0 {
        return false;
    }
    if origin_rows.iter().any(|row| {
        let target = i64::try_from(*row).unwrap_or(0) + row_delta;
        target < 0 || usize::try_from(target).is_ok_and(|target| target >= track_count)
    }) {
        return true;
    }
    (pointer_dy < -CLIP_DRAG_BOUNDARY_SLOP_PX && origin_rows.contains(&0))
        || (pointer_dy > CLIP_DRAG_BOUNDARY_SLOP_PX && origin_rows.contains(&(track_count - 1)))
}

/// 拖拽落点重叠纯判定：按移动后的目标轨/新起点与同轨未拖动摆放比较，
/// 复用 [`clip_overlap_interval`] 的同一半开区间口径；返回首个冲突的名称与区间。
pub(super) fn clip_drag_overlap(
    project: &yeban_model::YebanProjectV1,
    moves: &[ClipDragMove],
    dragged: &std::collections::HashSet<yeban_model::EntityId>,
) -> Option<(String, u64, u64)> {
    for (_, to_track, placement_id, _, new_start) in moves {
        let Some((_, _, placement)) =
            clip_placement_for(project, &placement_id.to_canonical_string())
        else {
            continue;
        };
        let Some(track) = project.tracks.get(to_track) else {
            continue;
        };
        for candidate in track.clips.values() {
            if dragged.contains(&candidate.id) {
                continue;
            }
            if let Some((start, end)) = clip_overlap_interval(
                *new_start,
                placement.duration_ticks,
                candidate.start_tick,
                candidate.duration_ticks,
            ) {
                let name = project
                    .clip_pool
                    .get(&candidate.clip_id)
                    .map(|entry| entry.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| candidate.id.to_canonical_string());
                return Some((name, start, end));
            }
        }
    }
    None
}

/// 拖拽拒绝回执：原因必须进**可见**回执 `module-status-text`
/// （app.slint `receipt-line` 只渲染它，`module-status` 从不渲染）。
/// T-FIX-2021322 / ISS-MYCDUEBQ-788F9A：此前原因只写 `module-status`，
/// 可见 toast 恒为泛化「片段/整组未移动」，重叠/冻结/越界不可区分。
fn reject_clip_drag(ui: &MainWindow, reason: SharedString) {
    ui.set_module_status(reason.clone());
    ui.set_module_status_text(reason);
    ui.set_module_status_succeeded(false);
}

/// 冻结轨拖拽拒绝的统一文案：点名全部受影响冻结轨并给出解除方式。
fn frozen_clip_drag_reason(frozen_names: &[String]) -> SharedString {
    crate::trf!(
        "整组拖动被拒：{} 轨已冻结，冻结轨上的片段不能移动（先解冻该轨再拖，已保持原位）",
        frozen_names.join("、")
    )
    .into()
}

/// 松手：**至多一次**原子提交（吸附后起点没变、行也没换 ⇒ 一次都没有）。
pub(super) fn commit_clip_drag(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    x: f32,
    y: f32,
) {
    if ui.get_clip_drag_ulid().as_str() != clip_ulid {
        return;
    }
    let origin = ui.get_clip_drag_origin_x();
    let origin_y = ui.get_clip_drag_origin_y();
    let group = CLIP_DRAG_GROUP.with(|cell| cell.borrow().clone());
    clear_clip_drag(ui);
    let port = some_or_return!(port);
    let ticks_per_pixel = roll_ticks_per_pixel(ui);
    let arr_snap = arr_snap_ticks_from_ui(ui);
    let Some(Some((track_id, placement_id, old_start_tick, members, frozen_source))) = port
        .with_project(|project| {
            let (track_id, placement_id, placement) = clip_placement_for(project, clip_ulid)?;
            let old_start_tick = placement.start_tick;
            let members: Vec<(yeban_model::EntityId, yeban_model::EntityId, u64)> =
                if group.is_empty() {
                    Vec::new()
                } else {
                    group
                        .iter()
                        .filter_map(|(_, member_placement_id, _)| {
                            clip_placement_for(project, &member_placement_id.to_canonical_string())
                                .map(|(member_track_id, _, current)| {
                                    (member_track_id, *member_placement_id, current.start_tick)
                                })
                        })
                        .collect()
                };
            let frozen_source = frozen_track_names_for_ids(
                project,
                std::iter::once(track_id).chain(members.iter().map(|(track, _, _)| *track)),
            );
            Some((
                track_id,
                placement_id,
                old_start_tick,
                members,
                frozen_source,
            ))
        })
    else {
        return;
    };
    if !frozen_source.is_empty() {
        reject_clip_drag(ui, frozen_clip_drag_reason(&frozen_source));
        return;
    }
    let is_group = group.len() > 1 || members.len() > 1;
    let raw_delta = clip_drag_raw_delta_ticks(x - origin, ticks_per_pixel);
    let new_start_tick =
        clip_drag_target_tick_with_grid(old_start_tick, x - origin, ticks_per_pixel, arr_snap);
    let row_delta: i64 = match (track_row_index(ui, track_id), clip_drag_target_row(ui, y)) {
        (Some(origin_row), Some(target_row)) => {
            i64::try_from(target_row).unwrap_or(0) - i64::try_from(origin_row).unwrap_or(0)
        }
        _ => 0,
    };
    let track_count = read_strings(&ui.get_track_ids()).len();
    let member_rows: Vec<usize> = if members.is_empty() {
        track_row_index(ui, track_id).into_iter().collect()
    } else {
        members
            .iter()
            .filter_map(|(member_track, _, _)| track_row_index(ui, *member_track))
            .collect()
    };
    let all_rows_known = member_rows.len() == if members.is_empty() { 1 } else { members.len() };
    let min_old = members
        .iter()
        .map(|(_, _, tick)| *tick)
        .min()
        .unwrap_or(old_start_tick);
    let left_blocked = i128::from(min_old) + i128::from(raw_delta) < 0;
    let rows_outside = {
        use slint::Model as _;
        let tops: Vec<f32> = ui.get_track_ys().iter().collect();
        let heights: Vec<f32> = ui.get_track_heights().iter().collect();
        if !tops.is_empty() && tops.len() == heights.len() {
            let last = tops.len() - 1;
            if y < tops[0] {
                Some(true)
            } else if y >= tops[last] + heights[last] {
                Some(false)
            } else {
                None
            }
        } else {
            None
        }
    };
    let vertical_blocked = all_rows_known
        && (rows_outside.is_some()
            || clip_drag_vertical_blocked(&member_rows, track_count, y - origin_y, row_delta));
    if left_blocked || vertical_blocked {
        let reason: SharedString = if left_blocked {
            if is_group {
                crate::tr!("整组拖动被拒：有成员会越过时间轴起点（已保持组内间距）").into()
            } else {
                crate::tr!("片段拖动被拒：目标起点早于时间轴起点（已保持原位）").into()
            }
        } else if is_group {
            crate::tr!("整组拖动被拒：有成员会越出轨道范围（已保持原轨原位）").into()
        } else {
            crate::tr!("片段拖动被拒：目标轨超出轨道范围（已保持原位）").into()
        };
        reject_clip_drag(ui, reason);
        return;
    }
    let delta_ticks = (new_start_tick as i64).saturating_sub(old_start_tick as i64);
    let effective_delta = if members.is_empty() {
        delta_ticks
    } else {
        let lower = -i64::try_from(min_old).unwrap_or(i64::MAX);
        delta_ticks.max(lower)
    };
    let effective_row_delta = if members.is_empty() {
        row_delta
    } else {
        let feasible = all_rows_known
            && member_rows.iter().all(|row| {
                let target = i64::try_from(*row).unwrap_or(0) + row_delta;
                target >= 0 && usize::try_from(target).is_ok_and(|row| row < track_count)
            });
        if feasible { row_delta } else { 0 }
    };
    let rows_blocked = effective_row_delta != row_delta;
    let effective_start_tick =
        u64::try_from(i128::from(old_start_tick) + i128::from(effective_delta)).unwrap_or(0);
    if effective_start_tick == old_start_tick && effective_row_delta == 0 {
        if delta_ticks != 0 || row_delta != 0 {
            let reason = if rows_blocked {
                "整组拖动被拒：有成员会越出轨道范围（已保持原轨原位）"
            } else {
                "整组拖动被拒：有成员会越过时间轴起点（已保持组内间距）"
            };
            reject_clip_drag(ui, crate::i18n::tr(reason).into());
        }
        return;
    }
    let target_track_for = |from_track: yeban_model::EntityId| -> yeban_model::EntityId {
        let from_row = some_or_return!(track_row_index(ui, from_track), from_track);
        let target_row = i64::try_from(from_row).unwrap_or(0) + effective_row_delta;
        let target_row = ok_or_return!(usize::try_from(target_row), from_track);
        if target_row >= track_count {
            return from_track;
        }
        track_id_at(ui, i32::try_from(target_row).unwrap_or(i32::MAX))
            .and_then(|id| id.parse::<yeban_model::EntityId>().ok())
            .unwrap_or(from_track)
    };
    let mut moves: Vec<(
        yeban_model::EntityId,
        yeban_model::EntityId,
        yeban_model::EntityId,
        u64,
        u64,
    )> = Vec::new();
    if group.is_empty() {
        moves.push((
            track_id,
            target_track_for(track_id),
            placement_id,
            old_start_tick,
            effective_start_tick,
        ));
    } else {
        for (member_track_id, member_placement_id, member_old) in members {
            let member_new =
                u64::try_from(i128::from(member_old) + i128::from(effective_delta)).unwrap_or(0);
            let member_target = target_track_for(member_track_id);
            if member_target == member_track_id && member_new == member_old {
                continue;
            }
            moves.push((
                member_track_id,
                member_target,
                member_placement_id,
                member_old,
                member_new,
            ));
        }
    }
    // T-FIX-2020545 / ISS-MY9V0RML-B6A16B：混选冻结轨整批拖动被拒时
    // 必须点名冻结轨与解除方式，不能只给通用「片段未移动」。
    let frozen_track_names: Vec<String> = port
        .with_project(|project| frozen_track_names_for_moves(project, &moves))
        .unwrap_or_default();
    if !frozen_track_names.is_empty() {
        reject_clip_drag(ui, frozen_clip_drag_reason(&frozen_track_names));
        return;
    }
    let dragged_ids: std::collections::HashSet<yeban_model::EntityId> =
        std::iter::once(placement_id)
            .chain(
                group
                    .iter()
                    .map(|(_, member_placement_id, _)| *member_placement_id),
            )
            .collect();
    if let Some((name, start, end)) = port
        .with_project(|project| clip_drag_overlap(project, &moves, &dragged_ids))
        .flatten()
    {
        let reason = if is_group {
            crate::trf!(
                "整组拖动被拒：与「{}」同轨重叠 {}–{} tick（已保持原位）",
                name,
                start,
                end
            )
        } else {
            crate::trf!(
                "片段拖动被拒：与「{}」同轨重叠 {}–{} tick（已保持原位）",
                name,
                start,
                end
            )
        };
        reject_clip_drag(ui, reason.into());
        return;
    }
    let ops: Vec<yeban_model::ops::Op> = moves
        .into_iter()
        .map(
            |(from_track, to_track, placement_id, old_start_tick, new_start_tick)| {
                if from_track == to_track {
                    yeban_model::ops::Op::MoveClipPlacement {
                        track_id: from_track,
                        placement_id,
                        old_start_tick,
                        new_start_tick,
                    }
                } else {
                    yeban_model::ops::Op::MoveClipPlacementToTrack {
                        from_track,
                        to_track,
                        placement_id,
                        old_start_tick,
                        new_start_tick,
                    }
                }
            },
        )
        .collect();
    if ops.is_empty() {
        return;
    }
    remember_clip_selection_for_history(ui, port);
    if port.commit_ops(now_ms(), "select: move clip", ops).is_err() {
        let reason = "片段移动被拒：前置条件已过期或片段已不存在（已恢复原位）";
        reject_clip_drag(ui, crate::i18n::tr(reason).into());
        return;
    }
    remember_clip_selection_for_history(ui, port);
    defer_clip_drag_reproject(ui, port);
}

/// 冻结轨名（去重保序；纯函数）：预览/提交阶段共用同一份点名逻辑。
fn frozen_track_names_for_ids(
    project: &yeban_model::YebanProjectV1,
    track_ids: impl IntoIterator<Item = yeban_model::EntityId>,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for track_id in track_ids {
        if let Some(track) = project.tracks.get(&track_id)
            && track.is_frozen()
            && !names.contains(&track.name)
        {
            names.push(track.name.clone());
        }
    }
    names
}

/// T-FIX-2020545 / ISS-MY9V0RML-B6A16B：一次拖动涉及的冻结轨名
/// （源轨与目标轨，去重保序；纯函数）。
pub(super) fn frozen_track_names_for_moves(
    project: &yeban_model::YebanProjectV1,
    moves: &[(
        yeban_model::EntityId,
        yeban_model::EntityId,
        yeban_model::EntityId,
        u64,
        u64,
    )],
) -> Vec<String> {
    frozen_track_names_for_ids(
        project,
        moves
            .iter()
            .flat_map(|(from_track, to_track, _, _, _)| [*from_track, *to_track]),
    )
}

/// `Escape` / `PointerEventKind.cancel` 的收尾：**丢弃**草稿（⛔ 不提交）。
pub fn cancel_clip_drag(ui: &MainWindow) -> bool {
    if ui.get_clip_drag_ulid().is_empty() {
        return false;
    }
    clear_clip_drag(ui);
    true
}

/// 裁剪手势的草稿清零（松手提交之后 / Escape / 指针取消共用）。
pub(super) fn clear_clip_trim(ui: &MainWindow) {
    ui.set_clip_trim_ulid("".into());
    ui.set_clip_trim_edge("".into());
    ui.set_clip_trim_origin_x(0.0);
    ui.set_clip_trim_preview_px(0.0);
}

pub(super) fn clip_trim_edge(edge: &str) -> Option<ClipTrimEdge> {
    match edge {
        "left" | "start" => Some(ClipTrimEdge::Start),
        "right" | "end" => Some(ClipTrimEdge::End),
        _ => None,
    }
}

/// 按下裁剪把手：身份必须在当前工程里；返回 `true` = 接管后续 move/up。
pub(super) fn begin_clip_trim(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    edge: &str,
    x: f32,
) -> bool {
    if !x.is_finite() {
        return false;
    }
    let edge = some_or_return!(clip_trim_edge(edge), false);
    let port = some_or_return!(port, false);
    if !port
        .with_project(|project| clip_placement_for(project, clip_ulid).is_some())
        .unwrap_or(false)
    {
        return false;
    }
    clear_clip_trim(ui);
    ui.set_clip_trim_ulid(clip_ulid.into());
    ui.set_clip_trim_edge(
        match edge {
            ClipTrimEdge::Start => "left",
            ClipTrimEdge::End => "right",
        }
        .into(),
    );
    ui.set_clip_trim_origin_x(x);
    true
}

/// 裁剪中的草稿：像素位移 ⇒ 吸附后的裁剪量 ⇒ 预览像素。⛔ 不碰工程、不碰撤销栈。
pub(super) fn preview_clip_trim(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    x: f32,
) {
    if ui.get_clip_trim_ulid().as_str() != clip_ulid {
        return;
    }
    let edge = some_or_return!(clip_trim_edge(ui.get_clip_trim_edge().as_str()));
    let port = some_or_return!(port);
    let Some(found) = port.with_project(|project| {
        clip_placement_for(project, clip_ulid)
            .map(|(_, _, placement)| (placement.start_tick, placement.duration_ticks))
    }) else {
        return;
    };
    let Some((start_tick, duration_ticks)) = found else {
        ui.set_clip_trim_preview_px(0.0);
        return;
    };
    let ticks_per_pixel = roll_ticks_per_pixel(ui);
    let (trimmed, _) = clip_trim_target_duration_with_grid(
        start_tick,
        duration_ticks,
        edge,
        x - ui.get_clip_trim_origin_x(),
        ticks_per_pixel,
        arr_snap_ticks_from_ui(ui),
    );
    ui.set_clip_trim_preview_px(clip_drag_preview_dx_px(0, trimmed, ticks_per_pixel));
}

/// 松手：至多一次原子提交（裁剪量 0 ⇒ 不提交、不消费）。
pub(super) fn commit_clip_trim(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    x: f32,
) {
    if ui.get_clip_trim_ulid().as_str() != clip_ulid {
        return;
    }
    let Some(edge) = clip_trim_edge(ui.get_clip_trim_edge().as_str()) else {
        clear_clip_trim(ui);
        return;
    };
    let origin = ui.get_clip_trim_origin_x();
    clear_clip_trim(ui);
    let port = some_or_return!(port);
    let ticks_per_pixel = roll_ticks_per_pixel(ui);
    let arr_snap = arr_snap_ticks_from_ui(ui);
    let Some(Some(ops)) = port.with_project(|project| {
        let (_, _, placement) = clip_placement_for(project, clip_ulid)?;
        let (trimmed, _) = clip_trim_target_duration_with_grid(
            placement.start_tick,
            placement.duration_ticks,
            edge,
            x - origin,
            ticks_per_pixel,
            arr_snap,
        );
        Some(clip_trim_ops_for(project, clip_ulid, edge, trimmed))
    }) else {
        return;
    };
    if ops.is_empty() {
        return;
    }
    if port.commit_ops(now_ms(), "trim clip", ops).is_err() {
        let reason = "片段裁剪被拒：前置条件已过期或片段已不存在（已恢复原状）";
        ui.set_module_status(crate::i18n::tr(reason).into());
        ui.set_module_status_text(crate::tr!("片段未裁剪").into());
        ui.set_module_status_succeeded(false);
        return;
    }
    defer_clip_drag_reproject(ui, port);
}

/// `Escape` / `PointerEventKind.cancel` 的裁剪收尾：丢弃草稿（⛔ 不提交）。
pub fn cancel_clip_trim(ui: &MainWindow) -> bool {
    if ui.get_clip_trim_ulid().is_empty() {
        return false;
    }
    clear_clip_trim(ui);
    true
}

/// T-FIX-2005389：fade 把手拖动草稿清零（松手提交 / Escape / 指针取消共用）。
pub(super) fn clear_clip_fade_drag(ui: &MainWindow) {
    ui.set_clip_fade_drag_ulid("".into());
    ui.set_clip_fade_drag_edge("".into());
    ui.set_clip_fade_drag_origin_x(0.0);
    ui.set_clip_fade_drag_preview_ticks(0.0);
}

pub(super) fn fade_drag_side(edge: &str) -> Option<ClipFadeSide> {
    match edge {
        "in" => Some(ClipFadeSide::In),
        "out" => Some(ClipFadeSide::Out),
        _ => None,
    }
}

/// 按下 fade 把手：片段必须在当前工程里；返回 `true` = 接管后续 move/up。
pub(super) fn begin_clip_fade_drag(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    edge: &str,
    x: f32,
) -> bool {
    if !x.is_finite() || fade_drag_side(edge).is_none() {
        return false;
    }
    let port = some_or_return!(port, false);
    if !port
        .with_project(|project| clip_placement_for(project, clip_ulid).is_some())
        .unwrap_or(false)
    {
        return false;
    }
    clear_clip_fade_drag(ui);
    ui.set_clip_fade_drag_ulid(clip_ulid.into());
    ui.set_clip_fade_drag_edge(edge.into());
    ui.set_clip_fade_drag_origin_x(x);
    true
}

/// 拖动中的淡值草稿（⛔ 不碰工程、不碰撤销栈）。
pub(super) fn preview_clip_fade_drag(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    x: f32,
) {
    if ui.get_clip_fade_drag_ulid().as_str() != clip_ulid {
        return;
    }
    let side = some_or_return!(fade_drag_side(ui.get_clip_fade_drag_edge().as_str()));
    let port = some_or_return!(port);
    let origin = ui.get_clip_fade_drag_origin_x();
    let tpp = roll_ticks_per_pixel(ui);
    let outcome = port.with_project(|project| {
        clip_fade_ticks_for_drag(project, clip_ulid, side, x - origin, tpp)
    });
    ui.set_clip_fade_drag_preview_ticks(
        outcome.flatten().and_then(|value| value.ticks).unwrap_or(0) as f32,
    );
}

/// 松手：至多一次原子提交（淡值未变 ⇒ `clip_fade_ops_for_many` 回空 ops，不提交）。
pub(super) fn commit_clip_fade_drag(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    clip_ulid: &str,
    x: f32,
) {
    if ui.get_clip_fade_drag_ulid().as_str() != clip_ulid {
        return;
    }
    let Some(side) = fade_drag_side(ui.get_clip_fade_drag_edge().as_str()) else {
        clear_clip_fade_drag(ui);
        return;
    };
    let origin = ui.get_clip_fade_drag_origin_x();
    clear_clip_fade_drag(ui);
    let port = some_or_return!(port);
    let tpp = roll_ticks_per_pixel(ui);
    let Some(ops_res) = port.with_project(|project| {
        let outcome = clip_fade_ticks_for_drag(project, clip_ulid, side, x - origin, tpp);
        let clamp_notice = outcome.and_then(|value| clip_fade_clamp_disclosure(side, value));
        let ticks = outcome.and_then(|value| value.ticks);
        clip_fade_ops_for_many(project, &[clip_ulid.to_string()], side, ticks)
            .map(|ops| (ops, clamp_notice))
    }) else {
        return;
    };
    let (ops, clamp_notice) = match ops_res {
        Ok(pair) => pair,
        Err(reason) => {
            eprintln!("[yeban-app] fade 把手拖动被拒绝：{reason}");
            report_rejected(ui, "片段淡入淡出");
            defer_clip_drag_reproject(ui, port);
            return;
        }
    };
    let committed = !ops.is_empty();
    let mut commit_failed = false;
    if committed && port.commit_ops(now_ms(), "drag clip fade", ops).is_err() {
        report_rejected(ui, "片段淡入淡出");
        commit_failed = true;
    }
    defer_clip_drag_reproject(ui, port);
    if !commit_failed && (committed || clamp_notice.is_some()) {
        report_clip_fade_containment_notices(ui, port, clip_ulid, clamp_notice.as_deref());
    }
}

/// `Escape` / 指针取消：丢弃 fade 草稿（⛔ 不提交）。
pub fn cancel_clip_fade_drag(ui: &MainWindow) -> bool {
    if ui.get_clip_fade_drag_ulid().is_empty() {
        return false;
    }
    clear_clip_fade_drag(ui);
    true
}

/// 编曲剪辑拖动的**宿主侧接线**（四条回调，唯一实现）。
pub fn wire_clip_drag(ui: &MainWindow, port: &Rc<UndoPort>) {
    if !port.has_project() {
        return;
    }
    let weak = ui.as_weak();
    on_ui!(
        ui,
        on_clip_drag_grab,
        weak,
        port,
        move |clip_ulid: SharedString, x: f32, y: f32| {
            let ui = upgrade_ui!(weak, false);
            begin_clip_drag(&ui, Some(&port), clip_ulid.as_str(), x, y)
        }
    );
    on_ui!(
        ui,
        on_clip_drag_move,
        weak,
        port,
        move |clip_ulid: SharedString, x: f32, y: f32| {
            let ui = upgrade_ui!(weak);
            preview_clip_drag(&ui, Some(&port), clip_ulid.as_str(), x, y);
        }
    );
    on_ui!(
        ui,
        on_clip_drag_release,
        weak,
        port,
        move |clip_ulid: SharedString, x: f32, y: f32| {
            let ui = upgrade_ui!(weak);
            commit_clip_drag(&ui, Some(&port), clip_ulid.as_str(), x, y);
        }
    );
    on_ui!(ui, on_clip_drag_cancel, weak, move || {
        let ui = upgrade_ui!(weak);
        cancel_clip_drag(&ui);
    });
    on_ui!(
        ui,
        on_clip_trim_grab,
        weak,
        port,
        move |clip_ulid: SharedString, edge: SharedString, x: f32| {
            let ui = upgrade_ui!(weak, false);
            begin_clip_trim(&ui, Some(&port), clip_ulid.as_str(), edge.as_str(), x)
        }
    );
    on_ui!(
        ui,
        on_clip_trim_move,
        weak,
        port,
        move |clip_ulid: SharedString, x: f32| {
            let ui = upgrade_ui!(weak);
            preview_clip_trim(&ui, Some(&port), clip_ulid.as_str(), x);
        }
    );
    on_ui!(
        ui,
        on_clip_trim_release,
        weak,
        port,
        move |clip_ulid: SharedString, x: f32| {
            let ui = upgrade_ui!(weak);
            commit_clip_trim(&ui, Some(&port), clip_ulid.as_str(), x);
        }
    );
    on_ui!(ui, on_clip_trim_cancel, weak, move || {
        let ui = upgrade_ui!(weak);
        cancel_clip_trim(&ui);
    });
    #[allow(clippy::type_complexity)]
    let clip_hit_cache: Rc<
        RefCell<
            Option<(
                Option<String>,
                u64,
                TrackHeightLayout,
                std::collections::HashSet<String>,
                Rc<ViewState>,
            )>,
        >,
    > = Rc::new(RefCell::new(None));
    ui.on_clip_ulid_at({
        let weak = weak.clone();
        let port = Rc::clone(port);
        let clip_hit_cache = Rc::clone(&clip_hit_cache);
        move |x: f32, y: f32| -> SharedString {
            let ui = try_upgrade_ui!(weak, SharedString::default());
            let key = port.revision_key();
            let tpp = roll_ticks_per_pixel(&ui);
            let layout = track_height_layout(&ui);
            let folded = automation_folded_element_ids(&ui);
            let view = if let Some((ck, ct, cl, cf, v)) = clip_hit_cache.borrow().as_ref()
                && *ck == key
                && *ct == tpp
                && *cl == layout
                && *cf == folded
            {
                Rc::clone(v)
            } else {
                let Some(Ok(fresh)) =
                    port.with_project(|project| project_with_view_state(project, &ui))
                else {
                    return SharedString::default();
                };
                let fresh = Rc::new(fresh);
                *clip_hit_cache.borrow_mut() = Some((key, tpp, layout, folded, Rc::clone(&fresh)));
                fresh
            };
            let hits = clip_marquee_hits(&view, x - 0.5, y - 0.5, x + 0.5, y + 0.5);
            hits.first()
                .map(|id| SharedString::from(id.as_str()))
                .unwrap_or_default()
        }
    });
}

/// 卷帘编辑（铅笔 / 橡皮擦）提交之后的**重投影**：视图态从窗口读回来，
pub(super) fn reproject_roll(ui: &MainWindow, port: &UndoPort, width: f32, scroll: f32) {
    refresh_save_status_after_edit(ui, port);
    if let Some(refreshed) = port
        .with_project(|project| project_with_view_state(project, ui).ok())
        .flatten()
    {
        apply_view_domains(
            ui,
            &refreshed,
            width,
            scroll,
            ProjectionDirtyDomains::SESSION_CLIPS
                .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
        );
    }
    crate::help::refresh_active_lesson(ui, port);
}

/// `[ROAD-M3-002]` 卷帘滚动手势的**唯一**派发器（与 [`install_roll_click`] 同一取向：
#[allow(clippy::type_complexity)]
pub(super) fn scroll_projection(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    fallback: &Rc<ViewState>,
    cache: &Rc<std::cell::RefCell<Option<(Option<String>, f32, f32, i32, String, Rc<ViewState>)>>>,
) -> Rc<ViewState> {
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let zoom = ui.get_roll_ticks_per_pixel() as f32;
    let selected_track = ui.get_selected_track_index();
    let selected_clip = ui.get_selected_clip_ulid().to_string();
    let key = port.and_then(|port| port.revision_key());
    if let Some((cached_key, cached_width, cached_zoom, cached_track, cached_clip, view)) =
        cache.borrow().as_ref()
        && *cached_key == key
        && (*cached_width - width).abs() < 0.5
        && (*cached_zoom - zoom).abs() < f32::EPSILON
        && *cached_track == selected_track
        && *cached_clip == selected_clip
    {
        return Rc::clone(view);
    }
    let view = port
        .and_then(|port| {
            port.with_project(|project| project_with_view_state(project, ui).ok())
                .flatten()
        })
        .map_or_else(|| Rc::clone(fallback), Rc::new);
    *cache.borrow_mut() = Some((
        key,
        width,
        zoom,
        selected_track,
        selected_clip,
        Rc::clone(&view),
    ));
    view
}
pub(super) fn install_roll_scroll(
    ui: &MainWindow,
    fallback_view: std::rc::Rc<ViewState>,
    port: Option<std::rc::Rc<UndoPort>>,
) {
    let weak = ui.as_weak();
    #[allow(clippy::type_complexity)]
    let projection_cache: Rc<
        std::cell::RefCell<Option<(Option<String>, f32, f32, i32, String, Rc<ViewState>)>>,
    > = Rc::new(std::cell::RefCell::new(None));
    ui.on_scroll_requested({
        let weak = weak.clone();
        let port = port.clone();
        let fallback_view = Rc::clone(&fallback_view);
        let projection_cache = Rc::clone(&projection_cache);
        move |delta| {
            let ui = upgrade_ui!(weak);
            let next = advance_scroll(ui.get_roll_scroll_x(), delta);
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            let view = scroll_projection(&ui, port.as_ref(), &fallback_view, &projection_cache);
            apply_scroll_view(&ui, &view, width, next);
        }
    });

    let refresh_grid_metrics: Rc<dyn Fn()> = {
        let weak = weak.clone();
        let port = port.clone();
        let fallback_view = Rc::clone(&fallback_view);
        let projection_cache = Rc::clone(&projection_cache);
        Rc::new(move || {
            let ui = upgrade_ui!(weak);
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            let scroll = ui.get_roll_scroll_x();
            let view = scroll_projection(&ui, port.as_ref(), &fallback_view, &projection_cache);
            apply_scroll_view(&ui, &view, width, scroll);
        })
    };
    ui.on_roll_grid_height_changed({
        let refresh = Rc::clone(&refresh_grid_metrics);
        move |_height| refresh()
    });
    ui.on_roll_grid_width_changed({
        let refresh = Rc::clone(&refresh_grid_metrics);
        move |_width| refresh()
    });

    ui.on_piano_roll_transpose({
        let weak = weak.clone();
        let port = port.clone();
        move |delta: i32| {
            let ui = upgrade_ui!(weak);
            let Some(port) = port.as_ref() else {
                return;
            };
            let selected = selected_note_ulids(&ui);
            if selected.is_empty() {
                ui.set_roll_edit_status(crate::tr!("请先选中要移调的音符").into());
                return;
            }
            let Ok(semitones) = i8::try_from(delta.clamp(-48, 48)) else {
                return;
            };
            let Some(ops) = port
                .with_project(|project| nudge_ops_for(project, &selected, 0, semitones))
                .filter(|ops| !ops.is_empty())
            else {
                return;
            };
            if let Err(err) = port.commit_ops(
                yeban_model::project::now_unix_ms(),
                &format!("transpose notes {semitones:+} st"),
                ops,
            ) {
                ui.set_roll_edit_status(format!("transpose failed: {err}").into());
            } else {
                ui.set_roll_edit_status(crate::trf!("已移调 {:+} 半音", semitones).into());
                let width = slint::ComponentHandle::window(&ui).size().width as f32;
                let scroll = ui.get_roll_scroll_x();
                reproject_roll(&ui, port, width, scroll);
                refresh_undo_window(&ui, port, true);
            }
        }
    });

    let pitch_scroll_accum = Rc::new(std::cell::Cell::new(0.0_f32));
    ui.on_piano_roll_wheel({
        let weak = weak.clone();
        let port = port.clone();
        let fallback_view = Rc::clone(&fallback_view);
        let projection_cache = Rc::clone(&projection_cache);
        move |delta_x, delta_y, shift, alt| {
            let ui = upgrade_ui!(weak);
            if alt {
                let delta = if delta_y != 0.0 { delta_y } else { delta_x };
                zoom_horizontal_step(&ui, port.as_ref(), delta > 0.0, None);
                return;
            }
            let horiz_delta = if shift && delta_y != 0.0 {
                delta_y
            } else {
                delta_x
            };
            let current_scroll = ui.get_roll_scroll_x();
            let next_scroll = if horiz_delta != 0.0 {
                advance_scroll(current_scroll, -horiz_delta)
            } else {
                current_scroll
            };
            let scroll_changed = (next_scroll - current_scroll).abs() > f32::EPSILON;

            let mut pitch_changed = false;
            if !shift && delta_y != 0.0 {
                let step_px = (crate::bridge::PITCH_LANE_HEIGHT_PX * roll_y_zoom(&ui)).max(1.0);
                let prev_accum = pitch_scroll_accum.get();
                let base_accum = if prev_accum != 0.0 && prev_accum.signum() != delta_y.signum() {
                    0.0
                } else {
                    prev_accum
                };
                let mut accum = base_accum + delta_y;
                #[allow(clippy::cast_possible_truncation)]
                let steps = (accum / step_px).trunc() as i32;
                #[allow(clippy::cast_precision_loss)]
                {
                    accum -= (steps as f32) * step_px;
                }
                pitch_scroll_accum.set(accum);
                if steps != 0 {
                    let current_pitch = roll_base_pitch(&ui);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let next_pitch = (i32::from(current_pitch) + steps).clamp(0, 112) as u8;
                    if next_pitch != current_pitch {
                        let range_label = apply_roll_pitch_range(&ui, next_pitch);
                        ui.set_module_status(crate::trf!("钢琴卷帘音域: {}", range_label).into());
                        ui.set_module_status_succeeded(true);
                        pitch_changed = true;
                    }
                }
            }

            if scroll_changed || pitch_changed {
                let width = slint::ComponentHandle::window(&ui).size().width as f32;
                let view = scroll_projection(&ui, port.as_ref(), &fallback_view, &projection_cache);
                apply_scroll_view(&ui, &view, width, next_scroll);
            }
        }
    });
}

/// 撤销动作之后把界面拉回**模型读数**（显示态）+ **投影**（工程画面）。
pub(super) fn refresh_undo(weak: &slint::Weak<MainWindow>, port: &UndoPort, reproject: bool) {
    let ui = upgrade_ui!(weak);
    refresh_undo_window(&ui, port, reproject);
}

/// 状态栏「选区信息」那一格在**没有选区**时的文本（台账 R9）。
pub const STATUS_SELECTION_EMPTY: &str = "选区 无";

/// 状态栏「选区信息」那一格在**没有选区**时的英文文本（双语 i18n 收尾，2026-11-17）。
pub const STATUS_SELECTION_EMPTY_EN: &str = "Selection: None";

/// 空选区时「选区信息」格在 `lang` 下的文本（闭集：九个字面量）。
pub(super) fn status_selection_empty_for(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang; STATUS_SELECTION_EMPTY; STATUS_SELECTION_EMPTY_EN; "Sélection : aucune"; "Selección: ninguna"; "Seleção: nenhuma"; "選択なし"; "선택 없음"; "Выделение: нет"; "Auswahl: keine")
}

/// 状态栏「音频配置」格在**没有输出设备**时的文本（T-FIX-2014002，审计 476 F1）。
/// T-FIX-2019638 起格文本由 `status-device` 的 Slint 绑定按
/// `audio-output-silent` 派生，本常量是该 @tr 的 zh msgid 出处与判据参照；
/// 八语译文在 translations/*/LC_MESSAGES/yeban-app.po（原 l9 闭集迁入）。
pub const STATUS_DEVICE_SILENT: &str = "无音频输出设备 · 播放静音";

/// 「选区信息」格的前缀（九语）：有选区时整串是 `{前缀} {起点} – {终点}`，
pub(super) fn status_selection_prefix_for(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "选区"; "Selection"; "Sélection"; "Selección"; "Seleção"; "選択"; "선택"; "Выделение"; "Auswahl")
}

/// 有选区时「选区信息」格在 `lang` 下的整串：`{前缀} {起点时间码} – {终点时间码}`。
pub(super) fn status_selection_range(start: &str, end: &str, lang: crate::cli::Language) -> String {
    let prefix = status_selection_prefix_for(lang);
    format!("{prefix} {start} – {end}")
}

/// ⭐ T-FIX-1084：音符选区状态栏的**完整**形态 —— 在 T-FIX-974 的颗数之上补
pub(super) fn status_selection_notes_full(
    summary: &crate::bridge::SelectionSummary,
    start: &str,
    end: &str,
    lang: crate::cli::Language,
) -> String {
    const MAX_TRACK_SEGMENT_CHARS: usize = 16;
    let prefix = status_selection_prefix_for(lang);
    let pitch = if summary.min_pitch == summary.max_pitch {
        format!("{}", summary.min_pitch)
    } else {
        format!("{}–{}", summary.min_pitch, summary.max_pitch)
    };
    let tracks = summary.track_names.join("/");
    let tracks = if tracks.chars().count() > MAX_TRACK_SEGMENT_CHARS {
        let truncated: String = tracks.chars().take(MAX_TRACK_SEGMENT_CHARS).collect();
        format!("{truncated}…")
    } else {
        tracks
    };
    format!(
        "{prefix} {}·{pitch}·{tracks} {start} – {end}",
        summary.count
    )
}

/// 状态栏片段选区的量词段（九语闭集）：`{前缀} {个数} {量词} {起点} – {终点}`。
pub(super) fn status_selection_clip_word_for(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "个片段"; "clips"; "clips"; "clips"; "clipes"; "クリップ"; "클립"; "клипов"; "Clips")
}

/// T-FIX-2020755：片段选区（单选/多选）的状态栏整串。此前状态栏只报音符
/// 选区，多选片段后显示「选区 无」，与编曲区实际选集不符。
pub(super) fn status_selection_clips(
    count: usize,
    start: &str,
    end: &str,
    lang: crate::cli::Language,
) -> String {
    let prefix = status_selection_prefix_for(lang);
    let word = status_selection_clip_word_for(lang);
    format!("{prefix} {count} {word} {start} – {end}")
}

/// 已显示的「选区信息」格文本 → `lang` 下的文本（语言切换时重标用，
pub(super) fn relabel_status_selection(
    current: &str,
    lang: crate::cli::Language,
) -> Option<String> {
    use crate::cli::Language;
    for source in Language::ALL {
        if current == status_selection_empty_for(source) {
            return Some(status_selection_empty_for(lang).to_owned());
        }
    }
    for source in Language::ALL {
        let prefix = status_selection_prefix_for(source);
        if let Some(rest) = current
            .strip_prefix(prefix)
            .and_then(|tail| tail.strip_prefix(' '))
            && rest.contains(" – ")
        {
            let target = status_selection_prefix_for(lang);
            // T-FIX-2020755：片段选区形态 `{个数} {量词} {起点} – {终点}`
            // 的量词随语言一并换掉，不残留旧语言。
            let mut parts = rest.splitn(3, ' ');
            if let (Some(count), Some(word), Some(span)) =
                (parts.next(), parts.next(), parts.next())
                && count.parse::<usize>().is_ok()
                && word == status_selection_clip_word_for(source)
            {
                let target_word = status_selection_clip_word_for(lang);
                return Some(format!("{target} {count} {target_word} {span}"));
            }
            return Some(format!("{target} {rest}"));
        }
    }
    None
}

/// 「音频配置」格整串里**唯一**随语言变的段：`[UI-GRID-004]` 目标标签的后缀
pub(super) fn status_device_target_suffix_for(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => " · 目标 120 FPS"; " · Target 120 FPS"; " · Cible 120 FPS"; " · Objetivo 120 FPS"; " · Alvo 120 FPS"; " · 目標 120 FPS"; " · 목표 120 FPS"; " · Цель 120 FPS"; " · Ziel 120 FPS")
}

/// 已显示（或待写）的「音频配置」格整串 → `lang` 下的整串（语言切换时重标用，
pub(super) fn relabel_status_device(current: &str, lang: crate::cli::Language) -> Option<String> {
    use crate::cli::Language;
    let to = status_device_target_suffix_for(lang);
    for source in Language::ALL {
        let from = status_device_target_suffix_for(source);
        if let Some(head) = current.strip_suffix(from) {
            return Some(format!("{head}{to}"));
        }
    }
    None
}

/// 把状态栏的 `status-selection` / `status-device` 两格写进界面（台账 R9）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpStatusView {
    /// 控制面是否真的挂上了（`InProcessMcp` 活着 = socket / 线程 / 令牌都在）。
    pub connected: bool,
    /// 会话是否可落盘（`ProjectAuthorityHandle::is_writable`）。
    pub writable: bool,
    /// 真实环回端点（未挂载时为空串）。
    pub endpoint: String,
    /// 当前在途连接数（`HttpServer::active_connections`）。
    pub active_requests: usize,
}

/// 把真实 MCP 挂载状态写进界面（启动时一次；运行期间只有活动数会变）。
pub fn publish_mcp_status(ui: &MainWindow, status: &McpStatusView) {
    ui.set_mcp_connected(status.connected);
    ui.set_mcp_writable(status.writable);
    ui.set_mcp_endpoint(status.endpoint.clone().into());
    ui.set_mcp_active_requests(active_requests_i32(status.active_requests));
}

/// 心跳里只更新"在途请求数"；值没变就不碰 Slint 属性，避免 20/60 Hz 空转重绘。
pub fn publish_mcp_activity(ui: &MainWindow, active_requests: usize) {
    let value = active_requests_i32(active_requests);
    if ui.get_mcp_active_requests() != value {
        ui.set_mcp_active_requests(value);
    }
}

pub(super) fn active_requests_i32(active: usize) -> i32 {
    i32::try_from(active).unwrap_or(i32::MAX)
}

/// T-FIX-2020755：从投影算片段选区的状态栏文本（命中个数 + 并集跨度）；
/// 无片段选区或选集已失效时 `None`。
fn clip_selection_status_text(
    ui: &MainWindow,
    view: &ViewState,
    lang: crate::cli::Language,
) -> Option<String> {
    let ids = selected_clip_ulids_or_primary(ui);
    if ids.is_empty() {
        return None;
    }
    let wanted: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut count: usize = 0;
    let mut span: Option<(u64, u64)> = None;
    for clip in &view.clips {
        if !wanted.contains(clip.placement_id.as_str()) {
            continue;
        }
        count += 1;
        span = Some(match span {
            None => (clip.start_tick, clip.end_tick),
            Some((start, end)) => (start.min(clip.start_tick), end.max(clip.end_tick)),
        });
    }
    let (start_tick, end_tick) = span?;
    let start = view.timecode_at(start_tick);
    let end = view.timecode_at(end_tick);
    Some(status_selection_clips(count, &start, &end, lang))
}

pub(super) fn publish_status_bar(ui: &MainWindow, view: &ViewState) {
    use slint::Model as _;
    let lang = current_language();
    let selected_model = ui.get_selected_ulids();
    if selected_model.row_count() == 0 {
        // T-FIX-2020755：无音符选区时如实披露片段选区（个数 + 并集跨度），
        // 不再对多选片段显示「选区 无」。
        let selection = clip_selection_status_text(ui, view, lang)
            .unwrap_or_else(|| status_selection_empty_for(lang).to_owned());
        set_str_if_changed(ui.get_status_selection(), &selection, |v| {
            ui.set_status_selection(v)
        });
    } else {
        let selected: Vec<String> = selected_model.iter().map(|id| id.to_string()).collect();
        let selection = match view.selection_summary(&selected) {
            Some(ref summary) => {
                let start = view.timecode_at(summary.start_tick);
                let end = view.timecode_at(summary.end_tick);
                if summary.count > 0 {
                    status_selection_notes_full(summary, &start, &end, lang)
                } else {
                    status_selection_range(&start, &end, lang)
                }
            }
            None => clip_selection_status_text(ui, view, lang)
                .unwrap_or_else(|| status_selection_empty_for(lang).to_owned()),
        };
        set_str_if_changed(ui.get_status_selection(), &selection, |v| {
            ui.set_status_selection(v)
        });
    }
    // T-FIX-2019638：只写工程配置文本；无声文本由 status-device 的 Slint
    // 绑定按 audio-output-silent 派生，设备恢复/丢失即时跟随。
    let device_text = relabel_status_device(&view.audio_config_display, lang)
        .unwrap_or_else(|| view.audio_config_display.clone());
    set_str_if_changed(ui.get_status_device_config(), &device_text, |v| {
        ui.set_status_device_config(v)
    });
}

/// 轻量版选区状态栏刷新：直接从工程计算 `SelectionSummary`，避免全选等纯选区操作触发整份 `ViewState` 投影。
pub(super) fn publish_selection_status_from_project(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
) {
    let lang = current_language();
    if selected_ulids.is_empty() {
        // T-FIX-2020755：无音符选区时披露片段选区，不显示「选区 无」。
        let selection = clip_selection_status_text_from_project(ui, project, lang)
            .unwrap_or_else(|| status_selection_empty_for(lang).to_owned());
        set_str_if_changed(ui.get_status_selection(), &selection, |v| {
            ui.set_status_selection(v)
        });
        return;
    }
    let mut wanted: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::with_capacity(selected_ulids.len());
    for id in selected_ulids {
        *wanted.entry(id.as_str()).or_insert(0) += 1;
    }
    let mut clip_earliest_start: std::collections::HashMap<yeban_model::EntityId, u64> =
        std::collections::HashMap::new();
    let mut clip_tracks: std::collections::HashMap<yeban_model::EntityId, Vec<&str>> =
        std::collections::HashMap::new();
    for track_id in project.display_track_ids() {
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        for placement in track.clips.values() {
            clip_earliest_start
                .entry(placement.clip_id)
                .and_modify(|s| *s = (*s).min(placement.start_tick))
                .or_insert(placement.start_tick);
            clip_tracks
                .entry(placement.clip_id)
                .or_default()
                .push(track.name.as_str());
        }
    }
    let mut count: usize = 0;
    let mut min_pitch: u8 = u8::MAX;
    let mut max_pitch: u8 = 0;
    let mut span: Option<(u64, u64)> = None;
    let mut matched_clips: std::collections::BTreeSet<yeban_model::EntityId> =
        std::collections::BTreeSet::new();
    let mut seen_notes: std::collections::HashSet<yeban_model::EntityId> =
        std::collections::HashSet::new();
    for entry in project.clip_pool.values() {
        let Some(entry_notes) = entry.content.notes() else {
            continue;
        };
        let placement_start = clip_earliest_start.get(&entry.id).copied().unwrap_or(0);
        for note in entry_notes.values() {
            if !seen_notes.insert(note.id) {
                continue;
            }
            let id_str = note.id.to_string();
            let Some(&freq) = wanted.get(id_str.as_str()) else {
                continue;
            };
            let start_tick = placement_start.saturating_add(note.start_tick);
            let end_tick = start_tick.saturating_add(note.duration_ticks);
            count += freq;
            min_pitch = min_pitch.min(note.pitch);
            max_pitch = max_pitch.max(note.pitch);
            span = Some(match span {
                None => (start_tick, end_tick),
                Some((s, e)) => (s.min(start_tick), e.max(end_tick)),
            });
            matched_clips.insert(entry.id);
        }
    }
    let selection = match span {
        Some((start_tick, end_tick)) => {
            let mut track_names: Vec<String> = Vec::new();
            for clip_id in matched_clips {
                if let Some(names) = clip_tracks.get(&clip_id) {
                    track_names.extend(names.iter().map(|n| (*n).to_owned()));
                }
            }
            track_names.sort();
            track_names.dedup();
            let summary = crate::bridge::SelectionSummary {
                count: count as u32,
                min_pitch,
                max_pitch,
                track_names,
                start_tick,
                end_tick,
            };
            let grid =
                yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map);
            let start = grid.as_ref().map_or_else(
                || transport_timecode(ui, start_tick),
                |g| g.timecode_at(start_tick),
            );
            let end = grid.as_ref().map_or_else(
                || transport_timecode(ui, end_tick),
                |g| g.timecode_at(end_tick),
            );
            if summary.count > 0 {
                status_selection_notes_full(&summary, &start, &end, lang)
            } else {
                status_selection_range(&start, &end, lang)
            }
        }
        None => clip_selection_status_text_from_project(ui, project, lang)
            .unwrap_or_else(|| status_selection_empty_for(lang).to_owned()),
    };
    set_str_if_changed(ui.get_status_selection(), &selection, |v| {
        ui.set_status_selection(v)
    });
}

/// T-FIX-2020755：从工程算片段选区的状态栏文本（与导出「选中片段」同一
/// 命中口径：`selection_span_count`）。
fn clip_selection_status_text_from_project(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    lang: crate::cli::Language,
) -> Option<String> {
    let ((start_tick, end_tick), count) = super::project_io::selection_span_count(ui, project)?;
    let grid = yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map);
    let start = grid.as_ref().map_or_else(
        || transport_timecode(ui, start_tick),
        |g| g.timecode_at(start_tick),
    );
    let end = grid.as_ref().map_or_else(
        || transport_timecode(ui, end_tick),
        |g| g.timecode_at(end_tick),
    );
    Some(status_selection_clips(count, &start, &end, lang))
}

/// 同 [`refresh_undo`]，但调用方**已经**持有活窗口（键盘路径就是这样）。
pub(super) struct UndoRefreshSnapshot {
    pub(super) transport: yeban_model::TransportConfig,
    pub(super) markers: Vec<MarkerListItem>,
    pub(super) region_text: Option<(String, String)>,
    pub(super) region_fade: RegionFadeView,
    pub(super) region_loop: RegionLoopView,
    pub(super) region_transform: RegionAudioTransformView,
    pub(super) kept_selected: Option<Vec<slint::SharedString>>,
    /// T-FIX-2020545 / ISS-MY9V42IZ-921960：与工程对账后的片段选集
    /// （保留集 + 有效主选中）；`None` = 原选集全部仍存在、无需写回。
    pub(super) kept_clip_selected: Option<(Vec<String>, String)>,
    pub(super) view: Result<ViewState, crate::bridge::BridgeError>,
}

/// T-FIX-2020545 / ISS-MY9V42IZ-921960：片段选集与工程对账（纯函数）。
/// 复制/粘贴后撤销会删掉副本，选集若仍指向已删 id，后续 Delete/Ctrl+D
/// 静默失效、Ctrl+C 还会改复制自动化。保留仍存在的摆放，主选中失效时
/// 落到保留集首个（无保留则清空）；全部仍存在返回 `None`（不写回）。
/// T-FIX-2021134：历史状态 → 片段选区快照。点击空白只改界面选集、不改历史；
/// Ctrl+Z / Ctrl+Y 回到有快照的历史状态时恢复对应选区，避免后续 Delete 落空改成删轨。
type ClipSelectionHistoryKey = (Option<yeban_model::EntityId>, usize);
type ClipSelectionSnapshot = (Vec<String>, String);
const CLIP_SELECTION_HISTORY_CAP: usize = 256;

thread_local! {
    static CLIP_SELECTION_HISTORY: RefCell<Vec<(ClipSelectionHistoryKey, ClipSelectionSnapshot)>> =
        const { RefCell::new(Vec::new()) };
}

fn clip_selection_history_key(port: &UndoPort) -> ClipSelectionHistoryKey {
    let display = port.display();
    (display.head, display.undone)
}

/// 在当前历史状态记录非空片段选集；空选集不覆盖已有快照（点空白后仍可撤/重做恢复）。
pub(super) fn remember_clip_selection_for_history(ui: &MainWindow, port: &UndoPort) {
    let selected = super::devices_transport::selected_clip_ulids_or_primary(ui);
    if selected.is_empty() {
        return;
    }
    let primary_raw = ui.get_selected_clip_ulid().to_string();
    let primary = if primary_raw.is_empty() {
        selected[0].clone()
    } else {
        primary_raw
    };
    let key = clip_selection_history_key(port);
    CLIP_SELECTION_HISTORY.with(|cell| {
        let mut entries = cell.borrow_mut();
        if let Some((_, snapshot)) = entries.iter_mut().find(|(entry, _)| *entry == key) {
            *snapshot = (selected, primary);
        } else {
            if entries.len() >= CLIP_SELECTION_HISTORY_CAP {
                entries.remove(0);
            }
            entries.push((key, (selected, primary)));
        }
    });
}

/// 选区快照按工程对账：剔除已不存在的摆放；主选中失效落到保留集首个；全失效返回 None。
pub(super) fn clip_selection_for_restore(
    project: &yeban_model::YebanProjectV1,
    selected: Vec<String>,
    primary: &str,
) -> Option<(Vec<String>, String)> {
    let alive: Vec<String> = selected
        .into_iter()
        .filter(|id| clip_placement_for(project, id).is_some())
        .collect();
    if alive.is_empty() {
        return None;
    }
    let primary = if alive.iter().any(|id| id == primary) {
        primary.to_owned()
    } else {
        alive[0].clone()
    };
    Some((alive, primary))
}

/// Ctrl+Z / Ctrl+Y 后按目标历史状态恢复片段选集（只保留工程里仍存在的摆放）。
pub(super) fn restore_clip_selection_for_history(ui: &MainWindow, port: &UndoPort) {
    let key = clip_selection_history_key(port);
    let Some((selected, primary)) = CLIP_SELECTION_HISTORY.with(|cell| {
        cell.borrow()
            .iter()
            .find(|(entry, _)| *entry == key)
            .map(|(_, snapshot)| snapshot.clone())
    }) else {
        return;
    };
    port.with_project(|project| {
        if let Some((alive, primary)) =
            clip_selection_for_restore(project, selected, primary.as_str())
        {
            apply_clip_selection_with_region(ui, &alive, &primary, Some(project));
        }
    });
}

pub(super) fn clear_clip_selection_history() {
    CLIP_SELECTION_HISTORY.with(|cell| cell.borrow_mut().clear());
}

pub(super) fn reconcile_clip_selection(
    project: &yeban_model::YebanProjectV1,
    selected: &[String],
    primary: &str,
) -> Option<(Vec<String>, String)> {
    let placement_exists = |ulid: &str| {
        ulid.parse::<yeban_model::EntityId>()
            .ok()
            .is_some_and(|id| project.tracks.values().any(|t| t.clips.contains_key(&id)))
    };
    let kept: Vec<String> = selected
        .iter()
        .filter(|ulid| placement_exists(ulid))
        .cloned()
        .collect();
    let effective_primary = if placement_exists(primary) {
        primary.to_owned()
    } else {
        kept.first().cloned().unwrap_or_default()
    };
    (kept.len() != selected.len() || effective_primary != primary)
        .then_some((kept, effective_primary))
}

pub(super) fn refresh_undo_window(ui: &MainWindow, port: &UndoPort, reproject: bool) {
    refresh_undo_window_domains(ui, port, reproject.then_some(ProjectionDirtyDomains::ALL));
}

/// T-FIX-2016820：与 [`refresh_undo_window`] 同款，但重投影只写 `domains`
/// 标记的 UI 域。局部编辑（如双击建空片段）只改片段/时间轴面时传子集，
/// 避免全量 `apply_view` 的 146 处属性/模型写入在弱机上拖慢首帧；
/// `None` = 不重投影（等价旧 `reproject=false`）。
pub(super) fn refresh_undo_window_domains(
    ui: &MainWindow,
    port: &UndoPort,
    domains: Option<ProjectionDirtyDomains>,
) {
    refresh_save_status_after_edit(ui, port);
    apply_undo(ui, port);
    ui.set_instrument_install_status("".into());
    clear_own_rejection_status(ui);
    let Some(domains) = domains else {
        return;
    };
    let full = domains == ProjectionDirtyDomains::ALL;
    let placement_ulid = ui.get_selected_clip_ulid().to_string();
    let clip_selected_ulids: Vec<String> = {
        use slint::Model as _;
        ui.get_selected_clip_ulids()
            .iter()
            .map(|id| id.to_string())
            .collect()
    };
    let selected_ulids: Vec<slint::SharedString> = {
        use slint::Model as _;
        let model = ui.get_selected_ulids();
        if model.row_count() > 0 {
            model.iter().collect()
        } else {
            Vec::new()
        }
    };
    let Some(snapshot) = port.with_project(|project| {
        let kept_clip_selected =
            reconcile_clip_selection(project, &clip_selected_ulids, &placement_ulid);
        let effective_primary = kept_clip_selected
            .as_ref()
            .map_or_else(|| placement_ulid.clone(), |(_, primary)| primary.clone());
        UndoRefreshSnapshot {
            transport: project.transport,
            markers: marker_list_items_for_project(project),
            region_text: region_card_text(project, &effective_primary),
            region_fade: region_fade_view(project, &effective_primary),
            region_loop: region_loop_view(project, &effective_primary),
            region_transform: region_audio_transform_view(project, &effective_primary),
            kept_clip_selected,
            kept_selected: (!selected_ulids.is_empty()).then(|| {
                let primary_notes = placement_ulid
                    .parse::<yeban_model::EntityId>()
                    .ok()
                    .and_then(|pid| project.tracks.values().find_map(|t| t.clips.get(&pid)))
                    .and_then(|placement| project.clip_pool.get(&placement.clip_id))
                    .and_then(|entry| entry.content.notes());
                let mut last_hit_notes = primary_notes.filter(|_| false);
                selected_ulids
                    .iter()
                    .filter(|ulid| {
                        ulid.as_str()
                            .parse::<yeban_model::EntityId>()
                            .ok()
                            .is_some_and(|id| {
                                if primary_notes.is_some_and(|notes| notes.contains_key(&id)) {
                                    return true;
                                }
                                if last_hit_notes.is_some_and(|notes| notes.contains_key(&id)) {
                                    return true;
                                }
                                if let Some(hit) = project
                                    .clip_pool
                                    .values()
                                    .filter_map(|entry| entry.content.notes())
                                    .find(|notes| notes.contains_key(&id))
                                {
                                    last_hit_notes = Some(hit);
                                    true
                                } else {
                                    false
                                }
                            })
                    })
                    .cloned()
                    .collect()
            }),
            view: project_with_view_state(project, ui),
        }
    }) else {
        eprintln!("[yeban-app] 撤销后没有可投影的工程: 权威会话此刻没有活跃工程");
        return;
    };
    sync_transport_range_views(ui, snapshot.transport, CycleSwitch::KeepCurrent);
    if full {
        write_marker_list(ui, &snapshot.markers);
        apply_region_card(
            ui,
            snapshot.region_text,
            snapshot.region_fade,
            snapshot.region_loop,
            snapshot.region_transform,
        );
        refresh_drum_pattern_from_ui(ui, port);
    }
    if let Some(kept) = snapshot.kept_selected
        && kept.len() != selected_ulids.len()
    {
        ui.set_selected_note_count(i32::try_from(kept.len()).unwrap_or(i32::MAX));
        set_selected_ulids_in_place(ui, kept);
    }
    if let Some((kept_clip, primary)) = snapshot.kept_clip_selected {
        ui.set_selected_clip_ulids(strings(&kept_clip));
        ui.set_selected_clip_ulid(primary.into());
        refresh_timeline_block_selected(ui);
    }
    match snapshot.view {
        Ok(view) => {
            let scroll_x = ui.get_roll_scroll_x();
            let width = viewport_width_or_fallback(ui, crate::scene::DEMO_VIEWPORT_WIDTH as f32);
            apply_view_domains(ui, &view, width, scroll_x, domains);
            publish_status_bar(ui, &view);
        }
        Err(error) => {
            eprintln!("[yeban-app] 撤销后重新投影失败: {error}");
        }
    }
    crate::help::refresh_active_lesson(ui, port);
}

/// 卷帘当前绘制的泳道数（与 `piano_roll.slint` 的 `for lane_index in 16` 必须一致）。
pub(super) const ROLL_LANE_COUNT: i32 = 16;

/// 卷帘音符矩形的高度（逻辑像素）—— 必须与 `piano_roll.slint` 里音符 `Rectangle` 的 `height` 一致。
pub(super) const NOTE_HEIGHT_PX: f32 = 10.0;

/// 选择工具拖拽时，音符右沿这段**逻辑像素**算"尾端热区"（Logic 语义：拖尾端改时值、
pub(super) const NOTE_TAIL_RESIZE_GRAB_PX: f32 = 6.0;

/// 尾端热区的唯一判定：`x` 是否落在音符右沿 `grab_px` 内（含命中容差）。
#[must_use]
pub fn note_tail_hit(x: f32, note_left: f32, note_width: f32, grab_px: f32) -> bool {
    if !x.is_finite() || !note_left.is_finite() || !note_width.is_finite() || !grab_px.is_finite() {
        return false;
    }
    if note_width <= 0.0 {
        return false;
    }
    let right = note_left + note_width;
    // T-FIX-2020303: cap the tail zone at a third of the note width. A fixed
    // 6px zone swallows most of an 8px-wide sixteenth note, so a center press
    // is misread as resize: vertical drags preview zero and never move the
    // note (seen on Windows at 150%, where the note is 12 physical px and a
    // center press lands inside the zone). The middle of the note must stay
    // a move region; the right third plus hit tolerance remains grabbable.
    let grab = grab_px.max(0.0).min(note_width / 3.0);
    x >= right - grab && x <= right + crate::bridge::NOTE_HIT_TOLERANCE_X_PX
}

#[cfg(test)]
mod t_fix_2020303_tail_zone_tests {
    use super::note_tail_hit;

    /// 8px 窄音符（默认缩放十六分音符）：中心按下必须是移动区，
    /// 右沿三分之一内才是改时值区。物理按下点按缩放比折回逻辑 px：
    /// 100%/150%/200% 下中心按下都不得落入尾端热区。
    #[test]
    fn narrow_note_center_press_is_move_region_at_all_scales() {
        let (left, width) = (624.0_f32, 8.0_f32);
        for scale in [1.0_f32, 1.5, 2.0] {
            let center_logical = (left + width / 2.0) * scale / scale;
            assert!(
                !note_tail_hit(center_logical, left, width, 6.0),
                "scale={scale} center press must not be tail resize"
            );
            let tail_logical = (left + width - 1.0) * scale / scale;
            assert!(
                note_tail_hit(tail_logical, left, width, 6.0),
                "scale={scale} right-edge press must stay resize"
            );
        }
    }

    #[test]
    fn wide_note_keeps_fixed_grab_zone() {
        assert!(note_tail_hit(100.0 + 96.0 - 5.0, 100.0, 96.0, 6.0));
        assert!(!note_tail_hit(100.0 + 48.0, 100.0, 96.0, 6.0));
        assert!(!note_tail_hit(100.0, 100.0, 0.0, 6.0));
    }
}

/// `[UI-NOTE-001]` tick 值转为界面的 `i32` 属性：**饱和**而非回绕。
#[must_use]
pub(super) fn tick_to_i32_saturating(tick: u64) -> i32 {
    i32::try_from(tick).unwrap_or(i32::MAX)
}

/// `[ROAD-M3-002]` 卷帘滚动的**状态推进**：把一次手势增量并入当前偏移。
#[must_use]
pub(super) fn advance_scroll(current: f32, delta: f32) -> f32 {
    (current + delta).max(0.0)
}

/// `YEBAN_DEBUG_TOOLS` 的解析：只有 `1` 或 `true`（大小写不敏感）才把
pub fn debug_tools_flag(raw: Option<&str>) -> bool {
    matches!(raw, Some(value) if value == "1" || value.eq_ignore_ascii_case("true"))
}

/// 构造主窗口：注入**外壳场景**（会话运行态 / 本机视口）+ 投影状态（底部控制台默认 Tab 0）。
pub fn build_main_window(
    view: &ViewState,
    scene: &DemoScene,
) -> Result<MainWindow, slint::PlatformError> {
    build_main_window_with_console_tab(view, scene, 0)
}

/// 把 `--theme` 选中的主题写进 Slint 的 `ThemeState.theme`（**唯一**的主题写入口）。
pub fn apply_theme(ui: &MainWindow, theme: crate::cli::Theme) {
    ui.global::<ThemeState<'_>>().set_theme(match theme {
        crate::cli::Theme::Brand => YebanTheme::Brand,
        crate::cli::Theme::Yeban => YebanTheme::Yeban,
        crate::cli::Theme::InkMoor => YebanTheme::Inkmoor,
        crate::cli::Theme::Plume => YebanTheme::Plume,
        crate::cli::Theme::Material => YebanTheme::Material,
        crate::cli::Theme::Fluent => YebanTheme::Fluent,
        crate::cli::Theme::Cupertino => YebanTheme::Cupertino,
        crate::cli::Theme::Native => YebanTheme::Native,
    });
}

/// 应用主题并写回设置（主菜单「设置 → 主题」的唯一落点）。
pub fn apply_theme_and_save(ui: &MainWindow, theme: crate::cli::Theme) {
    apply_theme(ui, theme);
    crate::settings::save_theme_async(theme);
    report_pending_settings_warnings(ui);
}

/// 已成功 `select_bundled_translation` 的语言下标（`u8::MAX` = 还没选过；
/// 与 [`CURRENT_LANGUAGE`] 分开记：后者可被 `set_current_language` 单独写，
/// 不能据它断定词表已切换）。
pub(super) static BUNDLED_SELECTED: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(u8::MAX);

pub(super) fn bundled_selected_language() -> Option<crate::cli::Language> {
    let index = BUNDLED_SELECTED.load(std::sync::atomic::Ordering::Relaxed) as usize;
    crate::cli::Language::ALL.get(index).copied()
}

/// 切语言是否需要真的重选词表（纯函数，判据钉死）：目标已是当前语言
/// 且词表已选到它 ⇒ 只同步勾选码/语言名，不重选——重选会让全部
/// `@tr` 绑定失效重算（T-FIX-2016014：点已勾选的 English 关菜单
/// 也要 202 ms）。
#[must_use]
pub fn language_reselect_needed(
    current: crate::cli::Language,
    bundled_selected: Option<crate::cli::Language>,
    target: crate::cli::Language,
) -> bool {
    current != target || bundled_selected != Some(target)
}

/// 目标是源语言（zh-CN）且从未选过词表时，界面本就处于源语言，
/// 无需也不得调 `slint::select_bundled_translation("")`（纯函数，判据钉死）：
/// 未编入 bundled translations 的构建形态下这次无意义调用恒失败，
/// 首启默认中文会误报「界面语言切换失败（zh-CN）：There are no bundled
/// translations…」假警告（T-FIX-2019798 F-08）。已选过目标语言再切回
/// 中文不走此路，仍真调 `select("")` 回到源语言，真失败仍响亮。
#[must_use]
pub fn bundled_source_language_is_noop(
    target: crate::cli::Language,
    bundled_selected: Option<crate::cli::Language>,
) -> bool {
    target == crate::cli::Language::ZhCn && bundled_selected.is_none()
}

/// 选词表并记账；失败响亮打 stderr 并返回 `false`（默认不能静默：
/// 此前失败整段跳过，勾选/界面/已存选择三方不一致且无任何提示）。
/// 注意：Slint 在 `MainWindow::new()` 时会根据系统 `sys-locale`（优先读 `LANGUAGE`）自动选词表，
/// 因此即便目标是 `ZhCn` 且 `BUNDLED_SELECTED` 尚未写入，也必须真实调用
/// `slint::select_bundled_translation("")` 强制切回源语言（否则 `zh_CN` 界面会混入日文等 `@tr` 标签）；
/// 仅在未编入词表的构建形态收到 `NoTranslationsBundled` 时对 `ZhCn` 视为已处于源语言。
pub(super) fn select_bundled_language(lang: crate::cli::Language) -> bool {
    match slint::select_bundled_translation(lang.bundled_selector()) {
        Ok(()) => {
            BUNDLED_SELECTED.store(lang.index() as u8, std::sync::atomic::Ordering::Relaxed);
            true
        }
        Err(slint::SelectBundledTranslationError::NoTranslationsBundled)
            if lang == crate::cli::Language::ZhCn =>
        {
            BUNDLED_SELECTED.store(lang.index() as u8, std::sync::atomic::Ordering::Relaxed);
            true
        }
        Err(error) => {
            eprintln!(
                "[yeban-app] 界面语言切换失败（{}）：{error}；保持当前语言 {}",
                lang.name(),
                current_language().name()
            );
            false
        }
    }
}

/// 启动时在**构造窗口之前**只记当前语言（T-FIX-2016014）：
/// 此前先按默认中文投影整窗宿主串、再 `apply_language`，`@tr` 串
/// 切了但宿主投影串仍是中文，于是菜单勾选 English 而界面中文。
/// 词表选择不在此做：`slint::select_bundled_translation` 要求已有组件，
/// 建窗前调用恒失败并往 stderr 打一行警告；建窗后的 [`apply_language`]
/// 会做真正的选择，失败时在界面响亮告警。
pub fn prepare_startup_language(lang: crate::cli::Language) -> bool {
    set_current_language(lang);
    true
}

thread_local! {
    /// 当前窗口最近一次投影/接线使用的权威端口（弱引用，随会话释放）。
    /// 运行时切换语言后据此即时重渲染 marker-list 等以工程数据为输入的宿主流。
    static LANGUAGE_MARKER_PORT: std::cell::RefCell<Option<std::rc::Weak<crate::undo::UndoPort>>> =
        const { std::cell::RefCell::new(None) };
}

/// 记住当前窗口的权威端口，供语言切换即时刷新依赖工程文本的列表（marker-list）。
pub(super) fn remember_active_undo_port(port: &Rc<crate::undo::UndoPort>) {
    LANGUAGE_MARKER_PORT.with(|slot| {
        *slot.borrow_mut() = Some(Rc::downgrade(port));
    });
}

fn refresh_language_marker_list(ui: &MainWindow) {
    let port =
        LANGUAGE_MARKER_PORT.with(|slot| slot.borrow().as_ref().and_then(std::rc::Weak::upgrade));
    if let Some(port) = port {
        super::exports_library::refresh_marker_list(ui, &port);
    }
}

/// 界面语言（`--lang` / 主菜单「设置 → 语言」）的唯一应用入口。
/// 返回是否已生效；失败时保持原语言/勾选不变并响亮告警，不静默。
pub fn apply_language(ui: &MainWindow, lang: crate::cli::Language) -> bool {
    let previous = current_language();
    if !language_reselect_needed(previous, bundled_selected_language(), lang) {
        ui.set_language_code(lang.name().into());
        ui.set_language_name(lang.self_name().into());
        refresh_language_marker_list(ui);
        return true;
    }
    if select_bundled_language(lang) {
        set_current_language(lang);
        if previous != lang {
            LANGUAGE_REPROJECT_PENDING.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        ui.set_language_code(lang.name().into());
        ui.set_language_name(lang.self_name().into());
        let axis_labels = ui.get_automation_lane_axis_labels();
        let relabeled_axes: Vec<String> = axis_labels
            .iter()
            .map(|text| {
                relabel_automation_axis_label(text.as_str(), previous, lang)
                    .unwrap_or_else(|| text.to_string())
            })
            .collect();
        write_strings_if_changed(axis_labels, &relabeled_axes, |model| {
            ui.set_automation_lane_axis_labels(model)
        });

        let eq_info = ui.get_eq_curve_info();
        if let Some(relabeled) = relabel_eq_curve_info(eq_info.as_str(), previous, lang) {
            ui.set_eq_curve_info(relabeled.into());
        }
        #[cfg(feature = "in-process-mcp")]
        if let Some(name) = crate::song_overview::relabel_profile_display(
            ui.get_song_overview_profile().as_str(),
            lang,
        ) {
            ui.set_song_overview_profile(name.into());
        }
        if let Some(text) = relabel_status_selection(ui.get_status_selection().as_str(), lang) {
            ui.set_status_selection(text.into());
        }
        // T-FIX-2019638：无声文本随 @tr 绑定自动换语；配置文本只需重标目标后缀。
        if let Some(text) = relabel_status_device(ui.get_status_device_config().as_str(), lang) {
            ui.set_status_device_config(text.into());
        }
        crate::song_overview::relabel_song_overview_meter_gap_status(ui, previous, lang);
        if let Some(key) = parse_scale_key_token(ui.get_scale_key_token().as_str()) {
            ui.set_scale_text(key_signature_label(key, lang).into());
        }
        refresh_missing_sounds_language(ui);
        super::refresh_optional_components_language(ui);
        refresh_plugin_panel_language(ui);
        refresh_audio_input_language(ui);
        // T-FIX-2020587：导出弹窗四行披露 + 章节选项按新语言重渲染（不重测、不重导出）；
        // 状态栏保存格与素材池未引用计数按新语言重渲染。
        super::project_io::refresh_export_wav_disclosure_language(ui);
        super::project_io::refresh_bottom_status_language(ui);
        if ui.get_musical_pr_open() {
            super::devices_transport::refresh_proposal_drawer_language(ui);
        }
        super::project_io::refresh_unreferenced_assets_language(ui);
        refresh_language_marker_list(ui);
        true
    } else {
        report_notice(
            ui,
            &crate::trf!("界面语言切换失败，已保持{}", previous.self_name()),
            true,
        );
        false
    }
}

/// 用户在菜单里显式选语言的入口：先 [`apply_language`]，生效才把
/// 选择写回设置（失败不落盘，避免下次启动勾选与界面再不一致）。
pub fn apply_language_and_save(ui: &MainWindow, lang: crate::cli::Language) {
    if apply_language(ui, lang) {
        crate::settings::save_language_async(lang);
    }
    report_pending_settings_warnings(ui);
}

/// 调试输出开关的界面侧**唯一**写入口（T-FIX-70）：只写主菜单
pub fn apply_debug_output(ui: &MainWindow, enabled: bool) {
    ui.set_debug_output(enabled);
}

/// GitHub 代理加速开关的界面侧**唯一**写入口：只写设置菜单的勾选态。
pub fn apply_github_proxy(ui: &MainWindow, enabled: bool) {
    ui.set_github_proxy_enabled(enabled);
}

/// 启动期（窗口未显示）/显示后校核共用的窗口缩放解析（T-FIX-2019567）。
///
/// Windows：窗口未显示时 `scale_factor()` 是 1.0 占位、不可信，走
/// [`crate::work_area::startup_scale`]（窗口 DPI 优先，取不到响亮回退系统
/// DPI）；显示后同一解析器以窗口 DPI 为准校核。其余平台沿用既有
/// `effective_scale_factor`（macOS backing、Linux 窗口缩放比）。
fn resolve_window_scale(ui: &MainWindow) -> f64 {
    let handle = ui.window();
    #[cfg(windows)]
    {
        let resolved = crate::work_area::startup_scale(
            handle.scale_factor(),
            crate::work_area::window_dpi(handle),
            crate::work_area::system_dpi_value(),
        );
        if resolved.source == crate::work_area::StartupScaleSource::SystemDpiFallback
            && (resolved.scale - 1.0).abs() > f64::EPSILON
        {
            // 默认不能静默：窗口 DPI 取不到、只能按系统 DPI 估启动几何，
            // 混合 DPI 副屏上可能估错，显示后校核会按真实缩放重应用一次。
            eprintln!(
                "[yeban-app] window DPI unavailable at startup; estimating window geometry \
                 at the system scale {:.3} --- will verify against the real scale once shown",
                resolved.scale
            );
        }
        resolved.scale
    }
    #[cfg(not(windows))]
    {
        crate::work_area::effective_scale_factor(handle.scale_factor())
    }
}

/// 窗口布局（line/ui-window-state）的**唯一**写入口，与 [`apply_language`]
pub fn apply_window_layout(ui: &MainWindow, layout: &crate::settings::WindowLayout) {
    ui.set_left_panel_width(layout.left_panel_width);
    ui.set_clip_matrix_width(layout.clip_matrix_width);
    ui.set_control_room_width(layout.control_room_width);
    ui.set_lower_dock_height(layout.lower_dock_height);
    ui.set_track_headers_width(layout.track_headers_width);
    ui.set_show_left_inspector(layout.show_left_inspector);
    ui.set_show_clip_matrix(layout.show_clip_matrix);
    ui.set_show_lower_dock(layout.show_lower_dock);
    ui.set_show_control_room(layout.show_control_room);
    ui.set_left_panel_tab(layout.left_panel_tab.as_str().into());
    ui.set_console_tab(layout.console_tab);
    ui.set_console_maximized(layout.console_maximized);
    if let Some(window) = layout.window {
        // 启动期 scale_factor 是 1.0 占位（T-FIX-2019567）：按窗口/系统 DPI
        // 解析出的缩放应用几何，显示后再校核一次（见下）。
        let current_scale = resolve_window_scale(ui);
        let (frame, _) = effective_frame_for_window(ui, current_scale);
        apply_window_geometry(ui, layout, window, current_scale, frame);
        schedule_startup_geometry_verify(ui, layout.clone(), current_scale, frame);
    }
}

/// 预测与真实 HWND 量测非客户区取较大者；量测不可用/失败时
/// [`crate::work_area::measured_frame_physical`] 已响亮记日志，这里回退预测。
fn effective_frame_for_window(
    ui: &MainWindow,
    current_scale: f64,
) -> ((u32, u32), Option<(u32, u32)>) {
    let predicted = crate::work_area::frame_physical_at_scale(current_scale);
    let measured = crate::work_area::measured_frame_physical(ui.window());
    let frame = crate::work_area::effective_frame_physical(predicted, measured);
    if let Some(measured) = measured
        && measured != predicted
    {
        eprintln!(
            "[yeban-app] measured window non-client frame {}x{} differs from predicted {}x{}; \
             using {}x{} for restore clamping",
            measured.0, measured.1, predicted.0, predicted.1, frame.0, frame.1
        );
    }
    (frame, measured)
}

/// 把保存的窗口几何按**给定当前缩放**应用到窗口（启动应用与显示后校核共用
/// 一份，T-FIX-2019567）。最大化不在这里同步发：事件循环前
/// `set_maximized(true)` 实测无效（审计 R1564-1），由显示后校核那一拍恢复；
/// 非最大化则立即取消最大化态。
fn apply_window_geometry(
    ui: &MainWindow,
    layout: &crate::settings::WindowLayout,
    window: crate::settings::WindowGeometry,
    current_scale: f64,
    frame: (u32, u32),
) {
    let handle = ui.window();
    if window.scale_milli.is_none() {
        // 旧设置文件没记缩放比 ⇒ 只能按当前缩放比折，逻辑尺寸会随 DPI
        // 走样；响亮记一行，下一次写回就补上（T-FIX-2019200）。当前缩放
        // 已是启动解析的真实值（T-FIX-2019567），不再是 1.0 占位。
        eprintln!(
            "[yeban-app] window layout has no scale_milli (legacy settings); restoring at the \
             current scale {current_scale:.3} --- logical size may shift, the next save records it"
        );
    }
    // 最大化与非最大化走**同一份**夹取判定（T-FIX-2019272 F3）：最大化时
    // 尺寸/位置仍交给窗口管理器，但落点必须落在一台真实显示器上 —— 否则
    // 副屏拔除后 WM 会把窗口最大化到不存在的屏幕上，肉眼无窗口、无提示。
    let restore = crate::work_area::resolve_restore_area(
        crate::work_area::client_area_for_with_frame(
            (window.x, window.y),
            (window.width, window.height),
            frame,
        ),
        crate::work_area::primary_client_area_with_frame(frame),
        window.maximized,
    );
    if restore.off_screen {
        if window.maximized {
            // 默认不能静默：响亮记一行，并按主屏可用区回落，不把最大化
            // 几何留在已拔除的屏幕上。
            eprintln!(
                "[yeban-app] maximized window rect (x={} y={} {}x{}) is on no display work \
                 area; falling back to the primary work area before maximizing",
                window.x, window.y, window.width, window.height
            );
        } else {
            // 拿不到保存位置所在显示器的可用区：**不夹**（否则副屏的负坐标
            // 会被推回主屏），位置原样保留并响亮记日志（T-FIX-2019200）。
            eprintln!(
                "[yeban-app] no work area found around the saved window rect (x={} y={} {}x{}); \
                 keeping the saved position as-is",
                window.x, window.y, window.width, window.height
            );
        }
    }
    let saved_scale = window
        .scale_milli
        .map(|milli| f32::from(u16::try_from(milli).unwrap_or(u16::MAX)) / 1000.0);
    let placement = crate::work_area::plan_restored_placement(
        (window.width, window.height),
        (window.x, window.y),
        saved_scale,
        current_scale,
        restore.area,
    );
    let min_cap =
        crate::work_area::work_area_for((window.x, window.y), (window.width, window.height))
            .or_else(crate::work_area::primary_work_area)
            .map(|work| {
                let conservative = crate::work_area::effective_frame_physical(
                    crate::work_area::frame_physical_conservative_at_scale(current_scale),
                    Some(frame),
                );
                crate::work_area::max_client_logical_in_work(work, conservative, current_scale)
            });
    align_min_size(ui, placement.size.0, placement.size.1, min_cap);
    handle.set_size(slint::LogicalSize::new(
        placement.size.0 as f32,
        placement.size.1 as f32,
    ));
    handle.set_position(slint::LogicalPosition::new(
        placement.pos.0 as f32,
        placement.pos.1 as f32,
    ));
    if !window.maximized {
        if crate::work_area::window_is_maximized(handle) {
            eprintln!(
                "[yeban-app] apply_window_geometry: restoring the currently maximized window to the \
                 saved non-maximized geometry"
            );
        }
        handle.set_maximized(false);
    }
    // 最大化态的实际几何由 WM 定，写回的应是 WM 事后快照的值，不在这里
    // 覆盖（否则会把最大化态存成夹取后的普通几何）。
    if placement.clamped && !window.maximized {
        let mut fitted_layout = layout.clone();
        let ((width, height), (x, y)) = crate::work_area::physical_rect_from_logical(
            placement.size,
            placement.pos,
            current_scale,
        );
        fitted_layout.window = Some(crate::settings::WindowGeometry {
            x,
            y,
            width,
            height,
            maximized: false,
            scale_milli: Some(window_scale_milli(current_scale)),
        });
        crate::settings::store_layout(Some(fitted_layout));
    }
}

/// 显示后一次校核（T-FIX-2019567）：零延时定时器在事件循环首拍（窗口已
/// 显示）重解析真实缩放——与启动所用不同（启动期窗口 DPI 取不到、按系统
/// DPI 估错的混合 DPI 情形）就按真实缩放重应用几何一次；保存态为最大化
/// 时在这一拍恢复最大化并再校核（事件循环前 `set_maximized` 实测无效，
/// 审计 R1564-1，恢复成普通窗口且关闭后被写回 false）。
fn schedule_startup_geometry_verify(
    ui: &MainWindow,
    layout: crate::settings::WindowLayout,
    startup_scale: f64,
    startup_frame: (u32, u32),
) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        verify_startup_geometry_once(weak, layout, startup_scale, startup_frame, true);
    });
}

/// 显示后一次几何校核：缩放或实测非客户区变化就按新值重应用；显示首拍
/// 仍量不到非客户区（窗口刚创建尚不可见）时 50ms 后重试一次，再定稿最大化/
/// 外框核验，避免用偏小的预测 frame 收口后实际外框仍越界（T-FIX-2019966）。
fn verify_startup_geometry_once(
    weak: slint::Weak<MainWindow>,
    layout: crate::settings::WindowLayout,
    startup_scale: f64,
    startup_frame: (u32, u32),
    retry_unmeasured: bool,
) {
    let Some(ui) = weak.upgrade() else {
        return;
    };
    let Some(window) = layout.window else {
        return;
    };
    let real_scale = resolve_window_scale(&ui);
    let scale_changed = (real_scale - startup_scale).abs() > 0.001;
    if scale_changed {
        eprintln!(
            "[yeban-app] startup window scale estimate {startup_scale:.3} differs from \
             the real scale {real_scale:.3} once shown; re-applying the saved geometry"
        );
    }
    let (real_frame, measured) = effective_frame_for_window(&ui, real_scale);
    let frame_changed = real_frame != startup_frame;
    if frame_changed {
        eprintln!(
            "[yeban-app] window non-client frame changed from {}x{} to {}x{} once shown; \
             re-applying the saved geometry with the measured frame",
            startup_frame.0, startup_frame.1, real_frame.0, real_frame.1
        );
    }
    if scale_changed || frame_changed {
        apply_window_geometry(&ui, &layout, window, real_scale, real_frame);
    }
    if measured.is_none() && retry_unmeasured {
        eprintln!(
            "[yeban-app] window non-client frame is still unmeasured after the window was shown; \
             retrying measurement after 50ms before finalizing startup geometry"
        );
        let weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(50), move || {
            verify_startup_geometry_once(weak, layout, real_scale, real_frame, false);
        });
        return;
    }
    if window.maximized {
        ui.window().set_maximized(true);
        schedule_maximized_verify(&ui);
    } else {
        schedule_outer_rect_verify(&ui);
    }
}

/// 普通窗口恢复后核验真实外框是否仍在工作区内；夹取后仍越界或量测失败
/// 都响亮记日志（T-FIX-2019966）。
fn schedule_outer_rect_verify(ui: &MainWindow) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !crate::work_area::window_is_maximized(ui.window()) {
            crate::work_area::warn_if_outer_exceeds_work_area(ui.window());
        }
    });
}

/// 最大化恢复校核（T-FIX-2019567 + T-FIX-2019966）：以 Windows 原生
/// `IsZoomed` 实机状态为准判断，给 WM 一拍处理后仍未最大化 ⇒ 响亮记日志
/// 并补一次（`ShowWindow(SW_MAXIMIZE)`，其余平台重发 `set_maximized`）；
/// 补后仍未最大化再按纯决策给出响亮失败日志，绝不静默留在普通态。
fn schedule_maximized_verify(ui: &MainWindow) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        match crate::work_area::maximized_verify_step(
            crate::work_area::window_is_maximized(ui.window()),
            false,
        ) {
            crate::work_area::MaximizedVerifyStep::Done => return,
            crate::work_area::MaximizedVerifyStep::Retry => {
                eprintln!(
                    "[yeban-app] maximized restore did not take effect after the window was shown; \
                     retrying once"
                );
            }
            crate::work_area::MaximizedVerifyStep::GiveUp(reason) => {
                eprintln!("[yeban-app] {reason}");
                return;
            }
        }
        if !crate::work_area::show_window_maximized(ui.window()) {
            ui.window().set_maximized(true);
        }
        let weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            match crate::work_area::maximized_verify_step(
                crate::work_area::window_is_maximized(ui.window()),
                true,
            ) {
                crate::work_area::MaximizedVerifyStep::Done => {}
                crate::work_area::MaximizedVerifyStep::GiveUp(reason) => {
                    eprintln!("[yeban-app] {reason}");
                    crate::work_area::warn_if_outer_exceeds_work_area(ui.window());
                }
                crate::work_area::MaximizedVerifyStep::Retry => unreachable!(),
            }
        });
    });
}

/// 纯函数：快照几何决策（T-FIX-2019567）。最小化（或位置是 Windows
/// 最小化哨兵 -32000）时绝不写当前几何——`-32000` 会让下次启动整块几何
/// 解析丢弃；有普通几何（`GetWindowPlacement.rcNormalPosition`）就写它，
/// 没有就返回 `None`（调用方保留旧几何并响亮记日志）。
fn snapshot_geometry(
    minimized: bool,
    current: crate::settings::WindowGeometry,
    normal: Option<crate::settings::WindowGeometry>,
) -> Option<crate::settings::WindowGeometry> {
    let sentinel = current.x == -32000 || current.y == -32000;
    if !minimized && !sentinel {
        return Some(current);
    }
    normal.filter(|geometry| geometry.x != -32000 && geometry.y != -32000)
}

/// 最小化时读普通（未最小化）几何：Windows `GetWindowPlacement` 的
/// `rcNormalPosition` 是**外框**矩形，减非客户区折回保存口径
/// （x/y 外框左上角、width/height 客户区尺寸）；最大化标记取
/// `SW_SHOWMAXIMIZED` / `WPF_RESTORETOMAXIMIZED`（最小化前是最大化态）。
#[cfg(windows)]
fn normal_window_geometry(
    ui: &MainWindow,
    scale: f64,
    scale_milli: u32,
) -> Option<crate::settings::WindowGeometry> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, SW_SHOWMAXIMIZED, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    };

    let hwnd = crate::work_area::window_hwnd(ui.window())?;
    let mut placement = WINDOWPLACEMENT {
        length: u32::try_from(core::mem::size_of::<WINDOWPLACEMENT>()).ok()?,
        flags: 0,
        showCmd: 0,
        ptMinPosition: Default::default(),
        ptMaxPosition: Default::default(),
        rcNormalPosition: Default::default(),
    };
    // SAFETY: `hwnd` 来自当前窗口原生句柄、调用内窗口存活；`placement`
    // 是栈上独占结构体，`length` 按真实大小填好，函数只往里写。
    if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
        return None;
    }
    let rect = placement.rcNormalPosition;
    let outer_width = u32::try_from(rect.right - rect.left).ok()?;
    let outer_height = u32::try_from(rect.bottom - rect.top).ok()?;
    let (frame_w, frame_h) = crate::work_area::frame_physical_at_scale(scale);
    let width = outer_width.saturating_sub(frame_w);
    let height = outer_height.saturating_sub(frame_h);
    if width < 320 || height < 240 {
        // 折回客户区后低于解析下限 ⇒ 写进去下次启动也会被丢弃，
        // 不如返回 None 让调用方保留旧几何并响亮记日志。
        return None;
    }
    Some(crate::settings::WindowGeometry {
        x: rect.left,
        y: rect.top,
        width,
        height,
        maximized: placement.showCmd == SW_SHOWMAXIMIZED as u32
            || placement.flags & WPF_RESTORETOMAXIMIZED != 0,
        scale_milli: Some(scale_milli),
    })
}

/// 非 Windows 无普通几何读取：最小化快照走「保留旧几何」路径。
#[cfg(not(windows))]
fn normal_window_geometry(
    _ui: &MainWindow,
    _scale: f64,
    _scale_milli: u32,
) -> Option<crate::settings::WindowGeometry> {
    None
}

/// 读回当前窗口布局（[`apply_window_layout`] 的逆操作）：面板属性逐个
#[must_use]
pub fn snapshot_window_layout(ui: &MainWindow) -> crate::settings::WindowLayout {
    let handle = ui.window();
    let size = handle.size();
    let position = handle.position();
    // 快照在显示过的会话末尾读，`scale_factor` 已是真实值，不走启动解析
    // （窗口真在 100% 副屏时系统 DPI 回退反而会记错 scale_milli）。
    let scale = crate::work_area::effective_scale_factor(handle.scale_factor());
    let scale_milli = window_scale_milli(scale);
    let current = crate::settings::WindowGeometry {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        maximized: crate::work_area::window_is_maximized(handle),
        // 保存**实际**几何与当时的缩放比：这里不夹取（夹取只在恢复时做），
        // 否则在副屏上退出时就已经把位置改写回主屏了（T-FIX-2019200）。
        scale_milli: Some(scale_milli),
    };
    // 最小化时位置是 -32000 哨兵（T-FIX-2019567）：回退普通几何，
    // 取不到则几何留空由保存路径保留旧几何，绝不写哨兵。
    let minimized = handle.is_minimized();
    let normal = if minimized || current.x == -32000 || current.y == -32000 {
        normal_window_geometry(ui, scale, scale_milli)
    } else {
        None
    };
    let geometry = snapshot_geometry(minimized, current, normal);
    if geometry.is_none() {
        eprintln!(
            "[yeban-app] window is minimized and its normal geometry is unavailable; \
             keeping the previously saved window geometry instead of the minimized position"
        );
    }

    crate::settings::WindowLayout {
        window: geometry,
        left_panel_width: ui.get_left_panel_width(),
        clip_matrix_width: ui.get_clip_matrix_width(),
        control_room_width: ui.get_control_room_width(),
        lower_dock_height: ui.get_lower_dock_height(),
        track_headers_width: ui.get_track_headers_width(),
        show_left_inspector: ui.get_show_left_inspector(),
        show_clip_matrix: ui.get_show_clip_matrix(),
        show_lower_dock: ui.get_show_lower_dock(),
        show_control_room: ui.get_show_control_room(),
        left_panel_tab: ui.get_left_panel_tab().as_str().to_owned(),
        console_tab: ui.get_console_tab(),
        console_maximized: ui.get_console_maximized(),
    }
}

/// 窗口缩放比折成设置文件里的整数形态（×1000，同
/// [`crate::settings::WindowGeometry::scale_milli`]）。
fn window_scale_milli(scale: f64) -> u32 {
    let scale = crate::work_area::effective_scale_factor(scale as f32);
    let milli = (scale * 1000.0).round();
    let range = crate::settings::WINDOW_SCALE_MILLI_RANGE;
    if milli.is_finite() {
        milli.clamp(*range.start() as f64, *range.end() as f64) as u32
    } else {
        1000
    }
}

/// 退出时写回布局：`main.rs` 在事件循环返回后调用（此刻窗口已隐藏，
pub fn save_window_layout(ui: &MainWindow) {
    let mut snapshot = snapshot_window_layout(ui);
    if snapshot.window.is_none() {
        // 最小化且普通几何取不到（T-FIX-2019567）：跳过几何写入、
        // 保留旧几何，其余面板布局照常保存。
        snapshot.window = crate::settings::load()
            .layout
            .and_then(|layout| layout.window);
        eprintln!(
            "[yeban-app] keeping the previously saved window geometry on exit \
             (minimized snapshot had no usable geometry)"
        );
    }
    crate::settings::store_layout(Some(snapshot));
}

/// 「设置 → 恢复默认布局」的落点（菜单回调 `reset-window-layout` 的
pub fn reset_window_layout(ui: &MainWindow) {
    apply_window_layout(ui, &crate::settings::WindowLayout::default());
    let handle = ui.window();
    if crate::work_area::window_is_maximized(handle) {
        eprintln!(
            "[yeban-app] reset_window_layout: restoring the maximized window to the default normal \
             geometry because the user requested a layout reset"
        );
    }
    handle.set_maximized(false);
    let reset_scale = f64::from(handle.scale_factor());
    let (frame, _) = effective_frame_for_window(ui, reset_scale);
    let work = crate::work_area::primary_work_area();
    let plan = crate::work_area::reset_placement_in_work(work, reset_scale as f32, frame);
    let min_cap =
        work.map(|work| crate::work_area::max_client_logical_in_work(work, frame, reset_scale));
    align_min_size(ui, plan.size.0, plan.size.1, min_cap);
    handle.set_size(slint::LogicalSize::new(
        plan.size.0 as f32,
        plan.size.1 as f32,
    ));
    match plan.pos {
        Some((x, y)) => handle.set_position(slint::LogicalPosition::new(x as f32, y as f32)),
        None => {
            let text = reset_position_unavailable_notice(current_language());
            eprintln!("[yeban-app] {text}");
            report_notice(ui, &text, true);
        }
    }
    crate::settings::store_layout(None);
    report_pending_settings_warnings(ui);
}

/// 「恢复默认布局」拿不到主屏工作区时的那句告警（位置没重置，别让用户以为回了主屏）。
pub(super) fn reset_position_unavailable_notice(lang: crate::cli::Language) -> String {
    crate::l9!(lang; "已重置面板与窗口尺寸，但读不到主屏工作区，窗口位置未移动"; "Panels and window size were reset, but the primary screen work area is unavailable, so the window was not moved"; "Panneaux et taille de fenêtre réinitialisés, mais la zone de travail de l'écran principal est indisponible : la fenêtre n'a pas été déplacée"; "Se restablecieron los paneles y el tamaño de la ventana, pero el área de trabajo de la pantalla principal no está disponible: la ventana no se movió"; "Painéis e tamanho da janela foram redefinidos, mas a área de trabalho da tela principal não está disponível: a janela não foi movida"; "パネルとウィンドウサイズはリセットしましたが、メイン画面の作業領域を取得できないため、ウィンドウは移動していません"; "패널과 창 크기는 초기화했지만 기본 화면 작업 영역을 읽을 수 없어 창은 이동하지 않았습니다"; "Панели и размер окна сброшены, но рабочую область основного экрана получить не удалось: окно не перемещено"; "Paneele und Fenstergröße wurden zurückgesetzt, aber der Arbeitsbereich des Hauptbildschirms ist nicht verfügbar, daher wurde das Fenster nicht verschoben").to_owned()
}

/// 让 Slint 的窗口最小尺寸不与目标尺寸打架（T-FIX-224），并把最小尺寸收进
/// 目标显示器最大客户区上限 `max_client_logical`（T-FIX-2020076）。
///
/// 最小高度若大于最大化后的客户区高度（150% 下常见：布局拟合 686 逻辑高，
/// 最大化客户区只有约 681.33 逻辑高），Slint 布局会在最大化时把根窗口高度
/// 夹回最小高度，窗口适配器再把该高度下发给 winit，Windows 随即取消最大化
/// （约 300–1000ms 自动还原）。这里统一按保守非客户区算出的客户区上限收口，
/// 收窄时响亮记日志，不再让最小尺寸约束把最大化顶回去。
pub(super) fn align_min_size(
    ui: &MainWindow,
    width: f64,
    height: f64,
    max_client_logical: Option<(f64, f64)>,
) {
    let requested = (
        width.min(crate::work_area::MIN.0),
        height.min(crate::work_area::MIN.1),
    );
    let (min_width, min_height) =
        crate::work_area::constrain_min_size(requested, max_client_logical);
    if min_width != requested.0 || min_height != requested.1 {
        let (cap_w, cap_h) = max_client_logical.unwrap_or((f64::NAN, f64::NAN));
        eprintln!(
            "[yeban-app] window minimum size constrained from {}x{} to {}x{} so it cannot exceed the \
             work-area client cap {}x{} (scale {:.3}); maximizing stays with the window manager",
            requested.0,
            requested.1,
            min_width,
            min_height,
            cap_w,
            cap_h,
            ui.window().scale_factor()
        );
    }
    ui.set_window_min_width(min_width as f32);
    ui.set_window_min_height(min_height as f32);
}

/// 启动时把窗口收进主屏工作区（T-FIX-224，`ISS-MWTUUI0U-3599DC`）。
/// 缩放走启动解析（T-FIX-2019567）：未显示时 `scale_factor` 是 1.0 占位，
/// 按它折算会误判默认尺寸装得下、显示后放大超屏；显示后再校核一次。
/// T-FIX-2020108：默认拟合用保守非客户区（含 Windows 原生菜单帧高），显示后
/// 复用 `effective_frame_for_window` 的实测非客户区，缩放或帧高变化都重拟合。
pub fn fit_window_to_work_area(ui: &MainWindow) {
    let scale = resolve_window_scale(ui);
    let startup_frame = crate::work_area::startup_fit_frame_at_scale(scale);
    fit_window_to_work_area_at_scale(ui, scale, startup_frame);
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        verify_default_window_fit_once(weak, scale, startup_frame, true);
    });
}

/// 全新默认布局显示后校核：缩放或实测非客户区变化就重拟合；显示首拍仍量不到
/// 非客户区时 50ms 后重试一次；最后做真实外框越界核验（响亮告警，不静默）。
fn verify_default_window_fit_once(
    weak: slint::Weak<MainWindow>,
    startup_scale: f64,
    startup_frame: (u32, u32),
    retry_unmeasured: bool,
) {
    let Some(ui) = weak.upgrade() else {
        return;
    };
    let real_scale = resolve_window_scale(&ui);
    let scale_changed = (real_scale - startup_scale).abs() > 0.001;
    if scale_changed {
        eprintln!(
            "[yeban-app] startup window scale estimate {startup_scale:.3} differs from \
             the real scale {real_scale:.3} once shown; re-fitting the window \
             into the work area"
        );
    }
    let (_, measured) = effective_frame_for_window(&ui, real_scale);
    let conservative = crate::work_area::startup_fit_frame_at_scale(real_scale);
    let real_frame = crate::work_area::effective_frame_physical(conservative, measured);
    let frame_changed = real_frame != startup_frame;
    if frame_changed {
        eprintln!(
            "[yeban-app] window non-client frame changed from {}x{} to {}x{} once shown; \
             re-fitting the default window into the work area with the effective frame",
            startup_frame.0, startup_frame.1, real_frame.0, real_frame.1
        );
    }
    if scale_changed || frame_changed {
        fit_window_to_work_area_at_scale(&ui, real_scale, real_frame);
    }
    if measured.is_none() && retry_unmeasured {
        eprintln!(
            "[yeban-app] window non-client frame is still unmeasured after the window was shown; \
             retrying measurement after 50ms before finalizing the default window fit"
        );
        let weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(50), move || {
            verify_default_window_fit_once(weak, real_scale, real_frame, false);
        });
        return;
    }
    schedule_outer_rect_verify(&ui);
}

/// 按**给定缩放**和**显式非客户区**把默认尺寸收进主屏工作区（启动应用与显示后
/// 校核共用）。客户区可用区与居中落点都扣同一个 frame，保证外框不越界。
fn fit_window_to_work_area_at_scale(ui: &MainWindow, scale: f64, frame: (u32, u32)) {
    let handle = ui.window();
    let ui_scale = scale as f32;
    let work = crate::work_area::primary_work_area();
    let plan = crate::work_area::reset_placement_in_work(work, ui_scale, frame);
    if !plan.area_found {
        return;
    }
    let min_cap = work.map(|work| crate::work_area::max_client_logical_in_work(work, frame, scale));
    align_min_size(ui, plan.size.0, plan.size.1, min_cap);
    if crate::work_area::PREFERRED == plan.size {
        return;
    }
    handle.set_size(slint::LogicalSize::new(
        plan.size.0 as f32,
        plan.size.1 as f32,
    ));
    if let Some((x, y)) = plan.pos {
        handle.set_position(slint::LogicalPosition::new(x as f32, y as f32));
    }
}

/// 当前界面语言的进程内记录（[`apply_language`] 是唯一写者，默认 zh-CN）。
pub(super) static CURRENT_LANGUAGE: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0);

/// 语言切换后待重投影（T-FIX-2016199）：[`apply_language`] 在运行期切语成功后置位，
/// 心跳泵 [`pump_waveform_analysis_budgeted`] 下一跳消费并触发一次重投影，
/// 使 `tr!` 与 `_in` 投影按新语言重算。启动期调用也可能置位——首跳一次多余重投影，无害。
pub(super) static LANGUAGE_REPROJECT_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 当前界面语言（从未调用过 [`apply_language`] 或
#[must_use]
pub fn current_language() -> crate::cli::Language {
    let index = CURRENT_LANGUAGE.load(std::sync::atomic::Ordering::Relaxed) as usize;
    crate::cli::Language::ALL
        .get(index)
        .copied()
        .unwrap_or(crate::cli::Language::ZhCn)
}

/// 仅写全局语言记录，不构造窗口、不重标 Slint 属性。
pub fn set_current_language(lang: crate::cli::Language) {
    CURRENT_LANGUAGE.store(lang.index() as u8, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod window_snapshot_geometry_tests {
    use super::snapshot_geometry;
    use crate::settings::WindowGeometry;

    fn geometry(x: i32, y: i32, maximized: bool) -> WindowGeometry {
        WindowGeometry {
            x,
            y,
            width: 1600,
            height: 900,
            maximized,
            scale_milli: Some(1500),
        }
    }

    /// T-FIX-2019567：正常状态原样写当前几何（副屏负坐标不被误判哨兵）。
    #[test]
    fn normal_snapshot_keeps_current_geometry() {
        let current = geometry(-1900, 40, false);
        assert_eq!(snapshot_geometry(false, current, None), Some(current));
    }

    /// 最小化关闭：位置是 -32000 哨兵，必须回退普通几何，绝不写哨兵
    /// （写进去下次启动整块几何被解析丢弃）。
    #[test]
    fn minimized_snapshot_falls_back_to_normal_geometry() {
        let minimized = geometry(-32000, -32000, false);
        let normal = geometry(120, 80, true);
        assert_eq!(
            snapshot_geometry(true, minimized, Some(normal)),
            Some(normal)
        );
        // is_minimized 读不到但位置已是哨兵（隐藏后快照）同样回退。
        assert_eq!(
            snapshot_geometry(false, minimized, Some(normal)),
            Some(normal)
        );
    }

    /// 最小化且普通几何取不到 ⇒ None（调用方保留旧几何），不写哨兵；
    /// 普通几何本身也是哨兵时同样拒绝。
    #[test]
    fn minimized_without_normal_geometry_keeps_previous() {
        let minimized = geometry(-32000, -32000, false);
        assert_eq!(snapshot_geometry(true, minimized, None), None);
        assert_eq!(snapshot_geometry(true, minimized, Some(minimized)), None);
    }
}

#[cfg(test)]
mod language_reproject_pending_tests {
    use super::LANGUAGE_REPROJECT_PENDING;

    #[test]
    fn pending_flag_round_trip() {
        LANGUAGE_REPROJECT_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(!LANGUAGE_REPROJECT_PENDING.swap(true, std::sync::atomic::Ordering::SeqCst));
        assert!(LANGUAGE_REPROJECT_PENDING.swap(false, std::sync::atomic::Ordering::SeqCst));
        assert!(!LANGUAGE_REPROJECT_PENDING.swap(false, std::sync::atomic::Ordering::SeqCst));
    }
}

/// 把 CLI 的质感选择写进界面（`line/ui-skeuo-theme` 一期）：[`apply_theme`] 的
pub fn apply_platform_labels(ui: &MainWindow) {
    // 界面标签里的快捷键修饰键只在这一处注入（T-FIX-2019299）：Slint 侧
    // 全部 `@tr("… ({0}+S)", ShortcutText.modifier)` 从这里取，
    // 与 `cli::shortcut_modifier()` 同源，不逐处写平台判断。
    ui.global::<crate::ui::ShortcutText<'_>>()
        .set_modifier(crate::cli::shortcut_modifier().into());
}

/// 把 CLI 的 `--texture` 注入 `Tokens.texture`（默认 `Flat` 与 Slint 初值同值）。
pub fn apply_texture(ui: &MainWindow, texture: crate::cli::Texture) {
    ui.global::<Tokens<'_>>().set_texture(match texture {
        crate::cli::Texture::Flat => TextureMode::Flat,
        crate::cli::Texture::Physical => TextureMode::Physical,
    });
}

/// 同 [`build_main_window`]，但显式指定底部控制台的初始 Tab。
pub fn build_main_window_with_console_tab(
    view: &ViewState,
    scene: &DemoScene,
    console_tab: i32,
) -> Result<MainWindow, slint::PlatformError> {
    let ui = MainWindow::new()?;
    ui.set_debug_tools_visible(debug_tools_flag(
        std::env::var("YEBAN_DEBUG_TOOLS").ok().as_deref(),
    ));
    #[cfg(target_os = "linux")]
    ui.global::<Tokens<'_>>()
        .set_font_ui("Noto Sans CJK SC".into());
    #[cfg(target_os = "windows")]
    ui.global::<Tokens<'_>>()
        .set_font_ui("Microsoft YaHei UI".into());
    ui.set_experimental_als_export_available(cfg!(feature = "experimental-als-export"));
    ui.set_experimental_logic_export_available(cfg!(feature = "experimental-logic-export"));
    ui.on_select_language({
        let weak = ui.as_weak();
        move |code| {
            let ui = try_upgrade_ui!(weak);
            let lang = some_or_return!(crate::cli::Language::from_name(code.as_str()));
            apply_language_and_save(&ui, lang);
        }
    });
    ui.on_reset_window_layout({
        let weak = ui.as_weak();
        move || {
            let ui = try_upgrade_ui!(weak);
            reset_window_layout(&ui);
        }
    });
    ui.on_select_texture({
        let weak = ui.as_weak();
        move |code| {
            let ui = try_upgrade_ui!(weak);
            let texture = some_or_return!(crate::cli::Texture::from_name(code.as_str()));
            apply_texture(&ui, texture);
            crate::settings::save_texture_async(texture);
        }
    });
    ui.on_select_theme({
        let weak = ui.as_weak();
        move |name| {
            let ui = try_upgrade_ui!(weak);
            let Some(theme) = crate::cli::Theme::from_name(name.as_str()) else {
                report_notice(&ui, &format!("未知主题：{name}"), true);
                return;
            };
            apply_theme_and_save(&ui, theme);
        }
    });
    ui.on_toggle_debug_output({
        let weak = ui.as_weak();
        move || {
            let ui = try_upgrade_ui!(weak);
            let enabled = !crate::debug_out::enabled();
            crate::debug_out::set_enabled(enabled);
            apply_debug_output(&ui, enabled);
            crate::settings::save_debug_output_async(enabled);
            let warnings_shown = report_pending_settings_warnings(&ui);
            println!(
                "[yeban-app] 调试输出已{}（{}）",
                if enabled { "开启" } else { "关闭" },
                if warnings_shown == 0 {
                    "已存入设置，下次启动继续生效"
                } else {
                    "写回设置失败，下次启动会回到旧值"
                },
            );
            if enabled {
                let _ = std::thread::Builder::new()
                    .name("yeban-debug-enum".into())
                    .spawn(|| {
                        crate::debug_out::emit(&crate::debug_out::device_enumeration_lines());
                    });
            }
        }
    });
    ui.on_toggle_github_proxy({
        let weak = ui.as_weak();
        move || {
            let ui = try_upgrade_ui!(weak);
            let enabled = !ui.get_github_proxy_enabled();
            crate::settings::save_github_proxy_async(enabled);
            apply_github_proxy(&ui, enabled);
            let warnings_shown = report_pending_settings_warnings(&ui);
            println!(
                "[yeban-app] GitHub 代理加速已{}（{}）",
                if enabled { "开启" } else { "关闭" },
                if warnings_shown == 0 {
                    "已存入设置，下次启动继续生效"
                } else {
                    "写回设置失败，下次启动会回到旧值"
                },
            );
        }
    });
    apply_debug_output(&ui, crate::debug_out::enabled());
    apply_github_proxy(
        &ui,
        crate::settings::resolve_github_proxy(crate::settings::load().github_proxy),
    );
    ui.set_timecode(scene.timecode.clone().into());
    ui.set_branch_name(crate::i18n::branch_name_text(&scene.branch_name).into());
    ui.set_arrangement_view(scene.arrangement_by_default);
    ui.set_playing(false);
    ui.set_is_looping(ui.get_cycle_enabled());
    ui.set_console_tab(console_tab);
    ui.set_track_arms(booleans(&vec![false; view.tracks.len()]));
    let initial_width = viewport_width_or_fallback(&ui, scene.viewport_width as f32);
    apply_view(&ui, view, initial_width, 0.0);
    let view_snapshot = std::rc::Rc::new(view.clone());
    install_roll_click(
        &ui,
        std::rc::Rc::clone(&view_snapshot),
        None,
        Rc::new(RefCell::new(None)),
    );
    install_roll_scroll(&ui, view_snapshot, None);
    install_window_height_signal(&ui);
    wire_ui_only_fallbacks(&ui);
    wire_aether_callbacks(&ui);

    report_pending_settings_warnings(&ui);

    Ok(ui)
}

/// T-FIX-210：编辑**成功**后清掉本单自己写的拒绝文案（⛔ 不碰其他通道的提示）。
pub(super) fn clear_own_rejection_status(ui: &MainWindow) {
    const OWN_PREFIXES: [&str; 10] = [
        "选区已到边界",
        "模型拒绝：选区",
        "音符拖动被拒",
        "时值调整",
        "力度批量调整",
        "力度调整",
        "力度恢复",
        "建音符",
        "删除",
        "切分",
    ];
    let current = ui.get_roll_edit_status();
    let text = current.as_str();
    if OWN_PREFIXES.iter().any(|prefix| text.starts_with(prefix)) {
        ui.set_roll_edit_status("".into());
        return;
    }
    for lang in crate::cli::Language::ALL {
        if text == roll_nudge_rejected_message(lang)
            || text == roll_note_drag_identity_message(lang)
            || text == roll_note_drag_bounds_message(lang)
        {
            ui.set_roll_edit_status("".into());
            return;
        }
    }
}

pub(super) fn update_toast(ui: &MainWindow, msg: impl Into<SharedString>) {
    let s: SharedString = msg.into();
    let is_high_frequency =
        s.starts_with("[走带]") || s.starts_with("[录音]") || s.starts_with("[循环]");
    if is_high_frequency {
        ui.set_show_floating_toast(false);
        return;
    }
    ui.set_show_floating_toast(true);
    crate::toast::notify(ui, s, false);
}

/// T-FIX-918：MIDI 录入入口的**可见提示**（宿主写入的瞬时 toast）。
pub fn midi_entry_feedback(
    lang: crate::cli::Language,
    plan: &crate::bridge::MidiEntryPlan,
) -> String {
    let created = plan.created_track;
    crate::l9!(lang; if created { "已新建 MIDI 轨与片段并打开钢琴卷帘：无 MIDI 设备时可用铅笔手绘或电脑键盘录入。" } else { "已新建 MIDI 片段并打开钢琴卷帘：无 MIDI 设备时可用铅笔手绘或电脑键盘录入。" } .to_owned(); if created { "Created a MIDI track and clip, opened the piano roll: without a MIDI device, draw with the pencil or use the computer keyboard." } else { "Created a MIDI clip and opened the piano roll: without a MIDI device, draw with the pencil or use the computer keyboard." } .to_owned(); "Clip MIDI prêt, piano roll ouvert : sans appareil MIDI, dessinez au crayon ou saisissez au clavier.".to_owned(); "Clip MIDI listo, piano roll abierto: sin dispositivo MIDI, dibuje con el lápiz o introduzca notas con el teclado.".to_owned(); "Clip MIDI pronto, piano roll aberto: sem dispositivo MIDI, desenhe com o lápis ou digite pelo teclado.".to_owned(); "MIDIクリップを作成しピアノロールを開きました：MIDI機器がない場合は鉛筆で描画するかパソコンのキーボードで入力できます。".to_owned(); "MIDI 클립을 만들고 피아노 롤을 열었습니다. MIDI 장치가 없으면 연필로 그리거나 컴퓨터 키보드로 입력할 수 있습니다.".to_owned(); "MIDI-клип создан, фортепианный ролл открыт: без MIDI-устройства рисуйте карандашом или вводите с клавиатуры.".to_owned(); "MIDI-Clip erstellt, Piano Roll geöffnet: ohne MIDI-Gerät mit dem Stift zeichnen oder über die Tastatur eingeben.".to_owned())
}

/// T-FIX-913：键盘微移选区被模型拒绝的主文案（九语闭集）。
#[must_use]
pub fn roll_nudge_rejected_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => {
            "模型拒绝：选区移动越界或身份已失效，工程没有变化。请重新选择后再移动，或缩小移动幅度后重试。"
        }
        EnUs => {
            "Model rejected it: moving the selection would go out of bounds or the selection is stale, and the project is unchanged. Select the notes again and move them, or use a smaller move and try again."
        }
        FrFr => {
            "Le modèle a refusé : déplacer la sélection dépasserait les limites ou la sélection n'est plus valable, et le projet n'a pas changé. Sélectionnez à nouveau les notes puis déplacez-les, ou réduisez l'amplitude du déplacement et réessayez."
        }
        EsEs => {
            "El modelo lo rechazó: mover la selección saldría de los límites o la selección ya no es válida, y el proyecto no cambió. Vuelve a seleccionar las notas y muévelas, o reduce la amplitud del movimiento e inténtalo de nuevo."
        }
        PtBr => {
            "O modelo recusou: mover a seleção ultrapassaria os limites ou a seleção não é mais válida, e o projeto não mudou. Selecione as notas novamente e mova-as, ou reduza a amplitude do movimento e tente de novo."
        }
        JaJp => {
            "モデルが拒否しました：選択範囲の移動が範囲外になるか、選択が無効になっています。プロジェクトは変更されていません。音符を選択し直してから移動するか、移動幅を小さくして再試行してください。"
        }
        KoKr => {
            "모델이 거부했습니다. 선택 영역을 이동하면 범위를 벗어나거나 선택이 더 이상 유효하지 않습니다. 프로젝트는 변경되지 않았습니다. 음을 다시 선택한 뒤 이동하거나, 이동 폭을 줄여 다시 시도하세요."
        }
        RuRu => {
            "Модель отклонила действие: перемещение выделения выйдет за границы или выделение устарело, проект не изменён. Выделите ноты заново и переместите их или уменьшите шаг перемещения и повторите попытку."
        }
        DeDe => {
            "Das Modell hat abgelehnt: Das Verschieben der Auswahl würde die Grenzen überschreiten oder die Auswahl ist nicht mehr gültig; das Projekt wurde nicht verändert. Wähle die Noten erneut aus und verschiebe sie, oder verkleinere den Verschiebeschritt und versuche es erneut."
        }
    }
}

/// T-FIX-913：音符拖动因身份失效被拒的主文案（九语闭集）。
#[must_use]
pub fn roll_note_drag_identity_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => {
            "音符拖动被拒：音符身份已失效（可能已被删除），工程没有变化。请重新选择音符后再拖动。"
        }
        EnUs => {
            "Note drag rejected: the note no longer exists (it may have been deleted), and the project is unchanged. Select the note again and drag it."
        }
        FrFr => {
            "Déplacement de note refusé : la note n'existe plus (elle a peut-être été supprimée), et le projet n'a pas changé. Sélectionnez à nouveau la note puis déplacez-la."
        }
        EsEs => {
            "Arrastre de nota rechazado: la nota ya no existe (puede haberse eliminado), y el proyecto no cambió. Vuelve a seleccionar la nota y arrástrala."
        }
        PtBr => {
            "Arraste de nota recusado: a nota não existe mais (pode ter sido excluída), e o projeto não mudou. Selecione a nota novamente e arraste-a."
        }
        JaJp => {
            "ノートのドラッグが拒否されました：ノートが存在しません（削除された可能性があります）。プロジェクトは変更されていません。ノートを選択し直してからドラッグしてください。"
        }
        KoKr => {
            "노트 드래그가 거부되었습니다. 노트가 더 이상 존재하지 않습니다(삭제되었을 수 있습니다). 프로젝트는 변경되지 않았습니다. 노트를 다시 선택한 뒤 드래그하세요."
        }
        RuRu => {
            "Перетаскивание ноты отклонено: ноты больше нет (возможно, она удалена), проект не изменён. Выделите ноту заново и перетащите её."
        }
        DeDe => {
            "Noten-Ziehen abgelehnt: Die Note existiert nicht mehr (sie wurde möglicherweise gelöscht); das Projekt wurde nicht verändert. Wähle die Note erneut aus und ziehe sie."
        }
    }
}

/// T-FIX-913：音符拖动撞到音高/时间边界被拒的主文案（九语闭集）。
#[must_use]
pub fn roll_note_drag_bounds_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => {
            "音符拖动被拒：已到音高上限/下限或已到时间轴边界，工程没有变化。请缩小拖动幅度，或把音符拖回边界内再松手。"
        }
        EnUs => {
            "Note drag rejected: the pitch limit or the timeline edge was reached, and the project is unchanged. Drag a shorter distance, or drag the note back inside the limits before releasing."
        }
        FrFr => {
            "Déplacement de note refusé : la limite de hauteur ou le bord de la chronologie est atteint, et le projet n'a pas changé. Réduisez l'amplitude du déplacement, ou ramenez la note à l'intérieur des limites avant de relâcher."
        }
        EsEs => {
            "Arrastre de nota rechazado: se alcanzó el límite de altura o el borde de la línea de tiempo, y el proyecto no cambió. Arrastra una distancia menor o devuelve la nota dentro de los límites antes de soltarla."
        }
        PtBr => {
            "Arraste de nota recusado: o limite de altura ou a borda da linha do tempo foi atingido, e o projeto não mudou. Arraste uma distância menor ou traga a nota de volta para dentro dos limites antes de soltar."
        }
        JaJp => {
            "ノートのドラッグが拒否されました：音高の上限／下限またはタイムラインの端に達しました。プロジェクトは変更されていません。ドラッグする距離を短くするか、離す前にノートを範囲内に戻してください。"
        }
        KoKr => {
            "노트 드래그가 거부되었습니다. 음높이 한계나 타임라인 끝에 도달했습니다. 프로젝트는 변경되지 않았습니다. 더 짧게 드래그하거나, 놓기 전에 노트를 범위 안으로 되돌리세요."
        }
        RuRu => {
            "Перетаскивание ноты отклонено: достигнут предел высоты или край шкалы времени, проект не изменён. Перетащите на меньшее расстояние или верните ноту внутрь границ, прежде чем отпустить."
        }
        DeDe => {
            "Noten-Ziehen abgelehnt: Die Tonhöhengrenze oder der Rand der Zeitleiste ist erreicht; das Projekt wurde nicht verändert. Ziehe eine kürzere Strecke oder bringe die Note vor dem Loslassen zurück innerhalb der Grenzen."
        }
    }
}

/// ⭐ T-FIX-581：卷帘五条提交路径（改时值 / 力度 / 建音符 / 橡皮擦 / 剪刀）在模型拒绝
pub fn report_roll_edit_rejected(ui: &MainWindow, reason: impl Into<SharedString>) {
    let reason: SharedString = reason.into();
    ui.set_roll_edit_status(reason.clone());
    report_notice(ui, &reason, true);
}

/// T-FIX-2005213：导入回执上的两个摆放按钮 / 素材池双击 / 菜单命令共用的落点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AudioPlacementMode {
    Current,
    NewTrack,
    Auto,
}

pub(super) fn audio_clip_duration_ticks_from_port(
    port: &UndoPort,
    clip_id: Option<&str>,
) -> Option<u64> {
    let (asset, tempo_map, bpm, metadata_frames) = port
        .with_project(|project| {
            let asset =
                match clip_id {
                    Some(text) => {
                        let id = text.parse::<yeban_model::EntityId>().ok()?;
                        match &project.clip_pool.get(&id)?.content {
                            yeban_model::ClipContent::Audio { asset, .. } => asset.clone(),
                            yeban_model::ClipContent::Midi { .. } => return None,
                        }
                    }
                    None => project.clip_pool.iter().rev().find_map(|(_, entry)| {
                        match &entry.content {
                            yeban_model::ClipContent::Audio { asset, .. } => Some(asset.clone()),
                            _ => None,
                        }
                    })?,
                };
            let metadata_frames = project
                .assets
                .get(&asset)
                .and_then(|metadata| metadata.frames.zip(metadata.sample_rate));
            Some((asset, project.tempo(), project.bpm, metadata_frames))
        })
        .flatten()?;
    // Prefer decoded metadata_frames, then full yeban-decode (FLAC/OGG/MP3/AIFF/multi-chunk WAV),
    // then single-chunk WAV header probe.
    let (frames, sample_rate) = metadata_frames.or_else(|| {
        let bytes = port.asset_bytes_shared(&asset)?;
        if let Ok(decoded) =
            yeban_decode::decode_bytes(&bytes, &yeban_decode::DecodeOptions::default())
        {
            let ch = usize::from(decoded.channels().max(1));
            let decoded_frames = (decoded.samples().len() / ch) as u64;
            return Some((decoded_frames, decoded.sample_rate()));
        }
        yeban_render::wav::probe_plain_wav_frames_from_bytes(&bytes).ok()
    })?;
    tempo_map
        .ticks_for_frames_from(
            0,
            frames,
            yeban_model::ids::PPQ,
            sample_rate,
            yeban_model::time_math::FrameToTickRounding::Ceil,
        )
        .or_else(|| {
            yeban_model::time_math::frames_to_ticks_ceil(
                frames,
                yeban_model::ids::PPQ,
                bpm,
                sample_rate,
            )
        })
}

pub(super) fn current_audio_track<'a>(
    project: &'a yeban_model::YebanProjectV1,
    selected: Option<&str>,
) -> Option<&'a yeban_model::TrackV3> {
    if let Some(text) = selected.filter(|text| !text.is_empty()) {
        // Explicit selection must NOT silently fall back to an unrelated Audio track
        // (ISS-MY1M5VBL-36965F).
        return text
            .parse::<yeban_model::EntityId>()
            .ok()
            .and_then(|id| project.tracks.get(&id))
            .filter(|track| {
                track.kind == yeban_model::TrackKind::Audio
                    && track.id != project.master_bus_track_id
            });
    }
    project.tracks.values().find(|track| {
        track.kind == yeban_model::TrackKind::Audio && track.id != project.master_bus_track_id
    })
}

/// 提交成功后把**新轨 / 落点片段**变成当前编辑对象：轨道头高亮、检查器与卷帘都跟着它。
pub(super) fn focus_audio_placement(
    ui: &MainWindow,
    port: &UndoPort,
    track_id: yeban_model::EntityId,
    placement_id: Option<yeban_model::EntityId>,
) {
    ui.set_selected_track_id(track_id.to_canonical_string().into());
    if let Some(Some(index)) = port.with_project(|project| {
        project
            .tracks
            .values()
            .filter(|track| track.id != project.master_bus_track_id)
            .position(|track| track.id == track_id)
            .and_then(|position| i32::try_from(position + 1).ok())
    }) {
        ui.set_selected_track_index(index);
    }
    if let Some(placement_id) = placement_id {
        ui.set_selected_clip_ulid(placement_id.to_canonical_string().into());
    }
}

pub(super) fn add_clip_placement_identity(
    ops: &[yeban_model::Op],
) -> Option<(
    yeban_model::EntityId,
    yeban_model::EntityId,
    yeban_model::EntityId,
)> {
    ops.iter().find_map(|op| match op {
        yeban_model::Op::AddClipPlacement {
            track_id,
            placement,
        } => Some((placement.id, placement.clip_id, *track_id)),
        _ => None,
    })
}

/// 回执里某个字段的原文（引号值取到闭合引号，非引号值按 `:` 切）。
pub(super) fn receipt_field(receipt: &str, key: &str) -> Option<String> {
    let marker = format!("{key}=");
    let start = receipt.find(&marker)? + marker.len();
    let tail = &receipt[start..];
    if let Some(quoted) = tail.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(quoted[..end].to_owned())
    } else {
        Some(tail.split(':').next()?.to_owned())
    }
}

/// 把回执最后那条 `message="…"` 换掉（导入回执的字段顺序里 `message` 是最后一项）。
pub(super) fn receipt_with_message(receipt: &str, message: &str) -> String {
    match receipt.find(":message=") {
        Some(start) => format!("{}:message=\"{message}\"", &receipt[..start]),
        None => format!("{receipt}:message=\"{message}\""),
    }
}

/// ⭐ T-FIX-2005213：摆放成功后，若底部回执还是**同一条素材**的导入回执，
pub(super) fn refresh_import_receipt_after_placement(
    ui: &MainWindow,
    clip_id: yeban_model::EntityId,
    track_name: &str,
    start_tick: u64,
    new_track: bool,
) {
    let current = ui.get_module_status().to_string();
    if !current.contains("action=import-audio:")
        || receipt_field(&current, "clip").as_deref()
            != Some(clip_id.to_canonical_string().as_str())
    {
        return;
    }
    let where_text = if new_track {
        format!("新建音频轨「{track_name}」并摆放到播放头（第 {start_tick} tick）")
    } else {
        format!("摆放到音频轨「{track_name}」的播放头（第 {start_tick} tick）")
    };
    let message = format!("已加入素材池，并{where_text} · 双击素材池条目可再次摆放");
    let updated = receipt_with_message(&current, &message);
    apply_module_receipt(ui, &updated, true);
}

pub(super) fn place_pool_audio_clip(
    ui: &MainWindow,
    port: &UndoPort,
    clip_id: Option<&str>,
    mode: AudioPlacementMode,
) {
    if !port.has_project() {
        report_notice(ui, "[音频] 无法摆放：当前没有活跃工程", true);
        return;
    }
    let selected = selected_track_id(ui);
    let start_tick = playhead_tick(ui);
    let duration_ticks = audio_clip_duration_ticks_from_port(port, clip_id);
    let Some((resolved_mode, plan)) = port.with_project(|project| {
        let resolved_mode = match mode {
            AudioPlacementMode::Auto
                if current_audio_track(project, selected.as_deref()).is_some() =>
            {
                AudioPlacementMode::Current
            }
            AudioPlacementMode::Auto => AudioPlacementMode::NewTrack,
            other => other,
        };
        let plan = match resolved_mode {
            AudioPlacementMode::Current => {
                // When the user explicitly selected a non-master non-Audio track, pass it
                // through so audio_clip_placement_ops_for_clip_on surfaces its explicit
                // non-Audio rejection instead of "no track" (ISS-MY1M5VBL-36965F).
                let target = current_audio_track(project, selected.as_deref()).or_else(|| {
                    selected
                        .as_deref()
                        .filter(|text| !text.is_empty())
                        .and_then(|text| text.parse::<yeban_model::EntityId>().ok())
                        .and_then(|id| project.tracks.get(&id))
                        .filter(|track| track.id != project.master_bus_track_id)
                });
                crate::bridge::audio_clip_placement_ops_for_clip_on(
                    project,
                    clip_id,
                    target,
                    start_tick,
                    duration_ticks,
                )
                .map(|(ops, clip_name, track_name)| (ops, clip_name, track_name, None, false))
            }
            AudioPlacementMode::NewTrack | AudioPlacementMode::Auto => {
                crate::bridge::audio_clip_placement_ops_on_new_audio_track(
                    project,
                    clip_id,
                    start_tick,
                    duration_ticks,
                )
                .map(|(ops, track_id, clip_name, track_name)| {
                    (ops, clip_name, track_name, Some(track_id), true)
                })
            }
        };
        (resolved_mode, plan)
    }) else {
        report_notice(ui, "[音频] 无法摆放：当前没有活跃工程", true);
        return;
    };
    match plan {
        Ok((ops, clip_name, track_name, new_track_id, new_track)) => {
            let label = if new_track {
                format!("新建音频轨并摆放「{clip_name}」")
            } else {
                format!("摆放音频片段「{clip_name}」到「{track_name}」")
            };
            if let Err(err) = port.commit_ops(now_ms(), &label, ops.clone()) {
                report_notice(ui, &format!("[音频] 摆放失败：{err}"), true);
                return;
            }
            refresh_undo_window(ui, port, true);
            let (placement_id, placed_clip_id, target_track_id) =
                match add_clip_placement_identity(&ops) {
                    Some((placement, clip, track)) => (Some(placement), Some(clip), Some(track)),
                    None => (None, None, None),
                };
            let focus_track = new_track_id.or(target_track_id);
            if let Some(track_id) = focus_track {
                focus_audio_placement(ui, port, track_id, placement_id);
            }
            if let Some(clip_id) = placed_clip_id {
                refresh_import_receipt_after_placement(
                    ui,
                    clip_id,
                    &track_name,
                    start_tick,
                    new_track,
                );
            }
            update_toast(
                ui,
                format!(
                    "[音频] 已将「{clip_name}」{}{}",
                    if new_track {
                        "新建音频轨并摆放到播放头"
                    } else {
                        "摆放到音频轨"
                    },
                    if new_track {
                        format!("「{track_name}」")
                    } else {
                        format!("「{track_name}」的播放头")
                    }
                ),
            );
        }
        Err(reason) => {
            let next = if resolved_mode == AudioPlacementMode::Current
                && reason.contains("没有可用的目标音轨")
            {
                "；请用「新建音频轨并放到播放头」"
            } else {
                ""
            };
            report_notice(ui, &format!("[音频] 无法摆放：{reason}{next}"), true);
        }
    }
}

pub(super) fn place_latest_audio_clip(ui: &MainWindow, port: &UndoPort) {
    place_pool_audio_clip(ui, port, None, AudioPlacementMode::Current);
}

pub(super) fn place_latest_audio_clip_on_new_track(ui: &MainWindow, port: &UndoPort) {
    place_pool_audio_clip(ui, port, None, AudioPlacementMode::NewTrack);
}

pub(super) fn place_imported_audio_clip(
    ui: &MainWindow,
    port: &UndoPort,
    mode: AudioPlacementMode,
) {
    let clip = ui.get_module_audio_placement_clip().to_string();
    let clip = if clip.is_empty() { None } else { Some(clip) };
    place_pool_audio_clip(ui, port, clip.as_deref(), mode);
}

pub(super) fn place_asset_pool_clip(ui: &MainWindow, port: &UndoPort, index: i32) {
    if !port.has_project() {
        report_notice(ui, "[音频] 无法摆放：当前没有活跃工程", true);
        return;
    }
    let Ok(index) = usize::try_from(index) else {
        report_notice(ui, "[音频] 无法摆放：素材池行号无效", true);
        return;
    };
    let Some(clip_id_opt) =
        port.with_project(|project| crate::bridge::asset_pool_clip_id_at(project, index))
    else {
        report_notice(ui, "[音频] 无法摆放：当前没有活跃工程", true);
        return;
    };
    let Some(clip_id) = clip_id_opt else {
        report_notice(ui, "[音频] 无法摆放：素材池里没有这一行", true);
        return;
    };
    place_pool_audio_clip(ui, port, Some(&clip_id), AudioPlacementMode::Auto);
}

/// 重构 UI 传统钢琴卷帘的 16 行音高名称(高音在上)。
pub const PITCH_NAMES: [&str; 16] = [
    "C5", "B4", "Bb4", "A4", "Ab4", "G4", "F#4", "F4", "E4", "Eb4", "D4", "Db4", "C4", "B3", "Bb3",
    "A3",
];

#[cfg(test)]
mod clip_fade_menu_bar_tests {
    use super::{ClipFadeMenu, clip_fade_menu_targets};

    #[test]
    fn fade_menu_bar_uses_signature_at_placement_start() {
        let mut project = yeban_model::YebanProjectV1::default();
        project.time_signature_map.insert(
            3840,
            yeban_model::TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        let (fade_in, _) =
            clip_fade_menu_targets(&project, ClipFadeMenu::InBar, 7680, None, None).unwrap();
        assert_eq!(fade_in, Some(3 * yeban_model::PPQ));
        let (_, fade_out) =
            clip_fade_menu_targets(&project, ClipFadeMenu::OutBar, 7680, None, None).unwrap();
        assert_eq!(fade_out, Some(3 * yeban_model::PPQ));
    }

    #[test]
    fn fade_menu_bar_single_signature_unchanged() {
        let project = yeban_model::YebanProjectV1::default();
        let (fade_in, _) =
            clip_fade_menu_targets(&project, ClipFadeMenu::InBar, 7680, None, None).unwrap();
        assert_eq!(fade_in, Some(4 * yeban_model::PPQ));
    }

    #[test]
    fn fade_menu_bar_invalid_map_signature_refused_loudly() {
        let mut project = yeban_model::YebanProjectV1::default();
        project.time_signature_map.insert(
            3840,
            yeban_model::TimeSignature {
                numerator: 3,
                denominator: 0,
            },
        );
        assert!(clip_fade_menu_targets(&project, ClipFadeMenu::InBar, 7680, None, None).is_err());
    }
}

#[cfg(test)]
mod roll_status_line_i18n_tests {
    /// 裁决 4918 / 审计 649 D1：钢琴卷帘状态行动态文案必须进八份词表，
    /// 每条恰好 1 条（中文为源串，合九语言）。
    #[test]
    fn every_roll_status_msgid_exists_once_in_each_catalog() {
        const LANGS: [&str; 8] = [
            "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
        ];
        const MSGIDS: [&str; 19] = [
            "先选中音符，再改通道",
            "通道已到 0..=15 边界（或音符已不存在）",
            "通道 {}（右键可改）",
            "通道 跟随轨道（右键可改）",
            "该位置已有音符，铅笔不重复创建（单击与选择工具一样只改选区）",
            "试听: 行号超出可发声范围",
            "整组未移动",
            "片段未移动",
            "片段未裁剪",
            "钢琴卷帘音域: {}",
            "整组拖动被拒：有成员会越过时间轴起点（已保持组内间距）",
            "整组拖动被拒：有成员会越出轨道范围（已保持原轨原位）",
            "片段移动被拒：前置条件已过期或片段已不存在（已恢复原位）",
            "片段裁剪被拒：前置条件已过期或片段已不存在（已恢复原状）",
            "片段拖动被拒：目标起点早于时间轴起点（已保持原位）",
            "片段拖动被拒：目标轨超出轨道范围（已保持原位）",
            "片段拖动被拒：与「{}」同轨重叠 {}–{} tick（已保持原位）",
            "整组拖动被拒：与「{}」同轨重叠 {}–{} tick（已保持原位）",
            "整组拖动被拒：{} 轨已冻结，冻结轨上的片段不能移动（先解冻该轨再拖，已保持原位）",
        ];
        for lang in LANGS {
            let path = format!(
                "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
                env!("CARGO_MANIFEST_DIR")
            );
            let catalog = std::fs::read_to_string(&path).expect("read catalog");
            for msgid in MSGIDS {
                let needle = format!("msgid \"{msgid}\"");
                assert_eq!(
                    catalog.matches(&needle).count(),
                    1,
                    "{lang} 词表里 `{msgid}` 必须恰好 1 条"
                );
            }
        }
    }

    /// 占位参数必须真按目标语言渲染（不留中文外壳、不丢参数）。
    #[test]
    fn roll_status_placeholders_render_in_target_language() {
        use crate::cli::Language;
        assert_eq!(
            crate::i18n::trf_in(Language::EnUs, "通道 {}（右键可改）", &["3".to_owned()]),
            "Channel 3 (right-click to change)"
        );
        assert_eq!(
            crate::i18n::trf_in(Language::JaJp, "钢琴卷帘音域: {}", &["C1–C7".to_owned()]),
            "ピアノロール音域: C1–C7"
        );
        assert_eq!(
            crate::i18n::tr_in(Language::KoKr, "整组未移动"),
            "그룹이 이동되지 않았습니다"
        );
        assert_eq!(
            crate::i18n::trf_in(
                Language::EnUs,
                "片段拖动被拒：与「{}」同轨重叠 {}–{} tick（已保持原位）",
                &["C".to_owned(), "5760".to_owned(), "6840".to_owned()]
            ),
            "Clip drag refused: overlaps “C” on the same track at 5760–6840 tick (kept in place)"
        );
    }
}

#[cfg(test)]
mod t20261231_clip_drag_guard_tests {
    use super::{
        ClipDragMove, clip_drag_overlap, clip_drag_raw_delta_ticks, clip_drag_vertical_blocked,
        clip_overlap_interval,
    };
    use std::collections::{BTreeMap, HashSet};
    use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    fn midi_entry(name: &str) -> ClipPoolEntry {
        ClipPoolEntry {
            id: EntityId::new(),
            name: name.to_owned(),
            content: ClipContent::Midi {
                notes: BTreeMap::new(),
            },
        }
    }

    #[test]
    fn shared_overlap_interval_covers_partial_exact_containment_and_rejects_touching() {
        assert_eq!(clip_overlap_interval(0, 1920, 1920, 1920), None);
        assert_eq!(
            clip_overlap_interval(3000, 3840, 5760, 3840),
            Some((5760, 6840))
        );
        assert_eq!(
            clip_overlap_interval(5760, 3840, 5760, 3840),
            Some((5760, 9600))
        );
        assert_eq!(
            clip_overlap_interval(6000, 1000, 5760, 3840),
            Some((6000, 7000))
        );
    }

    #[test]
    fn drag_overlap_reports_partial_and_exact_overlap_and_skips_dragged_members() {
        let mut project = YebanProjectV1::default();
        let track_a = EntityId::new();
        let track_b = EntityId::new();
        let mut ta = TrackV3 {
            id: track_a,
            name: "TrackA".to_owned(),
            ..TrackV3::default()
        };
        let mut tb = TrackV3 {
            id: track_b,
            name: "TrackB".to_owned(),
            ..TrackV3::default()
        };
        let clip_c = midi_entry("C");
        let p_c = ClipPlacement {
            id: EntityId::new(),
            clip_id: clip_c.id,
            start_tick: 5760,
            duration_ticks: 3840,
            ..ClipPlacement::default()
        };
        ta.clips.insert(p_c.id, p_c);
        project.clip_pool.insert(clip_c.id, clip_c.clone());
        let clip_a = midi_entry("A");
        let p_a = ClipPlacement {
            id: EntityId::new(),
            clip_id: clip_a.id,
            start_tick: 0,
            duration_ticks: 3840,
            ..ClipPlacement::default()
        };
        tb.clips.insert(p_a.id, p_a);
        project.clip_pool.insert(clip_a.id, clip_a);
        project.tracks.insert(track_a, ta);
        project.tracks.insert(track_b, tb);

        let partial: Vec<ClipDragMove> = vec![(track_b, track_a, p_a.id, 0, 3000)];
        let dragged: HashSet<EntityId> = HashSet::from([p_a.id]);
        assert_eq!(
            clip_drag_overlap(&project, &partial, &dragged),
            Some(("C".to_owned(), 5760, 6840))
        );
        let exact: Vec<ClipDragMove> = vec![(track_b, track_a, p_a.id, 0, 5760)];
        assert_eq!(
            clip_drag_overlap(&project, &exact, &dragged),
            Some(("C".to_owned(), 5760, 9600))
        );
        // 同组被拖动片段（即使原轨有重叠）不算障碍；目标轨空闲时放行。
        let dragged_with_c: HashSet<EntityId> = HashSet::from([p_a.id, p_c.id]);
        assert_eq!(clip_drag_overlap(&project, &exact, &dragged_with_c), None);
        let cross: Vec<ClipDragMove> = vec![(track_b, track_a, p_a.id, 0, 0)];
        assert_eq!(
            clip_drag_overlap(&project, &cross, &HashSet::from([p_a.id])),
            None
        );
    }

    #[test]
    fn vertical_boundary_blocks_single_and_group_without_false_positives() {
        assert!(clip_drag_vertical_blocked(&[0], 4, -50.0, 0));
        assert!(!clip_drag_vertical_blocked(&[0], 4, -2.0, 0));
        assert!(clip_drag_vertical_blocked(&[3], 4, 50.0, 0));
        assert!(!clip_drag_vertical_blocked(&[3], 4, 2.0, 0));
        assert!(!clip_drag_vertical_blocked(&[1], 4, -50.0, -1));
        assert!(clip_drag_vertical_blocked(&[1, 3], 4, 50.0, 1));
        assert!(clip_drag_vertical_blocked(&[0, 2], 4, -50.0, -1));
    }

    #[test]
    fn left_boundary_detects_negative_raw_tick_before_clamp() {
        let raw = clip_drag_raw_delta_ticks(-60.0, 1);
        assert!(raw < 0);
        assert!(i128::from(0_u64) + i128::from(raw) < 0);
        assert_eq!(clip_drag_raw_delta_ticks(f32::NAN, 1), 0);
    }
}

#[cfg(test)]
mod t2019394_tests {
    /// T-FIX-2019394：剪切派发的第三个回落必须是自动化，且排在片段剪切之后；
    /// 两个入口（菜单/快捷键 context 版与 Action 版）都要有这条回落。
    #[test]
    fn cut_dispatch_falls_back_to_automation_after_clips_in_both_entries() {
        let host = include_str!("roll_editing.rs");
        let port_entry = include_str!("tests.rs");
        assert!(
            host.contains("pub fn clipboard_cut_automation("),
            "自动化剪切只定义一处"
        );

        let start = host
            .find("pub fn clipboard_cut_from_context(")
            .expect("context 派发应在场");
        let body = &host[start..start + host[start..].find("\n}").unwrap()];
        let clip = body
            .find("clipboard_cut(ui, port, project)")
            .expect("片段分支");
        let automation = body
            .find("clipboard_cut_automation(ui, port, project)")
            .expect("自动化回落");
        let failure = body
            .rfind("report_clipboard(ui, ClipboardVerb::Cut, false)")
            .expect("失败回执");
        assert!(
            clip < automation,
            "自动化必须晚于片段：先剪片段不误剪自动化"
        );
        assert!(automation < failure, "失败回执必须留在自动化回落之后");

        let start = port_entry
            .find("pub(super) fn clipboard_cut_from_port(")
            .expect("Action 版派发应在场");
        let body = &port_entry[start..start + port_entry[start..].find("\n}").unwrap()];
        assert!(
            body.contains("clipboard_cut_automation_from_port(ui, port)"),
            "Action 版剪切同样要有自动化回落（且不得在 with_project 内提交）"
        );
        assert!(
            body.find("clip_delete_ops_for_many").unwrap()
                < body.find("clipboard_cut_automation_from_port").unwrap(),
            "Action 版也先剪片段再回落自动化"
        );
    }
}

#[cfg(test)]
mod t2019831_tests {
    /// T-FIX-2019831：编辑菜单复制/剪切必须够得着自动化回落——无音符/片段
    /// 选区且选中轨有自动化点时可用、标题为自动化档；标题档序与复制派发
    /// 同序（音符 > 片段 > 自动化），不许标题承诺自动化却实际复制片段。
    #[test]
    fn edit_menu_copy_cut_reach_automation_fallback() {
        let app = include_str!("../../ui/app.slint");
        assert!(
            app.contains("in-out property <bool> selected-track-has-automation: false;"),
            "菜单自动化回落状态位应在场"
        );
        for (command, automation_title, clip_title) in [
            ("edit-copy", "复制自动化 ({0}+C)", "复制片段 ({0}+C)"),
            ("edit-cut", "剪切自动化 ({0}+X)", "剪切片段 ({0}+X)"),
        ] {
            let at = app
                .find(&format!("root.command-execute(\"{command}\")"))
                .expect("编辑菜单项应在场");
            let block = &app[app[..at].rfind("MenuItem {").unwrap()..at];
            assert!(
                block.contains("|| root.selected-track-has-automation;"),
                "{command} enabled 必须追加选中轨自动化条件"
            );
            let clip = block.find(clip_title).expect("片段档标题");
            let automation = block.find(automation_title).expect("自动化档标题");
            assert!(
                clip < automation,
                "{command} 标题档序必须与派发同序：片段档在自动化档之前"
            );
        }
        let host = include_str!("roll_editing.rs");
        assert!(
            host.contains("pub fn sync_selected_track_has_automation("),
            "状态位同步只定义一处"
        );
        assert!(
            host.contains("track_has_automation_points(project, track_id)"),
            "同步判据必须复用模型单一定义"
        );
    }
}

#[cfg(test)]
mod t2019924_clip_fade_containment_tests {
    //! T-FIX-2019924（审计 R1805-2 F1）：包含式硬切 GUI 提示与检查器口径。
    use super::{clip_fade_containment_notices, region_fade_view};
    use std::collections::BTreeMap;
    use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    fn audio_entry(name: &str) -> ClipPoolEntry {
        ClipPoolEntry {
            id: EntityId::new(),
            name: name.to_owned(),
            content: ClipContent::Audio {
                asset: yeban_model::AssetHash::of_bytes(name.as_bytes()),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        }
    }

    fn midi_entry(name: &str) -> ClipPoolEntry {
        ClipPoolEntry {
            id: EntityId::new(),
            name: name.to_owned(),
            content: ClipContent::Midi {
                notes: BTreeMap::new(),
            },
        }
    }

    fn placement(
        clip_id: EntityId,
        start_tick: u64,
        duration_ticks: u64,
        muted: bool,
        fade_in_ticks: Option<u64>,
    ) -> ClipPlacement {
        ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick,
            duration_ticks,
            muted,
            fade_in_ticks,
            ..ClipPlacement::default()
        }
    }

    /// 一轨工程：摆放逐个入池入轨，返回工程与摆放身份（入参顺序）。
    fn project_with(items: Vec<(ClipPoolEntry, ClipPlacement)>) -> (YebanProjectV1, Vec<EntityId>) {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "轨A".to_owned(),
            ..TrackV3::default()
        };
        let mut ids = Vec::new();
        for (entry, placement) in items {
            ids.push(placement.id);
            project.clip_pool.insert(entry.id, entry);
            track.clips.insert(placement.id, placement);
        }
        project.tracks.insert(track_id, track);
        (project, ids)
    }

    #[test]
    fn containment_overlap_hint_is_hard_cut_not_crossfade_enabled() {
        let outer = audio_entry("外层");
        let inner = audio_entry("内层");
        let outer_p = placement(outer.id, 0, 3840, false, Some(120));
        let inner_p = placement(inner.id, 960, 960, false, None);
        let (project, ids) = project_with(vec![(outer, outer_p), (inner, inner_p)]);
        // 单定义判定在场（GUI 与 TUI/MCP 同一份）。
        let notices = clip_fade_containment_notices(&project, None);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].inner_placement_id, ids[1]);
        assert_eq!(notices[0].end_tick, 1920);
        // 选中内层或外层，检查器都报硬切并给出 duck 建议，不称已启用。
        for selected in &ids {
            let view = region_fade_view(&project, &selected.to_string());
            assert!(view.available);
            assert!(view.hard_overlap, "包含式重叠必须是硬切口径");
            assert!(view.hint.contains("硬切"), "提示须点名硬切：{}", view.hint);
            assert!(
                view.hint.contains("duck"),
                "提示须给 duck 建议：{}",
                view.hint
            );
            assert!(
                !view.hint.contains("自动交叉淡化已启用"),
                "包含式不得称已启用：{}",
                view.hint
            );
        }
    }

    #[test]
    fn explicit_gate_ignores_muted_and_midi_placements() {
        // 唯一显式淡落在静音摆放：部分重叠仍是硬叠加，不得称已启用。
        let a = audio_entry("甲");
        let b = audio_entry("乙");
        let muted_faded = audio_entry("静音带淡");
        let a_p = placement(a.id, 0, 1920, false, None);
        let b_p = placement(b.id, 960, 1920, false, None);
        let muted_p = placement(muted_faded.id, 7680, 960, true, Some(120));
        let (project, ids) = project_with(vec![(a, a_p), (b, b_p), (muted_faded, muted_p)]);
        let view = region_fade_view(&project, &ids[0].to_string());
        assert!(view.hard_overlap);
        assert!(
            view.hint.contains("硬叠加"),
            "静音摆放的显式淡不打开显式门：{}",
            view.hint
        );

        // 唯一显式淡落在 MIDI 摆放（模型本会拒绝，此处只钉检查器口径）。
        let a = audio_entry("甲");
        let b = audio_entry("乙");
        let midi = midi_entry("MIDI带淡");
        let a_p = placement(a.id, 0, 1920, false, None);
        let b_p = placement(b.id, 960, 1920, false, None);
        let midi_p = placement(midi.id, 7680, 960, false, Some(120));
        let (project, ids) = project_with(vec![(a, a_p), (b, b_p), (midi, midi_p)]);
        let view = region_fade_view(&project, &ids[0].to_string());
        assert!(view.hard_overlap);
        assert!(
            view.hint.contains("硬叠加"),
            "MIDI 摆放的显式淡不打开显式门：{}",
            view.hint
        );
    }

    #[test]
    fn overlap_candidate_ignores_midi_placement() {
        // 选中音频只与 MIDI 片段重叠：不报交叉淡化/硬叠加提示。
        let a = audio_entry("甲");
        let midi = midi_entry("MIDI");
        let a_p = placement(a.id, 0, 1920, false, Some(120));
        let midi_p = placement(midi.id, 960, 1920, false, None);
        let (project, ids) = project_with(vec![(a, a_p), (midi, midi_p)]);
        let view = region_fade_view(&project, &ids[0].to_string());
        assert!(view.available);
        assert!(!view.hard_overlap);
        assert!(view.hint.is_empty(), "与 MIDI 重叠不报提示：{}", view.hint);
    }

    #[test]
    fn partial_overlap_with_explicit_fade_still_reports_crossfade() {
        let a = audio_entry("甲");
        let b = audio_entry("乙");
        let a_p = placement(a.id, 0, 1920, false, Some(120));
        let b_p = placement(b.id, 960, 1920, false, None);
        let (project, ids) = project_with(vec![(a, a_p), (b, b_p)]);
        let view = region_fade_view(&project, &ids[0].to_string());
        assert!(!view.hard_overlap);
        assert!(
            view.hint.contains("自动交叉淡化已启用"),
            "部分重叠且显式门开：{}",
            view.hint
        );
    }

    #[test]
    fn gui_fade_edit_sites_report_containment_notices() {
        // GUI 调用点存在：步进/清除/菜单/拖柄四入口都接同一呈现函数，
        // 判定只定义一处（不得复制第二份包含式判定逻辑）。
        let host = include_str!("roll_editing.rs");
        assert_eq!(
            host.matches(concat!("pub fn clip_fade_containment", "_notices("))
                .count(),
            1,
            "包含式判定只定义一处"
        );
        assert_eq!(
            host.matches(concat!(
                "report_clip_fade_containment",
                "_notices(&ui, &port, &primary)"
            ))
            .count(),
            2,
            "检查器步进与清除入口须呈现硬切提示"
        );
        assert!(
            host.contains(concat!(
                "report_clip_fade_containment",
                "_notices(ui, port, &selected[0])"
            )),
            "菜单淡值入口须呈现硬切提示"
        );
        assert!(
            host.contains(concat!(
                "report_clip_fade_containment",
                "_notices(ui, port, clip_ulid)"
            )),
            "拖柄松手入口须呈现硬切提示"
        );
    }

    #[test]
    fn containment_msgids_exist_once_in_each_catalog() {
        const LANGS: [&str; 8] = [
            "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
        ];
        const MSGIDS: [&str; 4] = [
            "与「{}」重叠 {}–{} tick：自动交叉淡化已启用",
            "与「{}」重叠 {}–{} tick：当前为硬叠加（轨道上还没有显式 fade）",
            "无 XF：轨「{}」的「{}」{}..{} tick 整段落在「{}」内且先结束，不做自动交叉淡化（内层结束处硬切）；需要压外层请用 duck 包络/音量自动化",
            "{}（本轨共 {} 处包含式重叠）",
        ];
        for lang in LANGS {
            let path = format!(
                "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
                env!("CARGO_MANIFEST_DIR")
            );
            let catalog = std::fs::read_to_string(&path).expect("read catalog");
            for msgid in MSGIDS {
                let needle = format!("msgid \"{msgid}\"");
                assert_eq!(
                    catalog.matches(&needle).count(),
                    1,
                    "{lang} 词表里 `{msgid}` 必须恰好 1 条"
                );
            }
        }
        // 占位参数真按目标语言渲染（轨名在前、内层其次）。
        assert_eq!(
            crate::i18n::trf_in(
                crate::cli::Language::EnUs,
                MSGIDS[2],
                &[
                    "TrackA".to_owned(),
                    "Inner".to_owned(),
                    "960".to_owned(),
                    "1920".to_owned(),
                    "Outer".to_owned(),
                ],
            ),
            "No crossfade: on track “TrackA”, “Inner” (960..1920 ticks) lies entirely inside “Outer” and ends first, so no automatic crossfade is applied (hard cut where the inner clip ends); use a duck envelope or volume automation to pull the outer clip down"
        );
    }
}

/// Build atomic ops to insert `bars` empty bars at `at_tick`, shifting all downstream placements,
/// markers, sections, tempo/time-signature points (`> 0`), and cycle/punch markers by `+delta`.
#[must_use]
pub fn insert_bars_ops(
    project: &yeban_model::YebanProjectV1,
    at_tick: u64,
    bars: u64,
) -> Vec<yeban_model::ops::Op> {
    use yeban_model::ops::Op;
    if bars == 0 {
        return Vec::new();
    }
    let num = u64::from(project.time_signature.numerator.max(1));
    let den = u64::from(project.time_signature.denominator.max(1));
    let bar_ticks = ((num * 4 * yeban_model::PPQ) / den).max(1);
    let delta = bar_ticks.saturating_mul(bars);
    let mut ops = Vec::new();

    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if placement.start_tick >= at_tick {
                let new_start = placement.start_tick.saturating_add(delta);
                ops.push(Op::MoveClipPlacement {
                    track_id: track.id,
                    placement_id: placement.id,
                    old_start_tick: placement.start_tick,
                    new_start_tick: new_start,
                });
            }
        }
    }
    for marker in &project.markers {
        if marker.tick >= at_tick {
            let mut moved = marker.clone();
            moved.tick = moved.tick.saturating_add(delta);
            ops.push(Op::DeletePlaybackMarker {
                marker: marker.clone(),
            });
            ops.push(Op::AddPlaybackMarker { marker: moved });
        }
    }
    for section in project.sections.values() {
        if section.start_tick >= at_tick {
            let mut moved = section.clone();
            moved.start_tick = moved.start_tick.saturating_add(delta);
            moved.end_tick = moved.end_tick.saturating_add(delta);
            ops.push(Op::SetSection {
                section_id: section.id,
                old_section: Some(section.clone()),
                new_section: moved,
            });
        }
    }
    let old_transport = project.transport;
    let mut new_transport = old_transport;
    if let Some(s) = new_transport.cycle_start_tick
        && s >= at_tick
    {
        new_transport.cycle_start_tick = Some(s.saturating_add(delta));
    }
    if let Some(e) = new_transport.cycle_end_tick
        && e >= at_tick
    {
        new_transport.cycle_end_tick = Some(e.saturating_add(delta));
    }
    if new_transport != old_transport {
        ops.push(Op::SetTransportConfig {
            old_config: old_transport,
            new_config: new_transport,
        });
    }
    ops
}

#[cfg(test)]
mod t_fix_2020268_split_name_tests {
    //! T-FIX-2020268：反复切分不得递归拼接 `(Part 2)` 造成 O(N²) 名称膨胀。
    use super::{clip_split_ops_for, split_right_clip_name};
    use crate::undo::{UndoPort, UndoSession};
    use std::collections::BTreeMap;
    use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    fn project_with_clip(name: &str) -> (YebanProjectV1, String) {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "轨A".to_owned(),
            ..TrackV3::default()
        };
        let entry = ClipPoolEntry {
            id: EntityId::new(),
            name: name.to_owned(),
            content: ClipContent::Midi {
                notes: BTreeMap::new(),
            },
        };
        let placement = ClipPlacement {
            id: EntityId::new(),
            clip_id: entry.id,
            start_tick: 0,
            duration_ticks: 100_000_000,
            ..ClipPlacement::default()
        };
        let id = placement.id.to_string();
        project.clip_pool.insert(entry.id, entry);
        track.clips.insert(placement.id, placement);
        project.tracks.insert(track_id, track);
        (project, id)
    }

    #[test]
    fn split_name_strips_legacy_nested_suffix_and_counts_up() {
        assert_eq!(split_right_clip_name("Pulse16"), "Pulse16 (Part 2)");
        assert_eq!(
            split_right_clip_name("Pulse16 (Part 2)"),
            "Pulse16 (Part 3)"
        );
        assert_eq!(
            split_right_clip_name("Pulse16 (Part 2) (Part 2) (Part 2)"),
            "Pulse16 (Part 3)"
        );
    }

    #[test]
    fn repeated_200_splits_keep_clip_names_linear() {
        let (project, first_id) = project_with_clip("Pulse16");
        let session = UndoSession::open("split", "test", project, 1).expect("session");
        let port = UndoPort::new(session);
        let mut selected = first_id;
        for i in 0..200u64 {
            let split_tick = port
                .with_project(|project| {
                    project
                        .tracks
                        .values()
                        .flat_map(|t| t.clips.values())
                        .find_map(|placement| {
                            (placement.id.to_string() == selected).then(|| placement.start_tick + 1)
                        })
                })
                .expect("port")
                .expect("selected placement");
            let (ops, new_right) = port
                .with_project(|project| clip_split_ops_for(project, &selected, split_tick))
                .expect("port")
                .expect("split plan");
            port.commit_ops(1000 + i, "split clip", ops)
                .expect("commit");
            selected = new_right;
        }
        let names = port
            .with_project(|project| {
                project
                    .clip_pool
                    .values()
                    .map(|e| e.name.clone())
                    .collect::<Vec<_>>()
            })
            .expect("port");
        assert_eq!(names.len(), 201);
        assert!(names.iter().any(|n| n == "Pulse16 (Part 201)"));
        let max_len = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
        let total_len: usize = names.iter().map(|n| n.chars().count()).sum();
        assert!(
            max_len <= "Pulse16 (Part 201)".chars().count(),
            "max name length must stay bounded, got {max_len}"
        );
        assert!(
            total_len <= names.len() * ("Pulse16 (Part 201)".chars().count()),
            "total name length must be linear, got {total_len}"
        );
    }
}

#[cfg(test)]
mod wave_n_roll_tests {
    use super::*;
    use yeban_model::automation_clipboard::{AutomationPasteRefusal, AutomationPasteRefusalKind};
    use yeban_model::{
        AutomationTarget, ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind,
        EntityId, MidiNote, ParameterValue, TrackKind, TrackV3, YebanProjectV1,
    };

    #[test]
    fn velocity_from_grid_drag_moves_up_down_and_clamps() {
        assert_eq!(velocity_from_grid_drag(80, 100.0, 80.0), 100);
        assert_eq!(velocity_from_grid_drag(80, 100.0, 125.0), 55);
        assert_eq!(velocity_from_grid_drag(120, 100.0, 10.0), 127);
        assert_eq!(velocity_from_grid_drag(10, 100.0, 200.0), 1);
    }

    #[test]
    fn velocity_lane_drag_delta_depends_on_displacement_not_grabbed_bar() {
        // Selection [40, 70, 110]; grab the low bar (lane y 36) or the high
        // bar (lane y 16) and drag the same 10px down: identical delta and
        // identical selection result (T-FIX-2021400).
        let apply = |delta: i32| -> Vec<i32> {
            [40, 70, 110]
                .iter()
                .map(|vel| (vel + delta).clamp(0, 127))
                .collect()
        };
        let from_low = velocity_lane_drag_delta(36.0, 46.0).expect("finite");
        let from_high = velocity_lane_drag_delta(16.0, 26.0).expect("finite");
        assert_eq!(from_low, -45);
        assert_eq!(from_low, from_high);
        assert_eq!(apply(from_low), vec![0, 25, 65]);
        assert_eq!(apply(from_low), apply(from_high));
        // Extreme drags reach the selection limits from either grab bar.
        let up_low = velocity_lane_drag_delta(36.0, 36.0 - 170.0).expect("finite");
        let up_high = velocity_lane_drag_delta(16.0, 16.0 - 170.0).expect("finite");
        assert_eq!(apply(up_low), vec![127, 127, 127]);
        assert_eq!(apply(up_low), apply(up_high));
        let down_low = velocity_lane_drag_delta(36.0, 36.0 + 170.0).expect("finite");
        let down_high = velocity_lane_drag_delta(16.0, 16.0 + 170.0).expect("finite");
        assert_eq!(apply(down_low), vec![0, 0, 0]);
        assert_eq!(apply(down_low), apply(down_high));
    }

    #[test]
    fn velocity_lane_drag_small_displacement_does_not_jump() {
        // Grabbing below the bar top keeps the grab offset: no displacement
        // and a sub-pixel nudge both leave the velocity unchanged, for a
        // single note as well as the grabbed note of a selection.
        assert_eq!(velocity_from_lane_drag(40, 36.0, 36.0), 40);
        assert_eq!(velocity_from_lane_drag(110, 30.0, 30.0), 110);
        assert_eq!(velocity_from_lane_drag(110, 30.0, 29.9), 110);
        assert_eq!(velocity_from_lane_drag(40, 36.0, 36.1), 40);
    }

    #[test]
    fn velocity_zero_bars_keep_hit_area_and_drag_back_up() {
        // T-FIX-2021402: three notes dragged to velocity 0 must keep a
        // non-empty bar hit area at the lane bottom (single and multi
        // select), and dragging up from there must raise velocity again.
        // Before the fix the bar height was 0 and the hit test (plus the
        // velocity>0 gate in velocity_bar_at) made recovery impossible.
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let mut notes = std::collections::BTreeMap::new();
        let mut ids = Vec::new();
        for i in 0..3_u64 {
            let mut note = MidiNote::new(EntityId::new(), i * 480, 60, 480);
            note.velocity = 0;
            ids.push(note.id);
            notes.insert(note.id, note);
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "Test".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Synth".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        let placement = ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks: 1440,
            ..ClipPlacement::default()
        };
        track.clips.insert(placement.id, placement);
        project.tracks.insert(track_id, track);

        let view = ViewState::from_project(&project).expect("project view");
        assert_eq!(view.notes.len(), 3);
        let geometry = crate::bridge::VelocityLaneGeometry::roll_velocity_lane();
        // Minimum-height marker spans lane y 34..40; grab its middle.
        assert_eq!(
            geometry.bar_height(0.0),
            crate::bridge::VELOCITY_BAR_MIN_HEIGHT_PX
        );
        let grab_y = geometry.lane_height
            - crate::bridge::VELOCITY_LANE_BOTTOM_MARGIN_PX
            - crate::bridge::VELOCITY_BAR_MIN_HEIGHT_PX / 2.0;
        for (index, note) in view.notes.iter().enumerate() {
            assert_eq!(note.velocity, 0);
            let hit = view.velocity_bar_hit_test(
                0.0,
                2000.0,
                geometry.offset_x + note.x + geometry.bar_width / 2.0,
                grab_y,
                geometry,
            );
            assert_eq!(
                hit,
                Some(index),
                "zero-velocity bar {index} must be hittable"
            );
        }
        // The marker alone does not change the value; dragging up does.
        assert_eq!(velocity_from_lane_drag(0, grab_y, grab_y), 0);
        assert_eq!(velocity_from_lane_drag(0, grab_y, grab_y - 10.0), 45);
        let delta = velocity_lane_drag_delta(grab_y, grab_y - 10.0).expect("finite");
        let selected: Vec<String> = ids.iter().map(EntityId::to_canonical_string).collect();
        let delta = i16::try_from(delta).expect("drag delta fits i16");
        let ops = velocity_drag_ops_for(&project, &selected[0], &selected, delta);
        assert_eq!(ops.len(), 3, "multi-select drag from 0 raises every note");
        assert!(ops.iter().all(|op| matches!(
            op,
            yeban_model::ops::Op::ModifyNoteVelocity {
                old_vel: 0,
                new_vel: 45,
                ..
            }
        )));
        let single = velocity_drag_ops_for(&project, &selected[0], &selected[..1], delta);
        assert_eq!(single.len(), 1, "single-note drag from 0 raises that note");
    }

    #[test]
    fn velocity_drag_ops_apply_delta_to_all_selected_notes() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let mut n1 = MidiNote::new(EntityId::new(), 0, 60, 480);
        n1.velocity = 64;
        let id1 = n1.id;
        let mut n2 = MidiNote::new(EntityId::new(), 480, 64, 480);
        n2.velocity = 90;
        let id2 = n2.id;
        let mut notes = std::collections::BTreeMap::new();
        notes.insert(id1, n1);
        notes.insert(id2, n2);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "Test".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Synth".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        let p = ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks: 960,
            ..ClipPlacement::default()
        };
        track.clips.insert(p.id, p);
        project.tracks.insert(track_id, track);

        let selected = vec![id1.to_canonical_string(), id2.to_canonical_string()];
        let ops = velocity_drag_ops_for(&project, &selected[0], &selected, 15);
        assert_eq!(ops.len(), 2);
        assert!(ops.iter().any(|op| matches!(
            op,
            yeban_model::ops::Op::ModifyNoteVelocity { note_id, new_vel: 79, .. }
                if *note_id == id1
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            yeban_model::ops::Op::ModifyNoteVelocity { note_id, new_vel: 105, .. }
                if *note_id == id2
        )));
    }

    #[test]
    fn velocity_batch_drag_clamp_disclosure_counts_and_silence() {
        // T-FIX-2021401: multi-select velocity batch drag clamps per note;
        // the clamp must be disclosed loudly, never silently compress the
        // relative differences, and an unclamped drag must not false-report.
        let project_with = |velocities: &[u8]| {
            let mut project = YebanProjectV1::default();
            let track_id = EntityId::new();
            let clip_id = EntityId::new();
            let mut notes = std::collections::BTreeMap::new();
            let mut selected = Vec::new();
            for (index, velocity) in velocities.iter().enumerate() {
                let mut note = MidiNote::new(
                    EntityId::new(),
                    u64::try_from(index).unwrap_or(0) * 480,
                    60,
                    480,
                );
                note.velocity = *velocity;
                selected.push(note.id.to_canonical_string());
                notes.insert(note.id, note);
            }
            project.clip_pool.insert(
                clip_id,
                ClipPoolEntry {
                    id: clip_id,
                    name: "Test".to_owned(),
                    content: ClipContent::Midi { notes },
                },
            );
            let mut track = TrackV3 {
                id: track_id,
                name: "Synth".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            };
            let placement = ClipPlacement {
                id: EntityId::new(),
                clip_id,
                start_tick: 0,
                duration_ticks: 1920,
                ..ClipPlacement::default()
            };
            track.clips.insert(placement.id, placement);
            project.tracks.insert(track_id, track);
            (project, selected)
        };
        let outcome = |velocities: &[u8], delta: i16| {
            let (project, selected) = project_with(velocities);
            let (ops, clamps) = velocity_drag_outcome_for(&project, &selected[0], &selected, delta);
            let mut new_vels: Vec<u8> = ops
                .iter()
                .filter_map(|op| match op {
                    yeban_model::ops::Op::ModifyNoteVelocity { new_vel, .. } => Some(*new_vel),
                    _ => None,
                })
                .collect();
            new_vels.sort_unstable();
            (new_vels, clamps, velocity_clamp_disclosure(clamps))
        };

        // Partial top clamp: [40, 70, 110] + 45 -> [85, 115, 127], one note.
        let (vels, clamps, disclosure) = outcome(&[40, 70, 110], 45);
        assert_eq!(vels, vec![85, 115, 127]);
        assert_eq!(
            clamps,
            VelocityClampCounts {
                at_max: 1,
                at_min: 0
            }
        );
        let disclosure = disclosure.expect("partial top clamp must disclose");
        assert!(disclosure.contains('1'), "{disclosure}");
        assert!(disclosure.contains("127"), "{disclosure}");

        // Full top clamp: every note pinned at 127, all three counted.
        let (vels, clamps, disclosure) = outcome(&[40, 70, 110], 100);
        assert_eq!(vels, vec![127, 127, 127]);
        assert_eq!(clamps.at_max, 3);
        assert!(disclosure.expect("full top clamp").contains('3'));

        // Partial bottom clamp: [40, 70, 110] - 83 -> [0, 0, 27], two notes.
        let (vels, clamps, disclosure) = outcome(&[40, 70, 110], -83);
        assert_eq!(vels, vec![0, 0, 27]);
        assert_eq!(
            clamps,
            VelocityClampCounts {
                at_max: 0,
                at_min: 2
            }
        );
        let disclosure = disclosure.expect("partial bottom clamp must disclose");
        assert!(disclosure.contains('2'), "{disclosure}");
        assert!(disclosure.contains('0'), "{disclosure}");

        // Full bottom clamp: all zero, all three counted.
        let (vels, clamps, disclosure) = outcome(&[40, 70, 110], -200);
        assert_eq!(vels, vec![0, 0, 0]);
        assert_eq!(clamps.at_min, 3);
        assert!(disclosure.is_some());

        // A note already at the limit produces no op but still counts:
        // [127, 40] + 10 -> [127, 50] compresses the gap and must disclose.
        let (vels, clamps, disclosure) = outcome(&[127, 40], 10);
        assert_eq!(vels, vec![50]);
        assert_eq!(clamps.at_max, 1);
        assert!(disclosure.is_some());

        // Unclamped batch drag: no disclosure, no false report.
        let (vels, clamps, disclosure) = outcome(&[40, 70, 110], 10);
        assert_eq!(vels, vec![50, 80, 120]);
        assert_eq!(clamps, VelocityClampCounts::default());
        assert!(disclosure.is_none());
    }

    #[test]
    fn automation_refusal_text_uses_source_track_device_param_label() {
        let mut project = YebanProjectV1::default();
        let src_id = EntityId::new();
        let dst_id = EntityId::new();
        let src_track = TrackV3 {
            id: src_id,
            name: "Source".to_owned(),
            kind: TrackKind::Audio,
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "Filter".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![ParameterValue {
                    name: "cutoff_hz".to_owned(),
                    value: 1200.0,
                    unit: None,
                    param_id: None,
                }],
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            }],
            ..TrackV3::default()
        };
        let dst_track = TrackV3 {
            id: dst_id,
            name: "Dest".to_owned(),
            kind: TrackKind::Audio,
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "Gain".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![ParameterValue {
                    name: "input_gain_db".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                }],
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            }],
            ..TrackV3::default()
        };
        project.tracks.insert(src_id, src_track);
        project.tracks.insert(dst_id, dst_track);

        let refused = vec![AutomationPasteRefusal {
            target: AutomationTarget::DeviceParam {
                track_id: src_id,
                slot_index: 0,
                param_index: 0,
            },
            kind: AutomationPasteRefusalKind::CrossTrackUnsupported,
        }];
        let text = automation_refusal_text(&project, &dst_id, &refused);
        assert!(
            text.contains("cutoff_hz"),
            "refusal text must display source param label: {text}"
        );
        assert!(
            !text.contains("input_gain_db"),
            "refusal text must not display destination param label: {text}"
        );
    }
}

#[cfg(test)]
mod t_fix_2020545_multiselect_tests {
    use super::{
        frozen_track_names_for_moves, normalize_plan_for_selection, reconcile_clip_selection,
    };
    use yeban_model::{
        AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, TrackV3, YebanProjectV1,
    };

    fn project_with_clips() -> (YebanProjectV1, EntityId, Vec<EntityId>, Vec<EntityId>) {
        let mut project = YebanProjectV1::default();
        let mut track_ids = Vec::new();
        let mut placement_ids = Vec::new();
        for name in ["Bass", "Keys"] {
            let track_id = EntityId::new();
            let clip_id = EntityId::new();
            project.clip_pool.insert(
                clip_id,
                ClipPoolEntry {
                    id: clip_id,
                    name: name.to_owned(),
                    content: ClipContent::Audio {
                        asset: AssetHash::parse("b".repeat(64)).expect("asset hash"),
                        gain_db: 0.0,
                        stretch_ratio: 1.0,
                        pitch_shift_cents: 0.0,
                        reverse: false,
                        pan: 0.0,
                        send_db: -60.0,
                    },
                },
            );
            let placement_id = EntityId::new();
            let mut track = TrackV3 {
                id: track_id,
                name: name.to_owned(),
                ..TrackV3::default()
            };
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    duration_ticks: 960,
                    ..ClipPlacement::default()
                },
            );
            project.tracks.insert(track_id, track);
            track_ids.push(track_id);
            placement_ids.push(placement_id);
        }
        (project, track_ids[0], track_ids, placement_ids)
    }

    /// ISS-MY9V42IZ-921960：undo 删掉副本后选集对账——已删 id 剔除、
    /// 主选中失效落保留集首个、全删清空、全部存在不写回。
    #[test]
    fn clip_selection_reconciles_after_undo() {
        let (project, _, _, placements) = project_with_clips();
        let alive = placements[0].to_canonical_string();
        let deleted = EntityId::new().to_canonical_string();
        let selected = vec![deleted.clone(), alive.clone()];
        let (kept, primary) =
            reconcile_clip_selection(&project, &selected, &deleted).expect("必须对账");
        assert_eq!(kept, vec![alive.clone()]);
        assert_eq!(primary, alive);
        let (kept, primary) =
            reconcile_clip_selection(&project, std::slice::from_ref(&deleted), &deleted)
                .expect("必须对账");
        assert!(kept.is_empty());
        assert!(primary.is_empty());
        assert!(
            reconcile_clip_selection(&project, std::slice::from_ref(&alive), &alive).is_none(),
            "选集全部存在时不写回"
        );
    }

    /// ISS-MY9V0RML-B6A16B：混选冻结轨拖动必须能点名冻结轨。
    #[test]
    fn frozen_track_names_are_disclosed_for_mixed_drag() {
        let (mut project, _, tracks, placements) = project_with_clips();
        project
            .tracks
            .get_mut(&tracks[1])
            .expect("Keys track")
            .frozen = Some(true);
        let moves = vec![
            (tracks[0], tracks[0], placements[0], 0, 480),
            (tracks[1], tracks[1], placements[1], 0, 480),
        ];
        assert_eq!(
            frozen_track_names_for_moves(&project, &moves),
            vec!["Keys".to_owned()]
        );
        assert!(
            frozen_track_names_for_moves(&project, &moves[..1]).is_empty(),
            "未冻结轨拖动不报冻结"
        );
    }

    /// ISS-MY9V0QQ1-98BBC3：多选 Normalize 规划覆盖全部选中音频
    /// 片段，已删/MIDI 逐项点名而非静默忽略。
    #[test]
    fn normalize_plan_covers_whole_selection() {
        let (project, _, _, placements) = project_with_clips();
        let selected: Vec<String> = placements
            .iter()
            .map(|id| id.to_canonical_string())
            .chain([EntityId::new().to_canonical_string()])
            .collect();
        let (plan, failures) = normalize_plan_for_selection(&project, &selected);
        assert_eq!(plan.len(), 2, "两个选中音频片段都必须进规划");
        assert_eq!(failures.len(), 1, "已删片段必须点名");
        assert!(failures[0].contains("已不在工程里"));
    }

    /// T-FIX-2021134：undo/redo 选区快照对账——保留仍存在的两片、剔除已删/幽灵 id、
    /// 主选中失效落到保留集首个、全部失效返回 None。
    #[test]
    fn undo_selection_snapshot_filters_and_repairs_primary() {
        let (project, _, _, placements) = project_with_clips();
        let first = placements[0].to_canonical_string();
        let second = placements[1].to_canonical_string();
        let ghost = EntityId::new().to_canonical_string();
        let (kept, primary) = super::clip_selection_for_restore(
            &project,
            vec![first.clone(), ghost.clone(), second.clone()],
            ghost.as_str(),
        )
        .expect("保留两片");
        assert_eq!(kept, vec![first.clone(), second.clone()]);
        assert_eq!(primary, first);
        assert!(
            super::clip_selection_for_restore(&project, vec![ghost], "x").is_none(),
            "全部失效不得恢复幽灵选区"
        );
    }
}

#[cfg(test)]
mod current_audio_track_tests {
    use super::current_audio_track;
    use yeban_model::{EntityId, TrackKind, TrackV3, YebanProjectV1};

    fn project_with_midi_and_audio() -> (YebanProjectV1, EntityId, EntityId) {
        let mut project = YebanProjectV1::default();
        let midi_id = EntityId::new();
        let audio_id = EntityId::new();
        project.tracks.insert(
            midi_id,
            TrackV3 {
                id: midi_id,
                name: "Keys".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
        project.tracks.insert(
            audio_id,
            TrackV3 {
                id: audio_id,
                name: "Bass".to_owned(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            },
        );
        (project, midi_id, audio_id)
    }

    /// ISS-MY1M5VBL-36965F：显式选中 MIDI 轨时不得静默回退到另一条 Audio 轨。
    #[test]
    fn selected_midi_track_does_not_fallback_to_audio() {
        let (project, midi_id, _) = project_with_midi_and_audio();
        let selected = midi_id.to_canonical_string();
        assert!(current_audio_track(&project, Some(&selected)).is_none());
    }

    #[test]
    fn selected_audio_track_returns_exact_track() {
        let (project, _, audio_id) = project_with_midi_and_audio();
        let selected = audio_id.to_canonical_string();
        let found = current_audio_track(&project, Some(&selected)).expect("audio track");
        assert_eq!(found.id, audio_id);
    }

    #[test]
    fn empty_or_none_selection_falls_back_to_first_non_master_audio_track() {
        let (project, _, audio_id) = project_with_midi_and_audio();
        assert_eq!(
            current_audio_track(&project, None).map(|t| t.id),
            Some(audio_id)
        );
        assert_eq!(
            current_audio_track(&project, Some("")).map(|t| t.id),
            Some(audio_id)
        );
    }
}

#[cfg(test)]
mod t2021322_drag_reject_receipt_tests {
    /// T-FIX-2021322 / ISS-MYCDUEBQ-788F9A：拖拽拒绝原因（重叠冲突片段/
    /// 区间、冻结轨、越界）必须进可见回执。app.slint `receipt-line`
    /// 只渲染 `module-status-text`，`module-status` 从不渲染；此前
    /// `reject_clip_drag` 把原因只写后者，可见 toast 恒为泛化
    /// 「片段/整组未移动」。
    #[test]
    fn reject_reason_goes_to_visible_receipt_text() {
        let host = include_str!("roll_editing.rs");
        let start = host
            .find("fn reject_clip_drag(")
            .expect("reject_clip_drag 应在场");
        let body = &host[start..start + host[start..].find("\n}").unwrap()];
        assert!(
            body.contains("set_module_status_text(reason)"),
            "拒绝原因必须写进可见回执 module-status-text：{body}"
        );
        assert!(
            !body.contains("未移动"),
            "可见回执不得再是泛化「未移动」文案：{body}"
        );
        // 提交失败路径同样走 reject_clip_drag，不得再单独写泛化文案。
        assert!(
            !host.contains("set_module_status_text(crate::tr!(\"片段未移动\")"),
            "commit_ops 失败路径不得写泛化「片段未移动」"
        );
        // 前提锚点：receipt-line 渲染 module-status-text。
        let slint = include_str!("../../ui/app.slint");
        assert!(
            slint.contains("receipt-line: root.module-status-text"),
            "receipt-line 应渲染 module-status-text"
        );
    }
}

#[cfg(test)]
mod t20270102_clip_fade_drag_overshoot_tests {
    use super::{
        ClipFadeSide, clip_fade_clamp_disclosure, clip_fade_ops_for_many, clip_fade_ticks_for_drag,
    };
    use yeban_model::project::{
        ClipContent, ClipPlacement, ClipPoolEntry, TrackV3, YebanProjectV1,
    };
    use yeban_model::{AssetHash, EntityId};

    fn project_with_audio_fade(
        duration_ticks: u64,
        fade_in: Option<u64>,
    ) -> (YebanProjectV1, String) {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "音频".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::of_bytes(b"fade-drag-fixture"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        let placement = ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks,
            fade_in_ticks: fade_in,
            ..ClipPlacement::default()
        };
        let ulid = placement.id.to_canonical_string();
        let mut track = TrackV3 {
            id: track_id,
            name: "人声".to_owned(),
            ..TrackV3::default()
        };
        track.clips.insert(placement.id, placement);
        project.tracks.insert(track_id, track);
        (project, ulid)
    }

    /// ISS-MYBNTJH0-5654AA：拖超片段时值必须钳位到片段全长并响亮披露实际值，
    /// 不得静默把 fade_in_ticks 写成整段长。
    #[test]
    fn drag_overshoot_clamps_to_clip_duration_and_is_disclosed() {
        let (project, ulid) = project_with_audio_fade(4320, Some(24));
        let outcome = clip_fade_ticks_for_drag(&project, &ulid, ClipFadeSide::In, 10_000.0, 1)
            .expect("finite drag must resolve");
        assert_eq!(outcome.cap_ticks, 4320);
        assert_eq!(outcome.ticks, Some(4320));
        assert!(outcome.requested_ticks > 4320, "overshoot must be recorded");
        let notice = clip_fade_clamp_disclosure(ClipFadeSide::In, outcome)
            .expect("overshoot must produce disclosure");
        assert!(
            notice.contains("4320"),
            "disclosure must name clamp value: {notice}"
        );
        assert!(
            notice.contains(&outcome.requested_ticks.to_string()),
            "disclosure must name request: {notice}"
        );
        let ops = clip_fade_ops_for_many(
            &project,
            std::slice::from_ref(&ulid),
            ClipFadeSide::In,
            outcome.ticks,
        )
        .expect("clamped value must build ops");
        assert!(matches!(
            ops.as_slice(),
            [yeban_model::ops::Op::SetClipPlacementFade {
                new_fade_in_ticks: Some(4320),
                ..
            }]
        ));
    }

    #[test]
    fn in_range_drag_stays_silent_and_opposite_fade_reduces_cap() {
        let (project, ulid) = project_with_audio_fade(4320, Some(24));
        let in_range = clip_fade_ticks_for_drag(&project, &ulid, ClipFadeSide::In, 100.0, 1)
            .expect("in-range drag");
        assert_eq!(in_range.ticks, Some(124));
        assert!(clip_fade_clamp_disclosure(ClipFadeSide::In, in_range).is_none());

        let (project, ulid) = {
            let mut pair = project_with_audio_fade(4320, Some(1000));
            pair.0
                .tracks
                .values_mut()
                .flat_map(|track| track.clips.values_mut())
                .for_each(|placement| placement.fade_out_ticks = Some(3000));
            (pair.0, pair.1)
        };
        let capped = clip_fade_ticks_for_drag(&project, &ulid, ClipFadeSide::In, 5000.0, 1)
            .expect("overshoot");
        assert_eq!(capped.cap_ticks, 1320);
        assert_eq!(capped.ticks, Some(1320));
        let notice = clip_fade_clamp_disclosure(ClipFadeSide::In, capped).expect("disclosure");
        assert!(notice.contains("1320"), "{notice}");
    }

    /// 手柄可访问标签必须绑定到真实持久化的 fade ticks，不得再写死 24 tick。
    #[test]
    fn fade_handle_labels_bind_to_persisted_ticks() {
        let slint = include_str!("../../ui/arrangement.slint");
        assert!(
            slint.contains("accessible-label: @tr(\"淡入置为 {} tick\", blk.fade-in-ticks);"),
            "fade-in handle label must bind to blk.fade-in-ticks"
        );
        assert!(
            slint.contains("accessible-label: @tr(\"淡出置为 {} tick\", blk.fade-out-ticks);"),
            "fade-out handle label must bind to blk.fade-out-ticks"
        );
        assert!(!slint.contains("淡入置为 24 tick"));
        assert!(!slint.contains("淡出置为 24 tick"));
        for (locale, catalog) in [
            (
                "de-DE",
                include_str!("../../translations/de-DE/LC_MESSAGES/yeban-app.po"),
            ),
            (
                "en-US",
                include_str!("../../translations/en-US/LC_MESSAGES/yeban-app.po"),
            ),
            (
                "es-ES",
                include_str!("../../translations/es-ES/LC_MESSAGES/yeban-app.po"),
            ),
            (
                "fr-FR",
                include_str!("../../translations/fr-FR/LC_MESSAGES/yeban-app.po"),
            ),
            (
                "ja-JP",
                include_str!("../../translations/ja-JP/LC_MESSAGES/yeban-app.po"),
            ),
            (
                "ko-KR",
                include_str!("../../translations/ko-KR/LC_MESSAGES/yeban-app.po"),
            ),
            (
                "pt-BR",
                include_str!("../../translations/pt-BR/LC_MESSAGES/yeban-app.po"),
            ),
            (
                "ru-RU",
                include_str!("../../translations/ru-RU/LC_MESSAGES/yeban-app.po"),
            ),
        ] {
            for msgid in [
                "msgid \"淡入置为 {} tick\"",
                "msgid \"淡出置为 {} tick\"",
                "msgid \"{}已钳位至 {} tick（片段可用上限 {} tick，请求 {} tick）\"",
            ] {
                assert!(catalog.contains(msgid), "{locale} catalog missing {msgid}");
            }
        }
    }
}
