//! Session 发射、轨道几何/分组、自动化泳道、自动保存与混音/音频面板接线。

#[allow(unused_imports)]
use super::*;

/// ⭐ 任务单 `#283`：把 **Session View 的场景按钮**接到引擎的量化启动上。
pub fn wire_scene_launch(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
) {
    let weak = slint::ComponentHandle::as_weak(ui);
    let engine_for_handoff = Rc::clone(&engine);
    let view_for_handoff = Rc::clone(&view);
    ui.on_scene_launch(move |scene_index| {
        let ui = upgrade_ui!(weak);
        let Ok(index) = usize::try_from(scene_index) else {
            set_scene_launch_status(&ui, "场景下标非法：没有启动任何场景");
            return;
        };
        let request = {
            let view = view.borrow();
            let Some(scene) = view.scenes.get(index) else {
                set_scene_launch_status(&ui, "这个场景已经不在当前工程里（投影之后被删？）");
                return;
            };
            SceneLaunchRequest {
                scene_id: scene.id.parse().ok(),
                tempo_bpm: scene.tempo.unwrap_or(view.bpm),
                quantization: view.launch_quantization,
                time_signature: yeban_model::TimeSignature {
                    numerator: view.time_signature_numerator,
                    denominator: view.time_signature_denominator,
                },
            }
        };
        let (disposition, name, was_stopped) = {
            let mut engine = engine.borrow_mut();
            let was_stopped = !engine.transport().state.is_running();
            let disposition = engine.queue_scene_launch(request);
            let name = view
                .borrow()
                .scenes
                .get(index)
                .map(|scene| scene.name.clone());
            (disposition, name, was_stopped)
        };
        if !disposition.is_delivered() {
            let reason = match disposition {
                crate::engine_host::SceneLaunchDisposition::EventQueueFull => {
                    "事件环满：这次启动没有送到引擎（再按一次）"
                }
                crate::engine_host::SceneLaunchDisposition::NoEngine => {
                    "引擎没起来：这次启动没有送到引擎"
                }
                _ => "启动没有送到引擎",
            };
            set_scene_launch_status(&ui, reason);
            return;
        }
        let Some(name) = name else {
            return;
        };
        {
            let mut view = view.borrow_mut();
            let id = view.scenes[index].id.clone();
            view.current_scene = Some(CurrentScene {
                index,
                id,
                name: name.clone(),
            });
            apply_current_scene(&ui, view.current_scene.as_ref());
        }
        if was_stopped {
            set_scene_launch_status(&ui, &format!("已开始：{name}（到量化点起播）"));
        } else {
            set_scene_launch_status(&ui, &format!("已排队：{name}"));
        }
    });
    ui.on_back_to_arrangement({
        let weak = slint::ComponentHandle::as_weak(ui);
        let engine = engine_for_handoff;
        let view = view_for_handoff;
        move || {
            let ui = upgrade_ui!(weak);
            let (is_running, position_ticks, quantization, time_signature) = {
                let engine = engine.borrow();
                let reading = engine.transport();
                let view = view.borrow();
                (
                    reading.state.is_running(),
                    reading.position_ticks,
                    view.launch_quantization,
                    yeban_model::TimeSignature {
                        numerator: view.time_signature_numerator,
                        denominator: view.time_signature_denominator,
                    },
                )
            };
            let at_tick = if is_running {
                yeban_engine::transport::next_launch_quantization_tick(
                    position_ticks,
                    quantization,
                    time_signature,
                )
            } else {
                position_ticks
            };
            {
                let mut engine = engine.borrow_mut();
                engine.send_transport_nonblocking(&[
                    yeban_engine::ring::TransportCommand::HandoffToTimeline { at_tick },
                ]);
            }
            ui.set_arrangement_view(true);
        }
    });
}

/// [`wire_scene_launch`] 的状态行（**如实**报告"送到没有"）。
pub(super) fn set_scene_launch_status(ui: &MainWindow, text: &str) {
    ui.set_scene_launch_status(text.into());
}

/// ⭐ **逐格片段激发**的宿主回调（Session 矩阵格 → `EngineHost::queue_clip_launch`）。
pub fn wire_clip_launch(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
) {
    let weak = slint::ComponentHandle::as_weak(ui);
    ui.on_clip_launch(move |track_index, scene_index| {
        let ui = upgrade_ui!(weak);
        let (Ok(track_index), Ok(scene_index)) =
            (usize::try_from(track_index), usize::try_from(scene_index))
        else {
            set_clip_launch_status(&ui, "格子下标非法：没有激发任何片段");
            return;
        };
        let slot = view
            .borrow()
            .session_slot_at(track_index, scene_index)
            .cloned();
        let Some(slot) = slot else {
            set_clip_launch_status(&ui, "这个格子已经不在当前工程里（投影之后被删？）");
            return;
        };
        if !slot.occupied {
            set_clip_launch_status(
                &ui,
                &format!(
                    "空槽位：{} · 场景 {} 没有片段，没有激发",
                    slot.track_id, slot.scene_id
                ),
            );
            return;
        }
        let (Some(track_id), Some(placement_id)) = (
            slot.track_id.parse::<EntityId>().ok(),
            slot.placement_id
                .as_deref()
                .and_then(|id| id.parse::<EntityId>().ok()),
        ) else {
            set_clip_launch_status(&ui, "格子身份解析失败：没有激发任何片段");
            return;
        };
        let (quantization, time_signature) = {
            let view = view.borrow();
            (
                view.launch_quantization,
                yeban_model::TimeSignature {
                    numerator: view.time_signature_numerator,
                    denominator: view.time_signature_denominator,
                },
            )
        };
        let disposition = engine.borrow_mut().queue_clip_launch(
            track_id,
            placement_id,
            quantization,
            time_signature,
        );
        if !disposition.is_delivered() {
            let reason = match disposition {
                crate::engine_host::ClipLaunchDisposition::EventQueueFull => {
                    "事件环满：这次激发没有送到引擎（再按一次）"
                }
                crate::engine_host::ClipLaunchDisposition::NoEngine => {
                    "引擎没起来：这次激发没有送到引擎"
                }
                crate::engine_host::ClipLaunchDisposition::NoBranch => {
                    "引擎的第二分支还没挂上：这次激发没有送到引擎"
                }
                crate::engine_host::ClipLaunchDisposition::Busy => {
                    "引擎正在盲听或激发另一格：这次激发没有送出"
                }
                crate::engine_host::ClipLaunchDisposition::EmptySpan => {
                    "这个片段时值为零：没有可激发的播放区间"
                }
                crate::engine_host::ClipLaunchDisposition::SlotNotFound => {
                    "格子的片段已经不在工程里：没有激发"
                }
                crate::engine_host::ClipLaunchDisposition::ProjectionError => {
                    "片段投影失败：这次激发没有送到引擎"
                }
                _ => "激发没有送到引擎",
            };
            set_clip_launch_status(&ui, reason);
            return;
        }
        let label = slot.label.clone();
        ui.set_session_selected_track_index(i32::try_from(track_index).unwrap_or(-1));
        ui.set_session_selected_scene_index(i32::try_from(scene_index).unwrap_or(-1));
        set_clip_launch_status(&ui, &format!("已排队：{label}（到量化点触发）"));
    });
}

/// 逐格激发的状态行（唯一写者：本文件的 `wire_clip_launch` / 心跳收尾）。
pub(super) fn set_clip_launch_status(ui: &MainWindow, text: &str) {
    ui.set_session_clip_launch_status(text.into());
}

/// 从“已排队：名字”/“已开始：名字（…）”里取出场景名，供“已生效”回执复用。
pub(super) fn scene_launch_name_from_status(status: &str) -> String {
    status
        .split_once('：')
        .map(|(_, rest)| rest.split('（').next().unwrap_or(rest).trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("场景")
        .to_owned()
}

/// **行几何**（`ADR-0004` S0/S1）的全部注入数组 —— [`apply_view`] 的**子集**，
pub fn apply_row_geometry(ui: &MainWindow, view: &ViewState) {
    write_val_col_if_changed(
        ui.get_track_ys(),
        &view.tracks,
        |track| track.y,
        |model| ui.set_track_ys(model),
    );
    write_val_col_if_changed(
        ui.get_track_heights(),
        &view.tracks,
        |track| track.height,
        |model| ui.set_track_heights(model),
    );
    ui.set_arrangement_sheet_height(view.track_sheet_height().max(0.0));
    write_val_col_if_changed(
        ui.get_automation_lane_band_ys(),
        &view.automation_lanes,
        |lane| lane.band_y,
        |model| ui.set_automation_lane_band_ys(model),
    );
    write_val_col_if_changed(
        ui.get_automation_lane_band_heights(),
        &view.automation_lanes,
        |lane| lane.band_height,
        |model| ui.set_automation_lane_band_heights(model),
    );
    write_str_col_if_changed(
        ui.get_automation_path_commands(),
        &view.automation_lanes,
        |lane| lane.path_commands.as_str(),
        |model| ui.set_automation_path_commands(model),
    );
}

/// 轨道高度的**会话/视图态**读入口（`ADR-0004` S1 / Q4-A）—— **唯一**的一处
#[must_use]
pub fn track_height_layout(ui: &MainWindow) -> TrackHeightLayout {
    TrackHeightLayout::from_view_state(
        &read_strings(&ui.get_track_height_override_ids()),
        &read_lengths(&ui.get_track_height_override_pxs()),
        ui.get_track_height_percent(),
    )
}

/// 把一份布局写回窗口的三个属性（**唯一**的写点）。
pub(super) fn write_track_height_layout(ui: &MainWindow, layout: &TrackHeightLayout) {
    let ids: Vec<String> = layout.overrides().keys().cloned().collect();
    #[allow(clippy::cast_precision_loss)] // ≤ u32：Slint 的 `length` 就是 f32
    let pxs: Vec<f32> = layout.overrides().values().map(|px| *px as f32).collect();
    ui.set_track_height_override_ids(strings(&ids));
    ui.set_track_height_override_pxs(lengths(&pxs));
    ui.set_track_height_percent(i32::try_from(layout.percent()).unwrap_or(i32::MAX));
}

/// 设置一条轨道的**每轨基准高**（整数逻辑像素）—— S1 唯一的"设高度"入口。
pub fn set_track_height_override(ui: &MainWindow, track_id: &str, px: u32) -> bool {
    let mut layout = track_height_layout(ui);
    if !layout.set_track_px(track_id, px) {
        return false;
    }
    write_track_height_layout(ui, &layout);
    true
}

/// 设置**全局高度缩放级**（百分比，100 = 不缩放）—— S1 的第二个旋钮。
pub fn set_track_height_percent(ui: &MainWindow, percent: u32) -> bool {
    let mut layout = track_height_layout(ui);
    if !layout.set_percent(percent) {
        return false;
    }
    write_track_height_layout(ui, &layout);
    ui.set_zoom_v_fraction(zoom_v_fraction(percent));
    let _ = crate::settings::update(|settings| {
        settings.track_height_percent = i32::try_from(percent).ok();
    });
    true
}

/// 时间轴当前的横向缩放（`ticks_per_pixel`）—— 窗口属性的**唯一读点**。
#[must_use]
pub fn roll_ticks_per_pixel(ui: &MainWindow) -> u64 {
    let raw = ui.get_roll_ticks_per_pixel();
    match u64::try_from(raw) {
        Ok(value) if value > 0 => crate::bridge::clamp_ticks_per_pixel(value),
        _ => crate::bridge::DEFAULT_TICKS_PER_PIXEL,
    }
}

/// 滑块值域的动态上限（适配档 `ticks_per_pixel`）——窗口属性的读点；
/// 未刷新过（非正）时回退到绝对上界，与旧值域一致。
#[must_use]
pub(super) fn zoom_h_max_ticks_per_pixel(ui: &MainWindow) -> u64 {
    match u64::try_from(ui.get_zoom_h_max_ticks_per_pixel()) {
        Ok(value) if value > 0 => crate::bridge::clamp_ticks_per_pixel(value),
        _ => crate::bridge::MAX_TICKS_PER_PIXEL,
    }
}

/// 刷新滑块值域：记下当前适配档上限，并按新值域重算拇指位置（单定义；
/// 投影、步进、滑块三路共用，内容/窗宽变化后拇指不撒谎）。
pub(super) fn refresh_zoom_h_domain(ui: &MainWindow, max_ticks_per_pixel: u64) {
    let max = crate::bridge::clamp_ticks_per_pixel(max_ticks_per_pixel);
    if let Ok(value) = i32::try_from(max)
        && ui.get_zoom_h_max_ticks_per_pixel() != value
    {
        ui.set_zoom_h_max_ticks_per_pixel(value);
    }
    ui.set_zoom_h_fraction(zoom_h_fraction(roll_ticks_per_pixel(ui), max));
}

/// 写时间轴横向缩放（整数 tick / 逻辑像素）—— 唯一的写点。
pub fn set_roll_ticks_per_pixel(ui: &MainWindow, ticks_per_pixel: u64) -> bool {
    let clamped = crate::bridge::clamp_ticks_per_pixel(ticks_per_pixel);
    let value = ok_or_return!(i32::try_from(clamped), false);
    if ui.get_roll_ticks_per_pixel() == value {
        return false;
    }
    ui.set_roll_ticks_per_pixel(value);
    ui.set_zoom_h_fraction(zoom_h_fraction(clamped, zoom_h_max_ticks_per_pixel(ui)));
    crate::settings::save_roll_ticks_per_pixel_async(value);
    true
}

/// **窗口的视图态 → 一份投影**（唯一的"从窗口造投影"入口）。
pub fn project_with_view_state(
    project: &yeban_model::YebanProjectV1,
    ui: &MainWindow,
) -> Result<ViewState, crate::bridge::BridgeError> {
    let selected = selected_track_id(ui);
    ViewState::from_project_with_zoom_cursor_layout_and_selection(
        project,
        roll_ticks_per_pixel(ui),
        playhead_tick(ui),
        &track_height_layout(ui),
        selected.as_deref(),
        &automation_folded_element_ids(ui),
    )
}

/// 工程编辑后刷新心跳持有的投影副本。
pub fn refresh_view_after_project_change(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    view: &mut ViewState,
) -> bool {
    let selected = selected_track_id(ui);
    match view.refresh_heartbeat_domains_in_place(
        project,
        roll_ticks_per_pixel(ui),
        playhead_tick(ui),
        &track_height_layout(ui),
        selected.as_deref(),
        &automation_folded_element_ids(ui),
    ) {
        Ok(_) => true,
        Err(error) => {
            eprintln!("[yeban-app] 工程编辑后刷新心跳投影失败: {error}");
            false
        }
    }
}

/// 走带位置（窗口属性 `playhead-ticks`）—— 自动化"当前值"的求值 tick。
#[must_use]
pub(super) fn playhead_tick(ui: &MainWindow) -> u64 {
    u64::try_from(ui.get_playhead_ticks()).unwrap_or(0)
}

/// 「移出当前文件夹」要撤的父文件夹：**根轨（`folder_id == None`）与「工程里没有这条轨」**
/// 都返回 `None`，调用方据此走同一条可见拒绝出口，⛔ 不得静默无操作（裁决 4839 残留）。
#[must_use]
pub(super) fn folder_move_out_parent(
    track_folder: Option<Option<Option<EntityId>>>,
) -> Option<EntityId> {
    track_folder.flatten().flatten()
}

/// 「移入上方文件夹轨」的落点判定（纯函数，可判据）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FolderMoveInTarget {
    /// 上方最近的文件夹轨（含空文件夹）：移入它。
    Folder(EntityId),
    /// 已经在上方最近的文件夹里：调用方必须**可见回执**，⛔ 不得静默无操作。
    AlreadyInNearest,
    /// 上方没有文件夹轨（或工程里没有这条轨）：可见拒绝。
    NoFolderAbove,
}

/// 上方最近的文件夹轨：按显示序向上找第一条文件夹轨，**空文件夹也算**
/// （[`crate::bridge::is_folder_track`] 口径）。旧实现只认「已有子轨」的
/// 候选，嵌套的空内层文件夹会被跳过、子轨改投外层祖先；随后再次点击又因
/// 「已在该文件夹」静默 return（ISS-MYCEWDGS-D9CF3A）。两种无落点情形都
/// 在这里显式分开，调用方各走一条可见出口。
#[must_use]
pub(super) fn folder_move_in_target(
    project: &yeban_model::YebanProjectV1,
    track_id: EntityId,
) -> FolderMoveInTarget {
    let Some(track) = project.tracks.get(&track_id) else {
        return FolderMoveInTarget::NoFolderAbove;
    };
    let order = project.display_track_ids();
    let Some(position) = order.iter().position(|id| *id == track_id) else {
        return FolderMoveInTarget::NoFolderAbove;
    };
    let nearest = order[..position].iter().rev().copied().find(|candidate| {
        project
            .tracks
            .get(candidate)
            .is_some_and(|candidate_track| {
                let has_children = project
                    .tracks
                    .values()
                    .any(|item| item.folder_id == Some(*candidate));
                crate::bridge::is_folder_track(candidate_track, has_children)
            })
    });
    match nearest {
        None => FolderMoveInTarget::NoFolderAbove,
        Some(parent_id) if track.folder_id == Some(parent_id) => {
            FolderMoveInTarget::AlreadyInNearest
        }
        Some(parent_id) => FolderMoveInTarget::Folder(parent_id),
    }
}

/// ⭐ 任务单 `#192`：窗口上的**选中轨原文**（编辑器视图态）—— 唯一的读点。
#[must_use]
pub(super) fn selected_track_id(ui: &MainWindow) -> Option<String> {
    let id = ui.get_selected_track_id();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

/// T-FIX-1481：轨道头键盘动作的**目标轨下标**（0-based）。
pub(super) fn keyboard_track_index(ui: &MainWindow) -> Option<usize> {
    let track_ids = read_strings(&ui.get_track_ids());
    if track_ids.is_empty() {
        return None;
    }
    let focused = ui.get_arrangement_focused_track_header();
    if let Ok(index) = usize::try_from(focused)
        && index < track_ids.len()
    {
        return Some(index);
    }
    selected_track_id(ui)
        .and_then(|id| track_ids.iter().position(|track| track == &id))
        .or(Some(0))
}

/// ⭐ `[UI-NOTE-001]` 卷帘作用域：选中的剪辑**摆放身份** → 片段池条目身份。
#[must_use]
pub(super) fn roll_scope<'a>(ui: &MainWindow, view: &'a ViewState) -> Option<&'a str> {
    view.clip_scope_for_placement(ui.get_selected_clip_ulid().as_str())
}

/// ⭐ 任务单 `#192`：面板服务的那条轨 —— 宿主侧**唯一**的解析点。
pub(super) fn display_track<'a>(
    ui: &MainWindow,
    project: &'a yeban_model::YebanProjectV1,
) -> Option<&'a yeban_model::project::TrackV3> {
    let selected = selected_track_id(ui);
    crate::bridge::display_track(project, selected.as_deref())
}

/// 拖拽手势的**像素换算**（纯函数，可判据）：把"从按下点开始的指针纵向位移"换算成这一轨的
#[must_use]
pub fn dragged_track_base_px(start_px: u32, delta_px: f32, percent: u32) -> u32 {
    #[allow(clippy::cast_precision_loss)] // ≤ u32：Slint 的 `length` 与它同为 f32
    let start = start_px as f32;
    let scaled = if percent == 0 {
        delta_px
    } else {
        #[allow(clippy::cast_precision_loss)]
        let percent = percent as f32;
        delta_px * 100.0 / percent
    };
    let target = (start + scaled).round();
    if !target.is_finite() {
        return start_px.max(1);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = target.max(1.0) as u32;
    px.max(1)
}

/// 轨道高度撞到的**极值界**（拖拽撞界与批量 V−/V+ 共用同一披露口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackHeightBound {
    /// 有效行高下界 [`crate::bridge::MIN_TRACK_HEIGHT_PX`]。
    Min,
    /// 有效行高上界 [`crate::bridge::MAX_TRACK_HEIGHT_PX`]。
    Max,
}

/// 一次拖拽的目标基准高经全局百分比缩放后是否越过有效行高界（纯函数，可判据）：
/// 越界即投影里被 [`crate::bridge::effective_track_height_px`] 钳制，
/// 调用方必须响亮披露，不得静默（ISS-MYCOHOCE-E5AAA9）。
#[must_use]
pub fn track_height_drag_bound(base_px: u32, percent: u32) -> Option<TrackHeightBound> {
    // percent 为 0 与拖拽换算同口径：按未缩放（100）判定，不误报撞下界。
    let percent = if percent == 0 { 100 } else { percent };
    let scaled = base_px.saturating_mul(percent) / 100;
    if scaled < crate::bridge::MIN_TRACK_HEIGHT_PX {
        Some(TrackHeightBound::Min)
    } else if scaled > crate::bridge::MAX_TRACK_HEIGHT_PX {
        Some(TrackHeightBound::Max)
    } else {
        None
    }
}

/// 行高极值的**唯一披露出口**：轨道头拖拽撞界与批量 V−/V+ 到极值共用同一
/// toast 与 module-receipt 路径和措辞（T-FIX-2020267 的极值反馈对称延伸到拖拽）。
pub fn disclose_track_height_bound(ui: &MainWindow, bound: TrackHeightBound) {
    let msg = match bound {
        TrackHeightBound::Max => crate::tr!("纵向已放到最大档位，再放大无效"),
        TrackHeightBound::Min => crate::tr!("纵向已缩到最小档位，再缩小无效"),
    };
    report_notice(ui, &msg, false);
}

/// 第 `index` 条轨道的**身份**（[`crate::bridge::TrackView::id`]，26 字符 `EntityId` 文本）。
pub(super) fn track_id_at(ui: &MainWindow, index: i32) -> Option<String> {
    let index = usize::try_from(index).ok()?;
    let id = ui.get_track_ids().row_data(index)?;
    (!id.is_empty()).then(|| id.to_string())
}

/// 行高视图态变了之后的**轻量几何重投影**（跳过音符/片段/设备/SVG/文件系统，120Hz 拖拽与纵向缩放零卡顿）。
pub(super) fn apply_row_geometry_fast(
    ui: &MainWindow,
    geom: &crate::bridge::RowGeometryProjection,
) {
    write_slice_if_changed(ui.get_track_ys(), &geom.track_ys, |model| {
        ui.set_track_ys(model)
    });
    write_slice_if_changed(ui.get_track_heights(), &geom.track_heights, |model| {
        ui.set_track_heights(model)
    });
    ui.set_arrangement_sheet_height(geom.track_sheet_height.max(0.0));
    write_slice_if_changed(
        ui.get_automation_lane_band_ys(),
        &geom.automation_lane_band_ys,
        |model| ui.set_automation_lane_band_ys(model),
    );
    write_slice_if_changed(
        ui.get_automation_lane_band_heights(),
        &geom.automation_lane_band_heights,
        |model| ui.set_automation_lane_band_heights(model),
    );
    write_strings_if_changed(
        ui.get_automation_path_commands(),
        &geom.automation_path_commands,
        |model| ui.set_automation_path_commands(model),
    );
}

/// 行高视图态变了之后的**重投影**（**唯一**一处，拖拽的每一次 move 与 `Escape` 的收尾都用它）。
pub(super) fn reproject_track_heights(ui: &MainWindow, port: &UndoPort) {
    let tpp = roll_ticks_per_pixel(ui);
    let cursor = playhead_tick(ui);
    let layout = track_height_layout(ui);
    let folded = automation_folded_element_ids(ui);
    let projected = some_or_return!(port.with_project(|project| {
        crate::bridge::project_row_geometry(project, tpp, cursor, &layout, &folded)
    }));
    match projected {
        Ok(geom) => apply_row_geometry_fast(ui, &geom),
        Err(error) => {
            eprintln!("[yeban-app] 轨道高度重投影失败: {error}");
        }
    }
}

/// **轨道高度拖拽手势的宿主侧接线**（`ADR-0004` S1 的纵向入口，唯一实现）。
pub fn wire_track_height_drag(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let drag_pending: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let drag_timer: Rc<RefCell<Option<slint::Timer>>> = Rc::new(RefCell::new(None));
    // 本手势已披露过的极值界：撞界只提示一次，离开界后再次撞界才再提示，
    // 避免逐 move 刷 toast（ISS-MYCOHOCE-E5AAA9）。
    let drag_bound_disclosed: Rc<Cell<Option<TrackHeightBound>>> = Rc::new(Cell::new(None));
    {
        let weak = weak.clone();
        let disclosed = Rc::clone(&drag_bound_disclosed);
        ui.on_track_height_grab(move |index, pointer_y| {
            let ui = upgrade_ui!(weak);
            disclosed.set(None);
            begin_track_height_drag(&ui, index, pointer_y);
        });
    }
    {
        let weak = weak.clone();
        let port = Rc::clone(port);
        let drag_pending = Rc::clone(&drag_pending);
        let drag_timer = Rc::clone(&drag_timer);
        let disclosed = Rc::clone(&drag_bound_disclosed);
        ui.on_track_height_drag(move |index, pointer_y| {
            let ui = upgrade_ui!(weak);
            let Some((track_id, px)) = track_height_drag_target_px(&ui, index, pointer_y) else {
                return;
            };
            // 撞界披露在写覆盖之前判定：目标高未变（已在极值外继续拖）时
            // 写覆盖会早退，披露不能被它吞掉。
            let percent = u32::try_from(ui.get_track_height_percent()).unwrap_or(0);
            match track_height_drag_bound(px, percent) {
                Some(bound) if disclosed.get() != Some(bound) => {
                    disclosed.set(Some(bound));
                    disclose_track_height_bound(&ui, bound);
                }
                Some(_) => {}
                None => disclosed.set(None),
            }
            if !set_track_height_override(&ui, &track_id, px) {
                return;
            }
            drag_pending.set(true);
            if drag_timer.borrow().is_some() {
                return;
            }
            let timer = slint::Timer::default();
            let w = weak.clone();
            let p = Rc::clone(&port);
            let pending = Rc::clone(&drag_pending);
            let slot = Rc::clone(&drag_timer);
            timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(16),
                move || {
                    *slot.borrow_mut() = None;
                    if pending.replace(false)
                        && let Some(ui) = w.upgrade()
                    {
                        reproject_track_heights(&ui, &p);
                    }
                },
            );
            *drag_timer.borrow_mut() = Some(timer);
        });
    }
    {
        let weak = weak.clone();
        let port = Rc::clone(port);
        let disclosed = Rc::clone(&drag_bound_disclosed);
        ui.on_track_height_release(move |_index| {
            let ui = upgrade_ui!(weak);
            disclosed.set(None);
            *drag_timer.borrow_mut() = None;
            if drag_pending.replace(false) {
                reproject_track_heights(&ui, &port);
            }
            end_track_height_drag(&ui, false);
        });
    }
}

/// 开始一次拖拽：记下这一拖的**行身份 / 起点基准高 / 起点指针 y**。
pub(super) fn begin_track_height_drag(ui: &MainWindow, index: i32, pointer_y: f32) {
    let track_id = some_or_return!(track_id_at(ui, index));
    let start_px = track_height_layout(ui).base_px(&track_id);
    ui.set_track_height_drag_track(track_id.into());
    ui.set_track_height_drag_start_px(i32::try_from(start_px).unwrap_or(i32::MAX));
    ui.set_track_height_drag_start_y(pointer_y);
    ui.set_track_height_drag_active(true);
}

/// 一次 move 的目标基准像素（`None` = 这个 move 不属于当前手势 ⇒ 调用方什么都不做）。
pub(super) fn track_height_drag_target_px(
    ui: &MainWindow,
    index: i32,
    pointer_y: f32,
) -> Option<(String, u32)> {
    if !ui.get_track_height_drag_active() {
        return None;
    }
    let track_id = ui.get_track_height_drag_track().to_string();
    if track_id_at(ui, index).as_deref() != Some(track_id.as_str()) {
        return None;
    }
    let delta_px = ui.get_track_height_drag_start_y() - pointer_y;
    let start_px = u32::try_from(ui.get_track_height_drag_start_px()).unwrap_or(0);
    let percent = u32::try_from(ui.get_track_height_percent()).unwrap_or(0);
    Some((track_id, dragged_track_base_px(start_px, delta_px, percent)))
}

/// **一次拖拽手势的收尾**（松手 / 指针离开窗口 / `Escape` 三条路径的唯一落点）。
pub fn end_track_height_drag(ui: &MainWindow, revert: bool) -> bool {
    if !ui.get_track_height_drag_active() {
        return false;
    }
    let track_id = ui.get_track_height_drag_track().to_string();
    let start_px = u32::try_from(ui.get_track_height_drag_start_px()).unwrap_or(0);
    ui.set_track_height_drag_active(false);
    ui.set_track_height_drag_track("".into());
    ui.set_track_height_drag_start_px(0);
    ui.set_track_height_drag_start_y(0.0);
    if revert && start_px > 0 && !track_id.is_empty() {
        set_track_height_override(ui, &track_id, start_px);
    }
    true
}

/// `Escape`（`Action::Cancel`）在**有手势在手**时的收尾：取消这一拖（写回起点高度）并重投影。
pub(super) fn cancel_track_height_drag(ui: &MainWindow, port: Option<&Rc<UndoPort>>) -> bool {
    if !end_track_height_drag(ui, true) {
        return false;
    }
    if let Some(port) = port {
        reproject_track_heights(ui, port);
    }
    true
}

/// `Window.size()` 是外框；根组件宽比它小一圈（LivePort / 系统装饰，本机实测 16px）。
pub(super) const WINDOW_ROOT_INSET_PX: f32 = 16.0;

/// 把一个像素长度收敛成**有限且非负**的值。
pub(super) fn sanitize_px(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// 内容宽与视口宽（都先收敛成有限非负）⇒ 允许的最大横向偏移。
pub(super) fn max_scroll_px(content_px: f32, viewport_px: f32) -> f32 {
    (sanitize_px(content_px) - sanitize_px(viewport_px)).max(0.0)
}

/// 横向滚动目标的**唯一夹紧口径**：下界 0、上界 `content − viewport`。
pub(super) fn clamp_hscroll_target(target: f32, content_px: f32, viewport_px: f32) -> f32 {
    let max = max_scroll_px(content_px, viewport_px);
    if target.is_nan() {
        0.0
    } else {
        target.clamp(0.0, max)
    }
}

/// 横向滚动用的时间轴视口宽。
pub(super) fn arrangement_scroll_viewport_px(ui: &MainWindow) -> f32 {
    let reported = ui.get_arrangement_timeline_px();
    if reported.is_finite() && reported > 0.0 {
        return reported;
    }
    let window_width = slint::ComponentHandle::window(ui).size().width as f32;
    let headers = sanitize_px(ui.get_track_headers_width());
    sanitize_px(window_width - headers - 5.0 - WINDOW_ROOT_INSET_PX)
}

/// 用**给定的**横向偏移重投影（全量重投影入口）。
///
/// ⚠ 这里必须是 [`ProjectionDirtyDomains::ALL`]，不能挑子集：本入口服务于「任意一次提交
/// 之后重投影」，而提交可能增删轨道与器件（鼓机生成就是 `Op::AddTrack` + 片段）。曾经只
/// 传 `TIMELINE_AUTOMATION | SESSION_CLIPS`，导致鼓机生成后编曲区仍 0 轨、混音台缺新条，
/// 数据里却已有新轨（ISS-MXJDVLQS-6FD30E）。视图本身已经是全量重建，省下的域更新远小于
/// 视图构造的成本，挑子集只会让界面与数据分叉。
pub(super) fn reproject_with_scroll(ui: &MainWindow, port: &UndoPort, next: f32) {
    let view = some_or_return!(
        port.with_project(|project| project_with_view_state(project, ui).ok())
            .flatten()
    );
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    apply_view_domains(ui, &view, width, next.max(0.0), ProjectionDirtyDomains::ALL);
    // 波形分析批次结束 / 工程重投影后刷新已打开的波形编辑器（有则刷新，
    // 无则空操作），保证面板峰值与片段编辑结果不会停留在旧快照。
    let _ = port.with_project(|project| {
        super::waveform_editor::refresh_active_waveform_editor(ui, project);
    });
}

/// 「现在重投影一次」的唯一入口（波形峰值缓存就绪后由心跳调用）。
pub fn reproject_now(ui: &MainWindow, port: &Rc<UndoPort>) {
    super::roll_editing::remember_active_undo_port(port);
    reproject_with_scroll(ui, port, ui.get_roll_scroll_x());
}

/// 波形峰值缓存的**驱动泵**（ADR-0076 B1 第二步）。
pub fn pump_waveform_analysis(ui: &MainWindow, port: &Rc<UndoPort>) {
    pump_waveform_analysis_budgeted(ui, port, std::time::Instant::now());
}

/// 预算版波形泵（T-FIX-2015992）：`tick_started` 是本心跳跳开始时刻。
/// 波形批结束后的重投影是全量视图重建（`reproject_now`），单步可达 120ms；
/// 本跳已超心跳预算（4ms）时推迟到下一跳（`REPROJECT_PENDING` 留痕，不丢工作）。
pub fn pump_waveform_analysis_budgeted(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    tick_started: std::time::Instant,
) {
    thread_local! {
        static SETTLED_REV: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
        /// 有一批波形刚结束、重投影尚未执行（推迟留痕，下一跳重试）。
        static REPROJECT_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// 本次待重投影由语言切换触发（日志口径与波形批次区分，T-FIX-2016199）。
        static LANGUAGE_REPROJECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if LANGUAGE_REPROJECT_PENDING.swap(false, std::sync::atomic::Ordering::SeqCst) {
        REPROJECT_PENDING.with(|pending| pending.set(true));
        LANGUAGE_REPROJECT.with(|flag| flag.set(true));
    }
    if crate::waveform_cache::take_finished() {
        REPROJECT_PENDING.with(|pending| pending.set(true));
    }
    if REPROJECT_PENDING.with(|pending| pending.get()) {
        if crate::ui_timing::heartbeat_heavy_step_over_budget(tick_started) {
            // 本跳已超预算：重投影推迟到下一跳，不清 pending、不丢工作。
        } else {
            REPROJECT_PENDING.with(|pending| pending.set(false));
            SETTLED_REV.with(|cell| *cell.borrow_mut() = None);
            let reason = if LANGUAGE_REPROJECT.with(|flag| flag.replace(false)) {
                "语言切换"
            } else {
                "波形分析：一批结束"
            };
            eprintln!("[yeban-app] {reason} ⇒ 重投影一次");
            let _scope = crate::ui_timing::TimingScope::new("heartbeat-waveform-reproject");
            reproject_now(ui, port);
        }
    }
    if !crate::waveform_cache::is_idle() {
        return;
    }
    let rev = port.revision_key();
    if let Some(ref key) = rev
        && SETTLED_REV.with(|cell| cell.borrow().as_deref() == Some(key.as_str()))
    {
        return;
    }
    thread_local! {
        static LAST_UNSETTLED_SCAN: std::cell::RefCell<Option<(Option<String>, std::time::Instant)>> =
            const { std::cell::RefCell::new(None) };
    }
    let now = std::time::Instant::now();
    let throttled = LAST_UNSETTLED_SCAN.with(|cell| {
        if let Some((ref last_rev, last_at)) = *cell.borrow() {
            *last_rev == rev && now.duration_since(last_at) < std::time::Duration::from_millis(250)
        } else {
            false
        }
    });
    if throttled {
        return;
    }
    LAST_UNSETTLED_SCAN.with(|cell| *cell.borrow_mut() = Some((rev.clone(), now)));
    let needed = some_or_return!(port.with_project(audio_asset_hashes));
    let mut jobs = Vec::new();
    let mut all_settled = true;
    for hash in needed {
        if crate::waveform_cache::is_cached(&hash) || crate::waveform_cache::is_failed(&hash) {
            continue;
        }
        all_settled = false;
        let parsed = ok_or_continue!(yeban_model::AssetHash::parse(hash.clone()));
        if let Some(bytes) = port.asset_bytes_shared(&parsed) {
            jobs.push((hash, bytes));
        }
    }
    if !jobs.is_empty() {
        eprintln!(
            "[yeban-app] 波形分析：起一批 {} 条（资产字节来自会话池）",
            jobs.len()
        );
        crate::waveform_cache::spawn_batch_shared(jobs);
    } else if all_settled {
        SETTLED_REV.with(|cell| *cell.borrow_mut() = rev);
    }
}

/// 工程里被**音频片段**引用的资产哈希（去重、升序）。
pub(super) fn audio_asset_hashes(project: &yeban_model::YebanProjectV1) -> Vec<String> {
    let mut hashes: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                && let yeban_model::ClipContent::Audio { asset, .. } = &entry.content
            {
                hashes.insert(asset.to_string());
            }
        }
    }
    hashes.into_iter().collect()
}

/// 把编曲视图的缩放控件接到宿主（2026-11-07 ①：可见控件路）。
pub fn wire_zoom_controls(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_zoom_h_step, weak, port, move |zoom_in| {
        let ui = upgrade_ui!(weak);
        zoom_horizontal_step(&ui, Some(&port), zoom_in, None);
    });
    let weak = ui.as_weak();
    on_ui!(ui, on_zoom_v_step, weak, port, move |zoom_in| {
        let ui = upgrade_ui!(weak);
        zoom_vertical_step(&ui, Some(port.as_ref()), zoom_in, None);
    });
    let weak = ui.as_weak();
    let zoom_h_pending: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let zoom_h_pending_scroll: Rc<Cell<f32>> = Rc::new(Cell::new(0.0));
    let zoom_h_timer: Rc<RefCell<Option<slint::Timer>>> = Rc::new(RefCell::new(None));
    on_ui!(ui, on_zoom_h_slider, weak, port, move |fraction| {
        let ui = upgrade_ui!(weak);
        let max_tpp = zoom_horizontal_max_ticks_per_pixel(&ui, Some(port.as_ref()));
        let old_tpp = roll_ticks_per_pixel(&ui);
        let target = zoom_h_ticks_per_pixel(fraction, max_tpp);
        let changed = set_roll_ticks_per_pixel(&ui, target);
        // 值域/拇指按实际落点刷新：拖到端点或舍入未变时拇指也不停在假位置。
        refresh_zoom_h_domain(&ui, max_tpp);
        if !changed {
            return;
        }
        // T-FIX-2019795 F4：滑块与步进同走播放头锚定（单定义复用），
        // 不再只保持像素偏移让播放头漂出屏幕。
        let anchored_scroll = zoom_scroll_anchored_at_playhead(
            playhead_tick(&ui),
            ui.get_roll_scroll_x(),
            old_tpp,
            target,
            zoom_anchor_viewport_px(&ui),
        );
        ui.set_roll_scroll_x(anchored_scroll);
        zoom_h_pending_scroll.set(anchored_scroll);
        zoom_h_pending.set(true);
        if zoom_h_timer.borrow().is_some() {
            return;
        }
        let timer = slint::Timer::default();
        let w = weak.clone();
        let p = Rc::clone(&port);
        let pending = Rc::clone(&zoom_h_pending);
        let pending_scroll = Rc::clone(&zoom_h_pending_scroll);
        let slot = Rc::clone(&zoom_h_timer);
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(16),
            move || {
                *slot.borrow_mut() = None;
                if pending.replace(false)
                    && let Some(ui) = w.upgrade()
                {
                    reproject_with_scroll(&ui, &p, pending_scroll.get());
                }
            },
        );
        *zoom_h_timer.borrow_mut() = Some(timer);
    });
    let weak = ui.as_weak();
    let zoom_v_pending: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let zoom_v_timer: Rc<RefCell<Option<slint::Timer>>> = Rc::new(RefCell::new(None));
    on_ui!(ui, on_zoom_v_slider, weak, port, move |fraction| {
        let ui = upgrade_ui!(weak);
        if !set_track_height_percent(&ui, zoom_v_percent(fraction)) {
            return;
        }
        zoom_v_pending.set(true);
        if zoom_v_timer.borrow().is_some() {
            return;
        }
        let timer = slint::Timer::default();
        let w = weak.clone();
        let p = Rc::clone(&port);
        let pending = Rc::clone(&zoom_v_pending);
        let slot = Rc::clone(&zoom_v_timer);
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(16),
            move || {
                *slot.borrow_mut() = None;
                if pending.replace(false)
                    && let Some(ui) = w.upgrade()
                {
                    reproject_track_heights(&ui, &p);
                }
            },
        );
        *zoom_v_timer.borrow_mut() = Some(timer);
    });
    let weak = ui.as_weak();
    on_ui!(ui, on_roll_zoom_step, weak, port, move |axis, zoom_in| {
        let ui = upgrade_ui!(weak);
        if axis == 0 {
            zoom_horizontal_step(&ui, Some(&port), zoom_in, None);
            return;
        }
        step_roll_y_zoom(&ui, zoom_in);
    });
    let weak = ui.as_weak();
    on_ui!(ui, on_roll_zoom_reset, weak, port, move || {
        let ui = upgrade_ui!(weak);
        ui.set_roll_y_zoom(1.0);
        if set_roll_ticks_per_pixel(&ui, crate::bridge::DEFAULT_TICKS_PER_PIXEL) {
            reproject_with_scroll(&ui, &port, ui.get_roll_scroll_x());
        }
    });
}

/// 把一轨沿显示顺序移动 `direction` 格并提交（移轨三路的**唯一**提交点）。
pub(super) fn commit_move_track_by_id(
    ui: &MainWindow,
    port: &UndoPort,
    track_id: &str,
    direction: i32,
) -> bool {
    let ids = read_strings(&ui.get_track_ids());
    let position = some_or_return!(ids.iter().position(|id| id.as_str() == track_id), false);
    let target = position as i32 + direction;
    if target < 0 || target as usize >= ids.len() {
        return false;
    }
    let id = ok_or_return!(track_id.parse::<yeban_model::EntityId>(), false);
    let op = yeban_model::Op::MoveTrack {
        track_id: id,
        old_index: position,
        new_index: target as usize,
    };
    if port.commit_ops(now_ms(), "move track", vec![op]).is_err() {
        report_rejected(ui, "移动轨道");
        return false;
    }
    refresh_undo_window(ui, port, true);
    true
}

/// 重排拖动的阈值（逻辑像素）：指针越过它才进入重排拖（与剪辑拖拽的 4px 同款口径，
pub(super) const TRACK_REORDER_DRAG_THRESHOLD_PX: f32 = 4.0;

/// 把轨道头重排手势接到宿主（2026-11-07 ②：手势路）。
pub fn wire_track_reorder(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_track_reorder_grab, weak, move |index, pointer_y| {
        let ui = upgrade_ui!(weak);
        let track_id = some_or_return!(track_id_at(&ui, index));
        ui.set_track_reorder_active(true);
        ui.set_track_reorder_index(index);
        ui.set_track_reorder_track(track_id.into());
        ui.set_track_reorder_start_y(pointer_y);
        ui.set_track_reorder_preview_index(-1);
        ui.set_track_reorder_preview_y(0.0);
    });
    let weak = ui.as_weak();
    on_ui!(ui, on_track_reorder_drag, weak, move |index, pointer_y| {
        let ui = upgrade_ui!(weak);
        if !ui.get_track_reorder_active() || ui.get_track_reorder_index() != index {
            return;
        }
        if (pointer_y - ui.get_track_reorder_start_y()).abs() < TRACK_REORDER_DRAG_THRESHOLD_PX {
            ui.set_track_reorder_preview_index(-1);
            return;
        }
        use slint::Model as _;
        let tops: Vec<f32> = ui.get_track_ys().iter().collect();
        let heights: Vec<f32> = ui.get_track_heights().iter().collect();
        let insertion = reorder_insertion_index(&tops, &heights, pointer_y);
        ui.set_track_reorder_preview_index(i32::try_from(insertion).unwrap_or(i32::MAX));
        let line_y = if insertion < tops.len() {
            tops[insertion]
        } else {
            tops.last().copied().unwrap_or(0.0) + heights.last().copied().unwrap_or(0.0)
        };
        ui.set_track_reorder_preview_y(line_y);
    });
    let weak = ui.as_weak();
    on_ui!(ui, on_track_reorder_release, weak, port, move |index| {
        let ui = upgrade_ui!(weak);
        if !ui.get_track_reorder_active() || ui.get_track_reorder_index() != index {
            return;
        }
        let preview = ui.get_track_reorder_preview_index();
        let track_id = ui.get_track_reorder_track().to_string();
        ui.set_track_reorder_active(false);
        ui.set_track_reorder_preview_index(-1);
        if preview < 0 {
            return;
        }
        let insertion = preview as usize;
        let ids = read_strings(&ui.get_track_ids());
        let position = some_or_return!(ids.iter().position(|id| id.as_str() == track_id));
        if insertion == position || insertion == position + 1 {
            return;
        }
        let new_index = if insertion > position {
            insertion - 1
        } else {
            insertion
        };
        let id = ok_or_return!(track_id.parse::<yeban_model::EntityId>());
        let op = yeban_model::Op::MoveTrack {
            track_id: id,
            old_index: position,
            new_index,
        };
        if port.commit_ops(now_ms(), "move track", vec![op]).is_err() {
            report_rejected(&ui, "移动轨道");
            return;
        }
        refresh_undo_window(&ui, &port, true);
    });
    let weak = ui.as_weak();
    on_ui!(
        ui,
        on_track_reorder_step,
        weak,
        port,
        move |index, direction| {
            let ui = upgrade_ui!(weak);
            let track_id = some_or_return!(track_id_at(&ui, index));
            commit_move_track_by_id(&ui, &port, &track_id, direction);
        }
    );
}

/// `Escape`（`Action::Cancel`）在**有重排手势在手**时的收尾：丢弃草稿（⛔ 不提交）。
pub fn cancel_track_reorder(ui: &MainWindow) -> bool {
    if !ui.get_track_reorder_active() {
        return false;
    }
    ui.set_track_reorder_active(false);
    ui.set_track_reorder_preview_index(-1);
    true
}

/// T-FIX-2016823：横向滚动首帧的提交方式（纯判定，可判据）。
///
/// 缓存命中 ⇒ 同步提交（连续滚动的既有快路径，窗口模型随手更新）；
/// 缓存未命中 ⇒ 先只写 `roll-scroll-x` 让首帧把既有窗口平移出去
/// （编曲片段/标尺的 x 都绑 `scroll-x`，且窗口两侧各有一视口宽的
/// overscan，小步滚动不露空），全量投影 + 窗口重发布延迟一帧合并提交。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollCommit {
    Immediate,
    DeferredFirstFrame,
}

pub(super) fn scroll_commit(cache_hit: bool) -> ScrollCommit {
    if cache_hit {
        ScrollCommit::Immediate
    } else {
        ScrollCommit::DeferredFirstFrame
    }
}

fn arrangement_hscroll_target(ui: &MainWindow, target_px: f32) -> f32 {
    let content_px = ui.get_arrangement_content_px();
    let viewport = arrangement_scroll_viewport_px(ui);
    clamp_hscroll_target(target_px, content_px, viewport)
}

/// T-FIX-2016823：滚动投影缓存的命中判定（纯函数，可判据）。
/// 修订键（保存代际 + 头节点）、窗口宽、横向缩放任一变化即未命中——
/// 这正是冷首帧的来源：打开工程 / 编辑 / 保存 / 缩放 / 改窗宽后的
/// 第一次横滚此前要在滚轮回调里同步付清全量 `project_with_view_state`。
pub(super) fn scroll_cache_matches(
    cached_key: &Option<String>,
    cached_width: f32,
    cached_zoom: f32,
    key: &Option<String>,
    width: f32,
    zoom: f32,
) -> bool {
    cached_key == key
        && (cached_width - width).abs() < 0.5
        && (cached_zoom - zoom).abs() < f32::EPSILON
}

struct CachedScrollProjection {
    window: slint::Weak<MainWindow>,
    key: Option<String>,
    width: f32,
    zoom: f32,
    view: Rc<ViewState>,
}

thread_local! {
    /// T-FIX-2016823：滚轮与横向滚动条**共用**一份滚动投影缓存。
    /// 此前两条接线各持一份，任一入口的第一次横滚都是冷的
    /// （4.8k 片段工程实测首帧 125–236ms、纵滚对照 24ms：
    /// 纵滚只写 Slint 本地 `scroll-y`，不进 Rust 投影）。
    /// 以窗口弱引用区分窗口，避免跨窗口串缓存。
    static SCROLL_PROJECTION_CACHE: RefCell<Option<CachedScrollProjection>> =
        const { RefCell::new(None) };
    static SCROLL_DEFER_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static SCROLL_DEFER_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// Seed the shared scroll projection cache right after project open so the
/// first horizontal/vertical scroll on a large (118-track) project never
/// triggers a synchronous full `ViewState` rebuild.
pub(super) fn seed_scroll_projection_cache(
    ui: &MainWindow,
    key: Option<String>,
    width: f32,
    zoom: f32,
    view: Rc<ViewState>,
) {
    SCROLL_PROJECTION_CACHE.with(|cache| {
        *cache.borrow_mut() = Some(CachedScrollProjection {
            window: ui.as_weak(),
            key,
            width,
            zoom,
            view,
        });
    });
}

fn cached_scroll_projection(
    ui: &MainWindow,
    key: &Option<String>,
    width: f32,
    zoom: f32,
) -> Option<Rc<ViewState>> {
    SCROLL_PROJECTION_CACHE.with(|cache| {
        let borrow = cache.borrow();
        let cached = borrow.as_ref()?;
        // T-FIX-2020386：upgrade() 返回新的 MainWindow 包装句柄，比较包装器
        // 栈地址永远不等，导致缓存恒未命中；应比较两者指向的 Slint Window。
        let same_window = cached.window.upgrade().is_some_and(|window| {
            std::ptr::eq(
                slint::ComponentHandle::window(&window),
                slint::ComponentHandle::window(ui),
            )
        });
        if same_window
            && scroll_cache_matches(&cached.key, cached.width, cached.zoom, key, width, zoom)
        {
            Some(Rc::clone(&cached.view))
        } else {
            None
        }
    })
}

/// 同步提交一次横向滚动：取（或建）缓存投影并重发布滚动窗口。
fn commit_arrangement_scroll(ui: &MainWindow, port: &UndoPort, next: f32) {
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let zoom = ui.get_roll_ticks_per_pixel() as f32;
    let key = port.revision_key();
    let view = match cached_scroll_projection(ui, &key, width, zoom) {
        Some(view) => view,
        None => {
            let fresh = some_or_return!(
                port.with_project(|project| project_with_view_state(project, ui).ok())
                    .flatten()
            );
            let view = Rc::new(fresh);
            SCROLL_PROJECTION_CACHE.with(|cache| {
                *cache.borrow_mut() = Some(CachedScrollProjection {
                    window: ui.as_weak(),
                    key,
                    width,
                    zoom,
                    view: Rc::clone(&view),
                });
            });
            view
        }
    };
    apply_scroll_view(ui, &view, width, next.max(0.0));
}

/// 纵向滚动只更新片段窗口（跳过标尺与钢琴卷帘重算，避免 T-FIX-2017683 拖慢纵向滚动）。
fn commit_arrangement_scroll_y(ui: &MainWindow, port: &UndoPort) {
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let zoom = ui.get_roll_ticks_per_pixel() as f32;
    let key = port.revision_key();
    let view = match cached_scroll_projection(ui, &key, width, zoom) {
        Some(view) => view,
        None => {
            let fresh = some_or_return!(
                port.with_project(|project| project_with_view_state(project, ui).ok())
                    .flatten()
            );
            let view = Rc::new(fresh);
            SCROLL_PROJECTION_CACHE.with(|cache| {
                *cache.borrow_mut() = Some(CachedScrollProjection {
                    window: ui.as_weak(),
                    key,
                    width,
                    zoom,
                    view: Rc::clone(&view),
                });
            });
            view
        }
    };
    super::aether_help::publish_timeline_blocks_window(ui, &view, width, ui.get_roll_scroll_x());
}

/// 把编曲视图的横向滚动接到宿主（滚轮与滚动条共用）。
///
/// T-FIX-2016823：缓存未命中时不在输入回调里同步全量投影——
/// 先写 `roll-scroll-x`（首帧平移既有窗口），16ms 后合并提交
/// 全量投影 + 窗口重发布（与缩放滑杆的延迟重投影同一口径）；
/// 延迟期间的后续滚动只推进 `roll-scroll-x`，提交时读最新值，
/// 不丢步。缓存命中仍同步提交，连续滚动行为不变。
pub(super) fn scroll_arrangement_fast(ui: &MainWindow, port: &Rc<UndoPort>, next: f32) {
    if !port.has_project() {
        return;
    }
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let zoom = ui.get_roll_ticks_per_pixel() as f32;
    let key = port.revision_key();
    let cache_hit = cached_scroll_projection(ui, &key, width, zoom).is_some();
    match scroll_commit(cache_hit) {
        ScrollCommit::Immediate => commit_arrangement_scroll(ui, port, next),
        ScrollCommit::DeferredFirstFrame => {
            ui.set_roll_scroll_x(next.max(0.0));
            if SCROLL_DEFER_PENDING.with(Cell::get) {
                return;
            }
            SCROLL_DEFER_PENDING.with(|pending| pending.set(true));
            let timer = slint::Timer::default();
            let weak = ui.as_weak();
            let port = Rc::clone(port);
            timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(16),
                move || {
                    SCROLL_DEFER_PENDING.with(|pending| pending.set(false));
                    SCROLL_DEFER_TIMER.with(|slot| *slot.borrow_mut() = None);
                    if let Some(ui) = weak.upgrade() {
                        let _scope =
                            crate::ui_timing::TimingScope::new("arrangement-scroll-deferred");
                        commit_arrangement_scroll(&ui, &port, ui.get_roll_scroll_x());
                    }
                },
            );
            SCROLL_DEFER_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
        }
    }
}

/// 编曲视图滚轮接线（水平滚动走缓存投影快路径，Option/Alt 走缩放）。
pub fn wire_arrangement_wheel(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    ui.on_arrangement_wheel({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |delta_x, delta_y, shift, alt, anchor_px, anchor_row_y, scroll_y| {
            let _input_latency = crate::ui_latency::InputResponseGuard::start("arrangement-wheel");
            let ui = upgrade_ui!(weak);
            if shift && alt {
                let delta = if delta_y != 0.0 { delta_y } else { delta_x };
                zoom_horizontal_step(&ui, Some(&port), delta > 0.0, Some(anchor_px));
            } else if alt {
                let delta = if delta_y != 0.0 { delta_y } else { delta_x };
                zoom_vertical_step(
                    &ui,
                    Some(port.as_ref()),
                    delta > 0.0,
                    Some((anchor_row_y, scroll_y)),
                );
            } else {
                let horiz_delta = if shift && delta_y != 0.0 {
                    delta_y
                } else {
                    delta_x
                };
                if horiz_delta != 0.0 {
                    let next = advance_scroll(ui.get_roll_scroll_x(), -horiz_delta);
                    scroll_arrangement_fast(&ui, &port, next);
                }
            }
        }
    });
}

/// 纵向滚动重发布接线（T-FIX-2017683）：片段窗口纵向裁剪后，新露出的
/// 行靠这里补块。位移小于视口高 1/4 时已发布窗口的上下余量（各 1/2
/// 视口高）仍覆盖可见区，跳过；否则 16ms 合并后按当前横向偏移重发布。
pub fn wire_arrangement_scroll_y(ui: &MainWindow, port: &Rc<UndoPort>) {
    thread_local! {
        static LAST_COMMITTED_Y: Cell<Option<f32>> = const { Cell::new(None) };
        static SCROLL_Y_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
        static SCROLL_Y_PENDING: Cell<bool> = const { Cell::new(false) };
    }
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_arrangement_scroll_y_changed(move |scroll_y| {
        let ui = upgrade_ui!(weak);
        if !port.has_project() {
            return;
        }
        let viewport_height = ui.get_arrangement_lanes_viewport_height();
        let covered = LAST_COMMITTED_Y.with(Cell::get).is_some_and(|last| {
            viewport_height.is_finite()
                && viewport_height > 0.0
                && (scroll_y - last).abs() < viewport_height * 0.25
        });
        if covered || SCROLL_Y_PENDING.with(Cell::get) {
            return;
        }
        SCROLL_Y_PENDING.with(|pending| pending.set(true));
        let timer = slint::Timer::default();
        let weak = ui.as_weak();
        let port = Rc::clone(&port);
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(16),
            move || {
                SCROLL_Y_PENDING.with(|pending| pending.set(false));
                SCROLL_Y_TIMER.with(|slot| *slot.borrow_mut() = None);
                if let Some(ui) = weak.upgrade() {
                    LAST_COMMITTED_Y.with(|last| last.set(Some(ui.get_arrangement_scroll_y())));
                    commit_arrangement_scroll_y(&ui, &port);
                }
            },
        );
        SCROLL_Y_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
    });
}

/// 把编曲视图底部的横向滚动条接到宿主（2026-11-07 ③：按钮路）。
pub fn wire_arrangement_hscroll(ui: &MainWindow, port: &Rc<UndoPort>) {
    thread_local! {
        static DRAG_PENDING: RefCell<HScrollDragCoalescer> =
            const { RefCell::new(HScrollDragCoalescer { pending: None }) };
        static DRAG_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    }
    let weak = ui.as_weak();
    ui.on_arrangement_scroll_to({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |target_px| {
            let ui = upgrade_ui!(weak);
            let next = arrangement_hscroll_target(&ui, target_px);
            scroll_arrangement_fast(&ui, &port, next);
        }
    });
    ui.on_arrangement_hscroll_drag_to({
        let weak = ui.as_weak();
        let port = Rc::clone(port);
        move |target_px| {
            let ui = upgrade_ui!(weak);
            let next = arrangement_hscroll_target(&ui, target_px);
            if !DRAG_PENDING.with(|pending| pending.borrow_mut().push(next)) {
                return;
            }
            let timer = slint::Timer::default();
            let weak_timer = ui.as_weak();
            let port = Rc::clone(&port);
            timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(16),
                move || {
                    DRAG_TIMER.with(|slot| *slot.borrow_mut() = None);
                    let Some(next) = DRAG_PENDING.with(|pending| pending.borrow_mut().take())
                    else {
                        return;
                    };
                    if let Some(ui) = weak_timer.upgrade() {
                        let _scope = crate::ui_timing::TimingScope::new("arrangement-hscroll-drag");
                        scroll_arrangement_fast(&ui, &port, next);
                    }
                },
            );
            DRAG_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
        }
    });
}

thread_local! {
    static LAST_SELECT_VIEW: std::cell::RefCell<
        Option<(std::sync::Arc<yeban_model::YebanProjectV1>, ViewState)>,
    > = const { std::cell::RefCell::new(None) };
}

/// ⭐ 任务单 `#192`：轨道头点击 → **选中那条轨**（唯一写点），然后重投影。
pub fn wire_track_select(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_track_select, weak, port, move |index| {
        let _input_latency = crate::ui_latency::InputResponseGuard::start("track-select");
        let ui = upgrade_ui!(weak);
        clear_selected_placement_cue(&ui);
        set_multi_selected_tracks(&ui, &[index]);
        let track_id = some_or_return!(track_id_at(&ui, index));
        let had_selection = ui.get_selected_note_count() > 0
            || !ui.get_selected_clip_ulid().is_empty()
            || slint::Model::row_count(&ui.get_selected_ulids()) > 0
            || slint::Model::row_count(&ui.get_selected_clip_ulids()) > 0;
        if had_selection {
            let empty = Vec::<slint::SharedString>::new();
            ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(empty.clone())));
            ui.set_selected_clip_ulids(slint::ModelRc::new(slint::VecModel::from(empty)));
            ui.set_selected_clip_ulid("".into());
            ui.set_selected_note_count(0);
        }
        // 轨道头点击后编辑面是 arrangement；若沿用上一次的 roll，Del 会走
        // DeleteSelection 的“卷帘无音符选择”提前返回，永远删不到当前轨。
        ui.set_last_edit_surface("arrangement".into());
        let same_track = selected_track_id(&ui).as_deref() == Some(track_id.as_str());
        let index_changed = ui.get_selected_track_index() != index + 1;
        if !same_track {
            ui.set_selected_track_id(track_id.clone().into());
        }
        if index_changed {
            ui.set_selected_track_index(index + 1);
        }
        let snapshot_arc = port.project_snapshot_arc();
        if let Some(ref project) = snapshot_arc {
            let mut cached = LAST_SELECT_VIEW.with(|c| c.borrow_mut().take());
            if let Some((ref prev_arc, ref mut view)) = cached
                && std::sync::Arc::ptr_eq(prev_arc, project)
                && view.refresh_selection_in_place(project, Some(track_id.as_str()))
            {
                let _ = roll_focus_on_track(&ui, project, track_id.as_str());
                let width =
                    viewport_width_or_fallback(&ui, crate::scene::DEMO_VIEWPORT_WIDTH as f32);
                let scroll_x = ui.get_roll_scroll_x();
                apply_view_domains(
                    &ui,
                    view,
                    width,
                    scroll_x,
                    ProjectionDirtyDomains::DEVICES_ROUTING
                        .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
                if had_selection {
                    refresh_timeline_block_selected(&ui);
                }
                sync_selected_track_has_automation(&ui, project);
                publish_status_bar(&ui, view);
                LAST_SELECT_VIEW.with(|c| *c.borrow_mut() = cached);
                return;
            }
        }
        let Some(projected) = port.with_project(|project| {
            let res = project_with_view_state(project, &ui);
            if res.is_ok() {
                let _ = roll_focus_on_track(&ui, project, track_id.as_str());
            }
            res
        }) else {
            eprintln!("[yeban-app] 选轨：权威会话此刻没有活跃工程（选中态已记下）");
            return;
        };
        match projected {
            Ok(view) => {
                let width =
                    viewport_width_or_fallback(&ui, crate::scene::DEMO_VIEWPORT_WIDTH as f32);
                let scroll_x = ui.get_roll_scroll_x();
                apply_view_domains(
                    &ui,
                    &view,
                    width,
                    scroll_x,
                    ProjectionDirtyDomains::TRACKS_MIXER
                        .union(ProjectionDirtyDomains::DEVICES_ROUTING)
                        .union(ProjectionDirtyDomains::SESSION_CLIPS)
                        .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
                publish_status_bar(&ui, &view);
                if let Some(arc) = snapshot_arc {
                    LAST_SELECT_VIEW.with(|c| *c.borrow_mut() = Some((arc, view)));
                }
            }
            Err(error) => {
                eprintln!("[yeban-app] 选轨后重新投影失败: {error}");
            }
        }
    });
    wire_multi_track_selection(ui, port);
}

thread_local! {
    static MULTI_SELECTED_TRACKS: RefCell<std::collections::BTreeSet<i32>> =
        const { RefCell::new(std::collections::BTreeSet::new()) };
}

pub(super) fn set_multi_selected_tracks(ui: &MainWindow, indices: &[i32]) {
    let track_count = slint::Model::row_count(&ui.get_tracks());
    let mut set = std::collections::BTreeSet::new();
    for &idx in indices {
        if idx >= 0 && (idx as usize) < track_count {
            set.insert(idx);
        }
    }
    let flags: Vec<bool> = (0..track_count)
        .map(|i| set.contains(&(i as i32)))
        .collect();
    let count = i32::try_from(set.len()).unwrap_or(i32::MAX);
    MULTI_SELECTED_TRACKS.with(|slot| *slot.borrow_mut() = set);
    ui.set_track_multi_selected(slint::ModelRc::new(slint::VecModel::from(flags)));
    ui.set_multi_selected_track_count(count);
}

pub(super) fn multi_selected_track_ids(ui: &MainWindow) -> Vec<yeban_model::EntityId> {
    let indices: Vec<i32> =
        MULTI_SELECTED_TRACKS.with(|slot| slot.borrow().iter().copied().collect());
    indices
        .into_iter()
        .filter_map(|idx| track_id_at(ui, idx))
        .filter_map(|s| s.parse::<yeban_model::EntityId>().ok())
        .collect()
}

/// T-FIX-2020976：多选轨道批量删除的唯一 UI 入口（横幅按钮、Track 菜单与 Del
/// 共用）。规划/提交/拒绝与成功回执都在这里：拒绝直接展示 bridge 的单前缀
/// 本地化文案；成功写入与选区数一致的完成回执（toast 与底栏 module-receipt 同文案）。
pub(super) fn delete_selected_tracks_batch(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    ids: &[yeban_model::EntityId],
) -> bool {
    if ids.is_empty() {
        return false;
    }
    let planned =
        port.with_project(|project| crate::bridge::track_delete_ops_for_many(project, ids));
    let ops = match planned {
        Some(Ok(ops)) if !ops.is_empty() => ops,
        Some(Ok(_)) => {
            report_notice(
                ui,
                &crate::tr!("批量删除轨道没有生效：没有可删除的选中轨道。"),
                true,
            );
            return false;
        }
        Some(Err(reason)) => {
            report_notice(ui, &reason, true);
            return false;
        }
        None => {
            report_notice(
                ui,
                &crate::tr!("批量删除轨道没有生效：当前没有打开工程。"),
                true,
            );
            return false;
        }
    };
    if port
        .commit_ops(now_ms(), "batch delete selected tracks", ops)
        .is_err()
    {
        report_rejected(ui, "批量删除轨道");
        return false;
    }
    let deleted = ids.len();
    set_multi_selected_tracks(ui, &[]);
    report_notice(
        ui,
        &crate::trf!("已删除 {} 条选中轨道（Ctrl+Z 可撤销）", deleted),
        false,
    );
    refresh_undo_window(ui, port, true);
    true
}

fn wire_multi_track_selection(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_track_select_toggle, weak, move |index: i32| {
        let ui = upgrade_ui!(weak);
        let mut next: Vec<i32> =
            MULTI_SELECTED_TRACKS.with(|slot| slot.borrow().iter().copied().collect());
        if next.is_empty() && ui.get_selected_track_index() > 0 {
            next.push(ui.get_selected_track_index() - 1);
        }
        if let Some(pos) = next.iter().position(|&i| i == index) {
            if next.len() > 1 {
                next.remove(pos);
            }
        } else {
            next.push(index);
        }
        set_multi_selected_tracks(&ui, &next);
        if let Some(tid) = track_id_at(&ui, index) {
            ui.set_selected_track_id(tid.into());
            ui.set_selected_track_index(index + 1);
        }
    });
    on_ui!(ui, on_track_select_range, weak, move |index: i32| {
        let ui = upgrade_ui!(weak);
        let anchor = (ui.get_selected_track_index() - 1).max(0);
        let (lo, hi) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        let range: Vec<i32> = (lo..=hi).collect();
        set_multi_selected_tracks(&ui, &range);
        if let Some(tid) = track_id_at(&ui, index) {
            ui.set_selected_track_id(tid.into());
            ui.set_selected_track_index(index + 1);
        }
    });
    on_ui!(ui, on_track_context_select, weak, move |index: i32| {
        let ui = upgrade_ui!(weak);
        // T-FIX-2021372：右键落在多选集合内时保留整组选区，只把主选轨
        // 换到右键轨（菜单动作按主选 ULID 执行，批量动作读多选集合）；
        // 右键在集合外或无多选时走普通单选，无条件建立宿主选中态
        // （T-FIX-2021343），不得静默清掉批量栏。
        let in_multi = MULTI_SELECTED_TRACKS.with(|slot| {
            let set = slot.borrow();
            set.len() > 1 && set.contains(&index)
        });
        if in_multi {
            if let Some(tid) = track_id_at(&ui, index) {
                ui.set_selected_track_id(tid.into());
                ui.set_selected_track_index(index + 1);
            }
        } else {
            ui.invoke_track_select(index);
        }
    });
    on_ui!(ui, on_batch_selected_tracks_mute, weak, port, move || {
        let ui = upgrade_ui!(weak);
        let ids = multi_selected_track_ids(&ui);
        if ids.is_empty() {
            return;
        }
        let ops_opt = port.with_project(|project| {
            let targets: Vec<(yeban_model::EntityId, bool)> = ids
                .iter()
                .filter(|id| **id != project.master_bus_track_id)
                .filter_map(|id| project.tracks.get(id).map(|t| (*id, t.mute)))
                .collect();
            let target_mute = targets.iter().any(|(_, m)| !*m);
            targets
                .into_iter()
                .filter(|(_, old)| *old != target_mute)
                .map(|(track_id, old_mute)| yeban_model::Op::SetTrackMute {
                    track_id,
                    old_mute,
                    new_mute: target_mute,
                })
                .collect::<Vec<_>>()
        });
        if let Some(ops) = ops_opt
            && !ops.is_empty()
            && port
                .commit_ops(now_ms(), "batch mute selected tracks", ops)
                .is_ok()
        {
            refresh_undo_window(&ui, &port, true);
        }
    });
    on_ui!(ui, on_batch_selected_tracks_solo, weak, port, move || {
        let ui = upgrade_ui!(weak);
        let ids = multi_selected_track_ids(&ui);
        if ids.is_empty() {
            return;
        }
        let ops_opt = port.with_project(|project| {
            let targets: Vec<(yeban_model::EntityId, bool)> = ids
                .iter()
                .filter(|id| **id != project.master_bus_track_id)
                .filter_map(|id| project.tracks.get(id).map(|t| (*id, t.solo)))
                .collect();
            let target_solo = targets.iter().any(|(_, s)| !*s);
            targets
                .into_iter()
                .filter(|(_, old)| *old != target_solo)
                .map(|(track_id, old_solo)| yeban_model::Op::SetTrackSolo {
                    track_id,
                    old_solo,
                    new_solo: target_solo,
                })
                .collect::<Vec<_>>()
        });
        if let Some(ops) = ops_opt
            && !ops.is_empty()
            && port
                .commit_ops(now_ms(), "batch solo selected tracks", ops)
                .is_ok()
        {
            refresh_undo_window(&ui, &port, true);
        }
    });
    on_ui!(ui, on_batch_selected_tracks_delete, weak, port, move || {
        let ui = upgrade_ui!(weak);
        let ids = multi_selected_track_ids(&ui);
        let _ = delete_selected_tracks_batch(&ui, &port, &ids);
    });
}

/// T-FIX-2006437：轨道文件夹的写入口（创建 / 移入 / 移出 / 折叠 / 文件夹级 M/S）。
pub fn wire_track_folders(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);

    ui.on_track_folder_create({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move || {
            let ui = some_or_return!(weak.upgrade());
            let Some(selected_id) =
                selected_track_id(&ui).and_then(|text| text.parse::<EntityId>().ok())
            else {
                if port.has_project() {
                    report_rejected(&ui, "新建文件夹轨");
                }
                return;
            };
            let ops = some_or_return!(port.with_project(|project| {
                let selected = project.tracks.get(&selected_id)?;
                let position = project
                    .display_track_ids()
                    .iter()
                    .position(|id| *id == selected_id)?;
                let mut ops =
                    crate::bridge::track_create_ops(project, crate::bridge::NewTrackKind::Folder)
                        .ok()?;
                let mut folder_id = None;
                for op in &mut ops {
                    if let yeban_model::ops::Op::AddTrack { track, index } = op {
                        *index = Some(position);
                        folder_id = Some(track.id);
                    }
                }
                let folder_id = folder_id?;
                let old_parent = selected.folder_id;
                if old_parent.is_some() {
                    ops.push(yeban_model::ops::Op::SetTrackFolder {
                        track_id: folder_id,
                        old_folder: None,
                        new_folder: old_parent,
                    });
                }
                ops.push(yeban_model::ops::Op::SetTrackFolder {
                    track_id: selected_id,
                    old_folder: old_parent,
                    new_folder: Some(folder_id),
                });
                if old_parent
                    .and_then(|id| project.tracks.get(&id))
                    .is_some_and(|parent| parent.folder_collapsed.unwrap_or(false))
                {
                    ops.push(yeban_model::ops::Op::SetTrackCollapsed {
                        track_id: old_parent.expect("已确认父级存在"),
                        old_collapsed: true,
                        new_collapsed: false,
                    });
                }
                Some(ops)
            }));
            let Some(ops) = ops else {
                report_rejected(&ui, "新建文件夹轨");
                return;
            };
            if port
                .commit_ops(now_ms(), "create folder track", ops)
                .is_err()
            {
                report_rejected(&ui, "新建文件夹轨");
                return;
            }
            refresh_undo_window(&ui, &port, true);
        }
    });

    ui.on_track_folder_move_in({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move || {
            let ui = some_or_return!(weak.upgrade());
            let Some(track_id) =
                selected_track_id(&ui).and_then(|text| text.parse::<EntityId>().ok())
            else {
                if port.has_project() {
                    report_rejected(&ui, "移入文件夹");
                }
                return;
            };
            // 落点判定见 `folder_move_in_target`：空的内层文件夹也是最近目标，
            // 不得跳过改投外层；已经在最近文件夹里也要可见回执，不得静默
            // （ISS-MYCEWDGS-D9CF3A）。
            let plan = some_or_return!(port.with_project(|project| {
                let track = project.tracks.get(&track_id)?;
                let parent_id = match folder_move_in_target(project, track_id) {
                    FolderMoveInTarget::Folder(parent_id) => parent_id,
                    FolderMoveInTarget::AlreadyInNearest => {
                        return Some(Err(crate::tr!("这条轨已经在上方最近的文件夹里了")));
                    }
                    FolderMoveInTarget::NoFolderAbove => {
                        return Some(Err(crate::tr!("这条轨上方没有文件夹轨")));
                    }
                };
                let mut ops = vec![yeban_model::ops::Op::SetTrackFolder {
                    track_id,
                    old_folder: track.folder_id,
                    new_folder: Some(parent_id),
                }];
                if project
                    .tracks
                    .get(&parent_id)
                    .is_some_and(|parent| parent.folder_collapsed.unwrap_or(false))
                {
                    ops.push(yeban_model::ops::Op::SetTrackCollapsed {
                        track_id: parent_id,
                        old_collapsed: true,
                        new_collapsed: false,
                    });
                }
                Some(Ok(ops))
            }));
            let ops = match plan {
                Some(Ok(ops)) => ops,
                Some(Err(reason)) => {
                    report_rejected_with_reason(&ui, "移入文件夹", &reason);
                    return;
                }
                None => {
                    report_rejected(&ui, "移入文件夹");
                    return;
                }
            };
            if port
                .commit_ops(now_ms(), "move track into folder", ops)
                .is_err()
            {
                report_rejected(&ui, "移入文件夹");
                return;
            }
            refresh_undo_window(&ui, &port, true);
        }
    });

    ui.on_track_folder_move_out({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move || {
            let ui = some_or_return!(weak.upgrade());
            let Some(track_id) =
                selected_track_id(&ui).and_then(|text| text.parse::<EntityId>().ok())
            else {
                if port.has_project() {
                    report_rejected(&ui, "移出文件夹");
                }
                return;
            };
            let track_folder = port
                .with_project(|project| project.tracks.get(&track_id).map(|track| track.folder_id));
            // 裁决 4839 残留：根轨（本来就不在任何文件夹里）点「移出当前文件夹」原先
            // 静默 return，界面上没有任何反馈；这里与「工程里没有这条轨」走同一个
            // 可见拒绝出口，保证每次手势都有回执。
            let Some(old_parent) = folder_move_out_parent(track_folder) else {
                report_rejected(&ui, "移出文件夹");
                return;
            };
            let op = yeban_model::ops::Op::SetTrackFolder {
                track_id,
                old_folder: Some(old_parent),
                new_folder: None,
            };
            if port
                .commit_ops(now_ms(), "move track out of folder", vec![op])
                .is_err()
            {
                report_rejected(&ui, "移出文件夹");
                return;
            }
            refresh_undo_window(&ui, &port, true);
        }
    });

    ui.on_track_folder_toggle({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move |id: i32| {
            let ui = some_or_return!(weak.upgrade());
            let track_id = some_or_return!(track_id_at(&ui, id.saturating_sub(1)));
            let track_id = ok_or_return!(track_id.parse::<EntityId>());
            let old_collapsed = some_or_return!(
                port.with_project(|project| {
                    project
                        .tracks
                        .get(&track_id)
                        .map(|track| track.folder_collapsed.unwrap_or(false))
                })
                .flatten()
            );
            let op = yeban_model::ops::Op::SetTrackCollapsed {
                track_id,
                old_collapsed,
                new_collapsed: !old_collapsed,
            };
            if port
                .commit_ops(now_ms(), "toggle folder collapse", vec![op])
                .is_err()
            {
                report_rejected(&ui, "折叠文件夹");
                return;
            }
            refresh_undo_window(&ui, &port, true);
        }
    });

    ui.on_track_folder_toggle_mute({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move |id: i32| {
            if let Some(ui) = weak.upgrade() {
                toggle_folder_switch(&ui, &port, id, true);
            }
        }
    });
    ui.on_track_folder_toggle_solo({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move |id: i32| {
            if let Some(ui) = weak.upgrade() {
                toggle_folder_switch(&ui, &port, id, false);
            }
        }
    });
}

/// 文件夹级 M/S：把目标值一次性写到文件夹自身与全部后代轨（同一撤销批）。
pub(super) fn toggle_folder_switch(ui: &MainWindow, port: &UndoPort, id: i32, mute: bool) {
    let track_id = some_or_return!(track_id_at(ui, id.saturating_sub(1)));
    let track_id = ok_or_return!(track_id.parse::<EntityId>());
    let ops = some_or_return!(
        port.with_project(|project| {
            let folder = project.tracks.get(&track_id)?;
            let target = if mute { !folder.mute } else { !folder.solo };
            let mut targets = vec![track_id];
            let mut cursor = 0;
            while cursor < targets.len() {
                let parent = targets[cursor];
                for (child_id, child) in &project.tracks {
                    if child.folder_id == Some(parent) && !targets.contains(child_id) {
                        targets.push(*child_id);
                    }
                }
                cursor += 1;
            }
            let mut ops = Vec::new();
            for id in targets {
                let track = some_or_continue!(project.tracks.get(&id));
                if mute && track.mute != target {
                    ops.push(yeban_model::ops::Op::SetTrackMute {
                        track_id: id,
                        old_mute: track.mute,
                        new_mute: target,
                    });
                } else if !mute && track.solo != target {
                    ops.push(yeban_model::ops::Op::SetTrackSolo {
                        track_id: id,
                        old_solo: track.solo,
                        new_solo: target,
                    });
                }
            }
            Some(ops)
        })
        .flatten()
    );
    if ops.is_empty() {
        return;
    }
    let label = if mute { "folder mute" } else { "folder solo" };
    if port.commit_ops(now_ms(), label, ops).is_err() {
        report_rejected(
            ui,
            if mute {
                "文件夹静音"
            } else {
                "文件夹独奏"
            },
        );
        return;
    }
    refresh_undo_window(ui, port, true);
}

/// 轨道重命名：从界面（编曲视图或混音台）提交 `Op::SetTrackName`。
pub fn wire_track_rename(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_track_rename(move |index: i32, new_name: slint::SharedString| {
        let ui = try_upgrade_ui!(weak);
        let Some(track_id) = track_id_at(&ui, index) else {
            ui.invoke_focus_shortcut_layer();
            return;
        };
        let Ok(id) = track_id.parse::<yeban_model::EntityId>() else {
            ui.invoke_focus_shortcut_layer();
            return;
        };
        let Some(Some(old_name)) =
            port.with_project(|project| project.tracks.get(&id).map(|track| track.name.clone()))
        else {
            ui.invoke_focus_shortcut_layer();
            return;
        };
        let new_name = new_name.to_string();
        if old_name == new_name {
            ui.invoke_focus_shortcut_layer();
            return;
        }
        if new_name.trim().is_empty() {
            report_rejected_with_reason(&ui, "轨道重命名", "轨道名不能为空（不能只含空白）");
            ui.invoke_focus_shortcut_layer();
            return;
        }
        let op = yeban_model::ops::Op::SetTrackName {
            track_id: id,
            old_name,
            new_name,
        };
        if port.commit_ops(now_ms(), "rename track", vec![op]).is_err() {
            report_rejected(&ui, "轨道重命名");
            ui.invoke_focus_shortcut_layer();
            return;
        }
        refresh_undo_window(&ui, &port, true);
        ui.invoke_focus_shortcut_layer();
    });
}

/// 峰值 → 归一化后的片段增益（dB）：`-1.0 - 20·log10(peak)`（绝对值）。
///
/// `peak` 是未含片段增益的原始峰值（摆放窗 `span_peak`），故结果与旧增益
/// 无关：无论旧增益为何，归一化后峰值恰落 -1.0 dBFS，重复执行幂等。
/// T-FIX-2017114：旧公式叠加旧增益，旧增益非零时落点偏离且重复发散。
pub(super) fn normalized_gain_db_for_peak(peak: f32) -> Option<f32> {
    if !peak.is_finite() || peak <= 0.0 {
        return None;
    }
    let candidate = -1.0 - 20.0 * peak.log10();
    candidate.is_finite().then_some(candidate)
}

/// 增益文本 → 有限 `f32` dB；允许尾缀 `dB`（大小写不敏感）与首尾空白。
pub(super) fn parse_clip_gain_db(text: &str) -> Option<f32> {
    let trimmed = text.trim();
    let numeric = trimmed
        .strip_suffix("dB")
        .or_else(|| trimmed.strip_suffix("db"))
        .unwrap_or(trimmed)
        .trim();
    numeric
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
}

/// T-FIX-2005576：片段右键菜单的数值增益入口。
pub fn wire_clip_gain_apply(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_clip_gain_apply(
        move |clip_ulid: slint::SharedString, gain_text: slint::SharedString| {
            let ui = try_upgrade_ui!(weak);
            clip_menu_set_gain(&ui, &port, clip_ulid.as_str(), gain_text.as_str());
        },
    );
}

/// 片段重命名：从编曲区片段右键菜单提交 `Op::SetClipName`。
pub fn wire_clip_rename(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_clip_rename(
        move |clip_ulid: slint::SharedString, new_name: slint::SharedString| {
            let ui = try_upgrade_ui!(weak);
            let placement_id = ok_or_return!(clip_ulid.parse::<yeban_model::EntityId>());
            let Some(Some((clip_id, old_name))) = port.with_project(|project| {
                let clip_id = project.tracks.values().find_map(|track| {
                    track
                        .clips
                        .get(&placement_id)
                        .map(|placement| placement.clip_id)
                })?;
                let entry = project.clip_pool.get(&clip_id)?;
                Some((clip_id, entry.name.clone()))
            }) else {
                ui.invoke_focus_shortcut_layer();
                return;
            };
            let new_name = new_name.to_string();
            if old_name == new_name {
                ui.invoke_focus_shortcut_layer();
                return;
            }
            let op = yeban_model::ops::Op::SetClipName {
                clip_id,
                old_name,
                new_name,
            };
            if port.commit_ops(now_ms(), "rename clip", vec![op]).is_err() {
                report_rejected(&ui, "片段重命名");
                ui.invoke_focus_shortcut_layer();
                return;
            }
            refresh_undo_window(&ui, &port, true);
            ui.invoke_focus_shortcut_layer();
        },
    );
}

/// 录音就绪 (Arm) 开关切换。
pub fn wire_track_arm(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_track_arm_toggle(move |index: i32| {
        let ui = try_upgrade_ui!(weak);
        let index = some_or_return!(usize::try_from(index).ok());
        let handled = RECORD_CONTROL_FOR_ARM.with(|slot| {
            let control = some_or_return!(slot.borrow().as_ref().map(Rc::clone), false);
            control.toggle_track_arm(&ui, index);
            true
        });
        if handled {
            return;
        }
        let mut arms: Vec<bool> = ui.get_track_arms().iter().collect();
        let track_count = ui.get_track_ids().iter().count();
        if arms.len() < track_count {
            arms.resize(track_count, false);
        }
        if index < arms.len() {
            arms[index] = !arms[index];
        }
        ui.set_track_arms(booleans(&arms));
    });
}

/// 折叠的自动化泳道元素 ID 集（T-FIX-2014247）—— 窗口折叠数组的**唯一**读点。
#[must_use]
pub(super) fn automation_folded_element_ids(ui: &MainWindow) -> std::collections::HashSet<String> {
    let folded: Vec<bool> = ui.get_automation_lane_folded().iter().collect();
    let indexes: Vec<i32> = ui.get_automation_lane_track_indexes().iter().collect();
    let keys: Vec<String> = ui
        .get_automation_lane_target_keys()
        .iter()
        .map(|key| key.to_string())
        .collect();
    folded
        .iter()
        .zip(indexes.iter())
        .zip(keys.iter())
        .filter_map(|((is_folded, index), key)| {
            if !*is_folded {
                return None;
            }
            Some(crate::automation::lane_element_id(
                usize::try_from(*index).unwrap_or(usize::MAX),
                key,
            ))
        })
        .collect()
}

/// 连接自动化泳道单条折叠开关（T-FIX-2014247）。
pub fn wire_automation_lane_toggle_fold(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_automation_lane_toggle_fold({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move |lane_index| {
            let ui = some_or_return!(weak.upgrade());
            let Ok(index) = usize::try_from(lane_index) else {
                eprintln!("[yeban-app] 折叠泳道：泳道下标非法");
                return;
            };
            let toggled = port.with_project(|_project| {
                let mut folded: Vec<bool> = ui.get_automation_lane_folded().iter().collect();
                let Some(slot) = folded.get_mut(index) else {
                    eprintln!(
                        "[yeban-app] 折叠泳道：下标 {index} 超出当前泳道数 {}（投影已换、界面未及刷新）",
                        folded.len()
                    );
                    return false;
                };
                *slot = !*slot;
                if !update_bool_model_in_place(&ui.get_automation_lane_folded(), &folded) {
                    ui.set_automation_lane_folded(ModelRc::new(VecModel::from(folded)));
                }
                true
            });
            match toggled {
                Some(true) => reproject_track_heights(&ui, &port),
                Some(false) => {}
                None => {
                    eprintln!("[yeban-app] 折叠泳道：权威会话此刻没有活跃工程");
                }
            }
        }
    });
}

/// 连接自动化车道点击与编辑 (G-A1)。
pub fn wire_automation_lane_click(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    on_ui!(
        ui,
        on_automation_lane_click,
        weak,
        port,
        move |click_x, click_y| {
            let ui = try_upgrade_ui!(weak);
            if !ui.get_automation_visible() {
                return;
            }
            let scroll_x = ui.get_roll_scroll_x();
            // T-FIX-2017080 I1：自动化泳道在编排区，吸附认编排区开关+网格
            // （与片段拖动同源），不认钢琴卷帘的。
            let snap_ticks = arr_snap_ticks_from_ui(&ui);
            let Some(Some(ops)) = port.with_project(|project| {
                let (lane_idx, local_y, height_px, _) =
                    automation_lane_at_ui_or_project(&ui, project, click_y)?;
                Some(crate::bridge::automation_lane_click_ops(
                    project,
                    lane_idx,
                    click_x,
                    local_y,
                    scroll_x,
                    roll_ticks_per_pixel(&ui),
                    height_px,
                    snap_ticks,
                ))
            }) else {
                // T-FIX-2016889：找不到泳道不是静默理由——手势已发生，
                // 必须响亮说明没生效（与删除/切曲线的未命中口径一致）。
                report_rejected_with_reason(&ui, "自动化点编辑", "点击不在泳道带内或泳道不存在");
                return;
            };
            if ops.is_empty() {
                report_rejected_with_reason(&ui, "自动化点编辑", "此处没有可编辑的自动化泳道");
            }
            if !ops.is_empty() {
                let modified = match ops.first() {
                    Some(yeban_model::Op::SetAutomationPoint {
                        old_point: Some(old),
                        new_point,
                        ..
                    }) => Some((new_point.tick, old.value, new_point.value)),
                    _ => None,
                };
                if port
                    .commit_ops_with_origin(
                        now_ms(),
                        yeban_model::OpOrigin::UserUi,
                        "add/edit automation point",
                        ops,
                    )
                    .is_err()
                {
                    report_rejected(&ui, "自动化点编辑");
                } else if let Some((tick, old_value, new_value)) = modified {
                    report_notice(
                        &ui,
                        &automation_point_notice(tick, old_value, new_value),
                        false,
                    );
                }
                refresh_undo_window_domains(
                    &ui,
                    &port,
                    Some(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
            }
        }
    );
    on_ui!(ui, on_automation_lane_hit, weak, move |_x, y| {
        let ui = try_upgrade_ui!(weak, false);
        if !ui.get_automation_visible() {
            return false;
        }
        let tops = ui.get_automation_lane_band_ys();
        let heights = ui.get_automation_lane_band_heights();
        let folded = ui.get_automation_lane_folded();
        let count = tops.row_count().min(heights.row_count());
        (0..count).any(|index| {
            // #5：已折叠泳道不拦截片段点击。
            if folded.row_data(index).unwrap_or(false) {
                return false;
            }
            let top = some_or_return!(tops.row_data(index), false);
            let height = some_or_return!(heights.row_data(index), false);
            let lane_top = top - 42.0;
            y >= lane_top && y < lane_top + height
        })
    });
}

/// 连接自动化车道「Shift+单击新增点」(T-FIX-1438 / ISS-MX0GK216-F9EEDA)。
pub fn wire_automation_lane_add_point(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    on_ui!(
        ui,
        on_automation_lane_add_point,
        weak,
        port,
        move |click_x, click_y| {
            let ui = try_upgrade_ui!(weak);
            if !ui.get_automation_visible() {
                return;
            }
            let scroll_x = ui.get_roll_scroll_x();
            let snap_ticks = arr_snap_ticks_from_ui(&ui);
            let Some(Some(ops)) = port.with_project(|project| {
                let (lane_idx, local_y, height_px, _) =
                    automation_lane_at_ui_or_project(&ui, project, click_y)?;
                Some(crate::bridge::automation_lane_add_point_ops(
                    project,
                    lane_idx,
                    click_x,
                    local_y,
                    scroll_x,
                    roll_ticks_per_pixel(&ui),
                    height_px,
                    snap_ticks,
                ))
            }) else {
                report_rejected_with_reason(&ui, "自动化点新增", "点击不在泳道带内或泳道不存在");
                return;
            };
            if ops.is_empty() {
                report_rejected_with_reason(&ui, "自动化点新增", "此处没有可新增点的自动化泳道");
            }
            if !ops.is_empty() {
                if port
                    .commit_ops_with_origin(
                        now_ms(),
                        yeban_model::OpOrigin::UserUi,
                        "add automation point",
                        ops,
                    )
                    .is_err()
                {
                    report_rejected(&ui, "自动化点新增");
                }
                refresh_undo_window_domains(
                    &ui,
                    &port,
                    Some(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
            }
        }
    );
}

/// 由内容帧 y 找到所在泳道，返回 `(泳道序号, 带内局部 y, 带高)`。
pub(super) fn automation_lane_at_ui_or_project(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    y: f32,
) -> Option<(usize, f32, f32, f32)> {
    use slint::Model as _;
    let tops = ui.get_automation_lane_band_ys();
    let heights = ui.get_automation_lane_band_heights();
    let folded = ui.get_automation_lane_folded();
    let count = tops.row_count().min(heights.row_count());
    if count > 0 {
        let mut best: Option<(f32, usize, f32, f32, f32)> = None;
        for idx in 0..count {
            if folded.row_data(idx).unwrap_or(false) {
                continue;
            }
            let band_y = tops.row_data(idx)?;
            let height = heights.row_data(idx)?;
            let top = band_y - 42.0;
            if y >= top && y < top + height {
                let center = top + height * 0.5;
                let dist = (y - center).abs();
                if best.is_none_or(|(best_dist, ..)| dist < best_dist) {
                    best = Some((dist, idx, y - top, height, top));
                }
            }
        }
        return best.map(|(_, idx, local_y, height, top)| (idx, local_y, height, top));
    }
    let lanes = crate::bridge::ViewState::project_automation_lanes_with_folded(
        project,
        &automation_folded_element_ids(ui),
    )
    .ok()?;
    let mut best: Option<(f32, usize, f32, f32, f32)> = None;
    for (idx, lane) in lanes.iter().enumerate() {
        if lane.folded {
            continue;
        }
        let top = lane.band_y - 42.0;
        if y >= top && y < top + lane.band_height {
            let center = top + lane.band_height * 0.5;
            let dist = (y - center).abs();
            if best.is_none_or(|(best_dist, ..)| dist < best_dist) {
                best = Some((dist, idx, y - top, lane.band_height, top));
            }
        }
    }
    best.map(|(_, idx, local_y, height, top)| (idx, local_y, height, top))
}

/// `Escape`（`Action::Cancel`）在自动化点拖动手势在手时的收尾：清零 UI 的拖动态，
/// 响亮披露“已取消”，不提交、不置脏。松手回调看到活动位已清零后不再提交。
pub fn cancel_automation_point_drag(ui: &MainWindow) -> bool {
    if !ui.get_automation_point_drag_active() {
        return false;
    }
    ui.set_automation_point_drag_active(false);
    crate::etr!("[yeban-app] 已取消自动化点拖动：保持原值，未修改工程");
    report_notice(
        ui,
        &crate::tr!("已取消自动化点拖动：已保持原值，未修改工程。"),
        false,
    );
    true
}

/// 连接自动化泳道**既有点拖动**（T-FIX-1437）：一次手势一次提交、可撤销。
pub fn wire_automation_lane_drag(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    on_ui!(
        ui,
        on_automation_lane_drag_hit,
        weak,
        port,
        move |x, y| -> bool {
            let ui = try_upgrade_ui!(weak, false);
            if !ui.get_automation_visible() {
                return false;
            }
            let scroll_x = ui.get_roll_scroll_x();
            // T-FIX-2017080 I2：命中容差按未吸附抓取位置判，这里不读吸附。
            port.with_project(|project| {
                let Some((lane_idx, local_y, height, _)) =
                    automation_lane_at_ui_or_project(&ui, project, y)
                else {
                    return false;
                };
                crate::bridge::automation_lane_drag_hit(
                    project,
                    lane_idx,
                    x,
                    local_y,
                    scroll_x,
                    roll_ticks_per_pixel(&ui),
                    height,
                )
                .is_some()
            })
            .unwrap_or(false)
        }
    );
    on_ui!(
        ui,
        on_automation_lane_drag_release,
        weak,
        port,
        move |grab_x, grab_y, drop_x, drop_y| {
            let ui = try_upgrade_ui!(weak);
            let scroll_x = ui.get_roll_scroll_x();
            // 落点吸附认编排区（I1）；抓取命中未吸附判定（I2）。
            let snap_ticks = arr_snap_ticks_from_ui(&ui);
            let Some(projected) = port
                .with_project(|project| {
                    let (lane_idx, grab_local_y, height, lane_top) =
                        automation_lane_at_ui_or_project(&ui, project, grab_y)?;
                    let drop_local_y = drop_y - lane_top;
                    if !crate::bridge::automation_lane_drop_in_band(drop_local_y, height) {
                        return Some(Err(()));
                    }
                    let outcome = crate::bridge::automation_lane_drag_outcome(
                        project,
                        lane_idx,
                        (grab_x, grab_local_y),
                        (drop_x, drop_local_y),
                        scroll_x,
                        roll_ticks_per_pixel(&ui),
                        height,
                        snap_ticks,
                    );
                    // T-FIX-2016161：空 op 有两种完全不同的原因 —— 点还在、只是没挪动
                    // （落点吸附后与原点相同，T-FIX-2016889 起响亮说明保持原值）；
                    // 点已经不在原处（按下后被别的
                    // 写者改过 / 泳道被折叠），那是真的没生效，必须响亮报出来，
                    // 否则用户只会看到"拖了但没反应、撤销也没得撤"。
                    let has_effect = match &outcome {
                        crate::bridge::AutomationDragOutcome::Ops(ops) => !ops.is_empty(),
                        crate::bridge::AutomationDragOutcome::TickOccupied { .. } => true,
                    };
                    let grabbed = has_effect
                        || crate::bridge::automation_lane_drag_hit(
                            project,
                            lane_idx,
                            grab_x,
                            grab_local_y,
                            scroll_x,
                            roll_ticks_per_pixel(&ui),
                            height,
                        )
                        .is_some();
                    Some(Ok((outcome, grabbed)))
                })
                .flatten()
            else {
                // 释放时已经找不到按下那个泳道（工程被换掉 / 泳道被折叠）——
                // 这条回调只在"点住既有点"的手势里触发，所以这是真没生效。
                crate::etr!("[yeban-app] 自动化点拖动没有生效：释放时找不到按下时的泳道");
                report_notice(
                    &ui,
                    &crate::tr!("自动化点拖动没有生效：释放时已经找不到按下时的泳道，已保持原值。"),
                    true,
                );
                return;
            };
            let (outcome, grabbed) = match projected {
                Ok(projected) => projected,
                Err(()) => {
                    crate::etr!("[yeban-app] 自动化点拖动没有生效：落点越出泳道带，保持原值");
                    report_notice(
                        &ui,
                        &crate::tr!("自动化点拖动没有生效：落点越出泳道带，已保持原值。"),
                        true,
                    );
                    return;
                }
            };
            let ops = match outcome {
                crate::bridge::AutomationDragOutcome::TickOccupied { tick, occupant } => {
                    crate::etr!(
                        "[yeban-app] 自动化点拖动被拒绝：tick {} 已有另一个自动化点（值 {}），已保留双方原值，未修改工程",
                        tick,
                        format!("{:.2}", occupant.value)
                    );
                    report_notice(
                        &ui,
                        &crate::trf!(
                            "自动化点拖动被拒绝：tick {} 已有另一个自动化点（值 {}），已保留双方原值（含曲线与 id），未修改工程。",
                            tick,
                            format!("{:.2}", occupant.value)
                        ),
                        true,
                    );
                    return;
                }
                crate::bridge::AutomationDragOutcome::Ops(ops) => ops,
            };
            if !grabbed {
                crate::etr!("[yeban-app] 自动化点拖动没有生效：释放时抓取位置已没有点，保持原值");
                report_notice(
                    &ui,
                    &crate::tr!(
                        "自动化点拖动没有生效：按下时抓到的点已经不在了（可能被别的操作改过），已保持原值。"
                    ),
                    true,
                );
                refresh_undo_window_domains(
                    &ui,
                    &port,
                    Some(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
                return;
            }
            if ops.is_empty() {
                // T-FIX-2016889：点还在、落点吸附后与原点相同——不是
                // 「没反应」，必须响亮说明保持原值（零位移单击已在手势层
                // 分发为改值/新增/切曲线，不再走这里）。
                crate::etr!("[yeban-app] 自动化点未移动：落点与原点相同，保持原值");
                report_notice(
                    &ui,
                    &crate::tr!("自动化点未移动：落点与原点相同（吸附后），已保持原值。"),
                    false,
                );
            } else {
                let notice = ops.iter().rev().find_map(|op| match op {
                    yeban_model::Op::SetAutomationPoint {
                        old_point,
                        new_point,
                        ..
                    } => Some(super::project_io::automation_point_notice(
                        new_point.tick,
                        old_point.map_or(new_point.value, |point| point.value),
                        new_point.value,
                    )),
                    _ => None,
                });
                if port
                    .commit_ops_with_origin(
                        now_ms(),
                        yeban_model::OpOrigin::UserUi,
                        "drag automation point",
                        ops,
                    )
                    .is_err()
                {
                    report_rejected(&ui, "自动化点拖动");
                } else if let Some(notice) = notice {
                    report_notice(&ui, &notice, false);
                }
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

/// 连接自动化车道「修饰键单击切换曲线」(T-FIX-715)。
pub fn wire_automation_lane_cycle_curve(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    on_ui!(
        ui,
        on_automation_lane_cycle_curve,
        weak,
        port,
        move |click_x, click_y| {
            let ui = try_upgrade_ui!(weak);
            if !ui.get_automation_visible() {
                report_rejected(&ui, "自动化曲线切换：泳道未显示");
                return;
            }
            let scroll_x = ui.get_roll_scroll_x();
            let Some(projected) = port.with_project(|project| {
                let Some((lane_idx, _, _, _)) =
                    automation_lane_at_ui_or_project(&ui, project, click_y)
                else {
                    return Err(Some(crate::tr!("自动化曲线切换：点击不在泳道带内")));
                };
                Ok(crate::bridge::cycle_automation_curve_ops(
                    project,
                    lane_idx,
                    click_x,
                    scroll_x,
                    roll_ticks_per_pixel(&ui),
                ))
            }) else {
                return;
            };
            let ops = match projected {
                Ok(ops) => ops,
                Err(Some(reason)) => {
                    report_rejected(&ui, &reason);
                    return;
                }
                Err(None) => return,
            };
            if ops.is_empty() {
                report_rejected(&ui, "自动化曲线切换：容差内没有既有点");
                return;
            }
            if port
                .commit_ops_with_origin(
                    now_ms(),
                    yeban_model::OpOrigin::UserUi,
                    "cycle automation point curve",
                    ops,
                )
                .is_err()
            {
                report_rejected(&ui, "自动化曲线切换");
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

/// T-FIX-2003633：自动化泳道写模式按钮 → `cycle_automation_write_mode_ops`。
pub fn wire_automation_lane_cycle_write_mode(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    on_ui!(
        ui,
        on_automation_lane_cycle_write_mode,
        weak,
        port,
        move |lane_index: i32| {
            let ui = try_upgrade_ui!(weak);
            if !ui.get_automation_visible() {
                report_rejected(&ui, "自动化写入模式：泳道未显示");
                return;
            }
            let Ok(lane_index) = usize::try_from(lane_index) else {
                report_rejected(&ui, "自动化写入模式：泳道序号非法");
                return;
            };
            let Some(planned) = port.with_project(|project| {
                let lanes = ok_or_return!(
                    crate::bridge::ViewState::project_automation_lanes_with_folded(
                        project,
                        &automation_folded_element_ids(&ui),
                    ),
                    Err(crate::tr!("自动化写入模式：工程投影失败"))
                );
                let lane = some_or_return!(
                    lanes.get(lane_index),
                    Err(crate::tr!("自动化写入模式：泳道不在当前投影里"))
                );
                let ops = crate::bridge::cycle_automation_write_mode_ops(project, &lane.target);
                if ops.is_empty() {
                    return Err(crate::tr!("自动化写入模式：目标轨不在工程里"));
                }
                Ok((
                    ops,
                    lane.write_mode,
                    lane.track_name.clone(),
                    lane.target_label.clone(),
                ))
            }) else {
                return;
            };
            let (ops, write_mode, track_name, target_label) = match planned {
                Ok(v) => v,
                Err(reason) => {
                    report_rejected(&ui, &reason);
                    return;
                }
            };
            let next_mode = ops.iter().find_map(|op| match op {
                yeban_model::Op::SetAutomationLane { new_lane, .. } => Some(new_lane.write_mode),
                yeban_model::Op::RemoveAutomationLane { .. } => {
                    Some(yeban_model::AutomationWriteMode::Off)
                }
                _ => None,
            });
            if port
                .commit_ops_with_origin(
                    now_ms(),
                    yeban_model::OpOrigin::UserUi,
                    "cycle automation write mode",
                    ops,
                )
                .is_err()
            {
                report_rejected(&ui, "自动化写入模式切换");
                return;
            }
            if let Some(next_mode) = next_mode {
                let lang = current_language();
                report_notice(
                    &ui,
                    &crate::trf!(
                        "自动化写入模式：{} → {}（{} · {}）",
                        crate::automation::write_label_in(write_mode, lang),
                        crate::automation::write_label_in(next_mode, lang),
                        track_name,
                        target_label
                    ),
                    false,
                );
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

/// T-FIX-2015934:自动化泳道读开关按钮 → `toggle_automation_read_ops`。
pub fn wire_automation_lane_toggle_read(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    on_ui!(
        ui,
        on_automation_lane_toggle_read,
        weak,
        port,
        move |lane_index: i32| {
            let ui = try_upgrade_ui!(weak);
            if !ui.get_automation_visible() {
                report_rejected(&ui, "自动化读开关：泳道未显示");
                return;
            }
            let Ok(lane_index) = usize::try_from(lane_index) else {
                report_rejected(&ui, "自动化读开关：泳道序号非法");
                return;
            };
            let Some(planned) = port.with_project(|project| {
                let lanes = ok_or_return!(
                    crate::bridge::ViewState::project_automation_lanes_with_folded(
                        project,
                        &automation_folded_element_ids(&ui),
                    ),
                    Err(crate::tr!("自动化读开关：工程投影失败"))
                );
                let lane = some_or_return!(
                    lanes.get(lane_index),
                    Err(crate::tr!("自动化读开关：泳道不在当前投影里"))
                );
                let ops = crate::bridge::toggle_automation_read_ops(project, &lane.target);
                if ops.is_empty() {
                    return Err(crate::tr!("自动化读开关：目标轨不在工程里"));
                }
                Ok((
                    ops,
                    lane.read_label,
                    lane.track_name.clone(),
                    lane.target_label.clone(),
                ))
            }) else {
                return;
            };
            let (ops, read_label, track_name, target_label) = match planned {
                Ok(v) => v,
                Err(reason) => {
                    report_rejected(&ui, &reason);
                    return;
                }
            };
            let next_read = ops.iter().find_map(|op| match op {
                yeban_model::Op::SetAutomationLane { new_lane, .. } => Some(new_lane.read_enabled),
                yeban_model::Op::RemoveAutomationLane { .. } => Some(true),
                _ => None,
            });
            if port
                .commit_ops_with_origin(
                    now_ms(),
                    yeban_model::OpOrigin::UserUi,
                    "toggle automation read",
                    ops,
                )
                .is_err()
            {
                report_rejected(&ui, "自动化读开关切换");
                return;
            }
            if let Some(next_read) = next_read {
                report_notice(
                    &ui,
                    &format!(
                        "自动化读开关：{} → {}（{} · {}）",
                        read_label,
                        crate::automation::read_label_in(next_read, current_language()),
                        track_name,
                        target_label
                    ),
                    false,
                );
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

/// 连接自动化泳道「Alt+单击删除单个点」(T-FIX-1436 / ISS-MX0GK0ON-A65904)。
///
/// T-FIX-2015932：未命中不是“被模型拒绝”——根本没有可提交的 ops，`report_rejected`
/// 的通用文案（“被模型拒绝了……再试一次”）既把句子拼坏（“此处没有可删除的点没有生效”），
/// 又误导用户在同一个空位置重试。三条未命中分支改走 [`report_rejected_with_reason`]，
/// 把具体原因直接放进 toast；只有真正提交失败那一条仍走 `report_rejected`。
pub fn wire_automation_lane_delete(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    on_ui!(
        ui,
        on_automation_lane_delete,
        weak,
        port,
        move |click_x, click_y| {
            let ui = try_upgrade_ui!(weak);
            if !ui.get_automation_visible() {
                report_rejected_with_reason(&ui, "自动化点删除", "泳道未显示");
                return;
            }
            let scroll_x = ui.get_roll_scroll_x();
            let Some(projected) = port.with_project(|project| {
                let Some((lane_idx, _, _, _)) =
                    automation_lane_at_ui_or_project(&ui, project, click_y)
                else {
                    return Err(Some(crate::tr!("点击不在泳道带内")));
                };
                Ok(crate::bridge::delete_automation_point_ops(
                    project,
                    lane_idx,
                    click_x,
                    scroll_x,
                    roll_ticks_per_pixel(&ui),
                ))
            }) else {
                return;
            };
            let ops = match projected {
                Ok(ops) => ops,
                Err(Some(reason)) => {
                    report_rejected_with_reason(&ui, "自动化点删除", &reason);
                    return;
                }
                Err(None) => return,
            };
            if ops.is_empty() {
                report_rejected_with_reason(&ui, "自动化点删除", "此处没有可删除的点");
                return;
            }
            if port
                .commit_ops_with_origin(
                    now_ms(),
                    yeban_model::OpOrigin::UserUi,
                    "delete automation point",
                    ops,
                )
                .is_err()
            {
                report_rejected(&ui, "自动化点删除");
                return;
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

thread_local! {
    /// 恢复入口当前列出的草稿（`on_recovery_accept` 按序号取它）。
    pub(super) static RECOVERY_PATHS: std::cell::RefCell<Vec<std::path::PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 恢复面板当前列出的候选快照（定时器只读它，不在闭包里长期持有）。
pub(super) fn recovery_paths_snapshot() -> Vec<std::path::PathBuf> {
    RECOVERY_PATHS.with(|slot| slot.borrow().clone())
}

/// 把恢复清单写回界面模型（accept 成功一支 / discard 部分失败时保持同步）。
pub(super) fn publish_recovery_paths(ui: &MainWindow, paths: &[std::path::PathBuf]) {
    ui.set_recovery_paths(slint::ModelRc::new(slint::VecModel::from(
        paths
            .iter()
            .map(|path| slint::SharedString::from(path.display().to_string()))
            .collect::<Vec<_>>(),
    )));
}

/// 扫描 `project_path` 所在目录并按结果更新恢复面板（草稿清单 / 告警 / 提示语）。
pub(super) const RECOVERY_NOTICE_AVAILABLE_IN: [&str; 9] = [
    "发现旧版恢复副本（旧版旁挂文件，当前版本不再写出）: {1}，可从本面板恢复",
    "Legacy recovery copy found (legacy sidecar, no longer written by this version): {1}; it can be recovered from this panel.",
    "Copie de récupération héritée détectée (sidecar hérité, plus écrite par cette version) : {1} ; récupérable depuis ce panneau.",
    "Copia de recuperación heredada detectada (sidecar heredado, esta versión ya no lo escribe): {1}; se puede recuperar desde este panel.",
    "Cópia de recuperação herdada detectada (sidecar herdado, esta versão não o escreve mais): {1}; pode ser recuperada neste painel.",
    "旧版の復元コピーを検出（旧版サイドカー、現行版は書き出しません）：{1} · このパネルから復元できます。",
    "이전 버전 복구 사본을 찾았습니다(이전 버전 사이드카, 현재 버전은 쓰지 않음): {1} · 이 패널에서 복구할 수 있습니다.",
    "Найдена копия восстановления прежней версии (сайдкар прежней версии, текущая версия его не пишет): {1}; восстановление доступно из этой панели.",
    "Altbestand-Wiederherstellungskopie gefunden (Altbestand-Sidecar, von dieser Version nicht mehr geschrieben): {1}; über dieses Panel wiederherstellbar.",
];
/// 见 [`RECOVERY_NOTICE_AVAILABLE_IN`]。
pub(super) const RECOVERY_NOTICE_INVALID_IN: [&str; 9] = [
    "发现旧版恢复副本但无法读取: {1}（{2}）· 已保留现场，未自动删除；请手工检查或删除它。",
    "Legacy recovery copy found but unreadable: {1} ({2}) · Left in place, not deleted automatically; inspect or delete it manually.",
    "Copie de récupération héritée trouvée mais illisible : {1} ({2}) · Laissée en place, pas de suppression automatique ; inspectez-la ou supprimez-la à la main.",
    "Copia de recuperación heredada encontrada pero ilegible: {1} ({2}) · Se dejó intacta, sin borrado automático; revísela o bórrela a mano.",
    "Cópia de recuperação herdada encontrada mas ilegível: {1} ({2}) · Mantida no lugar, sem exclusão automática; inspecione ou exclua manualmente.",
    "旧版の復元コピーは見つかりましたが読み取れません：{1}（{2}） · そのまま残し、自動削除はしていません。手動で確認または削除してください。",
    "이전 버전 복구 사본을 찾았지만 읽을 수 없습니다: {1} ({2}) · 그대로 보존했으며 자동 삭제하지 않았습니다. 직접 확인하거나 삭제하세요.",
    "Копия восстановления прежней версии найдена, но не читается: {1} ({2}) · Оставлена на месте, автоматически не удалялась; проверьте или удалите вручную.",
    "Altbestand-Wiederherstellungskopie gefunden, aber nicht lesbar: {1} ({2}) · Bleibt liegen, keine automatische Löschung; bitte prüfen oder von Hand löschen.",
];
/// 见 [`RECOVERY_NOTICE_AVAILABLE_IN`]。
pub(super) const RECOVERY_NOTICE_STALE_IN: [&str; 9] = [
    "发现已过期的旧版恢复副本但清理失败: {1}（{2}）· 主文件更新，不会用它恢复；请手动删除它或检查目录权限。",
    "Stale legacy recovery copy found and cleanup failed: {1} ({2}) · The main file is newer, this copy will not be used; delete it manually or check directory permissions.",
    "Copie de récupération héritée périmée détectée, nettoyage échoué : {1} ({2}) · Le fichier principal est plus récent, cette copie ne sera pas utilisée ; supprimez-la à la main ou vérifiez les droits du dossier.",
    "Copia de recuperación heredada obsoleta detectada y limpieza fallida: {1} ({2}) · El archivo principal es más reciente, esta copia no se usará; bórrela a mano o revise los permisos del directorio.",
    "Cópia de recuperação herdada obsoleta detectada e limpeza falhou: {1} ({2}) · O arquivo principal é mais recente, esta cópia não será usada; exclua-a manualmente ou verifique as permissões do diretório.",
    "期限切れの旧版復元コピーを検出しましたが削除に失敗：{1}（{2}） · 本体ファイルが新しいため、このコピーは使いません。手動で削除するか、フォルダの権限を確認してください。",
    "만료된 이전 버전 복구 사본이 발견되었지만 정리에 실패했습니다: {1} ({2}) · 본 파일이 더 최신이라 이 사본은 사용하지 않습니다. 직접 삭제하거나 폴더 권한을 확인하세요.",
    "Устаревшая копия восстановления прежней версии найдена, но очистка не удалась: {1} ({2}) · Основной файл новее, эта копия не будет использована; удалите вручную или проверьте права каталога.",
    "Veraltete Altbestand-Wiederherstellungskopie gefunden, Aufräumen fehlgeschlagen: {1} ({2}) · Die Hauptdatei ist neuer, diese Kopie wird nicht verwendet; bitte von Hand löschen oder die Ordnerrechte prüfen.",
];

/// 按**当前语言**填一条恢复面板模板（`{1}` 路径、`{2}` 原因）。
pub(super) fn fill_recovery_template(
    template: [&str; 9],
    args: &[&str],
    lang: crate::cli::Language,
) -> String {
    let index = crate::cli::Language::ALL
        .iter()
        .position(|candidate| *candidate == lang)
        .unwrap_or(0);
    let mut text = template[index].to_owned();
    for (position, arg) in args.iter().enumerate() {
        text = text.replace(&format!("{{{}}}", position + 1), arg);
    }
    text
}

pub(super) struct RecoveryScanOutcome {
    pub(super) complete: Vec<std::path::PathBuf>,
    pub(super) notices: Vec<String>,
    pub(super) own_attention: bool,
    pub(super) foreign_count: usize,
}

/// `main_unopenable`：正式工程刚打开失败（损坏）时为真——此时「主文件
/// mtime 更新 ⇒ 草稿过期」的推断不成立，完好草稿是唯一救援副本，
/// 必须列进恢复面板而不是按过期清理（T-FIX-2020117 F1）。
pub(super) fn scan_recovery_on_disk_mode(
    project_path: &std::path::Path,
    language: crate::cli::Language,
    main_unopenable: bool,
) -> RecoveryScanOutcome {
    let dir = project_path.parent().unwrap_or(std::path::Path::new("."));
    let mut report = crate::autosave::sweep(dir, project_path);
    if main_unopenable {
        // sweep 的 stale 类含「与主文件逐字节一致」与「被主文件 mtime
        // 遮蔽」两类；主文件损坏时前者不可能与完好草稿同字节，后者
        // 正是要救的那份——整类改列候选，绝不清理。
        let rescued = std::mem::take(&mut report.stale_drafts);
        report.complete_drafts.extend(rescued);
    }
    let mut notices: Vec<String> = Vec::new();
    for pending in &report.pending_temps {
        notices.push(format!(
            "未处理（不能确认是残留，可能另一进程正在保存）: {}",
            pending.display()
        ));
    }
    for foreign in &report.foreign {
        notices.push(format!("未处理（不属于当前工程）: {}", foreign.display()));
    }
    let mut own_attention = false;
    for corrupt in &report.corrupt_drafts {
        own_attention = true;
        match crate::autosave::quarantine(corrupt) {
            Ok(target) => notices.push(format!(
                "残缺草稿已隔离: {} → {}",
                corrupt.display(),
                target.display()
            )),
            Err(error) => notices.push(format!(
                "残缺草稿隔离失败: {}（{error}）",
                corrupt.display()
            )),
        }
    }
    for stale in &report.stale_drafts {
        match crate::autosave::discard(stale) {
            Ok(()) => notices.push(format!("过期自动保存草稿已清理: {}", stale.display())),
            Err(error) => {
                own_attention = true;
                notices.push(error);
            }
        }
    }
    for temp in &report.stale_temps {
        match std::fs::remove_file(temp) {
            Ok(()) => notices.push(format!("残留临时文件已清理: {}", temp.display())),
            Err(error) => notices.push(format!(
                "残留临时文件清理失败: {}（{error}）",
                temp.display()
            )),
        }
    }
    let mut complete = report.complete_drafts.clone();
    match crate::recovery::detect(project_path) {
        crate::recovery::RecoveryState::Available { sidecar } => {
            notices.push(fill_recovery_template(
                RECOVERY_NOTICE_AVAILABLE_IN,
                &[&sidecar.display().to_string()],
                language,
            ));
            complete.push(sidecar);
        }
        crate::recovery::RecoveryState::Invalid { sidecar, reason } => {
            own_attention = true;
            notices.push(fill_recovery_template(
                RECOVERY_NOTICE_INVALID_IN,
                &[&sidecar.display().to_string(), &reason],
                language,
            ));
        }
        crate::recovery::RecoveryState::Stale { sidecar, reason } => {
            own_attention = true;
            notices.push(fill_recovery_template(
                RECOVERY_NOTICE_STALE_IN,
                &[&sidecar.display().to_string(), &reason],
                language,
            ));
        }
        crate::recovery::RecoveryState::None => {}
    }
    RecoveryScanOutcome {
        complete,
        notices,
        own_attention,
        foreign_count: report.foreign.len(),
    }
}

pub(super) fn cancel_pending_recovery_scan(ui: &MainWindow) {
    RECOVERY_SCAN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    RECOVERY_PATHS.with(|slot| slot.borrow_mut().clear());
    publish_recovery_paths(ui, &[]);
    ui.set_recovery_prompt_open(false);
}

pub(super) fn apply_recovery_scan_outcome(
    ui: &MainWindow,
    project_path: &std::path::Path,
    mut outcome: RecoveryScanOutcome,
) -> Vec<std::path::PathBuf> {
    // 过滤已消失的伪草稿，避免弹出点恢复/放弃均报 NotFound 的死模态。
    outcome.complete.retain(|path| path.is_file());
    RECOVERY_PATHS.with(|slot| *slot.borrow_mut() = outcome.complete.clone());
    ui.set_recovery_paths(slint::ModelRc::new(slint::VecModel::from(
        outcome
            .complete
            .iter()
            .map(|path| slint::SharedString::from(path.display().to_string()))
            .collect::<Vec<_>>(),
    )));
    ui.set_recovery_notices(slint::ModelRc::new(slint::VecModel::from(
        outcome
            .notices
            .iter()
            .map(|notice| slint::SharedString::from(notice.as_str()))
            .collect::<Vec<_>>(),
    )));
    let foreign_note = if outcome.foreign_count == 0 {
        String::new()
    } else {
        format!(
            "另有 {} 个文件像是别的工程的草稿/临时文件，已列出但未处理。",
            outcome.foreign_count
        )
    };
    ui.set_recovery_message(slint::SharedString::from(format!(
        "工程 {} 旁发现 {} 份可恢复草稿（仅本工程）；恢复后作为新会话打开，原正式工程不动。{}",
        project_path.display(),
        outcome.complete.len(),
        foreign_note
    )));
    ui.set_recovery_prompt_open(!outcome.complete.is_empty() || outcome.own_attention);
    outcome.complete
}

pub(super) static RECOVERY_SCAN_GEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(super) fn spawn_recovery_scan(
    ui: &MainWindow,
    project_path: &std::path::Path,
    log_retarget: bool,
) {
    spawn_recovery_scan_mode(ui, project_path, log_retarget, false);
}

/// 打开损坏工程失败后触发：同目录完好草稿进恢复面板（T-FIX-2020117 F1）。
pub(super) fn spawn_recovery_scan_after_open_failure(
    ui: &MainWindow,
    project_path: &std::path::Path,
) {
    spawn_recovery_scan_mode(ui, project_path, false, true);
}

static RECOVERY_SCAN_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct RecoveryScanFlightGuard;
impl Drop for RecoveryScanFlightGuard {
    fn drop(&mut self) {
        RECOVERY_SCAN_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

fn spawn_recovery_scan_mode(
    ui: &MainWindow,
    project_path: &std::path::Path,
    log_retarget: bool,
    main_unopenable: bool,
) {
    if RECOVERY_SCAN_IN_FLIGHT
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return;
    }
    let generation = RECOVERY_SCAN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let open_save_gen = crate::autosave::save_generation();
    let path_owned = project_path.to_path_buf();
    let language = current_language();
    let weak = ui.as_weak();
    let spawned = std::thread::Builder::new()
        .name("yeban-recovery-scan".to_owned())
        .spawn(move || {
            let _flight_guard = RecoveryScanFlightGuard;
            let outcome = scan_recovery_on_disk_mode(&path_owned, language, main_unopenable);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if RECOVERY_SCAN_GEN.load(std::sync::atomic::Ordering::SeqCst) != generation {
                    return;
                }
                // 扫描期间若工程已完成保存或已进入播放状态，不再弹出遮挡模态（避免编辑/播放中途突然弹窗）。
                if !main_unopenable
                    && (crate::autosave::save_generation() != open_save_gen || ui.get_is_playing())
                {
                    return;
                }
                let complete = apply_recovery_scan_outcome(&ui, &path_owned, outcome);
                if log_retarget {
                    eprintln!(
                        "AUTOSAVE-TARGET action=retarget path={} drafts={}",
                        path_owned.display(),
                        complete.len()
                    );
                }
            });
        });
    if spawned.is_err() {
        RECOVERY_SCAN_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// ⭐ T-FIX-2003156：当前工程换了 ⇒ 两套自动保存的落点与恢复面板一起跟着换。
pub fn retarget_autosave_target(ui: &MainWindow, path: &std::path::Path) {
    // T-FIX-2021001：原路径与恢复草稿对应时仍按恢复会话口径（保留待保存跟踪）。
    let recovered = crate::autosave::recovered_draft_for_project(path);
    let path = recovered.as_deref().unwrap_or(path);
    if crate::autosave::is_recovery_session_path(path) {
        cancel_pending_recovery_scan(ui);
        if let Some(original) = crate::autosave::recovery_original_project_path(path) {
            crate::autosave::set_current_target(Some(original));
            clear_autosave_pause_status(ui);
            announce_autosave_notice(ui, AutosaveNoticeFact::RecoveredSession);
        } else {
            crate::autosave::set_current_target(None);
            announce_autosave_notice(ui, AutosaveNoticeFact::PausedRecoveredNoTarget);
        }
        return;
    }
    crate::autosave::clear_recovered_draft_tracking();
    crate::autosave::set_current_target(Some(path.to_path_buf()));
    if let Err(lock_err) = crate::project_lock::acquire_session_lock(path) {
        eprintln!(
            "warning: failed to hold session lock for {}: {lock_err}",
            path.display()
        );
    }
    clear_autosave_pause_status(ui);
    spawn_recovery_scan(ui, path, true);
}

/// ⭐ T-FIX-2003154：60 s 草稿定时器是否要为录音让路。
pub(super) fn autosave_draft_should_skip_for_recording() -> bool {
    recording_in_progress()
}

/// 恢复候选未处置时的跳过回执：点名候选路径，让用户知道这一跳为什么没写，
pub fn poll_autosave_events(
    ui: &MainWindow,
    last_written: &std::rc::Rc<std::cell::RefCell<Option<String>>>,
) -> usize {
    let mut handled = 0;
    for event in crate::autosave_worker::drain_events() {
        handled += 1;
        match event {
            crate::autosave_worker::DraftEvent::Written {
                path,
                revision,
                bytes: _,
                generation,
            } => {
                if generation != crate::autosave::save_generation() {
                    // T-FIX-2016176：例行草稿丢弃不写模块回执——回执行是用户
                    // 动作的回执，自动保存的家务事不得覆盖它（"autosave" 回执
                    // outcome != "ok"，会被 humanize 渲染成泛化失败并清掉
                    // SFZ 详情）。丢弃本身已在 revision 层记录。
                    let _ = std::thread::Builder::new()
                        .name("yeban-autosave-discard".to_owned())
                        .spawn(move || {
                            let _ = crate::autosave::discard(&path);
                        });
                    continue;
                }
                last_written.borrow_mut().replace(revision);
                ui.set_autosave_status(crate::tr!("草稿已自动保存").into());
                // T-FIX-2016176：草稿写完是例行家务，不写模块回执（同上：
                // outcome=saved 会被渲染成“上一步操作没做成 · saved”并清详情）。
            }
            crate::autosave_worker::DraftEvent::Deferred { path, .. } => {
                announce_deferred_recovery(ui, &path);
            }
            crate::autosave_worker::DraftEvent::DroppedStaleTarget { .. } => {
                // T-FIX-2019873：落点切换后丢弃的旧会话在途写是例行
                // 家务（worker 已 eprintln 留痕），不写模块回执、不抬基线。
            }
            crate::autosave_worker::DraftEvent::Failed {
                path,
                revision,
                generation,
                message,
            } => {
                let _ = (&path, &revision, generation);
                emit_module_receipt(
                    ui,
                    "autosave",
                    &["outcome=error".to_owned(), format!("message={message}")],
                    false,
                );
                ui.set_module_status(slint::SharedString::from(crate::trf!(
                    "自动保存草稿失败: {}",
                    message
                )));
                ui.set_module_status_succeeded(false);
                ui.set_autosave_status(crate::tr!("自动保存失败").into());
            }
        }
    }
    handled
}

/// 自动保存「已暂停」常驻提示的固定前缀（T-FIX-2005072，返工 T-FIX-2005336）。
/// 这是词表源串；可见前缀走 [`autosave_paused_status_prefix`] 本地化，
/// 清除哨兵同时认源串与当前语言前缀（切语言后旧提示仍清得掉）。
pub(super) const AUTOSAVE_PAUSED_STATUS_PREFIX: &str = "自动保存已暂停：";

/// 当前界面语言下的自动保存暂停前缀（T-FIX-2019583）。
pub(super) fn autosave_paused_status_prefix() -> String {
    crate::tr!("自动保存已暂停：")
}

/// 状态行文本是不是自动保存暂停提示（源串或当前语言前缀任一命中）。
pub(super) fn is_autosave_paused_status(text: &str) -> bool {
    text.starts_with(AUTOSAVE_PAUSED_STATUS_PREFIX)
        || text.starts_with(&autosave_paused_status_prefix())
}

/// T-FIX-2021015：自动保存常驻提示的语义事实。只存事实、按当前语言渲染；
/// 运行期切语言时若该提示仍是当前模块回执，则原样重渲染为对应语言，避免
/// `module-receipt-text` 停在旧语言整句。路径/用户文本（草稿路径）原样保留。
#[derive(Clone)]
pub(super) enum AutosaveNoticeFact {
    PausedNoTarget,
    PausedRecoveredNoTarget,
    RecoveredSession,
    DeferredRecovery { path: String },
}

impl AutosaveNoticeFact {
    #[must_use]
    fn render(&self, lang: crate::cli::Language) -> String {
        match self {
            Self::PausedNoTarget => format!(
                "{}{}",
                crate::i18n::tr_in(lang, "自动保存已暂停："),
                crate::i18n::tr_in(
                    lang,
                    "当前会话还没有磁盘落点，按「保存」或「另存为」后自动开始"
                )
            ),
            Self::PausedRecoveredNoTarget => format!(
                "{}{}",
                crate::i18n::tr_in(lang, "自动保存已暂停："),
                crate::i18n::tr_in(
                    lang,
                    "当前会话是从草稿恢复的，还没有磁盘落点，请先「保存」或「另存为」"
                )
            ),
            Self::RecoveredSession => crate::i18n::tr_in(
                lang,
                "当前会话是从草稿恢复的：后续编辑会继续自动保存到草稿，正式落盘请「保存」或「另存为」",
            ),
            Self::DeferredRecovery { path } => crate::i18n::trf_in(
                lang,
                "检测到待恢复草稿 {}：恢复或丢弃之前本跳不写草稿，候选原样保留",
                std::slice::from_ref(path),
            ),
        }
    }

    #[must_use]
    fn is_paused(&self) -> bool {
        matches!(self, Self::PausedNoTarget | Self::PausedRecoveredNoTarget)
    }
}

struct AutosaveNoticeState {
    fact: AutosaveNoticeFact,
    rendered: String,
}

thread_local! {
    /// 当前常驻自动保存提示语义事实 + 最近一次渲染文本（仅 UI 线程读写）。
    static AUTOSAVE_NOTICE_STATE: std::cell::RefCell<Option<AutosaveNoticeState>> =
        const { std::cell::RefCell::new(None) };
}

/// 自动保存常驻提示的唯一可见路由（pack256 核实）：`module-status` 原文在
/// UI 上无显示面，可见行只读 `module-status-text`。提示写进原文留痕；回执
/// 行为空时同步写进可见行，已有用户动作回执时不覆盖（下一跳回执已收起
/// 则补上），既不静默也不重演 T-FIX-2016176 的覆盖。
pub(super) fn announce_autosave_notice(ui: &MainWindow, fact: AutosaveNoticeFact) {
    let text = fact.render(current_language());
    AUTOSAVE_NOTICE_STATE.with(|slot| {
        *slot.borrow_mut() = Some(AutosaveNoticeState {
            fact,
            rendered: text.clone(),
        });
    });
    ui.set_module_status(slint::SharedString::from(text.clone()));
    ui.set_module_status_succeeded(true);
    if ui.get_module_status_text().is_empty() {
        ui.set_module_status_text(slint::SharedString::from(text));
    }
}

/// 语言切换时重渲染仍留在底栏回执行的自动保存常驻提示；若期间已被别的
/// 动作回执覆盖或用户已收起，则丢弃旧事实，不复活已消失提示。
pub(super) fn refresh_autosave_notice_language(ui: &MainWindow) {
    let lang = current_language();
    AUTOSAVE_NOTICE_STATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot
            .as_ref()
            .map(|state| (state.fact.clone(), state.rendered.clone()))
        else {
            return;
        };
        let (fact, rendered) = state;
        if ui.get_module_status().as_str() != rendered.as_str() {
            *slot = None;
            return;
        }
        let next = fact.render(lang);
        if next == rendered {
            return;
        }
        ui.set_module_status(slint::SharedString::from(next.clone()));
        if ui.get_module_status_text().as_str() == rendered.as_str() {
            ui.set_module_status_text(slint::SharedString::from(next.clone()));
        }
        if let Some(state) = slot.as_mut() {
            state.rendered = next;
        }
    });
}

/// 恢复候选未处置的常驻提示（poll 与 tick 两处共用单份定义）。
pub(super) fn announce_deferred_recovery(ui: &MainWindow, path: &std::path::Path) {
    announce_autosave_notice(
        ui,
        AutosaveNoticeFact::DeferredRecovery {
            path: path.display().to_string(),
        },
    );
}

/// 把「自动保存已暂停 + 原因」写进模块状态行（T-FIX-2005072，返工 T-FIX-2005336）。
pub(super) fn announce_autosave_paused(ui: &MainWindow) {
    announce_autosave_notice(ui, AutosaveNoticeFact::PausedNoTarget);
}

/// 落点确立时清掉 [`announce_autosave_paused`] 写的那条提示（T-FIX-2005072，返工 T-FIX-2005336）。
pub(super) fn clear_autosave_pause_status(ui: &MainWindow) {
    if is_autosave_paused_status(ui.get_module_status().as_str()) {
        ui.set_module_status(slint::SharedString::from(""));
        ui.set_module_status_succeeded(true);
        if is_autosave_paused_status(ui.get_module_status_text().as_str()) {
            ui.set_module_status_text(slint::SharedString::from(""));
        }
        AUTOSAVE_NOTICE_STATE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|state| state.fact.is_paused()) {
                *slot = None;
            }
        });
    }
}

/// 一次草稿写出的结果（T-FIX-2005072，返工 T-FIX-2005336）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftTick {
    /// 写出成功（含落盘路径）。
    Written(std::path::PathBuf),
    /// 没有落点（`--open` 之外、也还没保存过的会话）⇒ 响亮跳过。
    SkippedNoTarget,
    /// 录音中 ⇒ 跳过（既有口径）。
    SkippedRecording,
    /// 指纹未变 / 刚保存过（代际已抬）/ 指纹算不出 ⇒ 草稿已是最新，无需写。
    SkippedUnchanged,
    /// 恢复候选未处置（T-FIX-2005335）⇒ 整跳让路，候选字节原样保留（⛔ 不是失败）。
    DeferredRecoveryPending,
    /// L-02：快照已投给后台写盘线程（写盘结果稍后经心跳轮询回执）。
    Queued,
    /// L-02：上一份还在写 ⇒ 本跳跳过（⛔ 不排队堆积）。
    SkippedInFlight,
    /// 写盘失败（消息面向用户）。
    Failed(String),
}

/// ⭐ T-FIX-2005072（返工 T-FIX-2005336）：60 s 草稿定时器的**一跳**（唯一实现）。
#[must_use]
pub fn autosave_draft_tick(
    ui: &MainWindow,
    port: &std::rc::Rc<UndoPort>,
    last_written: &std::rc::Rc<std::cell::RefCell<Option<String>>>,
    last_generation: &std::rc::Rc<std::cell::Cell<u64>>,
) -> DraftTick {
    let _input_latency = crate::ui_latency::InputResponseGuard::start("autosave-draft");
    if autosave_draft_should_skip_for_recording() {
        // T-FIX-2016176：录音中跳过不写模块回执（同上；例行跳过不占用回执行）。
        return DraftTick::SkippedRecording;
    }
    let Some(draft_path) = crate::autosave::current_draft_path() else {
        // T-FIX-2016176：无落点时不写模块回执（同上）；暂停原因仍由
        // announce_autosave_paused 走常驻提示可见路由。
        announce_autosave_paused(ui);
        return DraftTick::SkippedNoTarget;
    };
    if !port.has_project() {
        // T-FIX-2016176：无工程时不写模块回执（同上）。
        announce_autosave_paused(ui);
        return DraftTick::SkippedNoTarget;
    }
    let revision = port.revision_key();
    if crate::autosave::save_generation() != last_generation.get() {
        // 保存代际抬升：只更新代际基线，不把"当前 revision"当成已写草稿
        // （保存后立刻编辑时当前 revision 已含新改动，误记基线会永久跳过草稿）。
        last_generation.set(crate::autosave::save_generation());
        *last_written.borrow_mut() = None;
    }
    let revision = some_or_return!(revision, DraftTick::SkippedUnchanged);
    // 干净（已保存且无新编辑）工程不得写出伪草稿：打开大工程后光标修订变化
    // 不构成未保存内容；以 dirty_guard 的保存点判定为准，并同步 last_written
    // 到当前保存点，后续真实编辑仍会触发写入。
    if crate::dirty_guard::is_installed() {
        let (display, graph) = port.display_and_graph();
        let effective =
            crate::dirty_guard::effective_undo_position(&graph, display.head, display.undone);
        if !crate::dirty_guard::current_is_dirty_effective(effective) {
            *last_written.borrow_mut() = Some(revision.clone());
            return DraftTick::SkippedUnchanged;
        }
    }
    if !crate::autosave::draft_needs_write(last_written.borrow().as_deref(), &revision) {
        return DraftTick::SkippedUnchanged;
    }
    if RECOVERY_SCAN_IN_FLIGHT.load(std::sync::atomic::Ordering::SeqCst) {
        // Large-project recovery scan has not finished populating
        // `recovery_paths_snapshot()` yet; defer so autosave cannot overwrite
        // an existing recoverable `.yeban.autosave` draft (ISS-MXYVP4BD-F5F868).
        announce_deferred_recovery(ui, &draft_path);
        return DraftTick::DeferredRecoveryPending;
    }
    let pending_recovery = recovery_paths_snapshot();
    if pending_recovery
        .iter()
        .any(|candidate| candidate == &draft_path)
    {
        announce_deferred_recovery(ui, &draft_path);
        return DraftTick::DeferredRecoveryPending;
    }
    if crate::autosave_worker::is_in_flight() {
        crate::autosave_worker::note_skipped_in_flight();
        // T-FIX-2016176：写盘进行中跳过不写模块回执（同上）。
        return DraftTick::SkippedInFlight;
    }
    let project = match port.try_project_nonblocking() {
        Some(Some(project)) => project,
        Some(None) => return DraftTick::SkippedNoTarget,
        None => return DraftTick::SkippedInFlight,
    };
    let (display, graph) = port.display_and_graph();
    let assets = port.assets_for_save_shared();
    let proposals = port.proposals();
    let job = crate::autosave_worker::DraftJob {
        path: draft_path.clone(),
        revision: revision.clone(),
        payload: crate::autosave_worker::DraftPayload::Deferred {
            project,
            graph,
            undone: Some(display.undone),
            assets,
            proposals,
        },
        pending_recovery,
        generation: crate::autosave::save_generation(),
        target_epoch: crate::autosave::target_epoch(),
    };
    let outcome = crate::autosave_worker::submit(job);
    // T-FIX-2016176：草稿入队不写模块回执（同上；outcome=queued 会被
    // 渲染成“上一步操作没做成 · queued”并清详情）。
    match outcome {
        crate::autosave_worker::SubmitOutcome::SkippedInFlight => DraftTick::SkippedInFlight,
        _ => DraftTick::Queued,
    }
}

/// T-FIX-2021002 / ISS-MYBNU0TU-5CB0B2：旧格式草稿缺少 `proposals.json` 成员
/// 而它恢复后要覆盖的原工程仍有 open 提案时，拒绝恢复并响亮披露。草稿与
/// 原工程都保持原样，恢复候选留在清单里等用户显式放弃或先备份原工程。
fn refuse_recovery_draft_missing_proposals(
    ui: &MainWindow,
    path: &std::path::Path,
    count: Option<usize>,
    check_error: Option<&str>,
) {
    let label = path.display().to_string();
    let message = match (count, check_error) {
        (Some(count), _) => {
            crate::open::draft_missing_proposals_conflict_message(count, current_language())
        }
        (None, Some(error)) => format!(
            "已拒绝恢复：无法检查旧草稿 {label} 将来要覆盖的原工程是否仍有未合并提案（{error}）；为防静默删除 proposals.json，原工程与草稿都保持原样，未写入任何内容。"
        ),
        (None, None) => "已拒绝恢复：旧草稿缺少 proposals.json，且无法确认原工程是否仍有未合并提案；原工程与草稿都保持原样。".to_owned(),
    };
    eprintln!(
        "[yeban-app] autosave-recovery refused path={label} reason=draft-missing-proposals openProposals={} detail={}",
        count.map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
        check_error.unwrap_or("none")
    );
    let remaining = recovery_paths_snapshot();
    publish_recovery_paths(ui, &remaining);
    ui.set_recovery_prompt_open(!remaining.is_empty());
    emit_module_receipt(
        ui,
        "autosave-recovery",
        &[
            "outcome=error".to_owned(),
            format!("path={label}"),
            "reason=draft-missing-proposals".to_owned(),
            format!(
                "openProposals={}",
                count.map_or_else(|| "unknown".to_owned(), |value| value.to_string())
            ),
            format!("message={message}"),
        ],
        false,
    );
    report_notice(ui, &message, true);
}

/// T-FIX-796 / ARCH-SYS-001：自动保存草稿 + 崩溃恢复提示接线。
pub fn wire_autosave_and_recovery(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project_path: Option<std::path::PathBuf>,
    quanta: u64,
) {
    wire_autosave_and_recovery_with_runtime(ui, port, project_path, quanta, None);
}

/// 同 [`wire_autosave_and_recovery`]，但让草稿恢复复用产品的打开运行时：
/// 恢复后必须重跑 after（保存接线/会话共享工程/权威/走带），否则保存仍用旧
/// 共享快照，把恢复出的新内容写丢。
pub fn wire_autosave_and_recovery_with_runtime(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    project_path: Option<std::path::PathBuf>,
    quanta: u64,
    open_runtime: Option<Rc<dyn super::project_io::OpenProjectRuntime>>,
) {
    use std::cell::RefCell;
    use std::rc::Rc;

    thread_local! {
        static AUTOSAVE_TIMER: RefCell<Option<crate::ui_scheduler::UiTimer>> = const { RefCell::new(None) };
        static AUTOSAVE_EVENTS_TIMER: RefCell<Option<crate::ui_scheduler::UiTimer>> = const { RefCell::new(None) };
    }

    let active_target = project_path;
    if let Some(path) = active_target.as_ref() {
        crate::autosave::set_current_target(Some(path.clone()));
        spawn_recovery_scan(ui, path, false);
    } else {
        crate::autosave::set_current_target(None);
        announce_autosave_paused(ui);
    }
    let interval = crate::autosave::interval_setting();
    if let Some(notice) = interval.notice.as_deref() {
        report_notice(ui, notice, true);
    }

    on_ui!(ui, on_recovery_accept, as_weak weak, port, move |index| {
        let ui = try_upgrade_ui!(weak);
        let path = RECOVERY_PATHS.with(|slot| {
            let slot = slot.borrow();
            usize::try_from(index)
                .ok()
                .and_then(|i| slot.get(i).cloned())
        });
        let Some(path) = path else {
            // T-FIX-2016008：此前无 message，失败条无对象；补上原因。
            emit_module_receipt(
                &ui,
                "autosave-recovery",
                &[
                    "outcome=error".to_owned(),
                    "reason=bad-index".to_owned(),
                    "message=\"恢复条目不存在（列表已变化），请重新选择\"".to_owned(),
                ],
                false,
            );
            return;
        };
        static RECOVERY_OPEN_GEN: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        thread_local! {
            static PENDING_RECOVERY_OPEN: RefCell<Option<(u64, Rc<UndoPort>, u64)>> =
                const { RefCell::new(None) };
            static PENDING_RECOVERY_RUNTIME: RefCell<
                Option<(u64, Rc<dyn super::project_io::OpenProjectRuntime>)>,
            > = const { RefCell::new(None) };
        }
        let gen_id = RECOVERY_OPEN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        PENDING_RECOVERY_OPEN.with(|slot| {
            *slot.borrow_mut() = Some((gen_id, Rc::clone(&port), quanta));
        });
        PENDING_RECOVERY_RUNTIME.with(|slot| {
            *slot.borrow_mut() = open_runtime.as_ref().map(|runtime| (gen_id, Rc::clone(runtime)));
        });
        ui.set_recovery_prompt_open(false);
        report_notice(&ui, &format!("正在后台恢复草稿：{}…", path.display()), false);
        let lang = current_language();
        let weak_done = weak.clone();
        std::thread::spawn(move || {
            let loaded = crate::open::open_project_document_file(
                &path,
                &crate::open::gui_open_options(),
            )
            .map_err(|error| crate::open::open_failure_message_in(&path, &error, lang));
            let _ = weak_done.upgrade_in_event_loop(move |ui| {
                if RECOVERY_OPEN_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id {
                    return;
                }
                let Some((_, port, quanta)) =
                    PENDING_RECOVERY_OPEN.with(|slot| slot.borrow_mut().take())
                else {
                    return;
                };
                let document = match loaded {
                    Ok(doc) => doc,
                    Err(message) => {
                        // 失败的草稿若已不存在（或无法打开），从候选剔除并关闭空模态，响亮报错但不把用户困在死模态里。
                        RECOVERY_PATHS
                            .with(|slot| slot.borrow_mut().retain(|pending| pending != &path));
                        let remaining = recovery_paths_snapshot();
                        publish_recovery_paths(&ui, &remaining);
                        ui.set_recovery_prompt_open(false);
                        report_notice(&ui, &message, true);
                        emit_module_receipt(
                            &ui,
                            "autosave-recovery",
                            &[
                                "outcome=error".to_owned(),
                                format!("path={}", path.display()),
                                format!("message={message}"),
                            ],
                            false,
                        );
                        return;
                    }
                };
                // T-FIX-2021002：缺 proposals.json 的旧格式草稿若将覆盖仍有
                // open 提案的原工程，恢复前在后台核对并拒绝（不进入会话、不写盘）。
                match crate::open::recovery_draft_proposal_conflict(
                    &path,
                    document.archive.proposals.as_deref(),
                ) {
                    Ok(Some((_original, count))) => {
                        refuse_recovery_draft_missing_proposals(&ui, &path, Some(count), None);
                        return;
                    }
                    Err(error) => {
                        refuse_recovery_draft_missing_proposals(&ui, &path, None, Some(&error));
                        return;
                    }
                    Ok(None) => {}
                }
                let runtime = PortOpenProject {
                    port: Rc::clone(&port),
                    production: None,
                    quanta,
                    after: Rc::new(|_, _, _| Ok(())),
                };
                let label = path.display().to_string();
                let missing_notice = crate::open::missing_assets_notice(
                    &document.asset_audit.missing,
                    current_language(),
                );
                let missing_count = document.asset_audit.missing.len();
                let facts = OpenArchiveFacts {
                    history_restored: Some(!document.archive.history_dag.is_empty()),
                    assets_included: Some(!document.archive.assets.is_empty()),
                };
                let product_runtime = PENDING_RECOVERY_RUNTIME.with(|slot| {
                    slot.borrow_mut()
                        .take()
                        .and_then(|(id, runtime)| (id == gen_id).then_some(runtime))
                });
                let opened = if let Some(product_runtime) = product_runtime {
                    product_runtime
                        .open_archive(
                            &ui,
                            &label,
                            document.archive,
                            path.parent(),
                            Some(&path),
                        )
                        .map(|()| facts)
                } else {
                    runtime.open_archive_runtime(
                        &ui,
                        &label,
                        document.archive,
                        path.parent(),
                        Some(&path),
                    )
                };
                let facts = match opened {
                    Ok(facts) => facts,
                    Err(message) => {
                        let remaining = recovery_paths_snapshot();
                        ui.set_recovery_prompt_open(!remaining.is_empty());
                        emit_module_receipt(
                            &ui,
                            "autosave-recovery",
                            &[
                                "outcome=error".to_owned(),
                                format!("path={}", path.display()),
                                format!("message={message}"),
                            ],
                            false,
                        );
                        return;
                    }
                };
                if let Some(notice) = &missing_notice {
                    eprintln!("[yeban-app] autosave-recovery missing-assets path={label} {notice}");
                    crate::toast::notify(&ui, notice.clone(), true);
                    ui.set_show_floating_toast(true);
                }
                RECOVERY_PATHS.with(|slot| slot.borrow_mut().retain(|pending| pending != &path));
                let remaining = recovery_paths_snapshot();
                publish_recovery_paths(&ui, &remaining);
                ui.set_recovery_prompt_open(!remaining.is_empty());
                if port.has_project() {
                    // Recovered drafts have NOT been saved to the project file yet:
                    // keep dirty guard unsaved so closing prompts to save.
                    ui.set_save_succeeded(false);
                    ui.set_save_status(
                        if crate::autosave::recovery_original_project_path(&path).is_some() {
                            crate::tr!("已恢复未保存草稿（请立即保存）")
                        } else {
                            crate::tr!(
                                "当前会话是从草稿恢复的，还没有磁盘落点，请先「保存」或「另存为」"
                            )
                        }
                        .into(),
                    );
                }
                let weak_cleanup = ui.as_weak();
                let history_status = facts.history_status().to_owned();
                let assets_status = facts.assets_status().to_owned();
                // ISS-MXXDJ9VF：恢复后立即删除草稿会让首次保存前的再次崩溃彻底丢稿；
                // 保留草稿到首次成功保存（由保存成功路径调用 discard_recovered_draft）。
                crate::autosave::remember_recovered_draft(&path);
                std::thread::spawn(move || {
                    let _ = weak_cleanup.upgrade_in_event_loop(move |ui| {
                        let receipt = module_receipt(
                            "autosave-recovery",
                            &[
                                "outcome=recovered".to_owned(),
                                format!("path={}", path.display()),
                                history_status,
                                assets_status,
                                format!("missingAssets={missing_count}"),
                                "draft=retained-until-save".to_owned(),
                            ],
                        );
                        apply_module_receipt(&ui, &receipt, true);
                    });
                });
            });
        });
    });

    on_ui!(ui, on_recovery_discard, as_weak weak, move |_| {
        let ui = try_upgrade_ui!(weak);
        let paths = recovery_paths_snapshot();
        RECOVERY_PATHS.with(|slot| slot.borrow_mut().clear());
        publish_recovery_paths(&ui, &[]);
        ui.set_recovery_prompt_open(false);
        if paths.is_empty() {
            return;
        }
        let weak_done = weak.clone();
        std::thread::spawn(move || {
            let mut results = Vec::with_capacity(paths.len());
            let mut unresolved = Vec::new();
            for path in paths {
                // T-FIX-2019873：用户放弃完整草稿落 `.discarded`，
                // 与残缺隔离 `.corrupt` 分开；回执 to= 写明最终落点。
                match crate::autosave::rename_discarded_draft(&path) {
                    Ok(target) => results.push(Ok(target)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        // 草稿已被保存/清理删除：按已清除处理，不再回塞死模态。
                        results.push(Ok(path));
                    }
                    Err(error) => {
                        unresolved.push(path.clone());
                        results.push(Err((path, error)));
                    }
                }
            }
            let _ = weak_done.upgrade_in_event_loop(move |ui| {
                for item in results {
                    match item {
                        Ok(target) => {
                            emit_module_receipt(
                                &ui,
                                "autosave-recovery",
                                &[
                                    "outcome=discarded".to_owned(),
                                    format!("to={}", target.display()),
                                ],
                                true,
                            );
                        }
                        Err((path, error)) => {
                            emit_module_receipt(
                                &ui,
                                "autosave-recovery",
                                &[
                                    "outcome=error".to_owned(),
                                    format!("path={}", path.display()),
                                    format!("message={error}"),
                                ],
                                false,
                            );
                        }
                    }
                }
                if !unresolved.is_empty() {
                    RECOVERY_PATHS.with(|slot| *slot.borrow_mut() = unresolved.clone());
                    publish_recovery_paths(&ui, &unresolved);
                    ui.set_recovery_prompt_open(true);
                }
            });
        });
    });

    let weak = ui.as_weak();
    let port = Rc::clone(port);
    let last_written: Rc<std::cell::RefCell<Option<String>>> =
        Rc::new(std::cell::RefCell::new(port.revision_key()));
    let last_generation = Rc::new(std::cell::Cell::new(crate::autosave::save_generation()));
    let heartbeat_written = Rc::clone(&last_written);
    let interval_secs = interval.secs;
    struct AutosaveWallState {
        last_seen_rev: Option<String>,
        last_edit_at: Option<std::time::Instant>,
        streak_start: Option<std::time::Instant>,
        last_attempt_at: Option<std::time::Instant>,
        last_attempt_rev: Option<String>,
    }
    let wall_state = Rc::new(std::cell::RefCell::new(AutosaveWallState {
        last_seen_rev: port.revision_key(),
        last_edit_at: None,
        streak_start: None,
        last_attempt_at: None,
        last_attempt_rev: None,
    }));
    let timer = crate::ui_scheduler::UiTimer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(250),
        move || {
            let ui = try_upgrade_ui!(weak);
            poll_autosave_events(&ui, &heartbeat_written);
            let now = std::time::Instant::now();
            let rev = port.revision_key();
            let dirty = if crate::dirty_guard::is_installed() {
                let (display, graph) = port.display_and_graph();
                let effective = crate::dirty_guard::effective_undo_position(
                    &graph,
                    display.head,
                    display.undone,
                );
                crate::dirty_guard::current_is_dirty_effective(effective)
            } else {
                rev.is_some() && last_written.borrow().as_deref() != rev.as_deref()
            };
            let mut state = wall_state.borrow_mut();
            if !dirty {
                state.last_seen_rev = rev;
                state.last_edit_at = None;
                state.streak_start = None;
                state.last_attempt_rev = None;
                return;
            }
            if state.last_seen_rev != rev {
                state.last_seen_rev = rev.clone();
                state.last_edit_at = Some(now);
                if state.streak_start.is_none() {
                    state.streak_start = Some(now);
                }
            }
            let last_edit_at = state.last_edit_at.unwrap_or(now);
            let streak_start = *state.streak_start.get_or_insert(now);
            let interval_due =
                now.duration_since(streak_start) >= std::time::Duration::from_secs(interval_secs);
            let idle_due = now.duration_since(last_edit_at)
                >= std::time::Duration::from_millis(2000)
                && state.last_attempt_rev.as_ref() != rev.as_ref()
                && state.last_attempt_at.is_none_or(|at| {
                    now.duration_since(at) >= std::time::Duration::from_millis(500)
                });
            if !idle_due && !interval_due {
                return;
            }
            drop(state);
            let outcome = autosave_draft_tick(&ui, &port, &last_written, &last_generation);
            if let DraftTick::Failed(message) = &outcome {
                ui.set_module_status(slint::SharedString::from(crate::trf!(
                    "自动保存草稿失败: {}",
                    message
                )));
                ui.set_module_status_succeeded(false);
                ui.set_autosave_status(crate::tr!("自动保存失败").into());
            }
            let mut state = wall_state.borrow_mut();
            state.last_attempt_at = Some(now);
            match outcome {
                DraftTick::Queued
                | DraftTick::Written(_)
                | DraftTick::SkippedUnchanged
                | DraftTick::SkippedNoTarget
                | DraftTick::DeferredRecoveryPending
                | DraftTick::Failed(_) => {
                    state.last_attempt_rev = rev;
                    state.streak_start = Some(now);
                }
                DraftTick::SkippedInFlight | DraftTick::SkippedRecording => {}
            }
        },
    );
    AUTOSAVE_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
    AUTOSAVE_EVENTS_TIMER.with(|slot| *slot.borrow_mut() = None);
}

/// 推子面的**像素行程**（逻辑像素，Batch 15 #23：由 88px 增至 150px 降低拖动过灵敏）。
pub const MIXER_FADER_TRAVEL_PX: f32 = 150.0;

/// 声相面的**像素行程**（逻辑像素，Batch 15 #23：由 36px 增至 120px 提升左右精调手感）。
pub const MIXER_PAN_TRAVEL_PX: f32 = 120.0;

/// 一次混音手势**寻址的目标** —— 通道条（下标 ＋ 身份）或主控通道条（只有身份）。
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MixerTarget {
    /// 通道条：下标（写视图态那一格用）＋ 身份（提交用）。
    Track {
        /// 本次手势按下那一轨的**下标**（`track-volumes` / `track-pans` 的索引集）。
        index: i32,
        /// 本次手势按下那一轨的身份（26 字符 `EntityId` 文本）。
        track_id: String,
    },
    /// 主控通道条：**只有身份**（理由见本枚举的文档）。
    Master {
        /// `master_bus_track_id` 的 26 字符 `EntityId` 文本。
        track_id: String,
    },
}

/// 一次混音手势（推子 / 声相）的状态。
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MixerGesture {
    /// 没有进行中的手势。
    Idle,
    /// 推子拖动中。
    Fader {
        /// 本次手势寻址的目标（通道条 / 主控）。
        target: MixerTarget,
        /// 手势开始时的音量 (dB) —— 提交时的 `old_val`。
        start_db: f32,
        /// 按下时的指针 y（推子面坐标系）。
        start_y: f32,
        /// 最后一次 `drag` 算出来的音量（提交时的 `new_val`）。
        last_db: f32,
        /// 这一拖是否**真的动过**（收到过至少一个 `drag`）。
        moved: bool,
    },
    /// 声相拖动中。
    Pan {
        /// 本次手势寻址的目标（理由同 [`MixerGesture::Fader::target`]）。
        target: MixerTarget,
        /// 手势开始时的声相 -1.0..=1.0 —— 提交时的 `old_val`。
        start_pan: f32,
        /// 按下时的指针 x（声相面坐标系）。
        start_x: f32,
        /// 最后一次 `drag` 算出来的声相（提交时的 `new_val`；理由同
        last_pan: f32,
        /// 这一拖是否真的动过（理由同 [`MixerGesture::Fader::moved`]）。
        moved: bool,
    },
}

/// 推子：起点**位置**（0.0–1.0）与纵向位移 ⇒ 新位置（纯函数，可单独判据）。
#[must_use]
pub fn dragged_fader_fraction(start_fraction: f32, delta_px: f32) -> f32 {
    let start = start_fraction.clamp(0.0, 1.0);
    if delta_px == 0.0 {
        return start;
    }
    if !delta_px.is_finite() {
        return start;
    }
    (start + delta_px / MIXER_FADER_TRAVEL_PX).clamp(0.0, 1.0)
}

/// 推子**位置 → dB**（`[`FADER_MIN_DB`, `FADER_MAX_DB`]` 上线性）。
#[must_use]
pub fn fader_db_from_fraction(fraction: f32) -> f32 {
    crate::bridge::FADER_MIN_DB
        + fraction.clamp(0.0, 1.0) * (crate::bridge::FADER_MAX_DB - crate::bridge::FADER_MIN_DB)
}

/// 推子：从起点 dB 与**纵向位移**算新的 dB（[`dragged_fader_fraction`] 的 dB 形态）。
#[must_use]
pub fn dragged_fader_db(start_db: f32, delta_px: f32) -> f32 {
    let start_fraction = crate::bridge::volume_fraction(start_db);
    let fraction = dragged_fader_fraction(start_fraction, delta_px);
    if fraction.to_bits() == start_fraction.to_bits() {
        return start_db.clamp(crate::bridge::FADER_MIN_DB, crate::bridge::FADER_MAX_DB);
    }
    fader_db_from_fraction(fraction)
}

/// T-FIX-2004160：**Shift 细调**的每像素 dB（粗拖是 66 ÷ 88 = 0.75 dB/px）。
pub const MIXER_FADER_FINE_DB_PER_PX: f32 = 0.1;

/// 推子**细调**：从起点 dB 与纵向位移算新的 dB。
#[must_use]
pub fn dragged_fader_db_fine(start_db: f32, delta_px: f32) -> f32 {
    let clamped = start_db.clamp(crate::bridge::FADER_MIN_DB, crate::bridge::FADER_MAX_DB);
    if !start_db.is_finite() || !delta_px.is_finite() || delta_px == 0.0 {
        return clamped;
    }
    quantize_fader_db(
        (start_db + delta_px * MIXER_FADER_FINE_DB_PER_PX)
            .clamp(crate::bridge::FADER_MIN_DB, crate::bridge::FADER_MAX_DB),
    )
}

/// 数值输入框的文本 → dB（`None` = 拒绝，调用方必须响亮报错，⛔ 不猜）。
#[must_use]
pub fn fader_db_from_text(text: &str) -> Option<f32> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ascii = trimmed.to_ascii_lowercase();
    let body = if ascii.ends_with("db") {
        trimmed.get(..trimmed.len() - 2)?.trim()
    } else {
        trimmed
    };
    body.parse::<f32>().ok().and_then(fader_db_from_set_value)
}

/// 通道条链首 trim（`input_gain_db`）的 dB 域，与 DSP
pub const TRIM_MIN_DB: f32 = -60.0;
/// trim dB 域上端（与 `TRIM_MIN_DB` 同组）。
pub const TRIM_MAX_DB: f32 = 24.0;

/// trim 数值输入文本 → `(落点 dB, 是否钳位)`。
#[must_use]
pub fn trim_db_from_text(text: &str) -> Option<(f32, bool)> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ascii = trimmed.to_ascii_lowercase();
    let body = if ascii.ends_with("db") {
        trimmed.get(..trimmed.len() - 2)?.trim()
    } else {
        trimmed
    };
    let value = body.parse::<f32>().ok()?;
    if !value.is_finite() {
        return None;
    }
    let clamped = value.clamp(TRIM_MIN_DB, TRIM_MAX_DB);
    Some((clamped, clamped != value))
}

/// 声相：从起点 `pan` 与**横向位移**算新的 `pan`（纯函数，可单独判据）。
#[must_use]
pub fn dragged_pan(start_pan: f32, delta_px: f32) -> f32 {
    let start = if start_pan.is_finite() {
        start_pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if delta_px == 0.0 || !delta_px.is_finite() {
        return start;
    }
    (start + delta_px / MIXER_PAN_TRAVEL_PX * 2.0).clamp(-1.0, 1.0)
}

/// 声相 UIA `SetValue` 的纯函数：百分比（`-100..=100`，与 `accessible-value-minimum/
#[must_use]
pub fn pan_from_set_value(value: f32) -> Option<f32> {
    // T-FIX-2016744（裁决 3931 F-02）：越界不得静默钳位。域外（含非有限）
    // 一律 None，调用方走 report_rejected_with_reason 可见拒绝、值保持不变；
    // 轨道声相与主控声相共用本函数，两处口径一致。
    if !value.is_finite() || !(-100.0..=100.0).contains(&value) {
        return None;
    }
    Some(value / 100.0)
}

/// 声相 `f32` → 千分之一整数（**唯一**口径，与投影同源：`bridge.rs:2093`）。
pub(super) fn pan_millis_of(pan: f32) -> i32 {
    (f64::from(pan) * 1000.0).round() as i32
}

/// 音量 dB → 界面文本（**唯一**口径，与投影同源：`bridge.rs:2114` 的 `{:.1}`）。
pub(super) fn volume_display_of(volume_db: f32) -> String {
    format!("{volume_db:.1}")
}

/// 把某一轨的**视图态预览**写进界面（拖动期唯一的写入面）。
pub(super) fn preview_track_volume(ui: &MainWindow, index: i32, volume_db: f32) {
    let index = ok_or_return!(usize::try_from(index));
    let volumes_model = ui.get_track_volumes();
    let fractions_model = ui.get_track_volume_fractions();
    if index >= volumes_model.row_count() || index >= fractions_model.row_count() {
        return;
    }
    let display = volume_display_of(volume_db);
    let fraction = crate::bridge::volume_fraction(volume_db);
    if let Some(vec_model) = volumes_model
        .as_any()
        .downcast_ref::<VecModel<slint::SharedString>>()
    {
        vec_model.set_row_data(index, display.into());
    } else {
        let mut volumes = read_strings(&volumes_model);
        volumes[index] = display;
        ui.set_track_volumes(strings(&volumes));
    }
    if let Some(vec_model) = fractions_model.as_any().downcast_ref::<VecModel<f32>>() {
        vec_model.set_row_data(index, fraction);
    } else {
        let mut fractions = read_lengths(&fractions_model);
        fractions[index] = fraction;
        ui.set_track_volume_fractions(lengths(&fractions));
    }
    let rounded_db = (volume_db * 10.0).round() / 10.0;
    let tracks_model = ui.get_tracks();
    if let Some(vec_model) = tracks_model
        .as_any()
        .downcast_ref::<VecModel<crate::ui::TrackData>>()
        && let Some(mut row) = vec_model.row_data(index)
    {
        row.volume_db = rounded_db;
        vec_model.set_row_data(index, row);
    }
}

/// 60 Hz playback-follow writer for `TrackPan` automation lanes (in-place `VecModel` updates).
pub(super) fn apply_track_pan_mirror(ui: &MainWindow, pans: &[f32]) {
    let pans_model = ui.get_track_pans();
    let pan_values_model = ui.get_track_pan_values();
    if pans_model.row_count() != pans.len() || pan_values_model.row_count() != pans.len() {
        return;
    }
    let tracks_model = ui.get_tracks();
    let tracks = some_or_return!(
        tracks_model
            .as_any()
            .downcast_ref::<VecModel<crate::ui::TrackData>>()
    );
    if tracks.row_count() != pans.len() {
        return;
    }
    let pans_vec = pans_model
        .as_any()
        .downcast_ref::<VecModel<slint::SharedString>>();
    let pan_values_vec = pan_values_model.as_any().downcast_ref::<VecModel<f32>>();
    for (index, &pan) in pans.iter().enumerate() {
        if !pan.is_finite() {
            continue;
        }
        let pan = pan.clamp(-1.0, 1.0);
        let Some(mut row) = tracks.row_data(index) else {
            continue;
        };
        let prev_pan = pan_values_vec
            .and_then(|vec| vec.row_data(index))
            .unwrap_or(f32::NAN);
        if prev_pan.to_bits() == pan.to_bits() {
            continue;
        }
        let pan_label = crate::bridge::pan_display(pan_millis_of(pan));
        row.pan = pan_label.as_str().into();
        tracks.set_row_data(index, row);
        if let Some(vec) = pan_values_vec {
            vec.set_row_data(index, pan);
        }
        if let Some(vec) = pans_vec {
            vec.set_row_data(index, pan_label.into());
        }
    }
}

/// 60 Hz playback-follow writer for `DeviceParam` automation lanes on the selected track.
pub(super) fn apply_device_param_mirror(ui: &MainWindow, updates: &[(String, String, f32)]) {
    let params_model = ui.get_device_params();
    let Some(params_vec) = params_model
        .as_any()
        .downcast_ref::<VecModel<crate::ui::DeviceParamView>>()
    else {
        return;
    };
    let count = params_vec.row_count();
    for (dev_id, param_name, value) in updates {
        for idx in 0..count {
            let Some(mut row) = params_vec.row_data(idx) else {
                continue;
            };
            if row.device_id.as_str() != dev_id.as_str() {
                continue;
            }
            if row.name.as_str() == param_name.as_str() && row.value.to_bits() != value.to_bits() {
                row.value = *value;
                row.value_text = format!("{value:.2}").into();
                params_vec.set_row_data(idx, row);
            } else if row.second_name.as_str() == param_name.as_str()
                && row.second_value.to_bits() != value.to_bits()
            {
                row.second_value = *value;
                row.second_value_text = format!("{value:.2}").into();
                params_vec.set_row_data(idx, row);
            }
        }
    }
}

/// 旋钮拖动预览回读（T-FIX-2020683）：只更新设备卡模型的数值与读数
/// 文本，不提交、不入历史；松手 committed 后投影以权威值覆盖。
/// 主参数与第 3..N extra 参数同口径，格式化与投影一致。
pub(super) fn apply_device_param_preview(ui: &MainWindow, device: &str, param: &str, value: f32) {
    if !value.is_finite() {
        return;
    }
    let params_model = ui.get_device_params();
    if let Some(params_vec) = params_model
        .as_any()
        .downcast_ref::<VecModel<crate::ui::DeviceParamView>>()
    {
        for idx in 0..params_vec.row_count() {
            let Some(mut row) = params_vec.row_data(idx) else {
                continue;
            };
            if row.device_id.as_str() != device {
                continue;
            }
            if row.name.as_str() == param {
                row.value = value;
                row.value_text =
                    crate::bridge::device_param_preview_text(param, value, row.unit.as_str())
                        .into();
                params_vec.set_row_data(idx, row);
            } else if row.second_name.as_str() == param {
                row.second_value = value;
                row.second_value_text = crate::bridge::device_param_preview_text(
                    param,
                    value,
                    row.second_unit.as_str(),
                )
                .into();
                params_vec.set_row_data(idx, row);
            }
        }
    }
    let extra_model = ui.get_device_extra_params();
    let Some(extra_vec) = extra_model
        .as_any()
        .downcast_ref::<VecModel<slint::ModelRc<crate::ui::DeviceExtraParamView>>>()
    else {
        return;
    };
    for idx in 0..extra_vec.row_count() {
        let Some(inner) = extra_vec.row_data(idx) else {
            continue;
        };
        let Some(inner_vec) = inner
            .as_any()
            .downcast_ref::<VecModel<crate::ui::DeviceExtraParamView>>()
        else {
            continue;
        };
        for j in 0..inner_vec.row_count() {
            let Some(mut row) = inner_vec.row_data(j) else {
                continue;
            };
            if row.device_id.as_str() == device && row.name.as_str() == param {
                row.value = value;
                row.value_text =
                    crate::bridge::device_param_preview_text(param, value, row.unit.as_str())
                        .into();
                inner_vec.set_row_data(j, row);
            }
        }
    }
}

/// 播放期的**推子跟随**写入面：把每一轨的当前 dB 一次写进三个消费面
pub(super) fn apply_track_volume_mirror(ui: &MainWindow, volumes_db: &[f32]) {
    let volumes_model = ui.get_track_volumes();
    let fractions_model = ui.get_track_volume_fractions();
    if volumes_model.row_count() != volumes_db.len()
        || fractions_model.row_count() != volumes_db.len()
    {
        return;
    }
    let tracks_model = ui.get_tracks();
    let tracks = some_or_return!(
        tracks_model
            .as_any()
            .downcast_ref::<VecModel<crate::ui::TrackData>>()
    );
    if tracks.row_count() != volumes_db.len() {
        return;
    }
    if let (Some(volumes_vec), Some(fractions_vec)) = (
        volumes_model
            .as_any()
            .downcast_ref::<VecModel<slint::SharedString>>(),
        fractions_model.as_any().downcast_ref::<VecModel<f32>>(),
    ) {
        for (index, volume_db) in volumes_db.iter().enumerate() {
            if !volume_db.is_finite() {
                continue;
            }
            let fraction = crate::bridge::volume_fraction(*volume_db);
            let fraction_same = fractions_vec
                .row_data(index)
                .is_some_and(|cur| cur.to_bits() == fraction.to_bits());
            let Some(mut row) = tracks.row_data(index) else {
                continue;
            };
            let db_same = row.volume_db.to_bits() == volume_db.to_bits();
            if db_same
                && fraction_same
                && volumes_vec
                    .row_data(index)
                    .is_some_and(|cur| !cur.is_empty())
            {
                continue;
            }
            let display = volume_display_of(*volume_db);
            if volumes_vec
                .row_data(index)
                .is_none_or(|cur| cur.as_str() != display)
            {
                volumes_vec.set_row_data(index, display.into());
            }
            if !fraction_same {
                fractions_vec.set_row_data(index, fraction);
            }
            if !db_same {
                row.volume_db = *volume_db;
                tracks.set_row_data(index, row);
            }
        }
        return;
    }
    let mut volumes = read_strings(&volumes_model);
    let mut fractions = read_lengths(&fractions_model);
    let mut strings_changed = false;
    let mut fractions_changed = false;
    for (index, volume_db) in volumes_db.iter().enumerate() {
        if !volume_db.is_finite() {
            continue;
        }
        let display = volume_display_of(*volume_db);
        if volumes[index] != display {
            volumes[index] = display;
            strings_changed = true;
        }
        let fraction = crate::bridge::volume_fraction(*volume_db);
        if fractions[index].to_bits() != fraction.to_bits() {
            fractions[index] = fraction;
            fractions_changed = true;
        }
        let Some(mut row) = tracks.row_data(index) else {
            continue;
        };
        if row.volume_db.to_bits() != volume_db.to_bits() {
            row.volume_db = *volume_db;
            tracks.set_row_data(index, row);
        }
    }
    if strings_changed {
        ui.set_track_volumes(strings(&volumes));
    }
    if fractions_changed {
        ui.set_track_volume_fractions(lengths(&fractions));
    }
}

/// 同 [`preview_track_volume`]，写声相数组（文本与千分位整数同源）。
pub(super) fn preview_track_pan(ui: &MainWindow, index: i32, pan: f32) {
    let index = ok_or_return!(usize::try_from(index));
    let pans_model = ui.get_track_pans();
    if index >= pans_model.row_count() {
        return;
    }
    let clamped = pan.clamp(-1.0, 1.0);
    let pan_label = crate::bridge::pan_display(pan_millis_of(clamped));
    if let Some(vec_model) = pans_model
        .as_any()
        .downcast_ref::<VecModel<slint::SharedString>>()
    {
        vec_model.set_row_data(index, pan_label.as_str().into());
    } else {
        let mut pans = read_strings(&pans_model);
        pans[index] = pan_label.clone();
        ui.set_track_pans(strings(&pans));
    }
    let pan_values_model = ui.get_track_pan_values();
    if index < pan_values_model.row_count() {
        if let Some(vec_model) = pan_values_model.as_any().downcast_ref::<VecModel<f32>>() {
            vec_model.set_row_data(index, clamped);
        } else {
            let mut pan_values = read_lengths(&pan_values_model);
            pan_values[index] = clamped;
            ui.set_track_pan_values(lengths(&pan_values));
        }
    }
    let tracks_model = ui.get_tracks();
    if let Some(vec_model) = tracks_model
        .as_any()
        .downcast_ref::<VecModel<crate::ui::TrackData>>()
        && let Some(mut row) = vec_model.row_data(index)
    {
        row.pan = pan_label.into();
        vec_model.set_row_data(index, row);
    }
}

/// **主控通道条**的视图态预览（音量）：只写那两个**标量**属性。
pub(super) fn preview_master_volume(ui: &MainWindow, volume_db: f32) {
    ui.set_master_volume_display(volume_display_of(volume_db).into());
    ui.set_master_volume_fraction(crate::bridge::volume_fraction(volume_db));
}

/// **主控通道条**的视图态预览（声相）：写 `master-pan`（口径同 [`preview_track_pan`]）。
pub(super) fn preview_master_pan(ui: &MainWindow, pan: f32) {
    ui.set_master_pan(crate::bridge::pan_display(pan_millis_of(pan)).into());
    ui.set_master_pan_value(pan.clamp(-1.0, 1.0));
}

/// 按**目标**分派音量预览（[`cancel_mixer_gesture`] 与收尾路径的唯一入口）。
pub(super) fn preview_target_volume(ui: &MainWindow, target: &MixerTarget, volume_db: f32) {
    match target {
        MixerTarget::Track { index, .. } => preview_track_volume(ui, *index, volume_db),
        MixerTarget::Master { .. } => preview_master_volume(ui, volume_db),
    }
}

/// 按**目标**分派声相预览（理由同 [`preview_target_volume`]）。
pub(super) fn preview_target_pan(ui: &MainWindow, target: &MixerTarget, pan: f32) {
    match target {
        MixerTarget::Track { index, .. } => preview_track_pan(ui, *index, pan),
        MixerTarget::Master { .. } => preview_master_pan(ui, pan),
    }
}

/// 权威工程里**主总线**的身份文本（26 字符 `EntityId`）。
pub(super) fn master_track_id(port: &UndoPort) -> Option<String> {
    port.with_project(|project| {
        let id = project.master_bus_track_id;
        if id.is_nil() {
            return None;
        }
        project.tracks.get(&id)?;
        Some(id.to_canonical_string())
    })
    .flatten()
}

/// **推子拖动**的唯一实现（粗拖与 Shift 细调共用）。
pub(super) fn apply_track_fader_drag(
    ui: &MainWindow,
    gesture: &RefCell<MixerGesture>,
    index: i32,
    pointer_y: f32,
    fine: bool,
) {
    if !ui.get_mixer_drag_active() {
        return;
    }
    let (gesture_index, track_id, start_db, start_y) = match &*gesture.borrow() {
        MixerGesture::Fader {
            target:
                MixerTarget::Track {
                    index: gesture_index,
                    track_id,
                },
            start_db,
            start_y,
            ..
        } => (*gesture_index, track_id.clone(), *start_db, *start_y),
        _ => return,
    };
    if gesture_index != index {
        return;
    }
    if track_id_at(ui, index).as_deref() != Some(track_id.as_str()) {
        return;
    }
    let next_db = if fine {
        dragged_fader_db_fine(start_db, start_y - pointer_y)
    } else {
        dragged_fader_db(start_db, start_y - pointer_y)
    };
    {
        let mut state = gesture.borrow_mut();
        if let MixerGesture::Fader { last_db, moved, .. } = &mut *state {
            *moved = true;
            *last_db = next_db;
        }
    }
    preview_track_volume(ui, index, next_db);
}

/// 权威工程里按**身份文本**取音轨的音量 / 声相 / 静音 / 独奏读数。
pub(super) fn mixer_track_state(port: &UndoPort, track_id: &str) -> Option<MixerTrackState> {
    let parsed = track_id.parse::<yeban_model::EntityId>().ok()?;
    port.with_project(|project| {
        project.tracks.get(&parsed).map(|track| MixerTrackState {
            volume_db: track.volume_db,
            pan: track.pan,
            mute: track.mute,
            solo: track.solo,
            solo_safe: track.solo_safe,
            invert_polarity: track.invert_polarity.unwrap_or(false),
        })
    })
    .flatten()
}

/// [`mixer_track_state`] 的读数（四格，全是模型字段的原文）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MixerTrackState {
    /// `TrackV3::volume_db`。
    pub(super) volume_db: f32,
    /// `TrackV3::pan`。
    pub(super) pan: f32,
    /// `TrackV3::mute`。
    pub(super) mute: bool,
    /// `TrackV3::solo`。
    pub(super) solo: bool,
    /// `TrackV3::solo_safe`（T-FIX-2005645）。
    pub(super) solo_safe: bool,
    /// `TrackV3::invert_polarity`（T-FIX-2012329；`None` 解出 `false`）。
    pub(super) invert_polarity: bool,
}

/// **开始**一次混音手势：把记录写进宿主，最后写"进行中"标志。
pub(super) fn begin_mixer_gesture(
    ui: &MainWindow,
    gesture: &Rc<RefCell<MixerGesture>>,
    next: MixerGesture,
) {
    *gesture.borrow_mut() = next;
    ui.set_mixer_drag_active(true);
}

/// **一次混音手势的收尾**（松开 / 指针离开窗口 / `Escape` 三条路径的唯一落点）。
pub(super) fn end_mixer_gesture(
    ui: &MainWindow,
    gesture: &Rc<RefCell<MixerGesture>>,
) -> MixerGesture {
    if !ui.get_mixer_drag_active() {
        *gesture.borrow_mut() = MixerGesture::Idle;
        return MixerGesture::Idle;
    }
    let taken = std::mem::replace(&mut *gesture.borrow_mut(), MixerGesture::Idle);
    ui.set_mixer_drag_active(false);
    taken
}

/// `Escape`（`Action::Cancel`）在**有混音手势在手**时的收尾：取消这一拖并写回起点值。
pub(super) fn cancel_mixer_gesture(ui: &MainWindow, gesture: &Rc<RefCell<MixerGesture>>) -> bool {
    match end_mixer_gesture(ui, gesture) {
        MixerGesture::Idle => false,
        MixerGesture::Fader {
            target, start_db, ..
        } => {
            preview_target_volume(ui, &target, start_db);
            true
        }
        MixerGesture::Pan {
            target, start_pan, ..
        } => {
            preview_target_pan(ui, &target, start_pan);
            true
        }
    }
}

/// **双击复位**要写回中性的那个**字段**（推子 vs 声相）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum MixerResetField {
    /// `TrackV3::volume_db` → `0 dB`。
    Volume,
    /// `TrackV3::pan` → 中央。
    Pan,
}

/// **双击复位**的落点（四个 `on_mixer_*_reset` 回调共用的**唯一**实现）。
pub const FADER_A11Y_STEP_DB: f32 = 0.1;

/// 推子无障碍步进：方向键 / PageUp/PageDown 的纯函数（可单独判据）。
#[must_use]
pub fn stepped_fader_db(start_db: f32, units: i32) -> f32 {
    if !start_db.is_finite() {
        return start_db;
    }
    let delta = units as f32 * FADER_A11Y_STEP_DB;
    quantize_fader_db(
        (start_db + delta).clamp(crate::bridge::FADER_MIN_DB, crate::bridge::FADER_MAX_DB),
    )
}

/// 推子 UIA `set-value` 的纯函数：非有限值 ⇒ `None`（调用方响亮拒绝）；
#[must_use]
pub fn fader_db_from_set_value(value: f32) -> Option<f32> {
    if !value.is_finite() {
        return None;
    }
    Some(quantize_fader_db(value.clamp(
        crate::bridge::FADER_MIN_DB,
        crate::bridge::FADER_MAX_DB,
    )))
}

/// 0.1 dB 量化（与界面 `{:.1}` 文本同一精度；避免 UIA 读回与工程值差最后一位）。
pub(super) fn quantize_fader_db(value: f32) -> f32 {
    (value * 10.0).round() / 10.0
}

/// 混音台纯标量提交（单轨/主总线音量、声相、静音、独奏、极性、双击复位）的轻量刷新（#4）：
/// 仅原地更新目标轨（或主总线）的混音标量单元格 + 撤销/脏状态，跳过全量 `ViewState` 重建与
/// 146 项 UI 属性写入；若目标轨存在开启读取的音量/声相自动化泳道，回退到 `TRACKS_MIXER` 域投影以保求值口径一致。
pub(super) fn refresh_undo_window_mixer_scalar(
    ui: &MainWindow,
    port: &UndoPort,
    track_id: yeban_model::EntityId,
) {
    refresh_save_status_after_edit(ui, port);
    apply_undo(ui, port);
    ui.set_instrument_install_status("".into());
    clear_own_rejection_status(ui);

    enum ScalarSnapshot {
        Master {
            volume_db: f32,
            pan: f32,
            mute: bool,
            solo: bool,
            has_vol_auto: bool,
            has_pan_auto: bool,
        },
        Track {
            id_text: String,
            volume_db: f32,
            pan: f32,
            mute: bool,
            solo: bool,
            invert_polarity: bool,
            has_vol_auto: bool,
            has_pan_auto: bool,
        },
        NeedsFullMixerProjection,
    }

    let snapshot = port.with_project(|project| {
        let Some(track) = project.tracks.get(&track_id) else {
            return ScalarSnapshot::NeedsFullMixerProjection;
        };
        let has_vol_auto = track.automation_lanes.values().any(|lane| {
            lane.read_enabled
                && !lane.points.is_empty()
                && matches!(
                    lane.target,
                    yeban_model::AutomationTarget::TrackVolume { .. }
                )
        });
        let has_pan_auto = track.automation_lanes.values().any(|lane| {
            lane.read_enabled
                && !lane.points.is_empty()
                && matches!(lane.target, yeban_model::AutomationTarget::TrackPan { .. })
        });
        if track_id == project.master_bus_track_id {
            ScalarSnapshot::Master {
                volume_db: track.volume_db,
                pan: track.pan,
                mute: track.mute,
                solo: track.solo,
                has_vol_auto,
                has_pan_auto,
            }
        } else {
            ScalarSnapshot::Track {
                id_text: track_id.to_canonical_string(),
                volume_db: track.volume_db,
                pan: track.pan,
                mute: track.mute,
                solo: track.solo,
                invert_polarity: track.invert_polarity.unwrap_or(false),
                has_vol_auto,
                has_pan_auto,
            }
        }
    });

    match snapshot {
        Some(ScalarSnapshot::Master {
            volume_db,
            pan,
            mute,
            solo,
            has_vol_auto,
            has_pan_auto,
        }) => {
            if !has_vol_auto {
                preview_master_volume(ui, volume_db);
            }
            if !has_pan_auto {
                preview_master_pan(ui, pan);
            }
            set_val_if_changed(ui.get_master_mute(), mute, |v| ui.set_master_mute(v));
            set_val_if_changed(ui.get_master_solo(), solo, |v| ui.set_master_solo(v));
        }
        Some(ScalarSnapshot::Track {
            id_text,
            volume_db,
            pan,
            mute,
            solo,
            invert_polarity,
            has_vol_auto,
            has_pan_auto,
        }) => {
            let track_ids = ui.get_track_ids();
            let Some(index) = track_ids
                .iter()
                .position(|id| id.as_str() == id_text.as_str())
            else {
                refresh_undo_window_domains(ui, port, Some(ProjectionDirtyDomains::TRACKS_MIXER));
                return;
            };
            let idx_i32 = index as i32;
            if !has_vol_auto {
                preview_track_volume(ui, idx_i32, volume_db);
            }
            if !has_pan_auto {
                preview_track_pan(ui, idx_i32, pan);
            }
            preview_mixer_switch(ui, idx_i32, MixerSwitch::Mute, mute);
            preview_mixer_switch(ui, idx_i32, MixerSwitch::Solo, solo);
            let tracks_model = ui.get_tracks();
            if let Some(vec_model) = tracks_model
                .as_any()
                .downcast_ref::<VecModel<crate::ui::TrackData>>()
                && let Some(mut row) = vec_model.row_data(index)
                && (row.muted != mute
                    || row.soloed != solo
                    || row.polarity_inverted != invert_polarity)
            {
                row.muted = mute;
                row.soloed = solo;
                row.polarity_inverted = invert_polarity;
                vec_model.set_row_data(index, row);
            }
        }
        Some(ScalarSnapshot::NeedsFullMixerProjection) | None => {
            refresh_undo_window_domains(ui, port, Some(ProjectionDirtyDomains::TRACKS_MIXER));
        }
    }
}

pub(super) fn commit_mixer_reset(
    ui: &MainWindow,
    port: &UndoPort,
    target: &MixerTarget,
    field: MixerResetField,
) {
    let track_id = match target {
        MixerTarget::Track { track_id, .. } | MixerTarget::Master { track_id } => track_id.clone(),
    };
    let Some(state) = mixer_track_state(port, &track_id) else {
        return;
    };
    let owner = match target {
        MixerTarget::Track { .. } => "track",
        MixerTarget::Master { .. } => "master",
    };
    match field {
        MixerResetField::Volume => {
            if state.volume_db.to_bits() == 0.0_f32.to_bits() {
                return;
            }
            let label = format!("mixer: reset {owner} volume");
            let _ = commit_mixer_fader_volume(
                ui,
                port,
                target,
                state.volume_db,
                0.0,
                &label,
                "复位到默认值",
            );
        }
        MixerResetField::Pan => {
            if state.pan.to_bits() == 0.0_f32.to_bits() {
                return;
            }
            let label = format!("mixer: reset {owner} pan");
            let _ = commit_mixer_pan(ui, port, target, state.pan, 0.0, &label, "复位到默认值");
        }
    }
}

/// 双击复位与 UIA 步进 / set-value 共用的**单次音量提交**（唯一工程写入路径）。
pub(super) fn commit_mixer_fader_volume(
    ui: &MainWindow,
    port: &UndoPort,
    target: &MixerTarget,
    old_db: f32,
    new_db: f32,
    commit_label: &str,
    reject_label: &str,
) -> bool {
    if old_db.to_bits() == new_db.to_bits() {
        return true;
    }
    let track_id = match target {
        MixerTarget::Track { track_id, .. } | MixerTarget::Master { track_id } => track_id,
    };
    let id = ok_or_return!(track_id.parse::<yeban_model::EntityId>(), false);
    let automation_target = yeban_model::AutomationTarget::TrackVolume { track_id: id };
    let static_old_db = port
        .with_project(|project| project.tracks.get(&id).map(|track| track.volume_db))
        .flatten()
        .unwrap_or(old_db);
    let mut ops = Vec::new();
    if static_old_db.to_bits() != new_db.to_bits() {
        ops.push(yeban_model::Op::SetParam {
            target: automation_target,
            old_val: static_old_db,
            new_val: new_db,
        });
    }
    let mut is_auto_record = false;
    if matches!(target, MixerTarget::Track { .. }) {
        let tick = playhead_tick(ui);
        let auto_ops = port
            .with_project(|project| {
                crate::bridge::record_automation_touch_ops(
                    project,
                    &automation_target,
                    tick,
                    new_db,
                )
            })
            .unwrap_or_default();
        if !auto_ops.is_empty() {
            ops.extend(auto_ops);
            is_auto_record = true;
        }
    }
    if !is_auto_record
        && let Some(lane_op) = port
            .with_project(|project| {
                crate::bridge::fader_shift_volume_lane_op(
                    project,
                    automation_target,
                    old_db,
                    new_db,
                )
            })
            .flatten()
    {
        ops.push(lane_op);
    }
    if ops.is_empty() {
        return true;
    }
    let pure_scalar = !is_auto_record && ops.len() == 1;
    let res = if is_auto_record {
        port.commit_ops_with_origin(
            now_ms(),
            yeban_model::OpOrigin::AutomationRecord,
            "record automation: track volume",
            ops,
        )
    } else {
        port.commit_ops(now_ms(), commit_label, ops)
    };
    if res.is_err() {
        report_rejected(ui, reject_label);
        return false;
    }
    if pure_scalar {
        refresh_undo_window_mixer_scalar(ui, port, id);
    } else {
        refresh_undo_window_domains(
            ui,
            port,
            Some(
                ProjectionDirtyDomains::TRACKS_MIXER
                    .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
            ),
        );
    }
    true
}

/// 拖动收尾与 UIA `SetValue` 共用的**单次声相提交**（唯一工程写入路径）。
pub(super) fn commit_mixer_pan(
    ui: &MainWindow,
    port: &UndoPort,
    target: &MixerTarget,
    old_pan: f32,
    new_pan: f32,
    commit_label: &str,
    reject_label: &str,
) -> bool {
    if old_pan.to_bits() == new_pan.to_bits() {
        return true;
    }
    let track_id = match target {
        MixerTarget::Track { track_id, .. } | MixerTarget::Master { track_id } => track_id,
    };
    let id = ok_or_return!(track_id.parse::<yeban_model::EntityId>(), false);
    let automation_target = yeban_model::AutomationTarget::TrackPan { track_id: id };
    let mut ops = vec![yeban_model::Op::SetParam {
        target: automation_target,
        old_val: old_pan,
        new_val: new_pan,
    }];
    let mut is_auto_record = false;
    // T-FIX-2016743（裁决 3931 F-01）：武装 Touch 泳道在停止态的 UIA 写入也必须
    // 生成 touch 点位。`track_pan_values`（UIA 读回源）恒取自动化求值，旧代码只在
    // 播放中写点位，停止时仅提交静态值，读回仍为旧自动化值而名称已是新值，造成
    // name/value 分叉。`record_automation_touch_ops` 本身只在写模式非 Off 时出点，
    // 未武装轨不受影响。
    if matches!(target, MixerTarget::Track { .. }) {
        let tick = playhead_tick(ui);
        let auto_ops = port
            .with_project(|project| {
                crate::bridge::record_automation_touch_ops(
                    project,
                    &automation_target,
                    tick,
                    new_pan,
                )
            })
            .unwrap_or_default();
        if !auto_ops.is_empty() {
            ops.extend(auto_ops);
            is_auto_record = true;
        }
    }
    let pure_scalar = !is_auto_record && ops.len() == 1;
    let res = if is_auto_record {
        port.commit_ops_with_origin(
            now_ms(),
            yeban_model::OpOrigin::AutomationRecord,
            "record automation: track pan",
            ops,
        )
    } else {
        port.commit_ops(now_ms(), commit_label, ops)
    };
    if res.is_err() {
        report_rejected(ui, reject_label);
        return false;
    }
    if pure_scalar {
        refresh_undo_window_mixer_scalar(ui, port, id);
    } else {
        refresh_undo_window_domains(
            ui,
            port,
            Some(
                ProjectionDirtyDomains::TRACKS_MIXER
                    .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
            ),
        );
    }
    true
}

/// **混音台写入面的接线**（唯一实现；`main.rs` 与 `live_surface` 调的是同一个函数）。
pub fn wire_mixer_edit(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let gesture = Rc::new(RefCell::new(MixerGesture::Idle));

    ui.on_mixer_fader_grab({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |index, pointer_y| {
            let ui = upgrade_ui!(weak);
            let Some(track_id) = track_id_at(&ui, index) else {
                end_mixer_gesture(&ui, &gesture);
                return;
            };
            match mixer_track_state(&port, &track_id) {
                Some(state) => {
                    let start_db = if ui.get_playing() {
                        let tick = playhead_tick(&ui);
                        track_id
                            .parse::<yeban_model::EntityId>()
                            .ok()
                            .and_then(|id| {
                                port.with_project(|project| {
                                    project
                                        .automation_value_at(
                                            &yeban_model::AutomationTarget::TrackVolume {
                                                track_id: id,
                                            },
                                            tick,
                                        )
                                        .ok()
                                        .flatten()
                                })
                                .flatten()
                            })
                            .unwrap_or(state.volume_db)
                    } else {
                        state.volume_db
                    };
                    begin_mixer_gesture(
                        &ui,
                        &gesture,
                        MixerGesture::Fader {
                            target: MixerTarget::Track { index, track_id },
                            start_db,
                            start_y: pointer_y,
                            last_db: start_db,
                            moved: false,
                        },
                    )
                }
                None => {
                    end_mixer_gesture(&ui, &gesture);
                }
            }
        }
    });
    ui.on_mixer_fader_drag({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move |index, pointer_y| {
            let ui = upgrade_ui!(weak);
            apply_track_fader_drag(&ui, &gesture, index, pointer_y, false);
        }
    });
    ui.on_mixer_fader_drag_shift({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move |index, pointer_y, fine| {
            let ui = upgrade_ui!(weak);
            apply_track_fader_drag(&ui, &gesture, index, pointer_y, fine);
        }
    });
    ui.on_mixer_fader_release({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |index| {
            let ui = upgrade_ui!(weak);
            let taken = end_mixer_gesture(&ui, &gesture);
            let MixerGesture::Fader {
                target:
                    MixerTarget::Track {
                        index: gesture_index,
                        track_id,
                    },
                start_db,
                last_db,
                moved,
                ..
            } = taken
            else {
                return;
            };
            if !moved {
                return;
            }
            if gesture_index != index {
                return;
            }
            if track_id_at(&ui, index).as_deref() != Some(track_id.as_str()) {
                return;
            }
            if last_db.to_bits() == start_db.to_bits() {
                return;
            }
            let target = MixerTarget::Track {
                index: gesture_index,
                track_id,
            };
            commit_mixer_fader_volume(
                &ui,
                &port,
                &target,
                start_db,
                last_db,
                "mixer: set track volume",
                "音量调整",
            );
        }
    });
    on_ui!(ui, on_mixer_fader_text, weak, port, move |index, text| {
        let ui = upgrade_ui!(weak);
        let Some(track_id) = track_id_at(&ui, index) else {
            report_rejected(&ui, "音量输入");
            return;
        };
        let Some(state) = mixer_track_state(&port, &track_id) else {
            report_rejected(&ui, "音量输入");
            return;
        };
        let Some(next_db) = fader_db_from_text(&text) else {
            report_rejected(&ui, "音量输入");
            return;
        };
        let target = MixerTarget::Track { index, track_id };
        commit_mixer_fader_volume(
            &ui,
            &port,
            &target,
            state.volume_db,
            next_db,
            "mixer: set track volume",
            "音量输入",
        );
    });

    on_ui!(ui, on_mixer_trim_set, weak, port, move |index, text| {
        let ui = upgrade_ui!(weak);
        let Some(track_id) = track_id_at(&ui, index) else {
            report_rejected(&ui, "输入增益");
            return;
        };
        let Some((value, was_clamped)) = trim_db_from_text(&text) else {
            report_rejected(&ui, "输入增益");
            return;
        };
        if was_clamped {
            let reason = format!(
                "输入增益超出 {}…{} dB，已钳到 {value:.1} dB",
                TRIM_MIN_DB, TRIM_MAX_DB
            );
            eprintln!("[yeban-app] WARN: {reason}");
            report_notice(&ui, &reason, false);
        }
        let Some(resolved) = port.with_project(|project| {
            let track = some_or_return!(
                track_id
                    .parse::<yeban_model::EntityId>()
                    .ok()
                    .and_then(|id| project.tracks.get(&id)),
                Err(None)
            );
            let canonical_id = track.id;
            match find_device_param_exact(track, "channel strip", "input_gain_db", false) {
                Some((slot_index, param_index, old_val)) => {
                    Ok((canonical_id, slot_index, param_index, old_val))
                }
                None => Err(Some(
                    "这条轨没有通道条输入增益参数（Channel Strip / input_gain_db）",
                )),
            }
        }) else {
            report_rejected(&ui, "输入增益");
            return;
        };
        let (canonical_id, slot_index, param_index, old_val) = match resolved {
            Ok(v) => v,
            Err(Some(reason)) => {
                report_rejected_with_reason(&ui, "输入增益", reason);
                return;
            }
            Err(None) => {
                report_rejected(&ui, "输入增益");
                return;
            }
        };
        let op = yeban_model::Op::SetParam {
            target: yeban_model::project::AutomationTarget::DeviceParam {
                track_id: canonical_id,
                slot_index,
                param_index,
            },
            old_val,
            new_val: value,
        };
        aether_commit(&ui, &port, vec![op], "aether: 通道条输入增益");
    });

    ui.on_mixer_pan_grab({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |index, pointer_x| {
            let ui = upgrade_ui!(weak);
            let Some(track_id) = track_id_at(&ui, index) else {
                end_mixer_gesture(&ui, &gesture);
                return;
            };
            match mixer_track_state(&port, &track_id) {
                Some(state) => begin_mixer_gesture(
                    &ui,
                    &gesture,
                    MixerGesture::Pan {
                        target: MixerTarget::Track { index, track_id },
                        start_pan: state.pan,
                        start_x: pointer_x,
                        last_pan: state.pan,
                        moved: false,
                    },
                ),
                None => {
                    end_mixer_gesture(&ui, &gesture);
                }
            }
        }
    });
    ui.on_mixer_pan_drag({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move |index, pointer_x| {
            let ui = upgrade_ui!(weak);
            if !ui.get_mixer_drag_active() {
                return;
            }
            let (gesture_index, track_id, start_pan, start_x) = match &*gesture.borrow() {
                MixerGesture::Pan {
                    target:
                        MixerTarget::Track {
                            index: gesture_index,
                            track_id,
                        },
                    start_pan,
                    start_x,
                    ..
                } => (*gesture_index, track_id.clone(), *start_pan, *start_x),
                _ => return,
            };
            if gesture_index != index {
                return;
            }
            if track_id_at(&ui, index).as_deref() != Some(track_id.as_str()) {
                return;
            }
            let next_pan = dragged_pan(start_pan, pointer_x - start_x);
            {
                let mut state = gesture.borrow_mut();
                if let MixerGesture::Pan {
                    last_pan, moved, ..
                } = &mut *state
                {
                    *moved = true;
                    *last_pan = next_pan;
                }
            }
            preview_track_pan(&ui, index, next_pan);
        }
    });
    ui.on_mixer_pan_release({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |index| {
            let ui = upgrade_ui!(weak);
            let taken = end_mixer_gesture(&ui, &gesture);
            let MixerGesture::Pan {
                target:
                    MixerTarget::Track {
                        index: gesture_index,
                        track_id,
                    },
                start_pan,
                last_pan,
                moved,
                ..
            } = taken
            else {
                return;
            };
            if !moved {
                return;
            }
            if gesture_index != index {
                return;
            }
            if track_id_at(&ui, index).as_deref() != Some(track_id.as_str()) {
                return;
            }
            let target = MixerTarget::Track { index, track_id };
            commit_mixer_pan(
                &ui,
                &port,
                &target,
                start_pan,
                last_pan,
                "mixer: set track pan",
                "声相调整",
            );
        }
    });

    ui.on_mixer_master_fader_grab({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |pointer_y| {
            let ui = upgrade_ui!(weak);
            let Some(track_id) = master_track_id(&port) else {
                end_mixer_gesture(&ui, &gesture);
                return;
            };
            match mixer_track_state(&port, &track_id) {
                Some(state) => begin_mixer_gesture(
                    &ui,
                    &gesture,
                    MixerGesture::Fader {
                        target: MixerTarget::Master { track_id },
                        start_db: state.volume_db,
                        start_y: pointer_y,
                        last_db: state.volume_db,
                        moved: false,
                    },
                ),
                None => {
                    end_mixer_gesture(&ui, &gesture);
                }
            }
        }
    });
    ui.on_mixer_master_fader_drag({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move |pointer_y| {
            let ui = upgrade_ui!(weak);
            if !ui.get_mixer_drag_active() {
                return;
            }
            let (start_db, start_y) = match &*gesture.borrow() {
                MixerGesture::Fader {
                    target: MixerTarget::Master { .. },
                    start_db,
                    start_y,
                    ..
                } => (*start_db, *start_y),
                _ => return,
            };
            let next_db = dragged_fader_db(start_db, start_y - pointer_y);
            {
                let mut state = gesture.borrow_mut();
                if let MixerGesture::Fader { last_db, moved, .. } = &mut *state {
                    *moved = true;
                    *last_db = next_db;
                }
            }
            preview_master_volume(&ui, next_db);
        }
    });
    ui.on_mixer_master_fader_release({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let taken = end_mixer_gesture(&ui, &gesture);
            let MixerGesture::Fader {
                target: MixerTarget::Master { track_id },
                start_db,
                last_db,
                moved,
                ..
            } = taken
            else {
                return;
            };
            if !moved {
                return;
            }
            if last_db.to_bits() == start_db.to_bits() {
                return;
            }
            let target = MixerTarget::Master { track_id };
            commit_mixer_fader_volume(
                &ui,
                &port,
                &target,
                start_db,
                last_db,
                "mixer: set master volume",
                "主控音量调整",
            );
        }
    });

    on_ui!(
        ui,
        on_mixer_fader_a11y_step,
        weak,
        port,
        move |index, units| {
            let ui = upgrade_ui!(weak);
            let track_id = some_or_return!(track_id_at(&ui, index));
            let state = some_or_return!(mixer_track_state(&port, &track_id));
            let next_db = stepped_fader_db(state.volume_db, units);
            let target = MixerTarget::Track { index, track_id };
            commit_mixer_fader_volume(
                &ui,
                &port,
                &target,
                state.volume_db,
                next_db,
                "mixer: set track volume",
                "音量调整",
            );
        }
    );
    on_ui!(
        ui,
        on_mixer_fader_a11y_set_value,
        weak,
        port,
        move |index, value| {
            let ui = upgrade_ui!(weak);
            let track_id = some_or_return!(track_id_at(&ui, index));
            let state = some_or_return!(mixer_track_state(&port, &track_id));
            let Some(next_db) = fader_db_from_set_value(value) else {
                report_rejected(&ui, "音量设置");
                return;
            };
            let target = MixerTarget::Track { index, track_id };
            commit_mixer_fader_volume(
                &ui,
                &port,
                &target,
                state.volume_db,
                next_db,
                "mixer: set track volume",
                "音量设置",
            );
        }
    );
    on_ui!(
        ui,
        on_mixer_pan_a11y_set_value,
        weak,
        port,
        move |index, value| {
            let ui = upgrade_ui!(weak);
            let track_id = some_or_return!(track_id_at(&ui, index));
            let state = some_or_return!(mixer_track_state(&port, &track_id));
            let Some(next_pan) = pan_from_set_value(value) else {
                report_rejected_with_reason(
                    &ui,
                    "声相设置",
                    "声相百分比超出 -100 到 100 的范围或不是有限值",
                );
                return;
            };
            let target = MixerTarget::Track { index, track_id };
            commit_mixer_pan(
                &ui,
                &port,
                &target,
                state.pan,
                next_pan,
                "mixer: set track pan",
                "声相设置",
            );
        }
    );
    on_ui!(
        ui,
        on_mixer_master_fader_a11y_step,
        weak,
        port,
        move |units| {
            let ui = upgrade_ui!(weak);
            let track_id = some_or_return!(master_track_id(&port));
            let state = some_or_return!(mixer_track_state(&port, &track_id));
            let next_db = stepped_fader_db(state.volume_db, units);
            let target = MixerTarget::Master { track_id };
            commit_mixer_fader_volume(
                &ui,
                &port,
                &target,
                state.volume_db,
                next_db,
                "mixer: set master volume",
                "主控音量调整",
            );
        }
    );
    on_ui!(
        ui,
        on_mixer_master_fader_a11y_set_value,
        weak,
        port,
        move |value| {
            let ui = upgrade_ui!(weak);
            let track_id = some_or_return!(master_track_id(&port));
            let state = some_or_return!(mixer_track_state(&port, &track_id));
            let Some(next_db) = fader_db_from_set_value(value) else {
                report_rejected(&ui, "主控音量设置");
                return;
            };
            let target = MixerTarget::Master { track_id };
            commit_mixer_fader_volume(
                &ui,
                &port,
                &target,
                state.volume_db,
                next_db,
                "mixer: set master volume",
                "主控音量设置",
            );
        }
    );

    on_ui!(
        ui,
        on_mixer_master_pan_a11y_set_value,
        weak,
        port,
        move |value| {
            let ui = upgrade_ui!(weak);
            let track_id = some_or_return!(master_track_id(&port));
            let state = some_or_return!(mixer_track_state(&port, &track_id));
            let Some(next_pan) = pan_from_set_value(value) else {
                report_rejected_with_reason(
                    &ui,
                    "主控声相设置",
                    "声相百分比超出 -100 到 100 的范围或不是有限值",
                );
                return;
            };
            let target = MixerTarget::Master { track_id };
            commit_mixer_pan(
                &ui,
                &port,
                &target,
                state.pan,
                next_pan,
                "mixer: set master pan",
                "主控声相设置",
            );
        }
    );
    ui.on_mixer_master_pan_grab({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |pointer_x| {
            let ui = upgrade_ui!(weak);
            let Some(track_id) = master_track_id(&port) else {
                end_mixer_gesture(&ui, &gesture);
                return;
            };
            match mixer_track_state(&port, &track_id) {
                Some(state) => begin_mixer_gesture(
                    &ui,
                    &gesture,
                    MixerGesture::Pan {
                        target: MixerTarget::Master { track_id },
                        start_pan: state.pan,
                        start_x: pointer_x,
                        last_pan: state.pan,
                        moved: false,
                    },
                ),
                None => {
                    end_mixer_gesture(&ui, &gesture);
                }
            }
        }
    });
    ui.on_mixer_master_pan_drag({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move |pointer_x| {
            let ui = upgrade_ui!(weak);
            if !ui.get_mixer_drag_active() {
                return;
            }
            let (start_pan, start_x) = match &*gesture.borrow() {
                MixerGesture::Pan {
                    target: MixerTarget::Master { .. },
                    start_pan,
                    start_x,
                    ..
                } => (*start_pan, *start_x),
                _ => return,
            };
            let next_pan = dragged_pan(start_pan, pointer_x - start_x);
            {
                let mut state = gesture.borrow_mut();
                if let MixerGesture::Pan {
                    last_pan, moved, ..
                } = &mut *state
                {
                    *moved = true;
                    *last_pan = next_pan;
                }
            }
            preview_master_pan(&ui, next_pan);
        }
    });
    ui.on_mixer_master_pan_release({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let taken = end_mixer_gesture(&ui, &gesture);
            let MixerGesture::Pan {
                target: MixerTarget::Master { track_id },
                start_pan,
                last_pan,
                moved,
                ..
            } = taken
            else {
                return;
            };
            if !moved {
                return;
            }
            let target = MixerTarget::Master { track_id };
            commit_mixer_pan(
                &ui,
                &port,
                &target,
                start_pan,
                last_pan,
                "mixer: set master pan",
                "主控声相调整",
            );
        }
    });

    ui.on_mixer_fader_reset({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |index| {
            let ui = upgrade_ui!(weak);
            end_mixer_gesture(&ui, &gesture);
            let track_id = some_or_return!(track_id_at(&ui, index));
            commit_mixer_reset(
                &ui,
                &port,
                &MixerTarget::Track { index, track_id },
                MixerResetField::Volume,
            );
        }
    });
    ui.on_mixer_pan_reset({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |index| {
            let ui = upgrade_ui!(weak);
            end_mixer_gesture(&ui, &gesture);
            let track_id = some_or_return!(track_id_at(&ui, index));
            commit_mixer_reset(
                &ui,
                &port,
                &MixerTarget::Track { index, track_id },
                MixerResetField::Pan,
            );
        }
    });
    ui.on_mixer_master_fader_reset({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            end_mixer_gesture(&ui, &gesture);
            let Some(track_id) = master_track_id(&port) else {
                return;
            };
            commit_mixer_reset(
                &ui,
                &port,
                &MixerTarget::Master { track_id },
                MixerResetField::Volume,
            );
        }
    });
    ui.on_mixer_master_pan_reset({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            end_mixer_gesture(&ui, &gesture);
            let track_id = some_or_return!(master_track_id(&port));
            commit_mixer_reset(
                &ui,
                &port,
                &MixerTarget::Master { track_id },
                MixerResetField::Pan,
            );
        }
    });

    ui.on_mixer_cancel_gesture({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move || -> bool {
            let ui = upgrade_ui!(weak, false);
            cancel_mixer_gesture(&ui, &gesture)
        }
    });

    wire_mixer_switch(ui, port, &weak, MixerSwitch::Mute);
    wire_mixer_switch(ui, port, &weak, MixerSwitch::Solo);
    wire_track_solo_safe(ui, port, &weak);
    wire_mixer_polarity_toggle(ui, port, &weak);
    wire_mixer_input_routing(ui, port, &weak);
    wire_mixer_master_switch(ui, port, &weak, MixerSwitch::Mute);
    wire_mixer_master_switch(ui, port, &weak, MixerSwitch::Solo);

    wire_mixer_eq(ui, port);
    wire_mixer_strip_params(ui, port);

    wire_mixer_sampler(ui, port);
}

/// ⭐ T-FIX-2005121（EQ-B）：混音台通道 EQ 的**写入面**。
pub(super) fn wire_mixer_eq(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_mixer_eq_enable, weak, port, move |index| -> bool {
        let ui = upgrade_ui!(weak, false);
        let Some(track_id_text) = track_id_at(&ui, index) else {
            report_rejected_with_reason(&ui, "装入通道 EQ", "轨道下标在投影里不存在");
            return false;
        };
        let Ok(track_id) = track_id_text.parse::<yeban_model::EntityId>() else {
            report_rejected_with_reason(&ui, "装入通道 EQ", "轨道身份不是合法 ULID");
            return false;
        };
        let ops = port.with_project(|project| {
            let track = some_or_return!(
                project.tracks.get(&track_id),
                Err(crate::tr!("轨道在权威工程里不存在"))
            );
            if crate::bridge::channel_eq_device(track).is_some() {
                return Err(crate::tr!("这条轨已经有通道 EQ 设备（未重复装入）"));
            }
            crate::bridge::device_insert_ops_on(Some(track), crate::bridge::BuiltinEffect::Eq)
                .map_err(ToOwned::to_owned)
        });
        let ops = match ops {
            Some(Ok(ops)) => ops,
            Some(Err(reason)) => {
                report_rejected_with_reason(&ui, "装入通道 EQ", &reason);
                return false;
            }
            None => {
                report_rejected_with_reason(&ui, "装入通道 EQ", "没有活跃工程");
                return false;
            }
        };
        if port
            .commit_ops(now_ms(), "insert mixer channel eq", ops)
            .is_err()
        {
            report_rejected(&ui, "装入通道 EQ");
            return false;
        }
        refresh_undo_window(&ui, &port, true);
        reproject_now(&ui, &port);
        true
    });
    on_ui!(ui, on_mixer_eq_band_apply, weak, port, move |index,
                                                         band,
                                                         gain_text,
                                                         freq_text,
                                                         q_text|
          -> bool {
        let ui = upgrade_ui!(weak, false);
        let Some(track_id_text) = track_id_at(&ui, index) else {
            report_rejected_with_reason(&ui, "通道 EQ 写入", "轨道下标在投影里不存在");
            return false;
        };
        let Ok(track_id) = track_id_text.parse::<yeban_model::EntityId>() else {
            report_rejected_with_reason(&ui, "通道 EQ 写入", "轨道身份不是合法 ULID");
            return false;
        };
        let band = match usize::try_from(band) {
            Ok(band) if band < crate::bridge::CHANNEL_EQ_BAND_PARAMS.len() => band,
            _ => {
                report_rejected_with_reason(&ui, "通道 EQ 写入", "段下标越界（只有 6 段）");
                return false;
            }
        };
        let gain = match parse_eq_number("增益（dB）", gain_text.as_str()) {
            Ok(value) => value,
            Err(reason) => {
                report_rejected_with_reason(&ui, "通道 EQ 写入", &reason);
                return false;
            }
        };
        let freq = match parse_eq_number("频率（Hz）", freq_text.as_str()) {
            Ok(value) => value,
            Err(reason) => {
                report_rejected_with_reason(&ui, "通道 EQ 写入", &reason);
                return false;
            }
        };
        let q_name = crate::bridge::CHANNEL_EQ_BAND_PARAMS[band].2;
        let q = if q_name.is_some() {
            match parse_eq_number("Q", q_text.as_str()) {
                Ok(value) => Some(value),
                Err(reason) => {
                    report_rejected_with_reason(&ui, "通道 EQ 写入", &reason);
                    return false;
                }
            }
        } else {
            None
        };
        let result = port.with_project(|project| {
            crate::bridge::channel_eq_band_ops(project, track_id, band, gain, freq, q)
        });
        let ops = match result {
            Some(Ok(ops)) => ops,
            Some(Err(reason)) => {
                report_rejected_with_reason(&ui, "通道 EQ 写入", &reason);
                return false;
            }
            None => {
                report_rejected_with_reason(&ui, "通道 EQ 写入", "没有活跃工程");
                return false;
            }
        };
        if ops.is_empty() {
            eprintln!("[yeban-app] 通道 EQ 第 {} 段读数未变 ⇒ 没有提交", band + 1);
            return true;
        }
        if port
            .commit_ops(
                now_ms(),
                &format!("set mixer channel eq band {}", band + 1),
                ops,
            )
            .is_err()
        {
            report_rejected(&ui, "通道 EQ 写入");
            return false;
        }
        refresh_undo_window(&ui, &port, true);
        reproject_now(&ui, &port);
        true
    });
}

/// ⭐ T-FIX-2019752：通道条**非 EQ 参数**的写入面（压缩 / 动态 EQ / 滤波 / 宽度 + M-S）。
/// 质检口径：按 `CHANNEL_STRIP_EXTRA_PARAMS` 的规范名定位，越界夹紧、非法输入响亮报错。
pub(super) fn wire_mixer_strip_params(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_strip_param_apply, weak, port, move |index,
                                                       row,
                                                       text|
          -> bool {
        let ui = upgrade_ui!(weak, false);
        let Some(track_id_text) = track_id_at(&ui, index) else {
            report_rejected_with_reason(&ui, "通道条参数写入", "轨道下标在投影里不存在");
            return false;
        };
        let Ok(track_id) = track_id_text.parse::<yeban_model::EntityId>() else {
            report_rejected_with_reason(&ui, "通道条参数写入", "轨道身份不是合法 ULID");
            return false;
        };
        let Ok(row) = usize::try_from(row) else {
            report_rejected_with_reason(&ui, "通道条参数写入", "参数行下标非法");
            return false;
        };
        let Some(canonical) = crate::bridge::CHANNEL_STRIP_EXTRA_PARAMS.get(row).copied() else {
            report_rejected_with_reason(&ui, "通道条参数写入", "参数行下标越界");
            return false;
        };
        let result = port.with_project(|project| {
            crate::bridge::channel_strip_param_ops(project, track_id, canonical, text.as_str())
        });
        let ops = match result {
            Some(Ok(ops)) => ops,
            Some(Err(reason)) => {
                report_rejected_with_reason(&ui, "通道条参数写入", &reason);
                return false;
            }
            None => {
                report_rejected_with_reason(&ui, "通道条参数写入", "没有活跃工程");
                return false;
            }
        };
        if ops.is_empty() {
            eprintln!("[yeban-app] 通道条参数 {canonical} 读数未变 ⇒ 没有提交");
            return true;
        }
        if port
            .commit_ops(
                now_ms(),
                &format!("set channel strip param {canonical}"),
                ops,
            )
            .is_err()
        {
            report_rejected(&ui, "通道条参数写入");
            return false;
        }
        refresh_undo_window(&ui, &port, true);
        reproject_now(&ui, &port);
        true
    });
}

/// 把界面文本框里的 EQ 读数解析成有限 `f32`；空串 / 非数字 / 非有限都响亮报错。
pub(super) fn parse_eq_number(label: &str, text: &str) -> Result<f32, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(crate::trf!("通道 EQ {} 是空的", label));
    }
    let value = crate::i18n::parse_number(trimmed)
        .map(|value| value as f32)
        .map_err(|_| crate::trf!("通道 EQ {} `{}` 不是数字", label, trimmed))?;
    if !value.is_finite() {
        return Err(crate::trf!("通道 EQ {} 不是有限数", label));
    }
    Ok(value)
}

/// ⭐ **SFZ 采样器绑定**的接线（任务单 `#82`）—— 两条回调的**唯一**实现。
pub(super) fn wire_mixer_sampler(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_mixer_sampler_set, weak, port, move |index, path| {
        let ui = upgrade_ui!(weak);
        let trimmed = path.trim();
        if trimmed.is_empty() {
            eprintln!("[yeban-app] SFZ 路径是空的 ⇒ 没有提交（解绑请用 Clear）");
            return;
        }
        commit_sampler_binding(&ui, &port, index, Some(trimmed), "set track sampler");
    });
    on_ui!(ui, on_mixer_sampler_clear, weak, port, move |index| {
        let ui = upgrade_ui!(weak);
        commit_sampler_binding(&ui, &port, index, None, "clear track sampler");
    });
    on_ui!(
        ui,
        on_mixer_sampler_octave_step,
        weak,
        port,
        move |index, delta| {
            let ui = upgrade_ui!(weak);
            commit_sampler_octave(&ui, &port, index, delta);
        }
    );
}

/// ⭐ **③ 选 SFZ 路径 —— 原生对话框那一条入口**（任务单 `#86` 乙）。
pub fn wire_mixer_sampler_browse(ui: &MainWindow, picker: Rc<dyn crate::file_picker::FilePicker>) {
    let weak = ui.as_weak();
    ui.on_mixer_sampler_browse(move |index| {
        let ui = upgrade_ui!(weak);
        let request = crate::file_picker::sfz_open_request();
        let path = some_or_return!(picker.choose_open(&request));
        let text = SharedString::from(path.to_string_lossy().as_ref());
        let mut paths: Vec<SharedString> = {
            use slint::Model as _;
            ui.get_track_sampler_paths().iter().collect()
        };
        let slot = some_or_return!(usize::try_from(index).ok().and_then(|i| paths.get_mut(i)));
        *slot = text;
        if !update_model_in_place(
            &ui.get_track_sampler_paths(),
            &paths,
            |c, v| c == v,
            Clone::clone,
        ) {
            ui.set_track_sampler_paths(ModelRc::new(VecModel::from(paths)));
        }
    });
}

/// GUI 专用：为 ysfx 挑一个 `.jsfx` 文件并填进插件面板的输入框。
pub fn wire_plugin_jsfx_browse(ui: &MainWindow, picker: Rc<dyn crate::file_picker::FilePicker>) {
    let weak = ui.as_weak();
    ui.on_pick_plugin_jsfx(move || {
        let ui = upgrade_ui!(weak);
        let request =
            crate::file_picker::PickerRequest::open(crate::file_picker::PickerTitle::Jsfx.text())
                .with_extensions(["jsfx"]);
        let path = some_or_return!(picker.choose_open(&request));
        ui.set_plugin_jsfx_path(SharedString::from(path.to_string_lossy().as_ref()));
    });
}

/// ⭐ `[PATCH UI-WIRING-01]`：**WAV 导出对话框 `Ctrl/Cmd+O` 路径浏览的唯一接线**。
pub fn wire_export_wav_browse(ui: &MainWindow, picker: Rc<dyn crate::file_picker::FilePicker>) {
    let weak = ui.as_weak();
    ui.on_browse_export_wav_path(move || {
        let ui = upgrade_ui!(weak);
        let current = ui.get_export_wav_path().to_string();
        let trimmed = current.trim();
        let (name, directory) = if trimmed.is_empty() {
            ("ui-export.wav".to_owned(), None)
        } else {
            let path = std::path::Path::new(trimmed);
            let name = path
                .file_name()
                .map(|part| part.to_string_lossy().into_owned())
                .filter(|part| !part.is_empty())
                .unwrap_or_else(|| "ui-export.wav".to_owned());
            let directory = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(std::path::Path::to_path_buf);
            (name, directory)
        };
        let mut request = crate::file_picker::PickerRequest::save(
            crate::file_picker::PickerTitle::WavExport.text(),
            name,
        )
        .with_extensions(["wav"]);
        if let Some(directory) = directory {
            request = request.in_directory(directory);
        }
        let path = some_or_return!(picker.choose_save(&request));
        let path = crate::file_picker::with_default_extension(path, "wav");
        let visible = user_visible_path(&path);
        ui.set_export_wav_path(SharedString::from(visible.to_string_lossy().as_ref()));
        // T-FIX-2019868：浏览选定是用户指定路径，后续播种不得覆盖。
        ui.set_export_wav_path_auto(false);
    });
}

/// 一次设备枚举的结果状态（T-FIX-2019498，审计 214 D-01）。
///
/// 只关心一件事：清单是「枚举成功但为空」还是「枚举本身失败」。两者都得到空清单，
/// 但后者不能说「设备不在场」——那是对硬件的错误断言，用户会照着去查一台好设备。
/// 枚举状态是唯一事实源，选择器文案按它分叉，不再各自猜。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioEnumeration {
    /// 枚举成功：清单里没有的设备，确实不在这台机器上。
    Succeeded,
    /// 枚举失败：清单为空只是因为没有结果，设备在不在未知。
    Failed,
}

impl AudioEnumeration {
    /// 由枚举结果得到状态；`Result` 是调用方手里唯一的真相。
    #[must_use]
    pub fn of<T>(result: &Result<T, yeban_engine::device::DeviceError>) -> Self {
        match result {
            Ok(_) => Self::Succeeded,
            Err(_) => Self::Failed,
        }
    }
}

/// ⭐ **音频设置面板的选择器清单**（T-FIX-71）：标签与选择键两条平行数组。
pub struct AudioDeviceChoices {
    /// 给界面看的标签（第一项恒为「系统默认」；同名多端点带序数后缀区分）。
    pub labels: Vec<String>,
    /// 与标签平行的**选择键**（`None` = 系统默认；键的拼法见
    /// `yeban_engine::device::device_selection_key`，T-FIX-2019865）。
    pub keys: Vec<Option<String>>,
    /// 当前选择在清单里的下标。
    pub selected: usize,
}

/// ⭐ **纯函数**（T-FIX-71 / T-FIX-2019865）：由枚举到的 `(显示名, 稳定标识)`
/// 与当前选择键拼选择器清单。同名多端点标签加序数后缀（`名称 (1)`/`(2)`…）
/// 使其可区分，唯一名保持原样；已选端点不在清单里时保留占位项并标注状态，
/// 绝不悄悄改选别的设备（同名另一台也不顶替）。
#[must_use]
pub fn audio_device_choices(
    enumerated: &[(String, String)],
    selected: Option<&str>,
    enumeration: AudioEnumeration,
) -> AudioDeviceChoices {
    let mut labels = Vec::with_capacity(enumerated.len() + 2);
    let mut keys: Vec<Option<String>> = Vec::with_capacity(enumerated.len() + 2);
    labels.push(crate::tr!("系统默认"));
    keys.push(None);
    for (index, (name, id)) in enumerated.iter().enumerate() {
        let same_name_total = enumerated.iter().filter(|(other, _)| other == name).count();
        if same_name_total > 1 {
            let ordinal = enumerated[..=index]
                .iter()
                .filter(|(other, _)| other == name)
                .count();
            labels.push(format!("{name} ({ordinal})"));
        } else {
            labels.push(name.clone());
        }
        keys.push(Some(yeban_engine::device::device_selection_key(name, id)));
    }
    let selected_index = match selected {
        None => 0,
        Some(want) => match yeban_engine::device::pick_device_index(enumerated, want) {
            Some(index) => index + 1,
            None => {
                // 枚举失败时不能断言「设备不在场」：那时清单本身是空的，
                // 保存的设备可能只是没被列出来。两种状态两种口径，都走词表。
                // 标签只写显示名部分，稳定标识不进界面。
                let shown = yeban_engine::device::device_key_name(want);
                labels.push(match enumeration {
                    AudioEnumeration::Failed => {
                        crate::trf!("{}（枚举失败，状态未知）", shown)
                    }
                    AudioEnumeration::Succeeded => crate::trf!("{}（未连接）", shown),
                });
                keys.push(Some(want.to_owned()));
                keys.len() - 1
            }
        },
    };
    AudioDeviceChoices {
        labels,
        keys,
        selected: selected_index,
    }
}

/// ⭐ **legacy 纯名键的迁移判定**（T-FIX-2019865，纯函数）：已存选择是旧版
/// 纯显示名、且枚举里该名**唯一**命中一台带稳定标识的端点时，返回升级后的
/// 复合键供调用方落盘；同名多台时不猜（返回 `None`，等用户在面板里明选），
/// 已是复合键或不在场同样 `None`。
#[must_use]
pub fn migrated_device_key(
    enumerated: &[(String, String)],
    selected: Option<&str>,
) -> Option<String> {
    let want = selected?;
    if yeban_engine::device::device_key_id(want).is_some() {
        return None;
    }
    let mut matches = enumerated.iter().filter(|(name, _)| name == want);
    let (name, id) = matches.next()?;
    if matches.next().is_some() || id.is_empty() {
        return None;
    }
    Some(yeban_engine::device::device_selection_key(name, id))
}

/// ⭐ T-FIX-2006221：按**实际设备选择键**在下拉表里反查选择器下标（纯函数）。
/// 键的匹配口径与引擎选择一致（带标识按标识、legacy 按名），回滚时
/// 上一个选择即使是 legacy 纯名也能落回对应行。
#[must_use]
pub fn audio_output_index_for_device(
    keys: &[Option<String>],
    device: Option<&str>,
    fallback: i32,
) -> i32 {
    let Some(want) = device else {
        return keys
            .iter()
            .position(Option::is_none)
            .map_or(fallback, |index| index as i32);
    };
    let listed: Vec<(String, String)> = keys
        .iter()
        .map(|key| match key {
            Some(key) => (
                yeban_engine::device::device_key_name(key).to_owned(),
                yeban_engine::device::device_key_id(key)
                    .unwrap_or_default()
                    .to_owned(),
            ),
            None => (String::new(), String::new()),
        })
        .collect();
    // 首项是「系统默认」占位（空名空标识），真实设备从 1 起；legacy 按名
    // 匹配不会命中空名，带标识匹配不会命中空标识，占位行天然不参与。
    yeban_engine::device::pick_device_index(&listed, want).map_or(fallback, |index| index as i32)
}

/// ⭐ **纯函数**（T-FIX-71）：音频设置面板的**状态行** —— 实际打开的那台
#[must_use]
pub fn audio_device_status_line(
    device_name: Option<&str>,
    negotiated: Option<yeban_engine::device::NegotiatedConfig>,
) -> String {
    let (Some(name), Some(negotiated)) = (device_name, negotiated) else {
        return crate::tr!("音频输出未接线（控制面驱动：编辑与导出照常，播放无声）");
    };
    let mut line = crate::trf!(
        "当前输出：{} · {} Hz · {} 声道 · 缓冲 {}",
        name,
        negotiated.sample_rate,
        negotiated.channels,
        match negotiated.buffer_frames() {
            Some(frames) => crate::trf!("固定 {} 帧", frames),
            None => crate::tr!("后端默认"),
        }
    );
    if let Some(ms) = negotiated.nominal_latency_ms() {
        line.push_str(&crate::trf!("（约 {} ms，名义值）", format!("{ms:.1}")));
    }
    if negotiated.resampling() {
        line.push_str(&crate::trf!(
            " · 工程 {} Hz 实时转换中",
            negotiated.source_rate
        ));
    }
    line
}

/// 回调实时优先级的状态段（T-FIX-2014087）：用户状态行与控制面日志共用同一份读数。
pub(super) fn rt_priority_status_segment(
    report: Option<yeban_engine::rt_priority::RtPriorityReport>,
) -> Option<String> {
    use yeban_engine::rt_priority::{RtPriorityOutcome, RtScheduler};
    let report = report?;
    Some(match report.outcome {
        RtPriorityOutcome::Pending => crate::tr!("回调实时优先级：等待首帧自检"),
        RtPriorityOutcome::Applied => crate::trf!(
            "回调实时优先级：{} {}",
            match report.scheduler {
                RtScheduler::Fifo => "FIFO",
                RtScheduler::RoundRobin => "RR",
            },
            report.priority
        ),
        RtPriorityOutcome::Failed => {
            let reason = report
                .failure
                .as_ref()
                .map_or_else(|| crate::tr!("未给原因"), ToString::to_string);
            crate::trf!("回调实时优先级失败：{}", reason)
        }
    })
}

/// 音频回调健康状态段（T-FIX-2020767）：用户文案在 app 层走词表，
/// 引擎层只给读数，不再拼裸中文状态行。
pub(super) fn audio_callback_health_segment(
    stats: &yeban_engine::rt::EngineStats,
    sample_rate: u32,
) -> String {
    if stats.xrun_count == 0 {
        return crate::tr!("音频回调：连续（xrun 0）");
    }
    if sample_rate == 0 {
        return crate::trf!(
            "音频回调：xrun {} 次 · 最大间隔 {} 帧",
            stats.xrun_count,
            stats.max_gap_frames
        );
    }
    let max_ms = stats.max_gap_frames as f64 * 1_000.0 / f64::from(sample_rate);
    crate::trf!(
        "音频回调：xrun {} 次 · 最大间隔 {} 帧（{} ms）",
        stats.xrun_count,
        stats.max_gap_frames,
        format!("{max_ms:.1}")
    )
}

/// 静音排查清单专用：从引擎宿主的活读数取当前输出状态行。
pub(super) fn live_audio_device_status_line(engine: &Rc<RefCell<EngineHost>>) -> String {
    let engine = engine.borrow();
    let mut line = audio_device_status_line(engine.device_name(), engine.device_negotiated());
    if let Some(segment) = rt_priority_status_segment(engine.device_rt_priority()) {
        line.push_str(" · ");
        line.push_str(&segment);
    }
    line
}

/// 后台线程枚举的音频设备与采样率快照（避免 OS `cpal` 枚举阻塞 UI 线程 100–800 ms）。
pub(super) struct AudioPanelEnumSnapshot {
    pub(super) output_result:
        Result<Vec<yeban_engine::device::DeviceInfo>, yeban_engine::device::DeviceError>,
    pub(super) input_result:
        Result<Vec<yeban_engine::device::DeviceInfo>, yeban_engine::device::DeviceError>,
    pub(super) supported_rates: Vec<u32>,
}

pub(super) type PendingInputTestRx =
    std::sync::mpsc::Receiver<Result<Box<dyn crate::record_wav::InputSource + Send>, String>>;
pub(super) type PendingTestToneRx =
    std::sync::mpsc::Receiver<Result<yeban_engine::device::TestToneHandle, String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AudioPanelNegotiatedReading {
    pub(super) sample_rate: u32,
    pub(super) source_rate: u32,
    pub(super) channels: u16,
    pub(super) buffer_frames: Option<u32>,
    pub(super) fixed_block_accepted: bool,
}

impl From<yeban_engine::device::NegotiatedConfig> for AudioPanelNegotiatedReading {
    fn from(negotiated: yeban_engine::device::NegotiatedConfig) -> Self {
        Self {
            sample_rate: negotiated.sample_rate,
            source_rate: negotiated.source_rate,
            channels: negotiated.channels,
            buffer_frames: negotiated.buffer_frames(),
            fixed_block_accepted: negotiated.fixed_block_accepted,
        }
    }
}

/// T-FIX-2020085：音频面板依赖的输出读数快照。端点重开或设备协商率
/// 变化时，这份快照与当前引擎读数不一致，50 ms 面板定时器即触发快速刷新
/// （采样率文本、不一致提示与当前输出状态行同时更新）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AudioPanelOutputReading {
    pub(super) project_rate: Option<u32>,
    pub(super) device_name: Option<String>,
    pub(super) device: Option<AudioPanelNegotiatedReading>,
}

impl AudioPanelOutputReading {
    #[must_use]
    pub(super) fn from_live(production: &Rc<RefCell<ProductionLoop>>, port: &Rc<UndoPort>) -> Self {
        let project_rate = port.with_project(|project| project.audio_config.sample_rate.hz());
        let engine = production.borrow().engine_handle();
        let engine = engine.borrow();
        Self {
            project_rate,
            device_name: engine.device_name().map(str::to_owned),
            device: engine.device_negotiated().map(Into::into),
        }
    }
}

/// 纯判决：面板上次呈现的输出读数是否已落后于引擎当前读数。
#[must_use]
pub(super) fn audio_panel_output_needs_refresh(
    previous: Option<&AudioPanelOutputReading>,
    current: &AudioPanelOutputReading,
) -> bool {
    previous.is_none_or(|previous| previous != current)
}

/// 「设置 → 音频」面板的接线状态（T-FIX-71）。全部住在 UI 线程
pub(super) struct AudioPanelState {
    /// T-FIX-2020085：上次实际写入界面的输出读数；设备率变化靠它触发即时刷新。
    pub(super) last_output_reading: Option<AudioPanelOutputReading>,
    /// 输出清单的平行选择键（[`refresh_audio_panel`] 每次刷新重写）。
    pub(super) output_keys: Vec<Option<String>>,
    /// 输入清单的平行选择键（同上）。
    pub(super) input_keys: Vec<Option<String>>,
    /// 当前输入选择（活值；输出选择的活值在 [`ProductionLoop`] 里，
    pub(super) input_key: Option<String>,
    /// 最近一次枚举的降级/失败提示（枚举错误、设备默认配置降级）。
    pub(super) panel_notice: String,
    /// ⭐ T-FIX-2005424：当前输出设备支持的标准采样率
    pub(super) sample_rates: Vec<u32>,
    /// 已选择的缓冲档位（与异步设置写入同步，避免刚写盘又同步读回旧值）。
    pub(super) buffer_size: Option<u32>,
    /// 已选择的采样率覆盖（同上）。
    pub(super) sample_rate: Option<u32>,
    /// 已选择的并行工作线程数（同上）。
    pub(super) parallel_workers: Option<u32>,
    /// 正在播的测试音句柄 + 起播时刻（定时器到点丢弃句柄收尾）。
    pub(super) test_tone: Option<(yeban_engine::device::TestToneHandle, std::time::Instant)>,
    /// 面板打开期间的临时输入源（喂输入电平表；关面板即拆）。
    pub(super) input_test: Option<Box<dyn crate::record_wav::InputSource + Send>>,
    /// 面板打开期间的 50 ms 定时器（抽输入电平 + 回收后台设备枚举 + 测试音收尾）。
    pub(super) timer: crate::ui_scheduler::UiTimer,
    /// 异步设备枚举代际（丢弃过期的后台枚举结果）。
    pub(super) refresh_generation: u64,
    /// 进行中的后台音频设备枚举通道（由 50 ms 定时器非阻塞 `try_recv` 回收）。
    pub(super) pending_enum: Option<(u64, std::sync::mpsc::Receiver<AudioPanelEnumSnapshot>)>,
    /// 异步输入测试流代际（丢弃过期的后台输入流打开结果）。
    pub(super) input_test_generation: u64,
    /// 进行中的后台输入测试流打开通道（避免切换输入或打开面板阻塞 UI）。
    pub(super) pending_input_test: Option<(u64, PendingInputTestRx)>,
    /// 异步测试音播放代际。
    pub(super) test_tone_generation: u64,
    /// 进行中的后台测试音打开通道（避免点击测试音在蓝牙/外置声卡上卡顿）。
    pub(super) pending_test_tone: Option<(u64, PendingTestToneRx)>,
    /// 上一次输入测试打开失败（T-FIX-2019920 F2：「系统默认」选择时自动重试，
    /// 默认端点切到可用设备/音频服务恢复后无需手动重选；具名设备不跟随）。
    pub(super) input_test_failed: bool,
    /// 距下一次自动重试还剩的面板 tick 数（50 ms/tick）。
    pub(super) input_retry_ticks: u32,
}

/// 输入测试失败后自动重试的间隔（tick 数；面板 tick 50 ms ⇒ 5 s）。
pub(super) const INPUT_TEST_RETRY_TICKS: u32 = 100;

/// ⭐ T-FIX-2019920 F2 纯判决：是否该自动重开输入测试流。只对「系统默认」
/// 选择成立——具名设备失败保持响亮错误等用户重选，⛔ 不静默换设备。
#[must_use]
pub fn input_test_auto_retry_due(
    follows_default: bool,
    failed: bool,
    pending: bool,
    ticks_left: u32,
) -> bool {
    follows_default && failed && !pending && ticks_left == 0
}

/// 把枚举结果里的降级设备收成 `(显示名, 原因)` 对；纯函数，便于判据注入。
pub(super) fn degraded_device_pairs(
    devices: &[yeban_engine::device::DeviceInfo],
) -> Vec<(&str, &str)> {
    devices
        .iter()
        .filter_map(|device| {
            device
                .degraded
                .as_deref()
                .map(|reason| (device.name.as_str(), reason))
        })
        .collect()
}

/// 设备方向：降级文案与枚举失败文案都要点明是输出还是输入（T-FIX-2019498 D-02）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeviceDirection {
    /// 输出方向。
    Output,
    /// 输入方向。
    Input,
}

impl DeviceDirection {
    /// 方向的九语标签；同一逻辑只此一处，文案不再各自手写「输出/输入」。
    fn label(self) -> String {
        match self {
            Self::Output => crate::tr!("输出"),
            Self::Input => crate::tr!("输入"),
        }
    }
}

/// 降级提示的唯一拼法：点名最多 3 台设备 + 首条原因；余下用数量概括。
pub fn degraded_device_notice(direction: DeviceDirection, devices: &[(&str, &str)]) -> String {
    let shown = devices
        .iter()
        .take(3)
        .map(|(name, _)| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join("、");
    let rest = if devices.len() > 3 {
        crate::trf!("等 {} 台", devices.len())
    } else {
        String::new()
    };
    let reason = devices.first().map(|(_, reason)| *reason).unwrap_or("");
    // 走词表：降级原因来自驱动、设备名来自用户环境，只有这句外壳该被翻译。
    crate::trf!(
        "{}设备降级：{}{} 默认配置不可读（{}），已按支持范围/名称列出（详情见调试输出）",
        direction.label(),
        shown,
        rest,
        reason
    )
}

/// 枚举错误的唯一可见化入口：输入/输出任一方向失败都要进面板状态行，
pub fn audio_panel_enumeration_notice(
    output: Result<&[yeban_engine::device::DeviceInfo], &yeban_engine::device::DeviceError>,
    input: Result<&[yeban_engine::device::DeviceInfo], &yeban_engine::device::DeviceError>,
) -> String {
    let mut notes = Vec::new();
    match output {
        Ok(devices) => {
            let degraded = degraded_device_pairs(devices);
            if !degraded.is_empty() {
                notes.push(degraded_device_notice(DeviceDirection::Output, &degraded));
            }
        }
        Err(error) => notes.push(crate::trf!("输出设备枚举失败：{}", error)),
    }
    match input {
        Ok(devices) => {
            let degraded = degraded_device_pairs(devices);
            if !degraded.is_empty() {
                notes.push(degraded_device_notice(DeviceDirection::Input, &degraded));
            }
        }
        Err(error) => notes.push(if error.is_permission_denied() {
            // T-FIX-2019438：权限类枚举失败给隐私开关指引，不只报原文。
            crate::tr!(
                "输入设备枚举失败：系统拒绝了麦克风访问。打开 Windows「设置 → 隐私和安全性 → 麦克风」，开启「麦克风访问」与「让桌面应用访问你的麦克风」两个开关，然后点「刷新设备」重新枚举；无需重启夜半。"
            )
        } else {
            crate::trf!("输入设备枚举失败：{}", error)
        }),
    }
    notes.join(" · ")
}

/// 刷新面板供数（T-FIX-71）：重新枚举两个方向、重拼清单、刷新状态行。
#[must_use]
pub fn audio_buffer_size_labels() -> Vec<String> {
    crate::settings::AUDIO_BUFFER_SIZE_OPTIONS
        .iter()
        .map(|frames| format!("{frames} smp"))
        .collect()
}

/// ⭐ T-FIX-2005100：按已存缓冲档位修正 `EngineConfig`（三处开设备腿共用：
#[must_use]
pub fn apply_stored_buffer_size(
    mut config: yeban_engine::device::EngineConfig,
) -> yeban_engine::device::EngineConfig {
    config.block_frames = crate::settings::resolve_audio_buffer_frames(
        crate::settings::load().audio_buffer_size,
        config.block_frames,
    );
    config
}

/// ⭐ T-FIX-2005424：按已存采样率覆盖修正 `EngineConfig`（五处开设备腿共用：
#[must_use]
pub fn apply_stored_sample_rate(
    mut config: yeban_engine::device::EngineConfig,
) -> yeban_engine::device::EngineConfig {
    if let Some(rate) = crate::settings::load().audio_sample_rate
        && yeban_model::SampleRate::ALL
            .iter()
            .any(|known| known.hz() == rate)
    {
        // 覆盖只决定设备请求率；引擎侧工程率不动，转换源率恒为工程率。
        config.device_sample_rate = Some(rate);
    }
    config
}

/// ⭐ T-FIX-2005424：采样率选择器的选项显示文本（纯函数）。首项恒为
#[must_use]
pub fn audio_sample_rate_labels(supported: &[u32], project_rate: u32) -> Vec<String> {
    let mut labels = vec![crate::trf!("跟随工程（{} Hz）", project_rate)];
    labels.extend(supported.iter().map(|rate| format!("{rate} Hz")));
    labels
}

/// 指定语言版本（定向测试用；线上路径走 [`audio_sample_rate_labels`] 的当前语言）。
#[must_use]
pub fn audio_sample_rate_labels_in(
    supported: &[u32],
    project_rate: u32,
    lang: Language,
) -> Vec<String> {
    let mut labels = vec![crate::i18n::render(
        &crate::i18n::tr_in(lang, "跟随工程（{} Hz）"),
        &[project_rate.to_string()],
    )];
    labels.extend(supported.iter().map(|rate| format!("{rate} Hz")));
    labels
}

/// ⭐ T-FIX-2005424：已存采样率覆盖在选择器里的下标（纯函数）。已存率在
#[must_use]
pub fn audio_sample_rate_index(stored: Option<u32>, supported: &[u32]) -> usize {
    stored
        .and_then(|rate| supported.iter().position(|known| *known == rate))
        .map(|position| position + 1)
        .unwrap_or(0)
}

/// ⭐ T-FIX-2005424：采样率读数行（纯函数）—— 工程声明率与设备实际率并列。
#[must_use]
pub fn audio_sample_rate_text(project_rate: Option<u32>, device_rate: Option<u32>) -> String {
    let project = project_rate
        .map(|rate| format!("{rate} Hz"))
        .unwrap_or_else(|| "—".to_owned());
    let device = device_rate
        .map(|rate| format!("{rate} Hz"))
        .unwrap_or_else(|| crate::tr!("未接线"));
    crate::trf!("工程 {} · 设备 {}", project, device)
}

/// ⭐ T-FIX-2005424：采样率不一致的响亮提示（纯函数）。两侧率都到齐且
#[must_use]
pub fn audio_sample_rate_notice(project_rate: Option<u32>, device_rate: Option<u32>) -> String {
    match (project_rate, device_rate) {
        (Some(project), Some(device)) if project != device => {
            crate::trf!(
                "采样率不一致：工程 {} Hz，设备 {} Hz，正在实时转换",
                project,
                device
            )
        }
        _ => String::new(),
    }
}

/// 指定语言版本（定向测试用；线上路径走 [`audio_sample_rate_notice`] 的当前语言）。
#[must_use]
pub fn audio_sample_rate_notice_in(
    project_rate: Option<u32>,
    device_rate: Option<u32>,
    lang: Language,
) -> String {
    match (project_rate, device_rate) {
        (Some(project), Some(device)) if project != device => crate::i18n::render(
            &crate::i18n::tr_in(lang, "采样率不一致：工程 {} Hz，设备 {} Hz，正在实时转换"),
            &[project.to_string(), device.to_string()],
        ),
        _ => String::new(),
    }
}

/// ⭐ T-FIX-2005424：“不支持切换”文案（纯函数）。无输出设备 ⇒ 点名无设备；
#[must_use]
pub fn audio_sample_rate_unsupported_text(has_device: bool, supported_count: usize) -> String {
    if !has_device {
        crate::tr!("无输出设备，无法切换采样率")
    } else if supported_count < 2 {
        crate::tr!("此设备不支持切换采样率")
    } else {
        String::new()
    }
}

/// 指定语言版本（定向测试用；线上路径走 [`audio_sample_rate_unsupported_text`] 的当前语言）。
#[must_use]
pub fn audio_sample_rate_unsupported_text_in(
    has_device: bool,
    supported_count: usize,
    lang: Language,
) -> String {
    if !has_device {
        crate::i18n::tr_in(lang, "无输出设备，无法切换采样率")
    } else if supported_count < 2 {
        crate::i18n::tr_in(lang, "此设备不支持切换采样率")
    } else {
        String::new()
    }
}

fn sync_buffer_readout_from(ui: &MainWindow, port: &UndoPort, saved_buffer_size: Option<u32>) {
    let project_frames = port
        .with_project(|project| project.audio_config.block_size.frames())
        .unwrap_or_else(|| yeban_engine::device::EngineConfig::default().block_frames);
    let effective_buffer =
        crate::settings::resolve_audio_buffer_frames(saved_buffer_size, project_frames);
    ui.set_audio_buffer_size_index(
        crate::settings::AUDIO_BUFFER_SIZE_OPTIONS
            .iter()
            .position(|frames| *frames == effective_buffer)
            .unwrap_or(1) as i32,
    );
    ui.set_buffer_samples(effective_buffer as i32);
}

/// 启动、打开工程与设备重开成功后同步走带栏缓冲读数（与面板同一解析口径）。
pub fn sync_audio_buffer_readout(ui: &MainWindow, port: &UndoPort) {
    sync_buffer_readout_from(ui, port, crate::settings::load().audio_buffer_size);
}

pub(super) fn apply_audio_panel_fast(
    ui: &MainWindow,
    production: &Rc<RefCell<ProductionLoop>>,
    state: &Rc<RefCell<AudioPanelState>>,
    port: &Rc<UndoPort>,
) {
    let saved_buffer_size = state.borrow().buffer_size;
    ui.set_audio_buffer_size_labels(strings(&audio_buffer_size_labels()));
    sync_buffer_readout_from(ui, port, saved_buffer_size);
    let reading = AudioPanelOutputReading::from_live(production, port);
    let project_rate = reading.project_rate;
    let device_rate = reading.device.map(|device| device.sample_rate);
    ui.set_audio_sample_rate_text(audio_sample_rate_text(project_rate, device_rate).into());
    ui.set_audio_sample_rate_notice(audio_sample_rate_notice(project_rate, device_rate).into());
    let notice = {
        let mut state_mut = state.borrow_mut();
        state_mut.last_output_reading = Some(reading);
        state_mut.panel_notice.clone()
    };
    refresh_audio_status_line(ui, production, &notice);
}

pub(super) fn apply_audio_panel_devices(
    ui: &MainWindow,
    production: &Rc<RefCell<ProductionLoop>>,
    state: &Rc<RefCell<AudioPanelState>>,
    port: &Rc<UndoPort>,
    snapshot: AudioPanelEnumSnapshot,
) {
    // T-FIX-2019865：枚举清单带稳定标识，选择/持久化走复合键，同名端点可区分。
    let output_listed: Vec<(String, String)> = match &snapshot.output_result {
        Ok(devices) => devices
            .iter()
            .map(|device| (device.name.clone(), device.id.clone()))
            .collect(),
        Err(_) => Vec::new(),
    };
    let input_listed: Vec<(String, String)> = match &snapshot.input_result {
        Ok(devices) => devices
            .iter()
            .map(|device| (device.name.clone(), device.id.clone()))
            .collect(),
        Err(_) => Vec::new(),
    };
    let panel_notice = audio_panel_enumeration_notice(
        snapshot
            .output_result
            .as_ref()
            .map(|devices| devices.as_slice()),
        snapshot
            .input_result
            .as_ref()
            .map(|devices| devices.as_slice()),
    );
    let (output_selected, input_selected) = {
        let production = production.borrow();
        let state_ref = state.borrow();
        (
            production.audio_output_device().map(str::to_owned),
            state_ref.input_key.clone(),
        )
    };
    // T-FIX-2019865：旧 settings.json 的纯名 legacy 键在唯一命中时升级为
    // 复合键并落盘（迁移）；同名多台不猜，等用户明选后自然存复合键。
    let output_migrated = migrated_device_key(&output_listed, output_selected.as_deref());
    let input_migrated = migrated_device_key(&input_listed, input_selected.as_deref());
    if output_migrated.is_some() || input_migrated.is_some() {
        let output_key = output_migrated.clone().or_else(|| output_selected.clone());
        let input_key = input_migrated.clone().or_else(|| input_selected.clone());
        if let Some(key) = &output_migrated {
            production
                .borrow_mut()
                .set_audio_output_device(Some(key.clone()));
        }
        if let Some(key) = &input_migrated {
            state.borrow_mut().input_key = Some(key.clone());
        }
        crate::settings::save_audio_devices_async(output_key.as_deref(), input_key.as_deref());
    }
    let output_selected = output_migrated.or(output_selected);
    let input_selected = input_migrated.or(input_selected);
    let output_choices = audio_device_choices(
        &output_listed,
        output_selected.as_deref(),
        AudioEnumeration::of(&snapshot.output_result),
    );
    let input_choices = audio_device_choices(
        &input_listed,
        input_selected.as_deref(),
        AudioEnumeration::of(&snapshot.input_result),
    );
    ui.set_audio_output_device_labels(strings(&output_choices.labels));
    ui.set_audio_output_device_index(output_choices.selected as i32);
    ui.set_audio_input_device_labels(strings(&input_choices.labels));
    ui.set_audio_input_device_index(input_choices.selected as i32);
    let reading = AudioPanelOutputReading::from_live(production, port);
    let project_rate = reading.project_rate;
    let device_rate = reading.device.map(|device| device.sample_rate);
    let has_device = reading.device_name.is_some();
    let supported = snapshot.supported_rates;
    let effective_project_rate =
        project_rate.unwrap_or(yeban_engine::device::EngineConfig::default().sample_rate);
    if supported.len() >= 2 {
        ui.set_audio_sample_rate_labels(strings(&audio_sample_rate_labels(
            &supported,
            effective_project_rate,
        )));
        let saved_sample_rate = state.borrow().sample_rate;
        ui.set_audio_sample_rate_index(
            audio_sample_rate_index(saved_sample_rate, &supported) as i32
        );
    } else {
        ui.set_audio_sample_rate_labels(strings(&[]));
        ui.set_audio_sample_rate_index(0);
    }
    ui.set_audio_sample_rate_text(audio_sample_rate_text(project_rate, device_rate).into());
    ui.set_audio_sample_rate_notice(audio_sample_rate_notice(project_rate, device_rate).into());
    ui.set_audio_sample_rate_unsupported(
        audio_sample_rate_unsupported_text(has_device, supported.len()).into(),
    );
    {
        let mut state_mut = state.borrow_mut();
        state_mut.output_keys = output_choices.keys;
        state_mut.input_keys = input_choices.keys;
        state_mut.panel_notice = panel_notice.clone();
        state_mut.sample_rates = supported;
        state_mut.last_output_reading = Some(reading);
    }
    refresh_audio_status_line(ui, production, &panel_notice);
}

pub(super) fn refresh_audio_panel(
    ui: &MainWindow,
    production: &Rc<RefCell<ProductionLoop>>,
    state: &Rc<RefCell<AudioPanelState>>,
    port: &Rc<UndoPort>,
) {
    apply_audio_panel_fast(ui, production, state, port);
    let output_device = production.borrow().audio_output_device().map(str::to_owned);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut state_mut = state.borrow_mut();
    state_mut.refresh_generation = state_mut.refresh_generation.wrapping_add(1);
    let generation = state_mut.refresh_generation;
    state_mut.pending_enum = Some((generation, rx));
    drop(state_mut);
    let _ = std::thread::Builder::new()
        .name("yeban-audio-enum".to_owned())
        .spawn(move || {
            let output_result = yeban_engine::device::enumerate_output_devices();
            let input_result = yeban_engine::device::enumerate_input_devices();
            let supported_rates = yeban_engine::device::output_device_supported_sample_rates(
                output_device.as_deref(),
            );
            let _ = tx.send(AudioPanelEnumSnapshot {
                output_result,
                input_result,
                supported_rates,
            });
        });
}

/// T-FIX-2002207：端点看护给用户看的**非阻断**提示。
#[must_use]
pub fn device_watch_user_notice(machine_line: &str) -> Option<(String, bool)> {
    if machine_line.contains("action=reopen ok=1") {
        return Some((
            crate::tr!("音频设备已重新连接；是否恢复出声取决于端点状态（编辑与导出不受影响）"),
            false,
        ));
    }
    if machine_line.contains("action=reopen ok=0") {
        return Some((
            crate::tr!("音频设备重连失败，已按退避重试（编辑与导出不受影响）"),
            true,
        ));
    }
    if machine_line.contains("state=device-gone") {
        return Some((crate::tr!("音频设备已断开，正在自动重连…"), false));
    }
    if machine_line.contains("state=default-changed") {
        return Some((crate::tr!("系统默认音频设备已变化，正在切换输出…"), false));
    }
    // T-FIX-2019479 D2：`state=unknown` 经 3 拍确认、重建判定成立后与
    // invalidated/stalled 同句提示（调用方负责确认拍门控，见
    // `device_watch_notice_due`）；此前 Unknown 重建无声进行，与手册承诺不符。
    if machine_line.contains("state=invalidated")
        || machine_line.contains("state=stalled")
        || machine_line.contains("state=unknown")
    {
        return Some((crate::tr!("音频输出连接失效，正在自动恢复…"), false));
    }
    None
}

/// T-FIX-2003133：后端错误计数的**状态行片段**。
/// T-FIX-2015992：有首错时带上首错种类（`first` 为首错的种类名与原始消息；
/// 种类名足以定位，消息原文进调试输出的 `BACKEND-ERRORS` 行）。
#[must_use]
pub fn backend_errors_status_segment(
    backend_errors: Option<u64>,
    first: Option<(&str, &str)>,
) -> Option<String> {
    backend_errors_status_segment_in(current_language(), backend_errors, first)
}

/// [`backend_errors_status_segment`] 的指定语言核（T-FIX-2016014：
/// 此前硬编码中文，英文界面状态行残留中文）。
#[must_use]
pub fn backend_errors_status_segment_in(
    lang: Language,
    backend_errors: Option<u64>,
    first: Option<(&str, &str)>,
) -> Option<String> {
    let count = backend_errors?;
    if count == 0 {
        return None;
    }
    match first {
        Some((kind, _)) => Some(crate::i18n::trf_in(
            lang,
            "后端口错误 {}（首错 {}）",
            &[count.to_string(), kind.to_owned()],
        )),
        None => Some(crate::i18n::trf_in(
            lang,
            "后端口错误 {}",
            &[count.to_string()],
        )),
    }
}

/// ⭐ T-FIX-2019920 O1：状态行只报**恢复后尚未确认**的后端错误数。
/// 端点恢复（state=ok）时看护把累计数记为已确认，历史计数降级为
/// 调试输出里的机器行，不再在状态行永久高亮「后端口错误 N（首错 …）」。
#[must_use]
pub fn backend_errors_unacknowledged(total: u64, acknowledged: u64) -> u64 {
    total.saturating_sub(acknowledged)
}

/// T-FIX-2003133：后端错误计数**增长**时给用户看的提示。
/// T-FIX-2015992：`first` 有值时把首错种类与截断后的原始消息写进提示；
/// 无首错时保持旧文案。提示里的“详情见调试输出”对应 `watch_device` 在
/// 增长时打出的 `BACKEND-ERRORS` 机器行（见 `BackendErrorCounts::machine_line`）。
#[must_use]
pub fn backend_errors_growth_notice(
    previous: u64,
    current: u64,
    first: Option<(&str, &str)>,
) -> Option<(String, bool)> {
    backend_errors_growth_notice_in(current_language(), previous, current, first)
}

/// [`backend_errors_growth_notice`] 的指定语言核（T-FIX-2016014：
/// 此前硬编码中文，英文界面 toast 残留中文）。
#[must_use]
pub fn backend_errors_growth_notice_in(
    lang: Language,
    previous: u64,
    current: u64,
    first: Option<(&str, &str)>,
) -> Option<(String, bool)> {
    if current <= previous {
        return None;
    }
    let text = match first {
        Some((kind, message)) if !message.is_empty() => {
            let short: String = message.chars().take(24).collect();
            crate::i18n::trf_in(
                lang,
                "音频后端报错 {} 次（首错：{} {}；详情见调试输出）",
                &[current.to_string(), kind.to_owned(), short],
            )
        }
        Some((kind, _)) => crate::i18n::trf_in(
            lang,
            "音频后端报错 {} 次（首错：{}；详情见调试输出）",
            &[current.to_string(), kind.to_owned()],
        ),
        None => crate::i18n::trf_in(
            lang,
            "音频后端报错 {} 次（详情见调试输出）",
            &[current.to_string()],
        ),
    };
    Some((text, true))
}

/// 「播放静音」派生的**单一定义**（T-FIX-2019931 / ISS-MXOYUKZV-A8CBEA）：
/// 没设备、没协商结果，或端点健康已确认流失效（`Invalidated`）/ 设备消失
/// （`DeviceGone`）时为真。此前两处派生只看前两项，流失效后
/// `device_name`/`negotiated` 仍为 `Some`，静音徽标与状态栏设备格恒不翻转，
/// 用户读不出「当前没有声音」。
///
/// 口径与 `device_watch_notice_due` 协调：`Invalidated` 的用户提示本就首拍
/// 即时投递（后端流线程已在原地自愈、「正在自动恢复…」从首拍起为真），
/// 徽标同拍翻转不是误报——那段时间确实没声；自愈成功健康回 `Ok` 即撤回。
/// `DefaultChanged` 不翻：流还挂在旧端点上出声，徽标文案会说谎，其切换
/// 由确认拍提示 + 重建处理。`Unknown` 不翻：读不出来不等于没声，
/// 3 拍确认后走重建。恢复（重建成功或健康回 `Ok`）后本判决自然回假，
/// 调用方负责在跃迁拍把新值投到界面。
#[must_use]
pub(super) fn audio_output_silent(
    has_device: bool,
    has_negotiated: bool,
    health: Option<&yeban_engine::device::EndpointHealth>,
) -> bool {
    use yeban_engine::device::EndpointHealth;
    !has_device
        || !has_negotiated
        || matches!(
            health,
            Some(EndpointHealth::Invalidated { .. } | EndpointHealth::DeviceGone { .. })
        )
}

/// T-FIX-2020085 红→绿：端点重开后协商率变化，面板 50 ms 定时器必须判定
/// 输出读数快照变化并触发快速刷新，不能用旧读数静默留在界面上。
#[cfg(test)]
mod audio_panel_device_rate_refresh_tests {
    use super::{
        AudioPanelNegotiatedReading, AudioPanelOutputReading, audio_panel_output_needs_refresh,
        audio_sample_rate_notice, audio_sample_rate_text,
    };

    fn reading(project_rate: u32, device_rate: u32) -> AudioPanelOutputReading {
        AudioPanelOutputReading {
            project_rate: Some(project_rate),
            device_name: Some("Speakers".to_owned()),
            device: Some(AudioPanelNegotiatedReading {
                sample_rate: device_rate,
                source_rate: project_rate,
                channels: 2,
                buffer_frames: Some(512),
                fixed_block_accepted: true,
            }),
        }
    }

    #[test]
    fn device_rate_change_requests_fast_refresh_and_changes_panel_readings() {
        let previous = reading(48000, 48000);
        let current = reading(48000, 44100);
        assert!(
            audio_panel_output_needs_refresh(Some(&previous), &current),
            "设备协商率 48000→44100 后必须触发面板刷新"
        );
        assert!(
            !audio_panel_output_needs_refresh(Some(&current), &current),
            "读数未变时不得反复刷新"
        );
        let old_text = audio_sample_rate_text(Some(48000), Some(48000));
        let new_text = audio_sample_rate_text(Some(48000), Some(44100));
        assert_eq!(old_text, new_text.replace("44100 Hz", "48000 Hz"));
        assert!(new_text.contains("48000 Hz") && new_text.contains("44100 Hz"));
        assert!(audio_sample_rate_notice(Some(48000), Some(48000)).is_empty());
        let notice = audio_sample_rate_notice(Some(48000), Some(44100));
        assert!(
            notice.contains("44100 Hz") && notice.contains("48000 Hz"),
            "不一致提示必须立即出现，实际：{notice}"
        );
        assert_eq!(current.device.map(|device| device.sample_rate), Some(44100));
    }
}

/// T-FIX-2019931 红→绿：流失效确认翻静音、恢复撤回，两向都钉在纯判决上。
#[cfg(test)]
mod audio_output_silent_tests {
    use super::audio_output_silent;
    use yeban_engine::device::EndpointHealth;

    #[test]
    fn an_invalidated_or_gone_stream_reads_silent_despite_a_named_device() {
        // 真机形态：设备名与协商结果都在，流已失效——此前恒不翻转。
        let invalidated = EndpointHealth::Invalidated {
            kind: "stream-invalidated",
        };
        assert!(audio_output_silent(true, true, Some(&invalidated)));
        let gone = EndpointHealth::DeviceGone {
            id: "wasapi:x".to_owned(),
        };
        assert!(audio_output_silent(true, true, Some(&gone)));
    }

    #[test]
    fn recovery_and_still_sounding_states_read_not_silent() {
        assert!(!audio_output_silent(true, true, Some(&EndpointHealth::Ok)));
        // 默认端点变了但流还挂在旧端点出声：徽标不得说谎。
        let changed = EndpointHealth::DefaultChanged {
            from: "a".to_owned(),
            to: "b".to_owned(),
        };
        assert!(!audio_output_silent(true, true, Some(&changed)));
        // 读不出来不等于没声。
        assert!(!audio_output_silent(
            true,
            true,
            Some(&EndpointHealth::Unknown)
        ));
        assert!(!audio_output_silent(true, true, None));
    }

    #[test]
    fn a_missing_device_or_negotiation_still_reads_silent() {
        assert!(audio_output_silent(false, true, Some(&EndpointHealth::Ok)));
        assert!(audio_output_silent(true, false, Some(&EndpointHealth::Ok)));
        assert!(audio_output_silent(false, false, None));
    }
}

/// T-FIX-2002207：端点看护把状态变化写到界面（状态行 + floating toast）。
pub(super) fn apply_device_watch_notice(
    ui: &MainWindow,
    engine: &Rc<RefCell<EngineHost>>,
    notice: Option<&(String, bool)>,
    backend_errors_acknowledged: u64,
) {
    let engine_ref = engine.borrow();
    let negotiated = engine_ref.device_negotiated();
    let silent = audio_output_silent(
        engine_ref.device_name().is_some(),
        negotiated.is_some(),
        engine_ref.device_health().as_ref(),
    );
    let mut line = audio_device_status_line(engine_ref.device_name(), negotiated);
    if let (Some(stats), Some(negotiated)) = (engine_ref.engine_stats(), negotiated) {
        line.push_str(" · ");
        line.push_str(&audio_callback_health_segment(
            &stats,
            negotiated.sample_rate,
        ));
    }
    if let Some(counts) = engine_ref.device_backend_error_counts() {
        let first = counts.first;
        let first_detail = first
            .as_ref()
            .map(|info| (info.kind_name(), info.message()));
        if let Some(segment) = backend_errors_status_segment(
            Some(backend_errors_unacknowledged(
                counts.total(),
                backend_errors_acknowledged,
            )),
            first_detail,
        ) {
            line.push_str(" · ");
            line.push_str(&segment);
        }
    }
    if let Some(segment) = rt_priority_status_segment(engine_ref.device_rt_priority()) {
        line.push_str(" · ");
        line.push_str(&segment);
    }
    if let Some((text, _)) = notice {
        line.push_str(" · ");
        line.push_str(text);
    }
    drop(engine_ref);
    ui.set_audio_output_silent(silent);
    ui.set_audio_device_status(line.into());
    if let Some((text, is_error)) = notice {
        crate::toast::notify(ui, text.as_str(), *is_error);
        ui.set_show_floating_toast(true);
    }
}

/// 只刷新状态行（T-FIX-71）：读引擎宿主的活读数（实际设备名 + 协商结果），
/// 格式化音频设置面板的并行线程档位标签。
pub(super) fn format_parallel_workers_label(setting: Option<u32>) -> String {
    // T-FIX-2016391: 三档文案都走词表 —— 原先这里是裸中文，界面切到任何外语都照印中文。
    match setting {
        None => crate::tr!("并行：自动"),
        Some(0) => crate::tr!("并行：单线程"),
        Some(n) => crate::trf!("并行：{} 核", n),
    }
}

/// 切换到下一档多核并行工作线程设置。
pub(super) fn next_parallel_workers_option(current: Option<u32>) -> Option<u32> {
    let opts = crate::settings::AUDIO_PARALLEL_WORKER_OPTIONS;
    let pos = opts.iter().position(|opt| *opt == current).unwrap_or(0);
    opts[(pos + 1) % opts.len()]
}

/// 将 `EngineStats` 中的多核并行调度与 SFZ DFD 遥测格式化为状态行片段。
pub(super) fn parallel_and_dfd_status_segment(stats: &yeban_engine::rt::EngineStats) -> String {
    let mut parts = Vec::new();
    if stats.parallel_worker_count > 0 {
        parts.push(crate::trf!(
            "并行 {} 核（{} 波）",
            stats.parallel_worker_count,
            stats.parallel_waves_dispatched
        ));
    } else {
        parts.push(crate::tr!("单线程"));
    }
    if stats.dfd_active_slots > 0 || stats.dfd_frames_streamed > 0 || stats.dfd_underruns > 0 {
        // T-FIX-2016391: 状态行片段同样不能是裸中文；两档各一条词条，避免把 `/欠载` 拼成外语读不通的半句。
        let dfd = if stats.dfd_underruns > 0 {
            crate::trf!(
                "DFD {} 槽/{} 帧/欠载 {}",
                stats.dfd_active_slots,
                stats.dfd_frames_streamed,
                stats.dfd_underruns
            )
        } else {
            crate::trf!(
                "DFD {} 槽/{} 帧",
                stats.dfd_active_slots,
                stats.dfd_frames_streamed
            )
        };
        parts.push(dfd);
    }
    parts.join(" · ")
}

pub(super) fn refresh_audio_status_line(
    ui: &MainWindow,
    production: &Rc<RefCell<ProductionLoop>>,
    panel_notice: &str,
) {
    let engine = production.borrow().engine_handle();
    let engine = engine.borrow();
    let negotiated = engine.device_negotiated();
    let mut line = audio_device_status_line(engine.device_name(), negotiated);
    if let Some(stats) = engine.engine_stats() {
        if let Some(negotiated) = negotiated {
            line.push_str(" · ");
            line.push_str(&audio_callback_health_segment(
                &stats,
                negotiated.sample_rate,
            ));
        }
        let runtime_seg = parallel_and_dfd_status_segment(&stats);
        if !runtime_seg.is_empty() {
            line.push_str(" · ");
            line.push_str(&runtime_seg);
        }
    }
    if let Some(counts) = engine.device_backend_error_counts() {
        let first = counts.first;
        let first_detail = first
            .as_ref()
            .map(|info| (info.kind_name(), info.message()));
        let acknowledged = production.borrow().device_watch.backend_errors_acknowledged;
        if let Some(segment) = backend_errors_status_segment(
            Some(backend_errors_unacknowledged(counts.total(), acknowledged)),
            first_detail,
        ) {
            line.push_str(" · ");
            line.push_str(&segment);
        }
    }
    if let Some(segment) = rt_priority_status_segment(engine.device_rt_priority()) {
        line.push_str(" · ");
        line.push_str(&segment);
    }
    if !panel_notice.is_empty() {
        line.push_str(" · ");
        line.push_str(panel_notice);
    }
    ui.set_audio_output_silent(audio_output_silent(
        engine.device_name().is_some(),
        negotiated.is_some(),
        engine.device_health().as_ref(),
    ));
    ui.set_audio_device_status(line.into());
}

/// 输入测试等待态读数（T-FIX-1014）：模板按当前语言渲染，dBFS 单位不译。
pub(super) fn audio_input_waiting_text_in(lang: Language) -> &'static str {
    crate::l9!(lang => "输入测试中 · -∞ dBFS"; "Input test running · -∞ dBFS"; "Test d'entrée en cours · -∞ dBFS"; "Prueba de entrada en curso · -∞ dBFS"; "Teste de entrada em execução · -∞ dBFS"; "入力テスト中 · -∞ dBFS"; "입력 테스트 중 · -∞ dBFS"; "Проверка входа · -∞ dBFS"; "Eingangstest läuft · -∞ dBFS")
}

/// 输入打不开时的错误前缀（按语言）。
pub(super) fn audio_input_error_prefix_in(lang: Language) -> &'static str {
    crate::l9!(lang => "输入不可用："; "Input unavailable: "; "Entrée indisponible : "; "Entrada no disponible: "; "Entrada indisponível: "; "入力不可用: "; "입력 사용 불가: "; "Вход недоступен: "; "Eingang nicht verfügbar: ")
}

/// 输入打不开时的读数（T-FIX-1014）：前缀按语言，设备错误原文保留。
pub(super) fn audio_input_error_text_in(error: &str, lang: Language) -> String {
    format!("{}{error}", audio_input_error_prefix_in(lang))
}

/// 语言切换时重标已显示的输入读数（不重开设备、不丢错误原文）。
pub(super) fn relabel_audio_input_level_text(text: &str, lang: Language) -> Option<String> {
    for source_lang in Language::ALL {
        if text == audio_input_waiting_text_in(source_lang) {
            return Some(audio_input_waiting_text_in(lang).to_owned());
        }
        if let Some(error) = text.strip_prefix(audio_input_error_prefix_in(source_lang)) {
            return Some(audio_input_error_text_in(error, lang));
        }
    }
    None
}

/// 输入监听 A 的窗口级运行态（T-FIX-2005371）。
pub(super) struct InputMonitorRuntime {
    pub(super) enabled: bool,
    /// 常驻电平表的输入源；与音频设置面板里那次临时测试流**同一条**设备工厂，
    pub(super) probe: Option<Box<dyn crate::record_wav::InputSource + Send>>,
    /// 最近一次打开输入设备失败的人话原因；成功即清空。
    pub(super) probe_error: Option<String>,
    /// 打开当前探针时观测到的 `InputMonitorTap::rebind_epoch()`。
    pub(super) probe_rebind_epoch: u64,
    pub(super) level: f32,
    pub(super) retry_in_flight: bool,
    pub(super) engine: Option<Rc<RefCell<EngineHost>>>,
    pub(super) timer: crate::ui_scheduler::UiTimer,
}

thread_local! {
    /// 进程内唯一一份输入监听 UI 态。`wire_input_monitor` 覆盖旧的（旧 Timer 随
    pub(super) static INPUT_MONITOR_RUNTIME: RefCell<Option<Rc<RefCell<InputMonitorRuntime>>>> =
        const { RefCell::new(None) };
    /// 当前撤销端口。换工程后由 [`set_input_monitor_port`] 换代；Timer 每拍现读，
    pub(super) static INPUT_MONITOR_PORT: RefCell<Option<Rc<UndoPort>>> = const { RefCell::new(None) };
    /// ⭐ T-FIX-2013907：probe 打开尝试计数。判据用它断言走带栏入口确实走了
    pub(super) static INPUT_MONITOR_PROBE_OPENS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// 常驻条的运行态是否已接线（`wire_input_monitor` 跑过）。
pub(super) fn input_monitor_runtime_wired() -> bool {
    INPUT_MONITOR_RUNTIME.with(|slot| slot.borrow().is_some())
}

/// ⭐ T-FIX-2013907：判据用真实运行态读口（`None` = 常驻条未接线）。
pub fn input_monitor_runtime_enabled() -> Option<bool> {
    INPUT_MONITOR_RUNTIME.with(|slot| slot.borrow().as_ref().map(|rt| rt.borrow().enabled))
}

/// ⭐ T-FIX-2013907：probe 打开尝试次数（走带栏入口是否真走了开流路径）。
pub fn input_monitor_probe_open_count() -> u32 {
    INPUT_MONITOR_PROBE_OPENS.with(|count| count.get())
}

/// 打开本机输入设备作为常驻电平表的源。与录音/面板测试流同一个
pub(super) fn open_input_monitor_probe(
    monitor_tap: Option<std::sync::Arc<crate::record_device::InputMonitorTap>>,
) -> Result<Box<dyn crate::record_wav::InputSource + Send>, String> {
    let stored = crate::settings::load();
    let mut factory = crate::record_device::DeviceInputFactory::with_device_name(
        stored.audio_input_device.clone(),
    );
    if let Some(tap) = monitor_tap {
        factory = factory.with_monitor_tap(tap);
    }
    let mut opts = crate::record_wav::RecordOptions::default();
    if let Some(rate) = stored.audio_sample_rate {
        opts.sample_rate = rate;
    }
    <crate::record_device::DeviceInputFactory as crate::record_device::InputSourceFactory>::open(
        &factory, &opts,
    )
    .map_err(|error| crate::trf!("输入设备打不开：{}", error))
}

thread_local! {
    pub(super) static INPUT_MONITOR_SCRATCH: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn read_input_monitor_peak(
    source: &mut (dyn crate::record_wav::InputSource + Send),
) -> f32 {
    let channels = usize::from(source.channels().max(1));
    INPUT_MONITOR_SCRATCH.with(|scratch| {
        let mut buffer = scratch.borrow_mut();
        if buffer.len() < 4096 {
            buffer.resize(4096, 0.0);
        }
        let buffer = buffer.as_mut_slice();
        let mut peak = 0.0_f32;
        for _ in 0..8 {
            let max_frames = (buffer.len() / channels).min(2048);
            let frames = source.next_block(max_frames, buffer);
            if frames == 0 {
                break;
            }
            for sample in &buffer[..frames * channels] {
                peak = peak.max(sample.abs());
            }
        }
        peak
    })
}

/// 工程里是否至少有一条**音频轨**处于录音准备（Arm）——引擎 `armed` 的聚合口径。
pub(super) fn input_monitor_armed_from_current_port() -> bool {
    let port = INPUT_MONITOR_PORT.with(|slot| slot.borrow().as_ref().map(Rc::clone));
    port.is_some_and(|port| {
        port.with_project(|project| {
            project
                .tracks
                .values()
                .filter(|track| track.kind == yeban_model::TrackKind::Audio && track.is_armed())
                .any(|track| project.track_is_audible(track.id))
        })
        .unwrap_or(false)
    })
}

/// 换工程后把输入监听读 Arm 的端口换成新端口（由
pub fn set_input_monitor_port(port: &Rc<UndoPort>) {
    INPUT_MONITOR_PORT.with(|slot| {
        *slot.borrow_mut() = Some(Rc::clone(port));
    });
}

/// 把一次读数映射成界面三格：状态、人话原因、是否给恢复入口。
pub fn input_monitor_view_text(
    enabled: bool,
    probe_error: Option<&str>,
    engine_lost: bool,
    bus_connected: bool,
    armed: bool,
) -> (String, String, bool) {
    input_monitor_view_text_in(
        current_language(),
        enabled,
        probe_error,
        engine_lost,
        bus_connected,
        armed,
    )
}

/// [`input_monitor_view_text`] 的指定语言核（T-FIX-2016014：此前整组
/// 硬编码中文，英文界面常驻条残留「监听关」等；词表已有「监听关」
/// 条目却被绕过）。
#[must_use]
pub fn input_monitor_view_text_in(
    lang: Language,
    enabled: bool,
    probe_error: Option<&str>,
    engine_lost: bool,
    bus_connected: bool,
    armed: bool,
) -> (String, String, bool) {
    use crate::i18n::{tr_in, trf_in};
    if !enabled {
        return (tr_in(lang, "监听关"), String::new(), false);
    }
    if let Some(error) = probe_error {
        let bus_suffix = if bus_connected {
            String::new()
        } else {
            tr_in(lang, "；此外没有音频引擎输入总线，监听不会出声。")
        };
        return (
            trf_in(lang, "输入设备不可用 · {}", &[error.to_owned()]),
            trf_in(
                lang,
                "{}。修好设备或改选输入后点“重试”。{}",
                &[error.to_owned(), bus_suffix],
            ),
            true,
        );
    }
    if engine_lost {
        let bus_suffix = if bus_connected {
            String::new()
        } else {
            tr_in(lang, "；且没有音频引擎输入总线，监听不会出声。")
        };
        return (
            tr_in(lang, "输入设备丢失"),
            trf_in(
                lang,
                "引擎报告输入设备已丢失：监听已静默；检查连接或改选输入后点“重试”。{}",
                &[bus_suffix],
            ),
            true,
        );
    }
    if !bus_connected {
        return (
            tr_in(lang, "监听开 · 引擎总线未接"),
            tr_in(
                lang,
                "没有可用的音频引擎输入总线：监听不会出声；下面的电平只反映本机输入设备。",
            ),
            false,
        );
    }
    if !armed {
        return (
            tr_in(lang, "监听开 · 等待音频轨 Arm"),
            tr_in(
                lang,
                "没有已录音准备的音频轨：引擎不会把输入送到监听；先给一条音频轨点 R。",
            ),
            false,
        );
    }
    (tr_in(lang, "监听开 · 引擎总线已接"), String::new(), false)
}

/// 把当前输入监听态写进常驻条。公开给判据按拍驱动；生产由 50 ms Timer 调。
pub fn refresh_input_monitor_view(ui: &MainWindow, engine: Option<&Rc<RefCell<EngineHost>>>) {
    let runtime = INPUT_MONITOR_RUNTIME.with(|slot| slot.borrow().as_ref().map(Rc::clone));
    let runtime = some_or_return!(runtime);
    let (enabled, probe_error, level, engine_lost, bus_connected) = {
        let mut state = runtime.borrow_mut();
        let mut level = state.level;
        if state.enabled
            && let Some(source) = state.probe.as_mut()
        {
            level = read_input_monitor_peak(source.as_mut());
            state.level = level;
        }
        let mut lost = false;
        let mut bus = false;
        if let Some(engine) = engine {
            let engine = engine.borrow();
            bus = engine.has_engine();
            lost = engine.input_monitor_controls().device_lost();
        }
        (state.enabled, state.probe_error.clone(), level, lost, bus)
    };
    let armed = input_monitor_armed_from_current_port();
    if let Some(engine) = engine {
        engine.borrow().set_input_monitor_armed(armed);
    }
    let (status, reason, retry_visible) = input_monitor_view_text(
        enabled,
        probe_error.as_deref(),
        engine_lost,
        bus_connected,
        armed,
    );
    let level_text: std::borrow::Cow<'static, str> = if !enabled || probe_error.is_some() {
        std::borrow::Cow::Borrowed("—")
    } else if level > 0.0 {
        std::borrow::Cow::Owned(format!("{:.1} dBFS", 20.0 * f64::from(level).log10()))
    } else {
        std::borrow::Cow::Borrowed("-∞ dBFS")
    };
    if ui.get_input_monitor_enabled() != enabled {
        ui.set_input_monitor_enabled(enabled);
    }
    if ui.get_input_monitor_armed() != armed {
        ui.set_input_monitor_armed(armed);
    }
    if (ui.get_input_monitor_level() - level).abs() > f32::EPSILON {
        ui.set_input_monitor_level(level);
    }
    if ui.get_input_monitor_level_text().as_str() != level_text.as_ref() {
        ui.set_input_monitor_level_text(level_text.as_ref().into());
    }
    if ui.get_input_monitor_status().as_str() != status {
        ui.set_input_monitor_status(status.into());
    }
    if ui.get_input_monitor_reason().as_str() != reason {
        ui.set_input_monitor_reason(reason.into());
    }
    if ui.get_input_monitor_bus_connected() != bus_connected {
        ui.set_input_monitor_bus_connected(bus_connected);
    }
    if ui.get_input_monitor_retry_visible() != retry_visible {
        ui.set_input_monitor_retry_visible(retry_visible);
    }
}

/// ⭐ T-FIX-2013907：输入监听开关的**唯一写者**（顶部常驻条与走带栏共用）。
pub fn toggle_input_monitor(
    ui: &MainWindow,
    engine: Option<&Rc<RefCell<EngineHost>>>,
) -> Result<bool, String> {
    let runtime = INPUT_MONITOR_RUNTIME.with(|slot| slot.borrow().as_ref().map(Rc::clone));
    let runtime = some_or_return!(runtime, Err(crate::tr!("输入监听运行态未接线")));
    let enabled = {
        let mut state = runtime.borrow_mut();
        state.enabled = !state.enabled;
        state.enabled
    };
    if let Some(engine) = engine {
        engine.borrow().set_input_monitor_enabled(enabled);
    }
    let outcome = if enabled {
        INPUT_MONITOR_PROBE_OPENS.with(|count| count.set(count.get().saturating_add(1)));
        let tap = engine.and_then(|e| e.borrow().input_monitor_tap());
        let tap_epoch = tap.as_ref().map_or(0, |t| t.rebind_epoch());
        let opened = open_input_monitor_probe(tap);
        let old_probe = {
            let mut state = runtime.borrow_mut();
            match opened {
                Ok(source) => {
                    state.probe_error = None;
                    state.probe_rebind_epoch = tap_epoch;
                    state.probe.replace(source)
                }
                Err(error) => {
                    state.probe_error = Some(error);
                    state.probe.take()
                }
            }
        };
        if let Some(old_probe) = old_probe {
            let _ = std::thread::Builder::new()
                .name("yeban-audio-close".to_owned())
                .spawn(move || drop(old_probe));
        }
        start_input_monitor_timer(ui, &runtime, engine.cloned());
        let err = runtime.borrow().probe_error.clone();
        match err {
            None => Ok(true),
            Some(error) => Err(error),
        }
    } else {
        let old_probe = {
            let mut state = runtime.borrow_mut();
            state.timer.stop();
            state.probe_error = None;
            state.level = 0.0;
            state.probe.take()
        };
        if let Some(old_probe) = old_probe {
            let _ = std::thread::Builder::new()
                .name("yeban-audio-close".to_owned())
                .spawn(move || drop(old_probe));
        }
        Ok(false)
    };
    refresh_input_monitor_view(ui, engine);
    outcome
}

fn start_input_monitor_timer(
    ui: &MainWindow,
    runtime: &Rc<RefCell<InputMonitorRuntime>>,
    engine: Option<Rc<RefCell<EngineHost>>>,
) {
    let tick_weak = ui.as_weak();
    let tick_runtime = Rc::downgrade(runtime);
    runtime.borrow().timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(50),
        move || {
            let ui = try_upgrade_ui!(tick_weak);
            let runtime = try_upgrade_ui!(tick_runtime);
            if !runtime.borrow().enabled {
                runtime.borrow().timer.stop();
                return;
            }
            if let Some(tap) = engine.as_ref().and_then(|e| e.borrow().input_monitor_tap()) {
                let current_epoch = tap.rebind_epoch();
                let needs_reopen = {
                    let state = runtime.borrow();
                    state.enabled && state.probe_rebind_epoch != current_epoch
                };
                if needs_reopen {
                    let reopened = open_input_monitor_probe(Some(tap));
                    let old_probe = {
                        let mut state = runtime.borrow_mut();
                        match reopened {
                            Ok(source) => {
                                state.probe_error = None;
                                state.probe_rebind_epoch = current_epoch;
                                state.probe.replace(source)
                            }
                            Err(error) => {
                                state.probe_error = Some(error);
                                state.probe_rebind_epoch = current_epoch;
                                state.probe.take()
                            }
                        }
                    };
                    if let Some(old_probe) = old_probe {
                        let _ = std::thread::Builder::new()
                            .name("yeban-audio-close".to_owned())
                            .spawn(move || drop(old_probe));
                    }
                }
            }
            refresh_input_monitor_view(&ui, engine.as_ref());
        },
    );
}

/// 输入监听常驻条的宿主接线（T-FIX-2005371）。
pub fn wire_input_monitor(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    engine: Option<Rc<RefCell<EngineHost>>>,
) {
    set_input_monitor_port(port);
    let runtime = Rc::new(RefCell::new(InputMonitorRuntime {
        enabled: false,
        probe: None,
        probe_error: None,
        probe_rebind_epoch: 0,
        level: 0.0,
        retry_in_flight: false,
        engine: engine.clone(),
        timer: crate::ui_scheduler::UiTimer::default(),
    }));
    INPUT_MONITOR_RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(Rc::clone(&runtime));
    });

    {
        let weak = ui.as_weak();
        let engine_for_toggle = engine.clone();
        ui.on_input_monitor_toggle(move || {
            let ui = try_upgrade_ui!(weak);
            match toggle_input_monitor(&ui, engine_for_toggle.as_ref()) {
                Ok(true) => report_notice(
                    &ui,
                    &crate::tr!("输入监听已开启：武装一条音频轨后即可听到输入（监听中）"),
                    false,
                ),
                Ok(false) => report_notice(&ui, &crate::tr!("输入监听已关闭"), false),
                Err(error) => report_notice(&ui, &crate::trf!("输入监听未接通：{}", error), true),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let runtime = Rc::clone(&runtime);
        let engine = engine.clone();
        ui.on_input_monitor_retry(move || {
            let ui = try_upgrade_ui!(weak);
            {
                let mut state = runtime.borrow_mut();
                if !state.enabled {
                    drop(state);
                    report_notice(
                        &ui,
                        &crate::tr!("输入监听是关的；先打开监听再重试输入设备"),
                        true,
                    );
                    return;
                }
                if state.retry_in_flight {
                    return;
                }
                state.retry_in_flight = true;
            }
            if let Some(engine) = engine.as_ref() {
                engine.borrow().set_input_monitor_device_lost(false);
            }
            let weak_done = weak.clone();
            let tap_retry = engine.as_ref().and_then(|e| e.borrow().input_monitor_tap());
            let spawn_res = std::thread::Builder::new()
                .name("yeban-input-monitor-retry".to_owned())
                .spawn(move || {
                    let result = open_input_monitor_probe(tap_retry);
                    let _ = weak_done.upgrade_in_event_loop(move |ui| {
                        let Some(runtime_done) = INPUT_MONITOR_RUNTIME
                            .with(|slot| slot.borrow().as_ref().map(Rc::clone))
                        else {
                            if let Ok(source) = result {
                                let _ = std::thread::Builder::new()
                                    .name("yeban-audio-close".to_owned())
                                    .spawn(move || drop(source));
                            }
                            return;
                        };
                        let (enabled, engine_done) = {
                            let mut state = runtime_done.borrow_mut();
                            state.retry_in_flight = false;
                            (state.enabled, state.engine.clone())
                        };
                        if !enabled {
                            if let Ok(source) = result {
                                let _ = std::thread::Builder::new()
                                    .name("yeban-audio-close".to_owned())
                                    .spawn(move || drop(source));
                            }
                            return;
                        }
                        let old_probe = {
                            let mut state = runtime_done.borrow_mut();
                            match result {
                                Ok(source) => {
                                    state.probe_error = None;
                                    report_notice(
                                        &ui,
                                        &crate::tr!("输入监听已重新探测到输入设备"),
                                        false,
                                    );
                                    state.probe.replace(source)
                                }
                                Err(error) => {
                                    state.probe_error = Some(error.clone());
                                    report_notice(
                                        &ui,
                                        &crate::trf!("输入监听仍未接通：{}", error),
                                        true,
                                    );
                                    state.probe.take()
                                }
                            }
                        };
                        if let Some(old_probe) = old_probe {
                            let _ = std::thread::Builder::new()
                                .name("yeban-audio-close".to_owned())
                                .spawn(move || drop(old_probe));
                        }
                        refresh_input_monitor_view(&ui, engine_done.as_ref());
                    });
                });
            if spawn_res.is_err() {
                runtime.borrow_mut().retry_in_flight = false;
            }
        });
    }

    refresh_input_monitor_view(ui, engine.as_ref());
}

/// 语言切换时只重标正在显示的输入读数；面板没开或已是数字 ⇒ 不动。
pub(super) fn refresh_audio_input_language(ui: &MainWindow) {
    if !ui.get_audio_settings_open() {
        return;
    }
    let current = ui.get_audio_input_level_text().to_string();
    if let Some(localized) = relabel_audio_input_level_text(&current, current_language()) {
        ui.set_audio_input_level_text(localized.into());
    }
}

/// （重）开面板的临时输入测试流（T-FIX-71）：经后台线程打开，避免打开音频设置或切换输入设备阻塞 UI。
pub(super) fn restart_audio_input_test(ui: &MainWindow, state: &Rc<RefCell<AudioPanelState>>) {
    let (input_key, generation, old_input) = {
        let mut state_mut = state.borrow_mut();
        state_mut.input_test_generation = state_mut.input_test_generation.wrapping_add(1);
        let generation = state_mut.input_test_generation;
        state_mut.input_test_failed = false;
        state_mut.input_retry_ticks = INPUT_TEST_RETRY_TICKS;
        let old_input = state_mut.input_test.take();
        (state_mut.input_key.clone(), generation, old_input)
    };
    if let Some(old) = old_input {
        let _ = std::thread::Builder::new()
            .name("yeban-input-close".to_owned())
            .spawn(move || drop(old));
    }
    ui.set_audio_input_level(0.0);
    ui.set_audio_input_level_text(audio_input_waiting_text_in(current_language()).into());
    let (tx, rx) = std::sync::mpsc::channel();
    state.borrow_mut().pending_input_test = Some((generation, rx));
    let _ = std::thread::Builder::new()
        .name("yeban-input-test".to_owned())
        .spawn(move || {
            let factory = crate::record_device::DeviceInputFactory::with_device_name(input_key);
            let opened = <crate::record_device::DeviceInputFactory as crate::record_device::InputSourceFactory>::open(
                &factory,
                &crate::record_wav::RecordOptions::default(),
            )
            .map_err(|error| error.to_string());
            let _ = tx.send(opened);
        });
}

/// ⭐ **「设置 → 音频」面板接线**（T-FIX-71）：设备选择（输出/输入）、
pub(super) fn format_input_latency_text(ms: Option<f32>) -> String {
    ms.map_or_else(String::new, |ms| {
        crate::i18n::localize_decimal_in(current_language(), &format!("{ms:?}"))
    })
}

/// ⭐ T-FIX-2005295：解析手填输入延迟（毫秒）。
pub(super) fn parse_input_latency_text(text: &str) -> Result<Option<f32>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let ms = crate::i18n::parse_number(text)
        .map(|value| value as f32)
        .map_err(|_| crate::trf!("输入延迟“{}”不是数字（单位是毫秒）", text))?;
    if !ms.is_finite() || ms < 0.0 || ms > crate::settings::MAX_INPUT_LATENCY_MS {
        return Err(crate::trf!(
            "输入延迟 {} ms 越界；只接受 0…{} ms 的有限值",
            ms,
            crate::settings::MAX_INPUT_LATENCY_MS
        ));
    }
    Ok(Some(ms))
}

/// 音频设置面板的接线（T-FIX-71；T-FIX-2005295 扩输入延迟校准）。
pub fn wire_audio_settings(
    ui: &MainWindow,
    production: Rc<RefCell<ProductionLoop>>,
    port: Rc<UndoPort>,
) {
    let stored = crate::settings::load();
    ui.set_scroll_in_play(stored.scroll_in_play);
    ui.set_audio_input_latency_text(format_input_latency_text(stored.input_latency_ms).into());
    ui.set_audio_parallel_workers_text(
        format_parallel_workers_label(stored.audio_parallel_workers).into(),
    );
    {
        let engine = production.borrow().engine_handle();
        engine
            .borrow_mut()
            .set_parallel_workers(stored.audio_parallel_workers.map(|n| n as usize));
    }
    let state = Rc::new(RefCell::new(AudioPanelState {
        last_output_reading: None,
        output_keys: vec![None],
        input_keys: vec![None],
        input_key: stored.audio_input_device.clone(),
        panel_notice: String::new(),
        sample_rates: Vec::new(),
        buffer_size: stored.audio_buffer_size,
        sample_rate: stored.audio_sample_rate,
        parallel_workers: stored.audio_parallel_workers,
        test_tone: None,
        input_test: None,
        timer: crate::ui_scheduler::UiTimer::default(),
        refresh_generation: 0,
        pending_enum: None,
        input_test_generation: 0,
        pending_input_test: None,
        test_tone_generation: 0,
        pending_test_tone: None,
        input_test_failed: false,
        input_retry_ticks: INPUT_TEST_RETRY_TICKS,
    }));
    sync_audio_buffer_readout(ui, &port);

    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        let port = Rc::clone(&port);
        ui.on_open_audio_settings(move || {
            let ui = upgrade_ui!(weak);
            close_other_overlay_panels(&ui, OverlayPanel::AudioSettings);
            refresh_audio_panel(&ui, &production, &state, &port);
            restart_audio_input_test(&ui, &state);
            ui.set_audio_settings_open(true);
            ui.invoke_focus_audio_settings_dialog();
            let tick_weak = weak.clone();
            let tick_state = Rc::downgrade(&state);
            let tick_production = Rc::clone(&production);
            let tick_port = Rc::clone(&port);
            let mut meter_buf = vec![0.0_f32; 4096];
            let mut status_tick_counter: u32 = 0;
            state.borrow().timer.start(
                slint::TimerMode::Repeated,
                std::time::Duration::from_millis(50),
                move || {
                    let ui = try_upgrade_ui!(tick_weak);
                    if !ui.get_audio_settings_open() {
                        return;
                    }
                    let state = try_upgrade_ui!(tick_state);
                    let enum_snapshot = {
                        let mut state_mut = state.borrow_mut();
                        let ready = state_mut.pending_enum.as_ref().and_then(|(req_gen, rx)| {
                            match rx.try_recv() {
                                Ok(snap) => Some((*req_gen, Some(snap))),
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    Some((*req_gen, None))
                                }
                                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                            }
                        });
                        match ready {
                            Some((req_gen, Some(snap))) => {
                                state_mut.pending_enum = None;
                                (req_gen == state_mut.refresh_generation).then_some(snap)
                            }
                            Some((_, None)) => {
                                state_mut.pending_enum = None;
                                None
                            }
                            None => None,
                        }
                    };
                    if let Some(snap) = enum_snapshot {
                        apply_audio_panel_devices(&ui, &tick_production, &state, &tick_port, snap);
                    }
                    // T-FIX-2020085：端点自动重开/后台协商率变化不经过手动
                    // 「重新枚举」，面板 50 ms 定时器比对活读数快照后立即刷新
                    // 采样率文本、不一致提示与当前输出状态行。
                    let output_reading_changed = {
                        let current =
                            AudioPanelOutputReading::from_live(&tick_production, &tick_port);
                        let state_ref = state.borrow();
                        audio_panel_output_needs_refresh(
                            state_ref.last_output_reading.as_ref(),
                            &current,
                        )
                    };
                    if output_reading_changed {
                        apply_audio_panel_fast(&ui, &tick_production, &state, &tick_port);
                    }
                    let input_test_ready = {
                        let mut state_mut = state.borrow_mut();
                        let ready = state_mut.pending_input_test.as_ref().and_then(
                            |(req_gen, rx)| match rx.try_recv() {
                                Ok(result) => Some((*req_gen, Some(result))),
                                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    Some((*req_gen, None))
                                }
                            },
                        );
                        match ready {
                            Some((req_gen, Some(result))) => {
                                state_mut.pending_input_test = None;
                                if req_gen == state_mut.input_test_generation {
                                    Some(result)
                                } else {
                                    if let Ok(stale_source) = result {
                                        let _ = std::thread::Builder::new()
                                            .name("yeban-input-close".to_owned())
                                            .spawn(move || drop(stale_source));
                                    }
                                    None
                                }
                            }
                            Some((_, None)) => {
                                state_mut.pending_input_test = None;
                                None
                            }
                            None => None,
                        }
                    };
                    if let Some(result) = input_test_ready {
                        match result {
                            Ok(source) => {
                                let mut state_mut = state.borrow_mut();
                                state_mut.input_test_failed = false;
                                let old = state_mut.input_test.replace(source);
                                drop(state_mut);
                                if let Some(old) = old {
                                    let _ = std::thread::Builder::new()
                                        .name("yeban-input-close".to_owned())
                                        .spawn(move || drop(old));
                                }
                                ui.set_audio_input_level(0.0);
                                ui.set_audio_input_level_text(
                                    audio_input_waiting_text_in(current_language()).into(),
                                );
                            }
                            Err(error_text) => {
                                let mut state_mut = state.borrow_mut();
                                state_mut.input_test = None;
                                state_mut.input_test_failed = true;
                                state_mut.input_retry_ticks = INPUT_TEST_RETRY_TICKS;
                                drop(state_mut);
                                ui.set_audio_input_level(0.0);
                                ui.set_audio_input_level_text(
                                    audio_input_error_text_in(&error_text, current_language())
                                        .into(),
                                );
                            }
                        }
                    }
                    let test_tone_ready = {
                        let mut state_mut = state.borrow_mut();
                        let ready =
                            state_mut
                                .pending_test_tone
                                .as_ref()
                                .and_then(|(req_gen, rx)| match rx.try_recv() {
                                    Ok(result) => Some((*req_gen, Some(result))),
                                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                        Some((*req_gen, None))
                                    }
                                });
                        match ready {
                            Some((req_gen, Some(result))) => {
                                state_mut.pending_test_tone = None;
                                if req_gen == state_mut.test_tone_generation {
                                    Some(result)
                                } else {
                                    if let Ok(stale_tone) = result {
                                        let _ = std::thread::Builder::new()
                                            .name("yeban-audio-close".to_owned())
                                            .spawn(move || drop(stale_tone));
                                    }
                                    None
                                }
                            }
                            Some((_, None)) => {
                                state_mut.pending_test_tone = None;
                                None
                            }
                            None => None,
                        }
                    };
                    if let Some(result) = test_tone_ready {
                        match result {
                            Ok(handle) => {
                                let text = crate::trf!(
                                    "测试音播放中 · {} · 1 kHz / −12 dBFS / 约 1 秒",
                                    handle.device_name()
                                );
                                let old = state
                                    .borrow_mut()
                                    .test_tone
                                    .replace((handle, std::time::Instant::now()));
                                if let Some((old_tone, _)) = old {
                                    let _ = std::thread::Builder::new()
                                        .name("yeban-audio-close".to_owned())
                                        .spawn(move || drop(old_tone));
                                }
                                report_export_success(&ui, &text);
                            }
                            Err(error) => {
                                // T-FIX-2019583：backend error 原文只进诊断日志，
                                // 用户句给下一步，不混英文技术细节。
                                eprintln!("test tone playback failed: {error}");
                                let text = crate::tr!(
                                    "播放测试音失败：打不开当前输出设备。请检查设备连接，或在音频设置里换一台输出设备后重试；详细原因已写入日志。"
                                );
                                crate::toast::notify(&ui, text, true);
                                ui.set_show_floating_toast(true);
                            }
                        }
                    }
                    let mut peak = 0.0_f32;
                    let mut has_source = false;
                    let mut tone_finished = false;
                    {
                        let mut state_mut = state.borrow_mut();
                        if let Some(source) = state_mut.input_test.as_mut() {
                            has_source = true;
                            let channels = usize::from(source.channels().max(1));
                            for _ in 0..8 {
                                let frames = source.next_block(2048, &mut meter_buf);
                                if frames == 0 {
                                    break;
                                }
                                for sample in &meter_buf[..frames * channels] {
                                    peak = peak.max(sample.abs());
                                }
                            }
                        }
                        if let Some((_, started)) = &state_mut.test_tone
                            && started.elapsed() >= std::time::Duration::from_millis(1300)
                        {
                            state_mut.test_tone = None;
                            tone_finished = true;
                        }
                    }
                    if has_source {
                        ui.set_audio_input_level(peak);
                        ui.set_audio_input_level_text(
                            if peak > 0.0 {
                                format!("{:.1} dBFS", 20.0 * f64::from(peak).log10())
                            } else {
                                "-∞ dBFS".to_owned()
                            }
                            .into(),
                        );
                    }
                    // T-FIX-2019920 F2：「系统默认」输入测试失败后每 5 s 自动重试，
                    // 默认端点切换/服务恢复后自行接通，不必手动重选。
                    let retry_due = {
                        let mut state_mut = state.borrow_mut();
                        let follows_default = state_mut.input_key.is_none();
                        let pending = state_mut.pending_input_test.is_some();
                        if follows_default && state_mut.input_test_failed && !pending {
                            state_mut.input_retry_ticks =
                                state_mut.input_retry_ticks.saturating_sub(1);
                        }
                        input_test_auto_retry_due(
                            follows_default,
                            state_mut.input_test_failed,
                            pending,
                            state_mut.input_retry_ticks,
                        )
                    };
                    if retry_due {
                        restart_audio_input_test(&ui, &state);
                    }
                    status_tick_counter = status_tick_counter.wrapping_add(1);
                    if !output_reading_changed && (tone_finished || status_tick_counter.is_multiple_of(10)) {
                        let notice = state.borrow().panel_notice.clone();
                        refresh_audio_status_line(&ui, &tick_production, &notice);
                    }
                },
            );
        });
    }
    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        ui.on_audio_cycle_parallel_workers(move || {
            let ui = upgrade_ui!(weak);
            let next = {
                let mut state_mut = state.borrow_mut();
                let next = next_parallel_workers_option(state_mut.parallel_workers);
                state_mut.parallel_workers = next;
                next
            };
            crate::settings::save_audio_parallel_workers_async(next);
            report_pending_settings_warnings(&ui);
            ui.set_audio_parallel_workers_text(format_parallel_workers_label(next).into());
            {
                let engine = production.borrow().engine_handle();
                engine
                    .borrow_mut()
                    .set_parallel_workers(next.map(|n| n as usize));
            }
            let notice = state.borrow().panel_notice.clone();
            refresh_audio_status_line(&ui, &production, &notice);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Rc::clone(&state);
        ui.on_close_audio_settings(move || {
            let ui = upgrade_ui!(weak);
            let was_open = ui.get_audio_settings_open();
            ui.set_audio_settings_open(false);
            let (old_input, old_tone) = {
                let mut state_mut = state.borrow_mut();
                state_mut.timer.stop();
                state_mut.input_test_generation = state_mut.input_test_generation.wrapping_add(1);
                state_mut.pending_input_test = None;
                state_mut.test_tone_generation = state_mut.test_tone_generation.wrapping_add(1);
                state_mut.pending_test_tone = None;
                (state_mut.input_test.take(), state_mut.test_tone.take())
            };
            if old_input.is_some() || old_tone.is_some() {
                let _ = std::thread::Builder::new()
                    .name("yeban-audio-close".to_owned())
                    .spawn(move || {
                        drop(old_input);
                        drop(old_tone);
                    });
            }
            if was_open {
                ui.invoke_focus_shortcut_layer();
            }
        });
    }

    #[derive(Clone)]
    struct AudioOpenDriver {
        gen_cell: Rc<std::cell::Cell<u64>>,
        timer_slot: Rc<RefCell<Option<slint::Timer>>>,
        production: Rc<RefCell<ProductionLoop>>,
    }

    let audio_open_driver = AudioOpenDriver {
        gen_cell: Rc::new(std::cell::Cell::new(0)),
        timer_slot: Rc::new(RefCell::new(None)),
        production: Rc::clone(&production),
    };

    fn spawn_async_audio_device_open<FOk, FErr>(
        ui: &MainWindow,
        weak: slint::Weak<MainWindow>,
        driver: &AudioOpenDriver,
        config: yeban_engine::device::EngineConfig,
        pending_status: &str,
        on_ok: FOk,
        on_err: FErr,
    ) where
        FOk: FnOnce(&MainWindow) + 'static,
        FErr: FnOnce(&MainWindow, EngineHostError) + 'static,
    {
        let next_gen = driver.gen_cell.get().wrapping_add(1);
        driver.gen_cell.set(next_gen);
        ui.set_audio_device_status(pending_status.into());
        let prepared = driver.production.borrow_mut().prepare_device_open(config);
        let (task, commit) = match prepared {
            Ok(pair) => pair,
            Err(error) => {
                on_err(ui, error);
                return;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        if let Err(error) = std::thread::Builder::new()
            .name("yeban-audio-open".to_owned())
            .spawn(move || {
                let _ = tx.send(task.execute());
            })
        {
            on_err(
                ui,
                EngineHostError::ExternalPlugin(crate::trf!("无法启动音频切换线程：{}", error)),
            );
            return;
        }
        let commit_slot = Rc::new(RefCell::new(Some(commit)));
        let on_ok_slot = Rc::new(RefCell::new(Some(on_ok)));
        let on_err_slot = Rc::new(RefCell::new(Some(on_err)));
        let production_cb = Rc::clone(&driver.production);
        let gen_cb = Rc::clone(&driver.gen_cell);
        let timer_slot_cb = Rc::clone(&driver.timer_slot);
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(16),
            move || {
                let stale = gen_cb.get() != next_gen;
                match rx.try_recv() {
                    Ok(Ok(handle)) => {
                        *timer_slot_cb.borrow_mut() = None;
                        if stale {
                            let _ = std::thread::Builder::new()
                                .name("yeban-audio-close".to_owned())
                                .spawn(move || drop(handle));
                            return;
                        }
                        if let Some(commit) = commit_slot.borrow_mut().take() {
                            let _ = production_cb
                                .borrow_mut()
                                .commit_opened_device(commit, handle);
                        }
                        if let Some(ui) = weak.upgrade()
                            && let Some(cb) = on_ok_slot.borrow_mut().take()
                        {
                            cb(&ui);
                        }
                    }
                    Ok(Err(error)) => {
                        *timer_slot_cb.borrow_mut() = None;
                        if stale {
                            return;
                        }
                        if let Some(ui) = weak.upgrade()
                            && let Some(cb) = on_err_slot.borrow_mut().take()
                        {
                            cb(&ui, error);
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        if stale {
                            *timer_slot_cb.borrow_mut() = None;
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        *timer_slot_cb.borrow_mut() = None;
                        if !stale
                            && let Some(ui) = weak.upgrade()
                            && let Some(cb) = on_err_slot.borrow_mut().take()
                        {
                            cb(&ui, EngineHostError::NoEngine);
                        }
                    }
                }
            },
        );
        *driver.timer_slot.borrow_mut() = Some(timer);
    }

    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        let port = Rc::clone(&port);
        let audio_open_driver = audio_open_driver.clone();
        ui.on_audio_output_picked(move |index| {
            let ui = upgrade_ui!(weak);
            let name = {
                let state_ref = state.borrow();
                let Some(entry) = state_ref.output_keys.get(index as usize) else {
                    return; // 模型已刷新 ⇒ 这一击的下标过期，忽略（⛔ 不猜）。
                };
                entry.clone()
            };
            let previous_output = production.borrow().audio_output_device().map(str::to_owned);
            let previous_index = ui.get_audio_output_device_index();
            crate::settings::save_audio_devices_async(
                name.as_deref(),
                state.borrow().input_key.as_deref(),
            );
            report_pending_settings_warnings(&ui);
            let picked_name = name.clone();
            production.borrow_mut().set_audio_output_device(name);
            match port.with_project(|project| {
                apply_stored_sample_rate(apply_stored_buffer_size(
                    yeban_engine::device::EngineConfig::from_project(project),
                ))
            }) {
                Some(config) => {
                    let production_ok = Rc::clone(&production);
                    let state_ok = Rc::clone(&state);
                    let port_ok = Rc::clone(&port);
                    let production_err = Rc::clone(&production);
                    let state_err = Rc::clone(&state);
                    let port_err = Rc::clone(&port);
                    spawn_async_audio_device_open(
                        &ui,
                        weak.clone(),
                        &audio_open_driver,
                        config,
                        "正在切换音频输出设备…",
                        move |ui| {
                            refresh_audio_panel(ui, &production_ok, &state_ok, &port_ok);
                        },
                        move |ui, error| {
                            crate::settings::save_audio_devices_async(
                                previous_output.as_deref(),
                                state_err.borrow().input_key.as_deref(),
                            );
                            report_pending_settings_warnings(ui);
                            production_err
                                .borrow_mut()
                                .set_audio_output_device(previous_output.clone());
                            let rollback_index = audio_output_index_for_device(
                                &state_err.borrow().output_keys,
                                previous_output.as_deref(),
                                previous_index,
                            );
                            refresh_audio_panel(ui, &production_err, &state_err, &port_err);
                            ui.set_audio_output_device_index(rollback_index);
                            let detail = crate::device_switch_text::output_switch_failure_detail(
                                picked_name.as_deref(),
                                previous_output.as_deref(),
                                &error,
                            );
                            let toast = crate::device_switch_text::output_switch_failure_toast(
                                picked_name.as_deref(),
                                previous_output.as_deref(),
                                &error,
                            );
                            eprintln!("{detail}");
                            ui.set_audio_device_status(toast.clone().into());
                            crate::toast::notify(ui, toast, true);
                            ui.set_toast_action_label(crate::tr!("复制详情").into());
                            ui.set_toast_action_visible(true);
                            ui.set_toast_action_copies_details(true);
                            ui.set_toast_detail_text(detail.into());
                            ui.set_show_floating_toast(true);
                        },
                    );
                }
                None => {
                    refresh_audio_panel(&ui, &production, &state, &port);
                }
            }
        });
    }

    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        ui.on_audio_input_picked(move |index| {
            let ui = upgrade_ui!(weak);
            let name = {
                let state_ref = state.borrow();
                let entry = some_or_return!(state_ref.input_keys.get(index as usize));
                entry.clone()
            };
            state.borrow_mut().input_key = name.clone();
            // T-FIX-2015996：受控字段先落到用户刚点的下标；只写 settings.json
            // 而不同步 UI，会让字段保持旧设备直到关面板重开。
            ui.set_audio_input_device_index(index);
            crate::settings::save_audio_devices_async(
                production.borrow().audio_output_device(),
                name.as_deref(),
            );
            report_pending_settings_warnings(&ui);
            restart_audio_input_test(&ui, &state);
        });
    }

    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        let port = Rc::clone(&port);
        let audio_open_driver = audio_open_driver.clone();
        // ⭐ T-FIX-2016853：缓冲改档逻辑只定义一次——设置面板选择器与走带栏
        // 溢出菜单「缓冲区：N smp」行共用（存 settings → 异步重开设备 →
        // 成功按协商结果报已生效/后端默认，失败回退三处）。走带栏旧假热切换
        // （只改读数 + 编造 DSP CPU%）已删除。
        type ApplyBufferSize = Rc<dyn Fn(&MainWindow, u32)>;
        let apply_buffer_size: ApplyBufferSize = {
            let weak = weak.clone();
            let production = Rc::clone(&production);
            let state = Rc::clone(&state);
            let port = Rc::clone(&port);
            let audio_open_driver = audio_open_driver.clone();
            Rc::new(move |ui: &MainWindow, frames: u32| {
                let (previous, current_rate) = {
                    let mut state_mut = state.borrow_mut();
                    let prev = state_mut.buffer_size;
                    state_mut.buffer_size = Some(frames);
                    (prev, state_mut.sample_rate)
                };
                crate::settings::save_audio_buffer_size_async(Some(frames));
                report_pending_settings_warnings(ui);
                if let Some(index) = crate::settings::AUDIO_BUFFER_SIZE_OPTIONS
                    .iter()
                    .position(|value| *value == frames)
                {
                    ui.set_audio_buffer_size_index(index as i32);
                }
                ui.set_buffer_samples(frames as i32);
                match port.with_project(|project| {
                    let mut cfg = yeban_engine::device::EngineConfig::from_project(project);
                    if let Some(rate) = current_rate
                        && yeban_model::SampleRate::ALL
                            .iter()
                            .any(|known| known.hz() == rate)
                    {
                        cfg.device_sample_rate = Some(rate);
                    }
                    (cfg, project.audio_config.block_size.frames())
                }) {
                    Some((mut config, project_block_frames)) => {
                        config.block_frames = frames;
                        let production_ok = Rc::clone(&production);
                        let state_ok = Rc::clone(&state);
                        let state_err = Rc::clone(&state);
                        spawn_async_audio_device_open(
                            ui,
                            weak.clone(),
                            &audio_open_driver,
                            config,
                            &crate::device_switch_text::buffer_switch_pending_text(frames),
                            move |ui| {
                                let notice = state_ok.borrow().panel_notice.clone();
                                refresh_audio_status_line(ui, &production_ok, &notice);
                                let fixed_block_accepted = production_ok
                                    .borrow()
                                    .engine_handle()
                                    .borrow()
                                    .device_negotiated()
                                    .is_some_and(|negotiated| negotiated.fixed_block_accepted);
                                report_notice(
                                    ui,
                                    &crate::device_switch_text::buffer_switch_success_text(
                                        frames,
                                        fixed_block_accepted,
                                    ),
                                    false,
                                );
                            },
                            move |ui, error| {
                                state_err.borrow_mut().buffer_size = previous;
                                crate::settings::save_audio_buffer_size_async(previous);
                                report_pending_settings_warnings(ui);
                                let fallback = crate::settings::resolve_audio_buffer_frames(
                                    previous,
                                    project_block_frames,
                                );
                                ui.set_audio_buffer_size_index(
                                    crate::settings::AUDIO_BUFFER_SIZE_OPTIONS
                                        .iter()
                                        .position(|value| *value == fallback)
                                        .unwrap_or(1) as i32,
                                );
                                ui.set_buffer_samples(fallback as i32);
                                let text = crate::device_switch_text::buffer_switch_failure_text(
                                    &error.to_string(),
                                );
                                ui.set_audio_device_status(text.clone().into());
                                crate::toast::notify(ui, text, true);
                                ui.set_show_floating_toast(true);
                            },
                        );
                    }
                    None => {
                        report_notice(
                            ui,
                            &crate::device_switch_text::buffer_switch_saved_text(frames),
                            false,
                        );
                    }
                }
            })
        };
        {
            let apply = Rc::clone(&apply_buffer_size);
            ui.on_audio_buffer_size_picked(move |index| {
                let ui = upgrade_ui!(weak);
                let Some(frames) = crate::settings::AUDIO_BUFFER_SIZE_OPTIONS
                    .get(index as usize)
                    .copied()
                else {
                    return; // 模型已刷新 ⇒ 这一击的下标过期，忽略（⛔ 不猜）。
                };
                apply(&ui, frames);
            });
        }
        {
            let weak = ui.as_weak();
            let apply = Rc::clone(&apply_buffer_size);
            ui.on_hot_swap_buffer_size(move |samples| {
                let ui = upgrade_ui!(weak);
                let Ok(frames) = u32::try_from(samples) else {
                    return;
                };
                if !crate::settings::AUDIO_BUFFER_SIZE_OPTIONS.contains(&frames) {
                    return; // 非档位值不猜、不改（⛔ 不静默近似）。
                }
                apply(&ui, frames);
            });
        }
    }

    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        let port = Rc::clone(&port);
        let audio_open_driver = audio_open_driver.clone();
        ui.on_audio_sample_rate_picked(move |index| {
            let ui = upgrade_ui!(weak);
            let rate = if index == 0 {
                None
            } else {
                let state_ref = state.borrow();
                let Some(rate) = state_ref.sample_rates.get(index as usize - 1).copied() else {
                    return; // 模型已刷新 ⇒ 这一击的下标过期，忽略（⛔ 不猜）。
                };
                Some(rate)
            };
            let (previous, current_buf) = {
                let mut state_mut = state.borrow_mut();
                let prev = state_mut.sample_rate;
                state_mut.sample_rate = rate;
                (prev, state_mut.buffer_size)
            };
            crate::settings::save_audio_sample_rate_async(rate);
            report_pending_settings_warnings(&ui);
            ui.set_audio_sample_rate_index(index);
            match port.with_project(|project| {
                let mut cfg = yeban_engine::device::EngineConfig::from_project(project);
                cfg.block_frames =
                    crate::settings::resolve_audio_buffer_frames(current_buf, cfg.block_frames);
                if let Some(target_rate) = rate
                    && yeban_model::SampleRate::ALL
                        .iter()
                        .any(|known| known.hz() == target_rate)
                {
                    cfg.device_sample_rate = Some(target_rate);
                }
                (cfg, project.audio_config.sample_rate.hz())
            }) {
                Some((config, project_rate_hz)) => {
                    let production_ok = Rc::clone(&production);
                    let state_ok = Rc::clone(&state);
                    let port_ok = Rc::clone(&port);
                    let state_err = Rc::clone(&state);
                    spawn_async_audio_device_open(
                        &ui,
                        weak.clone(),
                        &audio_open_driver,
                        config,
                        "正在切换采样率…",
                        move |ui| {
                            refresh_audio_panel(ui, &production_ok, &state_ok, &port_ok);
                            let picked = rate.map_or_else(
                                || crate::trf!("跟随工程（{} Hz）", project_rate_hz),
                                |rate| format!("{rate} Hz"),
                            );
                            report_notice(
                                ui,
                                &crate::trf!("采样率已切换为 {}（已生效并保存）。", picked),
                                false,
                            );
                        },
                        move |ui, error| {
                            state_err.borrow_mut().sample_rate = previous;
                            crate::settings::save_audio_sample_rate_async(previous);
                            report_pending_settings_warnings(ui);
                            ui.set_audio_sample_rate_index(audio_sample_rate_index(
                                previous,
                                &state_err.borrow().sample_rates,
                            ) as i32);
                            eprintln!("sample rate switch failed: {error}");
                            let text = crate::tr!(
                                "切换采样率失败：当前设备不支持这个采样率，已回退到原采样率。详细原因已写入日志。"
                            );
                            ui.set_audio_device_status(text.clone().into());
                            crate::toast::notify(ui, text, true);
                            ui.set_show_floating_toast(true);
                        },
                    );
                }
                None => {
                    let picked =
                        rate.map_or_else(|| crate::tr!("跟随工程"), |rate| format!("{rate} Hz"));
                    report_notice(
                        &ui,
                        &crate::trf!("采样率已保存为 {}（下次打开工程时生效）。", picked),
                        false,
                    );
                }
            }
        });
    }

    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        let port = Rc::clone(&port);
        ui.on_audio_refresh_devices(move || {
            let ui = upgrade_ui!(weak);
            refresh_audio_panel(&ui, &production, &state, &port);
            restart_audio_input_test(&ui, &state);
        });
    }
    {
        let weak = ui.as_weak();
        let production = Rc::clone(&production);
        let state = Rc::clone(&state);
        ui.on_audio_play_test_tone(move || {
            let ui = upgrade_ui!(weak);
            let name = production.borrow().audio_output_device().map(str::to_owned);
            let generation = {
                let mut state_mut = state.borrow_mut();
                state_mut.test_tone_generation = state_mut.test_tone_generation.wrapping_add(1);
                state_mut.test_tone_generation
            };
            ui.set_audio_device_status(crate::tr!("正在启动测试音…").into());
            let (tx, rx) = std::sync::mpsc::channel();
            state.borrow_mut().pending_test_tone = Some((generation, rx));
            let _ = std::thread::Builder::new()
                .name("yeban-test-tone".to_owned())
                .spawn(move || {
                    let result = yeban_engine::device::play_test_tone(name.as_deref())
                        .map_err(|error| error.to_string())
                        .and_then(|handle| {
                            handle
                                .play()
                                .map(|()| handle)
                                .map_err(|error| error.to_string())
                        });
                    let _ = tx.send(result);
                });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_audio_input_latency_edited(move |text: slint::SharedString| {
            let ui = upgrade_ui!(weak);
            match parse_input_latency_text(text.as_str()) {
                Ok(ms) => {
                    crate::settings::save_input_latency_ms_async(ms);
                    report_pending_settings_warnings(&ui);
                    let message = ms.map_or_else(
                        || crate::tr!("输入延迟已清为“未测量”：录音时将不做补偿并响亮提示。"),
                        |ms| crate::trf!("输入延迟已保存：{} ms（下次录音起生效）。", ms),
                    );
                    report_notice(&ui, &message, false);
                }
                Err(error) => report_notice(&ui, &error, true),
            }
        });
    }
}

/// 采样器绑定提交的终态（调用方据此区分「已绑好」与「没绑上」，不许静默）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SamplerBindOutcome {
    /// 已提交 `SetTrackSampler`。
    Committed,
    /// 目标轨本来就绑着同一路径，无需提交。
    AlreadyBound,
    /// 轨不存在或提交被拒绝（拒绝已由提交侧响亮报出）。
    Failed,
}

/// 按**轨实体**提交采样器绑定的唯一实现（行号入口与装载完成回调共用，
/// 因此不可能有一份漂移的 `Op` 构造；未绑定轨的 `old_sampler=None` 是合法旧值）。
pub(super) fn commit_sampler_binding_to(
    ui: &MainWindow,
    port: &UndoPort,
    id: yeban_model::EntityId,
    new_path: Option<&str>,
    message: &str,
) -> SamplerBindOutcome {
    // 三层 Option 逐层区分：无工程 / 轨已删 / 轨存在但未绑定（内层 None 是合法旧值，
    // 勿 flatten——那会把「未绑定」与「轨不存在」混为一谈，未绑定轨永远绑不上）。
    let old_sampler = match port
        .with_project(|project| project.tracks.get(&id).map(|track| track.sampler.clone()))
    {
        Some(Some(old_sampler)) => old_sampler,
        Some(None) | None => return SamplerBindOutcome::Failed,
    };
    let new_sampler = new_path.map(|path| {
        crate::bridge::sampler_binding_for_new_path(
            old_sampler.as_ref(),
            crate::samples::normalize_sampler_path_for_storage(path),
        )
    });
    if old_sampler == new_sampler {
        return SamplerBindOutcome::AlreadyBound;
    }
    let op = yeban_model::Op::SetTrackSampler {
        track_id: id,
        old_sampler,
        new_sampler,
    };
    if port.commit_ops(now_ms(), message, vec![op]).is_err() {
        report_rejected(ui, "更换音源");
        return SamplerBindOutcome::Failed;
    }
    // T-FIX-2016616：换采样器只动轨采样器列 + 乐器标签/机架面，
    // 子集域重投影，不付全量五域（音源库切换乐器迟滞面）。
    refresh_undo_window_domains(
        ui,
        port,
        Some(ProjectionDirtyDomains::TRACKS_MIXER.union(ProjectionDirtyDomains::DEVICES_ROUTING)),
    );
    SamplerBindOutcome::Committed
}

/// `Set` / `Clear` 的行号入口（解析行号后转交唯一实现）。
pub(super) fn commit_sampler_binding(
    ui: &MainWindow,
    port: &UndoPort,
    index: i32,
    new_path: Option<&str>,
    message: &str,
) -> bool {
    let track_id = some_or_return!(track_id_at(ui, index), false);
    let id = ok_or_return!(track_id.parse::<yeban_model::EntityId>(), false);
    commit_sampler_binding_to(ui, port, id, new_path, message) == SamplerBindOutcome::Committed
}

/// ⭐ 阶段 2：八度覆盖的**六档循环**（步进一格）：自动 → −2 → −1 → 0 → +1 → +2
#[must_use]
pub fn next_octave_override(current: Option<i32>, delta: i32) -> Option<i32> {
    const STEPS: [Option<i32>; 6] = [None, Some(-24), Some(-12), Some(0), Some(12), Some(24)];
    let index = STEPS.iter().position(|step| *step == current).unwrap_or(0);
    let next = (i32::try_from(index).unwrap_or(0) + delta.signum()).rem_euclid(6);
    STEPS[usize::try_from(next).unwrap_or(0)]
}

/// ⭐ 阶段 2：八度覆盖步进的提交（路径**逐字保留**，只改覆盖一格）。
pub(super) fn commit_sampler_octave(ui: &MainWindow, port: &UndoPort, index: i32, delta: i32) {
    let track_id = some_or_return!(track_id_at(ui, index));
    let id = ok_or_return!(track_id.parse::<yeban_model::EntityId>());
    let Some(Some(old_binding)) = authoritative_sampler(port, &track_id) else {
        return;
    };
    let next = next_octave_override(old_binding.note_octave_override, delta);
    if next == old_binding.note_octave_override {
        return;
    }
    let new_sampler = Some(yeban_model::SamplerBinding {
        note_octave_override: next,
        path: old_binding.path.clone(),
    });
    let op = yeban_model::Op::SetTrackSampler {
        track_id: id,
        old_sampler: Some(old_binding),
        new_sampler,
    };
    if port
        .commit_ops(now_ms(), "set track sampler octave override", vec![op])
        .is_err()
    {
        report_rejected(ui, "音源八度");
        return;
    }
    refresh_undo_window(ui, port, true);
}

/// 权威工程里某轨的 `TrackV3::sampler` **原值**。
pub(super) fn authoritative_sampler(
    port: &UndoPort,
    track_id: &str,
) -> Option<Option<yeban_model::SamplerBinding>> {
    let parsed = track_id.parse::<yeban_model::EntityId>().ok()?;
    port.with_project(|project| {
        project
            .tracks
            .get(&parsed)
            .map(|track| track.sampler.clone())
    })?
}

/// 装乐器被拒绝时**唯一**的 stderr 写法（⛔ 不散在回调里）。
pub(super) fn warn_install_rejected(reason: &str, path: &str) {
    eprintln!("{INSTALL_REJECTED_STDERR_PREFIX}{reason}（{path}）");
}

/// 混音台上的两个**布尔开关**（静音 / 独奏）—— 除了目标字段不同，接线逐字相同。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixerSwitch {
    /// `TrackV3::mute`。
    Mute,
    /// `TrackV3::solo`。
    Solo,
}

/// 静音 / 独奏两个开关的**唯一**提交消息（撤销树节点标签）。
pub(super) fn mixer_switch_commit_message(switch: MixerSwitch) -> &'static str {
    match switch {
        MixerSwitch::Mute => "toggle track mute",
        MixerSwitch::Solo => "toggle track solo",
    }
}

/// 一个开关的**唯一**接线实现。
pub(super) fn wire_mixer_master_switch(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    weak: &slint::Weak<MainWindow>,
    which: MixerSwitch,
) {
    let weak = weak.clone();
    let port = Rc::clone(port);
    let handler = move || {
        let ui = upgrade_ui!(weak);
        let Some(Some((id, old_mute, old_solo))) = port.with_project(|project| {
            crate::bridge::master_device_track(project)
                .map(|master| (master.id, master.mute, master.solo))
        }) else {
            return;
        };
        let (op, message) = match which {
            MixerSwitch::Mute => (
                yeban_model::Op::SetTrackMute {
                    track_id: id,
                    old_mute,
                    new_mute: !old_mute,
                },
                mixer_switch_commit_message(which),
            ),
            MixerSwitch::Solo => (
                yeban_model::Op::SetTrackSolo {
                    track_id: id,
                    old_solo,
                    new_solo: !old_solo,
                },
                mixer_switch_commit_message(which),
            ),
        };
        if port.commit_ops(now_ms(), message, vec![op]).is_err() {
            report_rejected(&ui, "主控静音/独奏");
            return;
        }
        refresh_undo_window(&ui, &port, true);
    };
    match which {
        MixerSwitch::Mute => ui.on_mixer_master_mute_toggle(handler),
        MixerSwitch::Solo => ui.on_mixer_master_solo_toggle(handler),
    }
}

/// 界面 1 起 `TrackData.id` → 宿主 0 起轨道下标。
pub(super) fn solo_safe_index_from_ui_id(id: i32) -> Option<i32> {
    id.checked_sub(1).filter(|index| *index >= 0)
}

/// 轨道头「SS」独奏安全开关（T-FIX-2005645 / 审计 201 F2）。
pub(super) fn wire_track_solo_safe(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    weak: &slint::Weak<MainWindow>,
) {
    let weak = weak.clone();
    let port = Rc::clone(port);
    ui.on_track_solo_safe_toggle(move |id: i32| {
        let ui = upgrade_ui!(weak);
        let Some(index) = solo_safe_index_from_ui_id(id) else {
            report_rejected(&ui, "独奏安全");
            return;
        };
        let Some(track_id) = track_id_at(&ui, index) else {
            report_rejected(&ui, "独奏安全");
            return;
        };
        let Some(state) = mixer_track_state(&port, &track_id) else {
            report_rejected(&ui, "独奏安全");
            return;
        };
        let Ok(id) = track_id.parse::<yeban_model::EntityId>() else {
            report_rejected(&ui, "独奏安全");
            return;
        };
        let op = yeban_model::Op::SetTrackSoloSafe {
            track_id: id,
            old_solo_safe: state.solo_safe,
            new_solo_safe: !state.solo_safe,
        };
        if port
            .commit_ops(now_ms(), "toggle track solo safe", vec![op])
            .is_err()
        {
            report_rejected(&ui, "独奏安全");
            return;
        }
        refresh_undo_window(&ui, &port, true);
    });
}

/// Ø 极性反转（T-FIX-2012329）：与 [`wire_track_solo_safe`] 同一条提交路径：
pub(super) fn wire_mixer_polarity_toggle(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    weak: &slint::Weak<MainWindow>,
) {
    let weak = weak.clone();
    let port = Rc::clone(port);
    ui.on_mixer_polarity_toggle(move |index: i32| {
        let ui = upgrade_ui!(weak);
        let Some(track_id) = track_id_at(&ui, index) else {
            report_rejected(&ui, "极性反转");
            return;
        };
        let Some(ops) =
            port.with_project(|project| toggle_track_polarity_ops_for(project, &track_id))
        else {
            report_rejected(&ui, "极性反转");
            return;
        };
        if ops.is_empty() {
            report_rejected(&ui, "极性反转");
            return;
        }
        if port
            .commit_ops(now_ms(), "toggle track polarity", ops)
            .is_err()
        {
            report_rejected(&ui, "极性反转");
            return;
        }
        if let Ok(id) = track_id.parse::<yeban_model::EntityId>() {
            refresh_undo_window_mixer_scalar(&ui, &port, id);
        } else {
            refresh_undo_window(&ui, &port, true);
        }
    });
}

/// 循环切换音频轨的硬件输入通道路由（`Op::SetTrackInputRouting`）。
pub(super) fn cycle_track_input_routing_value(
    current: Option<yeban_model::project::TrackInputRouting>,
) -> Option<yeban_model::project::TrackInputRouting> {
    use yeban_model::project::TrackInputRouting;
    match current {
        None => Some(TrackInputRouting::StereoPair { start_channel: 0 }),
        Some(TrackInputRouting::StereoPair { start_channel: 0 }) => {
            Some(TrackInputRouting::Mono { channel: 0 })
        }
        Some(TrackInputRouting::Mono { channel: 0 }) => {
            Some(TrackInputRouting::Mono { channel: 1 })
        }
        Some(TrackInputRouting::Mono { channel: 1 }) => {
            Some(TrackInputRouting::StereoPair { start_channel: 2 })
        }
        Some(_) => None,
    }
}

pub(super) fn wire_mixer_input_routing(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    weak: &slint::Weak<MainWindow>,
) {
    let weak = weak.clone();
    let port = Rc::clone(port);
    ui.on_track_cycle_input_routing(move |track_num: i32| {
        let ui = upgrade_ui!(weak);
        let index = track_num.saturating_sub(1);
        let Some(track_id_str) = track_id_at(&ui, index) else {
            report_rejected(&ui, "切换硬件输入通道");
            return;
        };
        let Ok(track_id) = track_id_str.parse::<yeban_model::EntityId>() else {
            report_rejected(&ui, "切换硬件输入通道");
            return;
        };
        let Some(op) = port
            .with_project(|project| {
                let track = project.tracks.get(&track_id)?;
                if track.kind != yeban_model::TrackKind::Audio {
                    return None;
                }
                let old_input_channels = track.input_channels;
                let new_input_channels = cycle_track_input_routing_value(old_input_channels);
                Some(yeban_model::Op::SetTrackInputRouting {
                    track_id,
                    old_input_channels,
                    new_input_channels,
                })
            })
            .flatten()
        else {
            report_rejected(&ui, "切换硬件输入通道");
            return;
        };
        if port
            .commit_ops(now_ms(), "set track input routing", vec![op])
            .is_err()
        {
            report_rejected(&ui, "切换硬件输入通道");
            return;
        }
        refresh_undo_window_domains(
            &ui,
            &port,
            Some(super::ProjectionDirtyDomains::TRACKS_MIXER),
        );
    });
}

pub(super) fn wire_mixer_switch(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    weak: &slint::Weak<MainWindow>,
    which: MixerSwitch,
) {
    let weak = weak.clone();
    let port = Rc::clone(port);
    let handler = move |index: i32| {
        let ui = upgrade_ui!(weak);
        let Some(track_id) = track_id_at(&ui, index) else {
            ui.invoke_focus_shortcut_layer();
            return;
        };
        let Ok(id) = track_id.parse::<yeban_model::EntityId>() else {
            ui.invoke_focus_shortcut_layer();
            return;
        };
        // 若目标轨为带子轨的文件夹，混音台/底栏 M/S 与编曲头文件夹开关保持一致：
        // 一并作用于文件夹自身及全部后代轨。
        let is_folder_with_children = port
            .with_project(|project| project.tracks.values().any(|t| t.folder_id == Some(id)))
            .unwrap_or(false);
        if is_folder_with_children {
            toggle_folder_switch(
                &ui,
                &port,
                index.saturating_add(1),
                which == MixerSwitch::Mute,
            );
            return;
        }
        let state = some_or_return!(mixer_track_state(&port, &track_id));
        let (op, message) = match which {
            MixerSwitch::Mute => (
                yeban_model::Op::SetTrackMute {
                    track_id: id,
                    old_mute: state.mute,
                    new_mute: !state.mute,
                },
                mixer_switch_commit_message(which),
            ),
            MixerSwitch::Solo => (
                yeban_model::Op::SetTrackSolo {
                    track_id: id,
                    old_solo: state.solo,
                    new_solo: !state.solo,
                },
                mixer_switch_commit_message(which),
            ),
        };
        // T-FIX-2016736 F4: 提交前先乐观翻转开关行——提交后的全量重投影
        // （`refresh_undo_window`）冷启动时可达数百毫秒，首击的视觉反馈不得等它。
        // 模型仍是唯一真源：提交成功后重投影回填同一值；提交失败时按模型读数还原。
        preview_mixer_switch(&ui, index, which, !switch_value(&state, which));
        if port.commit_ops(now_ms(), message, vec![op]).is_err() {
            preview_mixer_switch(&ui, index, which, switch_value(&state, which));
            report_rejected(&ui, "静音/独奏");
            return;
        }
        refresh_undo_window_mixer_scalar(&ui, &port, id);
    };
    match which {
        MixerSwitch::Mute => ui.on_mixer_mute_toggle(handler),
        MixerSwitch::Solo => ui.on_mixer_solo_toggle(handler),
    }
}

/// 混音开关的**模型读数**（提交前后的同一口径；乐观预览与失败还原共用）。
fn switch_value(state: &MixerTrackState, which: MixerSwitch) -> bool {
    match which {
        MixerSwitch::Mute => state.mute,
        MixerSwitch::Solo => state.solo,
    }
}

/// 只改开关行，不碰工程、不重建模型（与 `preview_macro_value` 同款就地写模式）。
fn preview_mixer_switch(ui: &MainWindow, index: i32, which: MixerSwitch, value: bool) {
    use slint::Model as _;
    let Ok(idx) = usize::try_from(index) else {
        return;
    };
    let model = match which {
        MixerSwitch::Mute => ui.get_track_mutes(),
        MixerSwitch::Solo => ui.get_track_solos(),
    };
    if let Some(vec_model) = model.as_any().downcast_ref::<VecModel<bool>>()
        && idx < vec_model.row_count()
    {
        vec_model.set_row_data(idx, value);
        return;
    }
    let mut switches: Vec<bool> = model.iter().collect();
    if idx < switches.len() {
        switches[idx] = value;
        match which {
            MixerSwitch::Mute => ui.set_track_mutes(booleans(&switches)),
            MixerSwitch::Solo => ui.set_track_solos(booleans(&switches)),
        }
    }
}

/// ⭐ 任务单 `#196`：采样库下载的**跨线程槽**（工作线程只写这里，⛔ 不碰 Slint 对象）。
#[derive(Clone, Default)]
pub(super) struct SampleLibraryDownloadState {
    pub(super) slot: std::sync::Arc<std::sync::Mutex<SampleLibraryDownloadSlot>>,
}

/// 下载槽的内容（`in_flight` 与"上一次的结果"互斥地活着）。
#[derive(Default)]
pub(super) struct SampleLibraryDownloadSlot {
    pub(super) in_flight: bool,
    pub(super) outcome:
        Option<Result<crate::samples::DownloadOutcome, crate::samples::DownloadError>>,
    /// 最新一条阶段进度（`T-FIX-554`）；UI 线程排空后写进状态行。
    pub(super) progress: Option<String>,
    /// 当前下载的取消把手。
    pub(super) cancel: Option<crate::demo_download::CancelFlag>,
}

impl SampleLibraryDownloadState {
    pub(super) fn begin(&self) -> Option<crate::demo_download::CancelFlag> {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.in_flight {
            return None;
        }
        let cancel = crate::demo_download::CancelFlag::new();
        slot.in_flight = true;
        slot.cancel = Some(cancel.clone());
        Some(cancel)
    }

    pub(super) fn is_in_flight(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .in_flight
    }

    pub(super) fn finish(
        &self,
        outcome: Result<crate::samples::DownloadOutcome, crate::samples::DownloadError>,
    ) {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.in_flight = false;
        slot.cancel = None;
        slot.outcome = Some(outcome);
    }

    /// 请求取消；`false` ⇒ 没有在飞下载（界面按钮已过期）。
    pub(super) fn cancel(&self) -> bool {
        let slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cancel = some_or_return!(slot.cancel.as_ref(), false);
        cancel.cancel();
        true
    }

    pub(super) fn set_progress(&self, line: String) {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress = Some(line);
    }

    pub(super) fn take_progress(&self) -> Option<String> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .take()
    }

    pub(super) fn take(
        &self,
    ) -> Option<Result<crate::samples::DownloadOutcome, crate::samples::DownloadError>> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .outcome
            .take()
    }
}

/// 把**已交回**的下载结果落到界面（唯一写 `sample-library-status` 的地方）。
pub(super) fn apply_pending_sample_library_download(
    ui: &MainWindow,
    state: &SampleLibraryDownloadState,
    port: &UndoPort,
) -> bool {
    if let Some(line) = state.take_progress() {
        ui.set_sample_library_status(line.into());
    }
    let outcome = some_or_return!(state.take(), false);
    match outcome {
        Ok(outcome) => {
            ui.set_sample_library_status(outcome.summary().into());
            if outcome.ok() {
                refresh_undo_window(ui, port, true);
                if ui.get_drum_gen_open() {
                    ui.invoke_refresh_drum_gen_rows();
                }
                if ui.get_preset_library_open() {
                    ui.invoke_open_preset_library();
                }
            }
        }
        Err(crate::samples::DownloadError::Cancelled) => {
            ui.set_sample_library_status(crate::l9!(current_language(); "采样库下载已取消（未留下半成品）".to_string(); "Sample library download cancelled (no partial files left behind)".to_string(); "Téléchargement de la bibliothèque d'échantillons annulé (aucun fichier partiel laissé)".to_string(); "Descarga de la biblioteca de muestras cancelada (no se dejaron archivos parciales)".to_string(); "Download da biblioteca de amostras cancelado (nenhum arquivo parcial deixado)".to_string(); "サンプルライブラリのダウンロードをキャンセルしました（中途半端なファイルは残っていません）".to_string(); "샘플 라이브러리 다운로드를 취소했습니다(중간 파일이 남지 않았습니다)".to_string(); "Загрузка библиотеки сэмплов отменена (незавершённых файлов не осталось)".to_string(); "Sample-Bibliothek-Download abgebrochen (keine Teil-Dateien zurückgelassen)".to_string()).into());
        }
        Err(error) => {
            ui.set_sample_library_status(crate::l9!(current_language(); format!("采样库下载失败：{error}"); format!("Sample library download failed: {error}"); format!("Échec du téléchargement de la bibliothèque d'échantillons : {error}"); format!("Error al descargar la biblioteca de muestras: {error}"); format!("Falha ao baixar a biblioteca de amostras: {error}"); format!("サンプルライブラリのダウンロードに失敗しました：{error}"); format!("샘플 라이브러리 다운로드 실패: {error}"); format!("Не удалось скачать библиотеку сэмплов: {error}"); format!("Download der Sample-Bibliothek fehlgeschlagen: {error}")).into());
        }
    }
    ui.set_sample_library_downloading(false);
    true
}

/// 装乐器被拒绝时的 stderr 前缀（与既有口径逐字一致）。
pub(super) const INSTALL_REJECTED_STDERR_PREFIX: &str = "[yeban-app] 装乐器被拒绝：";

/// ⭐ 任务单 `#211`：一次"装乐器"点击的**探针请求**（纯数据 ⇒ 可 `Send`）。
#[derive(Clone, Debug)]
pub(super) struct InstrumentProbeRequest {
    /// 点击那一刻解析出来的目标轨身份（ULID）。
    pub(super) track_id: EntityId,
    /// 界面上的短名（只用于逐字回执）。
    pub(super) name: String,
    /// 逐字进模型的 SFZ 路径（与 `library_instruments()` 同一条）。
    pub(super) path: String,
}

/// ⭐ 任务单 `#211`：装乐器探针的**跨线程槽**（工作线程写结果，UI 线程读并提交）。
#[derive(Clone, Default)]
pub struct InstrumentProbeState {
    pub(super) slot: std::sync::Arc<std::sync::Mutex<InstrumentProbeSlot>>,
}

/// [`InstrumentProbeState`] 的内容（`in_flight` / 请求 / 结果 / 工作线程）。
#[derive(Default)]
pub(super) struct InstrumentProbeSlot {
    /// 当前（或最近一次）探测的请求；`take` 时与结果**成对**取走。
    pub(super) request: Option<InstrumentProbeRequest>,
    /// 是否有一条探测正在工作线程上跑。
    pub(super) in_flight: bool,
    /// 工作线程交回的结果（`None` = 还没交回）。
    pub(super) outcome: Option<crate::bridge::InstrumentSampleProbe>,
    /// 当前工作线程的句柄（判据用它做**确定性**等待）。
    pub(super) worker: Option<std::thread::JoinHandle<()>>,
}

impl InstrumentProbeState {
    /// 开始一次探测（`false` = 已有一条在飞 ⇒ 调用方**逐字拒绝**）。
    pub(super) fn begin(&self, request: InstrumentProbeRequest) -> bool {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.in_flight {
            return false;
        }
        slot.request = Some(request);
        slot.outcome = None;
        slot.worker = None;
        slot.in_flight = true;
        true
    }

    /// 是否有一条探测在飞（UI 线程只用于"先排空上一次"的自愈判断）。
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .in_flight
    }

    /// 工作线程交回结果（⛔ 不碰 UI）。
    pub(super) fn finish(&self, outcome: crate::bridge::InstrumentSampleProbe) {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.in_flight = false;
        slot.outcome = Some(outcome);
    }

    /// 取走"请求 ＋ 结果"这一对（没有结果 / 没开始过 ⇒ `None`）。
    pub(super) fn take(
        &self,
    ) -> Option<(InstrumentProbeRequest, crate::bridge::InstrumentSampleProbe)> {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.outcome.as_ref()?;
        let request = slot.request.take()?;
        let outcome = slot.outcome.take()?;
        Some((request, outcome))
    }

    /// 记下工作线程（UI 线程调；随后 [`wait_for_pending_instrument_probe`] 用它 join）。
    pub(super) fn set_worker(&self, handle: std::thread::JoinHandle<()>) {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .worker = Some(handle);
    }

    /// 取走工作线程句柄。
    pub(super) fn take_worker(&self) -> Option<std::thread::JoinHandle<()>> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .worker
            .take()
    }
}

/// ⭐ 任务单 `#211`：**确定性**等待探针工作线程结束（判据用；生产路径不调）。
pub fn wait_for_pending_instrument_probe(state: &InstrumentProbeState) -> bool {
    let handle = some_or_return!(state.take_worker(), false);
    handle.join().is_ok()
}

/// ⭐ 任务单 `#211`：把**已交回**的探针结果落到界面，并在成功时提交**恰好一次**
pub fn apply_pending_instrument_probe(
    ui: &MainWindow,
    state: &InstrumentProbeState,
    port: Option<&UndoPort>,
) -> bool {
    let Some((request, outcome)) = state.take() else {
        return false;
    };
    match outcome {
        crate::bridge::InstrumentSampleProbe::Installable { .. } => {
            let Some(port) = port else {
                ui.set_instrument_install_status(
                    crate::bridge::INSTRUMENT_INSTALL_NO_PROJECT_STATUS.into(),
                );
                return true;
            };
            let Some(planned) = port.with_project(|project| {
                let track = project.tracks.get(&request.track_id)?;
                Some(crate::bridge::instrument_install_ops_on_probed(
                    Some(track),
                    &request.path,
                ))
            }) else {
                ui.set_instrument_install_status(
                    crate::bridge::INSTRUMENT_INSTALL_NO_PROJECT_STATUS.into(),
                );
                return true;
            };
            let Some(install_res) = planned else {
                ui.set_instrument_install_status(
                    crate::bridge::INSTRUMENT_INSTALL_TRACK_GONE_STATUS.into(),
                );
                return true;
            };
            match install_res {
                Ok(ops) if ops.is_empty() => {
                    ui.set_instrument_install_status(
                        crate::bridge::instrument_already_installed_status(&request.name).into(),
                    );
                }
                Ok(ops) => {
                    if port
                        .commit_ops(now_ms(), "install instrument", ops)
                        .is_err()
                    {
                        ui.set_instrument_install_status(
                            crate::bridge::INSTRUMENT_INSTALL_COMMIT_REJECTED_STATUS.into(),
                        );
                        return true;
                    }
                    refresh_undo_window(ui, port, true);
                    ui.set_instrument_install_status(
                        crate::bridge::instrument_installed_status(&request.name).into(),
                    );
                }
                Err(reason) => {
                    ui.set_instrument_install_status(format!("装不了：{reason}").into());
                }
            }
        }
        failure => {
            let reason = crate::bridge::instrument_probe_failure_status(&request.name, &failure);
            ui.set_instrument_install_status(reason.clone().into());
            warn_install_rejected(&reason, &request.path);
        }
    }
    true
}

#[cfg(test)]
mod folder_move_out_tests {
    use super::folder_move_out_parent;

    /// 有父文件夹：返回该父轨道，允许提交 `SetTrackFolder`。
    #[test]
    fn child_track_returns_parent_folder() {
        let parent = yeban_model::EntityId::new();
        assert_eq!(
            folder_move_out_parent(Some(Some(Some(parent)))),
            Some(parent),
            "子轨移出应拿到父文件夹身份"
        );
    }

    /// 根轨（`folder_id == None`）：`None` ⇒ 调用方必须**可见拒绝**，⛔ 不许静默 return。
    #[test]
    fn root_track_yields_none_for_loud_refusal() {
        assert_eq!(
            folder_move_out_parent(Some(Some(None))),
            None,
            "根轨没有父文件夹，必须走可见拒绝"
        );
    }

    /// 工程里没有这条轨：同样 `None`，与根轨共用一条拒绝出口。
    #[test]
    fn missing_track_yields_none() {
        assert_eq!(folder_move_out_parent(None), None);
    }
}

#[cfg(test)]
mod folder_move_in_tests {
    use super::{FolderMoveInTarget, folder_move_in_target};
    use yeban_model::EntityId;
    use yeban_model::project::{TrackKind, TrackV3};

    /// 按显示序建工程：每项 `(名字, 种类, 父文件夹下标)`，返回工程与各轨身份。
    fn project_with(
        rows: &[(&str, TrackKind, Option<usize>)],
    ) -> (yeban_model::YebanProjectV1, Vec<EntityId>) {
        let ids: Vec<EntityId> = rows.iter().map(|_| EntityId::new()).collect();
        let mut project = yeban_model::YebanProjectV1::default();
        for (index, (name, kind, parent)) in rows.iter().enumerate() {
            let track = TrackV3 {
                id: ids[index],
                name: (*name).to_owned(),
                kind: *kind,
                folder_id: parent.map(|parent| ids[parent]),
                ..TrackV3::default()
            };
            project.tracks.insert(track.id, track);
        }
        project.track_order = ids.clone();
        (project, ids)
    }

    /// ISS-MYCEWDGS-D9CF3A 主场景：Folder 1 → { MIDI 1, 空 Folder 2 }，
    /// Audio 1 已移出到根。移入必须落紧邻的空 Folder 2，不得跳过改投
    /// 外层 Folder 1（旧实现只认已有子轨的候选）。
    #[test]
    fn empty_nested_folder_is_the_nearest_target() {
        let (project, ids) = project_with(&[
            ("Folder 1", TrackKind::Midi, None),
            ("MIDI 1", TrackKind::Midi, Some(0)),
            ("Folder 2", TrackKind::Midi, Some(0)),
            ("Audio 1", TrackKind::Audio, None),
        ]);
        assert_eq!(
            folder_move_in_target(&project, ids[3]),
            FolderMoveInTarget::Folder(ids[2]),
            "空的内层 Folder 2 是最近目标，不得改投外层 Folder 1"
        );
    }

    /// 移入空 Folder 2 之后再次点击：显式 `AlreadyInNearest`（可见回执），
    /// ⛔ 不得静默无操作。
    #[test]
    fn repeat_move_in_is_loud_not_silent() {
        let (project, ids) = project_with(&[
            ("Folder 1", TrackKind::Midi, None),
            ("MIDI 1", TrackKind::Midi, Some(0)),
            ("Folder 2", TrackKind::Midi, Some(0)),
            ("Audio 1", TrackKind::Audio, Some(2)),
        ]);
        assert_eq!(
            folder_move_in_target(&project, ids[3]),
            FolderMoveInTarget::AlreadyInNearest
        );
    }

    /// 根级空文件夹同样可移入（移出唯一子轨后无法再移入的同族形态）。
    #[test]
    fn empty_root_folder_accepts_move_in() {
        let (project, ids) = project_with(&[
            ("Folder 1", TrackKind::Midi, None),
            ("MIDI 1", TrackKind::Midi, None),
        ]);
        assert_eq!(
            folder_move_in_target(&project, ids[1]),
            FolderMoveInTarget::Folder(ids[0])
        );
    }

    /// 上方只有普通轨（无子轨、非默认文件夹名）：没有目标，可见拒绝；
    /// 普通轨不得被误认成文件夹。
    #[test]
    fn plain_tracks_above_are_not_folders() {
        let (project, ids) = project_with(&[
            ("MIDI 1", TrackKind::Midi, None),
            ("Audio 1", TrackKind::Audio, None),
        ]);
        assert_eq!(
            folder_move_in_target(&project, ids[1]),
            FolderMoveInTarget::NoFolderAbove
        );
        assert_eq!(
            folder_move_in_target(&project, ids[0]),
            FolderMoveInTarget::NoFolderAbove,
            "首行上方无任何轨"
        );
    }

    /// 已有子轨的改名文件夹仍是目标（有子轨判据不回退），且跳过中间普通轨。
    #[test]
    fn renamed_folder_with_children_still_targets() {
        let (project, ids) = project_with(&[
            ("Drums", TrackKind::Midi, None),
            ("Kick", TrackKind::Audio, Some(0)),
            ("Snare", TrackKind::Audio, None),
        ]);
        assert_eq!(
            folder_move_in_target(&project, ids[2]),
            FolderMoveInTarget::Folder(ids[0])
        );
    }
}

#[cfg(test)]
mod normalize_peak_tests {
    use super::normalized_gain_db_for_peak;

    /// 归一化后峰值电平（dBFS）= 原始峰值 dB + 新增益。
    fn landed_peak_dbfs(peak: f32, gain_db: f32) -> f32 {
        20.0 * peak.log10() + gain_db
    }

    /// T-FIX-2017114：旧增益非零（+6 / -12 dB）时落点仍恰 -1.0 dBFS。
    /// 旧公式 `old + (-1 - 20·log10(peak))` 在 old=+6 时落到 +5.0 dBFS。
    #[test]
    fn lands_at_minus_one_dbfs_regardless_of_old_gain() {
        for peak in [1.0_f32, 0.5, 0.25, 2.0] {
            let gain = normalized_gain_db_for_peak(peak).expect("有限正峰值应有增益");
            assert!(
                (landed_peak_dbfs(peak, gain) + 1.0).abs() < 1e-4,
                "peak={peak} gain={gain} 应落 -1.0 dBFS，实落 {}",
                landed_peak_dbfs(peak, gain)
            );
        }
    }

    /// T-FIX-2017114：重复归一化幂等——原始峰值不变，结果不变，不发散。
    /// 旧公式每重复一次再叠加一遍差值（old=+6 时 +5 → +11 → …）。
    #[test]
    fn repeat_normalization_is_idempotent() {
        let peak = 0.5_f32;
        let first = normalized_gain_db_for_peak(peak).expect("首次归一化");
        // 第二次执行时旧增益已是 first，但公式不读旧增益，结果必须相同。
        let second = normalized_gain_db_for_peak(peak).expect("重复归一化");
        assert_eq!(first, second, "重复归一化必须幂等");
        assert!((landed_peak_dbfs(peak, second) + 1.0).abs() < 1e-4);
    }

    /// 静默 / 非有限峰值响亮拒绝（`None`），不产出增益。
    #[test]
    fn invalid_peak_yields_none() {
        assert_eq!(normalized_gain_db_for_peak(0.0), None);
        assert_eq!(normalized_gain_db_for_peak(-0.5), None);
        assert_eq!(normalized_gain_db_for_peak(f32::NAN), None);
        assert_eq!(normalized_gain_db_for_peak(f32::INFINITY), None);
    }
}

#[cfg(test)]
mod autosave_recovery_race_tests {
    use super::{DraftTick, RECOVERY_SCAN_IN_FLIGHT, RecoveryScanFlightGuard, autosave_draft_tick};
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::Ordering;
    use yeban_ui_test_port::render::LivePort;
    use yeban_ui_test_port::{Permission, Size};

    struct TargetRestoreGuard(Option<PathBuf>);
    impl Drop for TargetRestoreGuard {
        fn drop(&mut self) {
            crate::autosave::set_current_target(self.0.take());
        }
    }

    /// ISS-MXYVP4BD-F5F868：大工程后台恢复扫描仍在进行时，`autosave_draft_tick`
    /// 必须整跳让路（`DeferredRecoveryPending`），不得提前覆写已有有效草稿。
    #[test]
    fn autosave_defers_while_recovery_scan_is_in_flight() {
        let _target_guard = TargetRestoreGuard(crate::autosave::current_target());
        let project_path =
            std::env::temp_dir().join(format!("yeban-iss-mxyvp4bd-{}.yeban", std::process::id()));
        crate::autosave::set_current_target(Some(project_path));

        let view = crate::bridge::ViewState::demo();
        let scene = crate::scene::DemoScene::from_view(&view);
        let live = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
            crate::host::build_main_window(&view, &scene)
        })
        .expect("Tier-1 platform + main window");

        let shared = crate::undo::SharedProject::new(yeban_model::YebanProjectV1::default());
        let session =
            crate::undo::session_from_archive("test", shared, &[], 0).expect("empty undo session");
        let port = Rc::new(crate::undo::UndoPort::new(session));
        let last_written = Rc::new(RefCell::new(None));
        let last_generation = Rc::new(Cell::new(crate::autosave::save_generation()));

        RECOVERY_SCAN_IN_FLIGHT.store(true, Ordering::SeqCst);
        let _scan_guard = RecoveryScanFlightGuard;

        let tick = autosave_draft_tick(live.ui(), &port, &last_written, &last_generation);
        assert_eq!(tick, DraftTick::DeferredRecoveryPending);
    }
}
