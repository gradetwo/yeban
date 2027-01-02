//! 投影结果 + 电平读数 → Slint `MainWindow` 的**单向注入**（本文件是唯一的注入实现）。

use crate::ui::{EqTrackData, RulerTick, StripParamsData, TimelineBlockData, TrackData};
use slint::ComponentHandle as _;
use slint::Model as _;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::{ModelRc, SharedString, VecModel};
use yeban_engine::metronome::MetronomePlan;
use yeban_engine::mixer::MonitorBus;
use yeban_engine::transport::TransportReading;
use yeban_model::{EntityId, LaunchQuantization, YebanProjectV1};

use crate::audio_inject::AudioClipReport;
use crate::bridge::{
    CurrentScene, DEFAULT_TRACK_COLOR, RgbColor, TrackHeightLayout, ViewState, midi_pitch_name,
};
use crate::cli::Language;
use crate::engine_host::{
    AuditionOutcome, DeviceOpening, EditMark, EngineHost, EngineHostError, HeartbeatReadings,
    PublishOutcome, SceneLaunchRequest, TransportDispatch,
};
use crate::input::{Action, Focus, InputContext, Modifiers, Resolution, View};
use crate::meters::{MeterRuntime, MeterSnapshot, silent_snapshot};
use crate::scene::DemoScene;
use crate::startup_chooser::key_signature_label;
use crate::ui::{
    BrowserItemData, ImeState, MainWindow, MarkerListItem, SfzLoadDetailRow as UiSfzLoadDetailRow,
    TextureMode, ThemeState, Tokens, YebanTheme,
};
use crate::undo::{
    ActionOutcome, DiagnosticsExport, DiagnosticsExportSink, SharedProject, UiAction, UndoPort,
};

macro_rules! try_upgrade_ui {
    ($weak:expr) => {
        match $weak.upgrade() {
            Some(ui) => ui,
            None => return,
        }
    };
    ($weak:expr, $ret:expr) => {
        match $weak.upgrade() {
            Some(ui) => ui,
            None => return $ret,
        }
    };
}

macro_rules! unwrap_ops_or_reject {
    ($res:expr, $ui:expr, $port:expr, $label:expr) => {
        match $res {
            Ok(ops) => ops,
            Err(reason) => {
                report_rejected_with_reason($ui, $label, reason);
                refresh_undo_window($ui, $port, true);
                return;
            }
        }
    };
}

macro_rules! on_ui {
    ($ui:expr, $on:ident, as_weak $weak:ident, $cb:expr) => {
        $ui.$on({
            let $weak = $ui.as_weak();
            $cb
        });
    };
    ($ui:expr, $on:ident, as_weak $weak:ident, $port:ident, $cb:expr) => {
        $ui.$on({
            let $weak = $ui.as_weak();
            let $port = Rc::clone(&$port);
            $cb
        });
    };
    ($ui:expr, $on:ident, $weak:ident, $cb:expr) => {
        $ui.$on({
            let $weak = $weak.clone();
            $cb
        });
    };
    ($ui:expr, $on:ident, $weak:ident, $port:ident, $cb:expr) => {
        $ui.$on({
            let $weak = $weak.clone();
            let $port = Rc::clone(&$port);
            $cb
        });
    };
}

macro_rules! upgrade_ui {
    ($weak:expr) => {
        match $weak.upgrade() {
            Some(ui) => ui,
            None => {
                debug_assert!(false, "MainWindow 在回调执行期间被销毁");
                return;
            }
        }
    };
    ($weak:expr, $ret:expr) => {
        match $weak.upgrade() {
            Some(ui) => ui,
            None => {
                debug_assert!(false, "MainWindow 在回调执行期间被销毁");
                return $ret;
            }
        }
    };
}

/// [`wire_save`] 的**装配输入**：保存到哪 + 拿不到活会话时用哪一份工程。
#[derive(Debug, Clone)]
pub struct SaveStatus {
    /// 保存目标（`None` = 这个会话没有磁盘对应物，保存会从此如实报错）。
    pub target: Option<std::path::PathBuf>,
    /// 与活会话共享的那一份工程（只在没有活会话可读、且没有控制面权威时被
    pub project: SharedProject,
}

/// 换工程后重接保存 / 走带 / 按键用的共享工程句柄（`main.rs` 的 `make_after`
pub fn shared_project_for_session(
    port: &Rc<UndoPort>,
    fallback_project: &YebanProjectV1,
) -> SharedProject {
    port.project_shared()
        .unwrap_or_else(|| SharedProject::new(fallback_project.clone()))
}

/// `[string]` 属性 ← `&[String]`。
fn strings(values: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|value| SharedString::from(value.as_str()))
            .collect::<Vec<_>>(),
    ))
}

/// `[string]` 属性 ← `&[&str]`（`ViewState::track_kinds()` 返回静态串切片）。
fn static_strings(values: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|value| SharedString::from(*value))
            .collect::<Vec<_>>(),
    ))
}

/// `[length]` 属性 ← `&[f32]`（Slint 的 `length` 在 Rust 侧就是 `f32`）。
fn lengths(values: &[f32]) -> ModelRc<f32> {
    ModelRc::new(VecModel::from(values.to_vec()))
}

/// `[bool]` 属性 ← `&[bool]`（过载锁存：`track-meter-overs`）。
fn booleans(values: &[bool]) -> ModelRc<bool> {
    ModelRc::new(VecModel::from(values.to_vec()))
}

/// `[int]` 属性 ← `&[i32]`。
fn integers(values: &[i32]) -> ModelRc<i32> {
    ModelRc::new(VecModel::from(values.to_vec()))
}

/// `[color]` 属性 ← `&[RgbColor]`。
fn colors(values: &[RgbColor]) -> ModelRc<slint::Color> {
    ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|color| to_color(*color))
            .collect::<Vec<_>>(),
    ))
}

/// 已解析的 RGB → Slint 颜色（**唯一**的转换点）。
fn to_color(color: RgbColor) -> slint::Color {
    slint::Color::from_rgb_u8(color.red, color.green, color.blue)
}

/// T-FIX-1094：无封面 demo 的占位区分色（按标题字节确定性取色）。
fn demo_cover_tint(label: &str) -> slint::Color {
    const TINTS: [(u8, u8, u8); 8] = [
        (0x6a, 0x8f, 0xb8),
        (0xb8, 0x7a, 0x6a),
        (0x7a, 0xb8, 0x8f),
        (0xa8, 0x7a, 0xb8),
        (0xb8, 0xa8, 0x6a),
        (0x6a, 0xb8, 0xb4),
        (0x9c, 0x6a, 0xb8),
        (0xb8, 0x6a, 0x8f),
    ];
    let hash = label.as_bytes().iter().fold(0u64, |hash, &byte| {
        hash.wrapping_mul(31).wrapping_add(u64::from(byte))
    });
    let (red, green, blue) = TINTS[(hash as usize) % TINTS.len()];
    slint::Color::from_rgb_u8(red, green, blue)
}

/// T-FIX-1094：占位盘面中央显示的首字（标题的第一个 Unicode 标量）。
fn demo_cover_initial(label: &str) -> String {
    label
        .chars()
        .next()
        .map_or_else(String::new, |c| c.to_string())
}

/// 卷帘无障碍标签缓存键：标签只随语言、拍号/小节网格与音符集合变化，
/// 纯横向平移/缩放/纵向滚动不得重新分配整批标签字符串（T-FIX-2020269）。
#[must_use]
fn roll_note_labels_cache_key(view: &ViewState, lang: crate::cli::Language) -> String {
    use std::fmt::Write as _;
    let mut key = format!(
        "{lang:?}|{}|{}|{}|{}|{}",
        view.time_signature_numerator,
        view.time_signature_denominator,
        view.bar_length_ticks,
        view.has_meter_changes,
        view.ppq,
    );
    if let Some(grid) = view.bar_grid.as_deref() {
        for segment in grid.segments() {
            let _ = write!(
                key,
                "|{}:{}:{}/{}:{}:{}",
                segment.start_tick,
                segment.start_bar,
                segment.time_signature.numerator,
                segment.time_signature.denominator,
                segment.ticks_per_bar,
                segment.ticks_per_beat,
            );
        }
    }
    key
}

/// 标尺要画的小节数与一小节的像素宽（`ViewState::bar_positions` 的读数）。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
/// ⭐ T-FIX-494：**只重写依赖横向偏移**的那一组属性（滚动快路径与整份重投影共用）。
pub fn apply_scroll_view(ui: &MainWindow, view: &ViewState, viewport_width: f32, scroll_x: f32) {
    let meter_label = format!(
        "{}/{}",
        view.time_signature_numerator, view.time_signature_denominator
    );
    set_str_if_changed(ui.get_roll_meter_label(), &meter_label, |v| {
        ui.set_roll_meter_label(v)
    });
    let (bar_start, bar_count, bar_width_px) =
        bar_ruler_readout(&view.bar_positions, viewport_width, scroll_x);
    set_val_if_changed(ui.get_bar_start_index(), bar_start, |v| {
        ui.set_bar_start_index(v)
    });
    set_val_if_changed(ui.get_bar_count(), bar_count, |v| ui.set_bar_count(v));
    set_val_if_changed(
        ui.get_bar_width_px().to_bits(),
        bar_width_px.to_bits(),
        |_| ui.set_bar_width_px(bar_width_px),
    );
    let density = grid_density(bar_width_px, i32::from(view.time_signature_numerator));
    let (ruler_label_first, ruler_label_count) =
        visible_bar_multiple_window(bar_start, bar_count, density.label_stride_bars);
    set_val_if_changed(ui.get_ruler_label_first_bar(), ruler_label_first, |v| {
        ui.set_ruler_label_first_bar(v)
    });
    set_val_if_changed(ui.get_ruler_label_count(), ruler_label_count, |v| {
        ui.set_ruler_label_count(v)
    });
    let (lane_grid_first, lane_grid_count) =
        visible_bar_multiple_window(bar_start, bar_count, density.line_unit_bars);
    set_val_if_changed(ui.get_lane_grid_first_bar(), lane_grid_first, |v| {
        ui.set_lane_grid_first_bar(v)
    });
    set_val_if_changed(ui.get_lane_grid_count(), lane_grid_count, |v| {
        ui.set_lane_grid_count(v)
    });
    let ruler_ticks = arrangement_ruler_ticks(
        &view.bar_positions,
        bar_start,
        bar_count,
        bar_width_px,
        density,
        i32::from(view.time_signature_numerator),
    );
    if !update_model_in_place(
        &ui.get_ruler_ticks(),
        &ruler_ticks,
        |c, v| c == v,
        Clone::clone,
    ) {
        ui.set_ruler_ticks(slint::ModelRc::new(slint::VecModel::from(ruler_ticks)));
    }
    set_val_if_changed(ui.get_grid_label_stride(), density.label_stride_bars, |v| {
        ui.set_grid_label_stride(v)
    });
    set_val_if_changed(ui.get_grid_line_unit(), density.line_unit_bars, |v| {
        ui.set_grid_line_unit(v)
    });
    set_val_if_changed(
        ui.get_grid_show_beat_ticks(),
        density.show_beat_ticks,
        |v| ui.set_grid_show_beat_ticks(v),
    );
    set_val_if_changed(
        ui.get_grid_show_lane_beats(),
        density.show_lane_beats,
        |v| ui.set_grid_show_lane_beats(v),
    );
    set_val_if_changed(
        ui.get_grid_subdiv_per_beat(),
        density.subdiv_per_beat,
        |v| ui.set_grid_subdiv_per_beat(v),
    );
    let beat_ticks = view
        .ppq
        .saturating_mul(4)
        .checked_div(u64::from(view.time_signature_denominator))
        .unwrap_or(0)
        .max(1);
    let step_ticks = roll_grid_step_ticks(view.ppq, beat_ticks, view.ticks_per_pixel);
    let first_tick = roll_grid_first_tick(scroll_x, view.ticks_per_pixel, step_ticks);
    set_val_if_changed(
        ui.get_roll_grid_step_ticks(),
        tick_to_i32_saturating(step_ticks),
        |v| ui.set_roll_grid_step_ticks(v),
    );
    set_val_if_changed(
        ui.get_roll_grid_first_tick(),
        tick_to_i32_saturating(first_tick),
        |v| ui.set_roll_grid_first_tick(v),
    );
    set_val_if_changed(
        ui.get_roll_grid_bar_ticks(),
        tick_to_i32_saturating(view.bar_length_ticks),
        |v| ui.set_roll_grid_bar_ticks(v),
    );
    set_val_if_changed(
        ui.get_roll_grid_beat_ticks(),
        tick_to_i32_saturating(beat_ticks),
        |v| ui.set_roll_grid_beat_ticks(v),
    );
    let grid_px = (step_ticks as f32 / view.ticks_per_pixel.max(1) as f32).max(1.0);
    let grid_line_count = if viewport_width.is_finite() && viewport_width > 0.0 {
        ((viewport_width / grid_px).ceil() as i32)
            .saturating_add(3)
            .clamp(0, 4096)
    } else {
        0
    };
    set_val_if_changed(ui.get_roll_grid_line_count(), grid_line_count, |v| {
        ui.set_roll_grid_line_count(v)
    });
    let roll_viewport_width = {
        let grid_width = ui.get_piano_roll_grid_width();
        let usable = grid_width - crate::bridge::NOTE_ORIGIN_X_PX;
        if grid_width.is_finite() && usable > 0.0 {
            usable
        } else {
            viewport_width
        }
    };
    let pitch_range = roll_visible_pitch_window(ui);
    let scope = roll_scope(ui, view);
    let roll_base = roll_base_pitch(ui);
    let mut effective_scope = scope;
    let mut allowed_clips: Option<std::collections::BTreeSet<&str>> = None;
    if effective_scope.is_none()
        && let Some(index) = view
            .selected_track
            .as_deref()
            .and_then(|id| view.tracks.iter().position(|track| track.id == id))
    {
        let mut iter = view
            .clips
            .iter()
            .filter(|clip| clip.track_index == index)
            .map(|clip| clip.clip_id.as_str());
        match (iter.next(), iter.next()) {
            (None, _) => {
                allowed_clips = Some(std::collections::BTreeSet::new());
            }
            (Some(only), None) => {
                effective_scope = Some(only);
            }
            (Some(first), Some(second)) => {
                let mut set = std::collections::BTreeSet::new();
                set.insert(first);
                set.insert(second);
                set.extend(iter);
                allowed_clips = Some(set);
            }
        }
    }
    let left = scroll_x.max(0.0);
    // T-FIX-2020310：播放跟随逐帧平移时，剔除窗若逐帧跟随，音符集合每帧
    // 增删、平行模型逐行重写（实测 apply 约 14.7ms/帧）。把剔除窗量化到
    // 256px 网格并左右各 overscan 256px：同一桶内集合恒定，纯平移帧只改
    // note-pan-offset 一个属性；跨桶才整批重写一次。overscan 音符被
    // roll_grid / 力度泳道的 clip 裁掉，命中坐标含偏移（见 drawn_note_hit_at）。
    let show_lower_dock = ui.get_show_lower_dock();
    let console_tab = ui.get_console_tab();
    let grid_height = ui.get_piano_roll_grid_height();
    let cull_left = dense_cull_left(left);
    let labels_key = roll_note_labels_cache_key(view, current_language());
    let selected_model_ui = ui.get_selected_ulids();
    let sel_count = selected_model_ui.row_count();
    let ulids_model = ui.get_note_ulids();
    let pos_model = ui.get_note_positions();
    let ulids_ptr = std::ptr::from_ref::<dyn std::any::Any>(slint::Model::as_any(&ulids_model))
        as *const () as usize;
    let first_ulid = if ulids_model.row_count() > 0 {
        ulids_model.row_data(0)
    } else {
        None
    };
    let first_pos_bits = if pos_model.row_count() > 0 {
        pos_model.row_data(0).map(f32::to_bits)
    } else {
        None
    };
    let cache_hit = LAST_ROLL_SCROLL_CACHE.with(|cell| {
        let guard = cell.borrow();
        let cached = guard.as_ref()?;
        if cached.ulids_ptr != ulids_ptr
            || cached.view_gen != view.generation.0
            || cached.notes_len != view.notes.len()
            || cached.show_lower_dock != show_lower_dock
            || cached.console_tab != console_tab
            || cached.cull_left_bits != cull_left.to_bits()
            || cached.roll_viewport_width_bits != roll_viewport_width.to_bits()
            || cached.pitch_range != pitch_range
            || cached.roll_base != roll_base
            || cached.grid_height_bits != grid_height.to_bits()
            || cached.scope_clip.as_deref() != effective_scope
            || cached.selected_track.as_deref() != view.selected_track.as_deref()
            || cached.labels_key != labels_key
            || cached.selected_ulids.len() != sel_count
            || cached.row_count != ulids_model.row_count()
            || cached.first_ulid != first_ulid
            || cached.first_pos_bits != first_pos_bits
            || (cached.dense_wanted
                && ui.get_roll_dense_origin_x().to_bits() != cull_left.to_bits())
        {
            return None;
        }
        if sel_count > 0
            && !cached
                .selected_ulids
                .iter()
                .enumerate()
                .all(|(i, s)| selected_model_ui.row_data(i).as_ref() == Some(s))
        {
            return None;
        }
        Some((cached.base_left, cached.dense_wanted))
    });
    if let Some((cached_base_left, cached_dense)) = cache_hit {
        let prev_scroll_x = ui.get_roll_scroll_x();
        set_val_if_changed(prev_scroll_x.to_bits(), scroll_x.to_bits(), |_| {
            ui.set_roll_scroll_x(scroll_x)
        });
        publish_timeline_blocks_window(ui, view, viewport_width, scroll_x);
        let (min_tick, max_tick) = view.visible_tick_range(scroll_x, viewport_width);
        set_val_if_changed(
            ui.get_roll_min_tick(),
            tick_to_i32_saturating(min_tick),
            |v| ui.set_roll_min_tick(v),
        );
        set_val_if_changed(
            ui.get_roll_max_tick(),
            tick_to_i32_saturating(max_tick),
            |v| ui.set_roll_max_tick(v),
        );
        let offset = cached_base_left - left;
        set_val_if_changed(ui.get_note_pan_offset().to_bits(), offset.to_bits(), |_| {
            ui.set_note_pan_offset(offset)
        });
        if cached_dense {
            sync_roll_dense_pan(ui, left);
        }
        return;
    }
    let indices = if !show_lower_dock || console_tab != 0 {
        Vec::new()
    } else {
        view.visible_note_indices_scoped_with_base_and_clips_boxed(
            cull_left,
            roll_viewport_width + 2.0 * ROLL_OVERSCAN_PX,
            effective_scope,
            allowed_clips.as_ref(),
            Some(pitch_range),
            roll_base,
            grid_height,
            crate::bridge::NOTE_BLOCK_HEIGHT_PX,
        )
    };
    // 10k 音符全曲总览：数千 repeater 子项会在每次框选/拖动/撤销时同步重绑与
    // 整卷帘软件光栅化。超过阈值时切换为单张位图层（选中边框也烘进位图），
    // Slint 只保留网格 + 位图 + 拖动幽灵矩形；逻辑模型/命中测试仍完整。
    let dense_wanted = indices.len() > ROLL_DENSE_BITMAP_ROW_THRESHOLD;
    let dense_before = ui.get_roll_dense_bitmap();
    if dense_wanted && !dense_before {
        ui.set_roll_dense_bitmap(true);
        ui.set_roll_dense_ghost_visible(false);
    }
    let single_selected_ulid: Option<slint::SharedString> = if sel_count == 1 {
        selected_model_ui.row_data(0)
    } else {
        None
    };
    let prev_scroll_x = ui.get_roll_scroll_x();
    set_val_if_changed(prev_scroll_x.to_bits(), scroll_x.to_bits(), |_| {
        ui.set_roll_scroll_x(scroll_x)
    });
    publish_timeline_blocks_window(ui, view, viewport_width, scroll_x);
    // T-FIX-2014623: published bounds are the window's tick bounds, not the
    // keyboard-clipped grid width; note culling above still uses the clipped width.
    let (min_tick, max_tick) = view.visible_tick_range(scroll_x, viewport_width);
    set_val_if_changed(
        ui.get_roll_min_tick(),
        tick_to_i32_saturating(min_tick),
        |v| ui.set_roll_min_tick(v),
    );
    set_val_if_changed(
        ui.get_roll_max_tick(),
        tick_to_i32_saturating(max_tick),
        |v| ui.set_roll_max_tick(v),
    );
    let store_scroll_cache = |ui: &MainWindow| {
        let cur_ulids = ui.get_note_ulids();
        let cur_pos = ui.get_note_positions();
        let cur_ptr = std::ptr::from_ref::<dyn std::any::Any>(slint::Model::as_any(&cur_ulids))
            as *const () as usize;
        let selected_ulids: Vec<SharedString> = if sel_count > 0 {
            selected_model_ui.iter().collect()
        } else {
            Vec::new()
        };
        let row_count = cur_ulids.row_count();
        let entry = RollScrollCache {
            ulids_ptr: cur_ptr,
            view_gen: view.generation.0,
            notes_len: view.notes.len(),
            show_lower_dock,
            console_tab,
            cull_left_bits: cull_left.to_bits(),
            roll_viewport_width_bits: roll_viewport_width.to_bits(),
            pitch_range,
            roll_base,
            grid_height_bits: grid_height.to_bits(),
            scope_clip: effective_scope.map(str::to_owned),
            selected_track: view.selected_track.clone(),
            labels_key: labels_key.clone(),
            selected_ulids,
            row_count,
            first_ulid: if row_count > 0 {
                cur_ulids.row_data(0)
            } else {
                None
            },
            first_pos_bits: if cur_pos.row_count() > 0 {
                cur_pos.row_data(0).map(f32::to_bits)
            } else {
                None
            },
            base_left: left + ui.get_note_pan_offset(),
            dense_wanted,
        };
        LAST_ROLL_SCROLL_CACHE.with(|cell| {
            *cell.borrow_mut() = Some(entry);
        });
    };
    if let Some(row_update) =
        apply_roll_note_rows_incremental(ui, view, &indices, left, roll_base, &labels_key)
    {
        let text = selected_velocity_number_text(view, &indices, single_selected_ulid.as_deref());
        if ui.get_velocity_number_text().as_str() != text {
            ui.set_velocity_number_text(text.into());
        }
        if !dense_wanted && dense_before {
            ui.set_roll_dense_bitmap(false);
        }
        if dense_wanted {
            let origin_changed =
                ui.get_roll_dense_origin_x().to_bits() != dense_cull_left(left).to_bits();
            if !dense_before || row_update.visual_changed || origin_changed {
                refresh_roll_dense_bitmap(ui);
            } else {
                sync_roll_dense_pan(ui, left);
            }
        }
        store_scroll_cache(ui);
        return;
    }
    let labels_model = ui.get_note_labels();
    let same_note_set = ulids_model.row_count() == indices.len()
        && labels_model.row_count() == indices.len()
        && indices.iter().enumerate().all(|(i, &idx)| {
            ulids_model
                .row_data(i)
                .is_some_and(|cur| cur.as_str() == view.notes[idx].id.as_str())
        });
    let width_model = ui.get_note_widths();
    let y_model = ui.get_note_ys();
    // 已发布 positions 的基准左沿：pos[i] = notes[i].x - base_left。
    // 纯平移帧不重写 positions，只把 note-pan-offset 设为 base_left - left，
    // Slint 绑定以单个属性变化平移全部音符/力度条（T-FIX-2020310）。
    let base_left = indices
        .first()
        .and_then(|&idx| pos_model.row_data(0).map(|p| view.notes[idx].x - p));
    let pure_pan = same_note_set
        && pos_model.row_count() == indices.len()
        && width_model.row_count() == indices.len()
        && y_model.row_count() == indices.len()
        && base_left.is_some_and(|base| {
            indices.iter().enumerate().all(|(i, &idx)| {
                let n = &view.notes[idx];
                pos_model
                    .row_data(i)
                    .is_some_and(|p| (p - (n.x - base)).abs() < 0.01)
                    && width_model
                        .row_data(i)
                        .is_some_and(|w| w.to_bits() == n.width.to_bits())
                    && y_model.row_data(i).is_some_and(|y| {
                        y.to_bits() == view.note_y_with_base(idx, roll_base).to_bits()
                    })
            })
        });
    if !same_note_set
        && !update_model_in_place(
            &ulids_model,
            &indices,
            |c, &idx| c.as_str() == view.notes[idx].id.as_str(),
            |&idx| SharedString::from(view.notes[idx].id.as_str()),
        )
    {
        let ulids: Vec<SharedString> = indices
            .iter()
            .map(|&idx| SharedString::from(view.notes[idx].id.as_str()))
            .collect();
        ui.set_note_ulids(ModelRc::new(VecModel::from(ulids)));
    }
    if !update_model_in_place(
        &ui.get_note_velocities(),
        &indices,
        |c, &idx| c.to_bits() == view.notes[idx].velocity_normalized.to_bits(),
        |&idx| view.notes[idx].velocity_normalized,
    ) {
        let vals: Vec<f32> = indices
            .iter()
            .map(|&idx| view.notes[idx].velocity_normalized)
            .collect();
        ui.set_note_velocities(lengths(&vals));
    }
    let text = selected_velocity_number_text(view, &indices, single_selected_ulid.as_deref());
    if ui.get_velocity_number_text().as_str() != text {
        ui.set_velocity_number_text(text.into());
    }
    if pure_pan {
        let offset = base_left.map_or(0.0, |base| base - left);
        set_val_if_changed(ui.get_note_pan_offset().to_bits(), offset.to_bits(), |_| {
            ui.set_note_pan_offset(offset)
        });
    } else {
        if !update_model_in_place(
            &pos_model,
            &indices,
            |c, &idx| c.to_bits() == (view.notes[idx].x - left).to_bits(),
            |&idx| view.notes[idx].x - left,
        ) {
            let vals: Vec<f32> = indices
                .iter()
                .map(|&idx| view.notes[idx].x - left)
                .collect();
            ui.set_note_positions(lengths(&vals));
        }
        if ui.get_note_pan_offset() != 0.0 {
            ui.set_note_pan_offset(0.0);
        }
    }
    if !pure_pan {
        if !update_model_in_place(
            &width_model,
            &indices,
            |c, &idx| c.to_bits() == view.notes[idx].width.to_bits(),
            |&idx| view.notes[idx].width,
        ) {
            let vals: Vec<f32> = indices.iter().map(|&idx| view.notes[idx].width).collect();
            ui.set_note_widths(lengths(&vals));
        }
        if !update_model_in_place(
            &y_model,
            &indices,
            |c, &idx| c.to_bits() == view.note_y_with_base(idx, roll_base).to_bits(),
            |&idx| view.note_y_with_base(idx, roll_base),
        ) {
            let vals: Vec<f32> = indices
                .iter()
                .map(|&idx| view.note_y_with_base(idx, roll_base))
                .collect();
            ui.set_note_ys(lengths(&vals));
        }
    }
    if !update_model_in_place(
        &ui.get_note_has_micro_timing(),
        &indices,
        |c, &idx| *c == view.notes[idx].has_micro_timing,
        |&idx| view.notes[idx].has_micro_timing,
    ) {
        let vals: Vec<bool> = indices
            .iter()
            .map(|&idx| view.notes[idx].has_micro_timing)
            .collect();
        ui.set_note_has_micro_timing(booleans(&vals));
    }
    let labels_key = roll_note_labels_cache_key(view, current_language());
    if !same_note_set || ui.get_roll_note_labels_cache_key().as_str() != labels_key.as_str() {
        let grid = view.timecode_grid();
        let lang = current_language();
        let labels: Vec<String> = indices
            .iter()
            .map(|&idx| {
                let n = &view.notes[idx];
                crate::bridge::note_accessible_label_in(
                    n.pitch,
                    n.start_tick,
                    n.duration_ticks,
                    grid,
                    lang,
                )
            })
            .collect();
        if !update_string_model_in_place(&labels_model, &labels) {
            ui.set_note_labels(strings(&labels));
        }
        ui.set_roll_note_labels_cache_key(labels_key.into());
    }
    publish_roll_selection_flags(ui, view, &indices);
    if !dense_wanted && dense_before {
        ui.set_roll_dense_bitmap(false);
    }
    if dense_wanted {
        refresh_roll_dense_bitmap(ui);
    }
    store_scroll_cache(ui);
}

struct RollScrollCache {
    ulids_ptr: usize,
    view_gen: u64,
    notes_len: usize,
    show_lower_dock: bool,
    console_tab: i32,
    cull_left_bits: u32,
    roll_viewport_width_bits: u32,
    pitch_range: (u8, u8),
    roll_base: u8,
    grid_height_bits: u32,
    scope_clip: Option<String>,
    selected_track: Option<String>,
    labels_key: String,
    selected_ulids: Vec<SharedString>,
    row_count: usize,
    first_ulid: Option<SharedString>,
    first_pos_bits: Option<u32>,
    base_left: f32,
    dense_wanted: bool,
}

thread_local! {
    static LAST_ROLL_SCROLL_CACHE: std::cell::RefCell<Option<RollScrollCache>> =
        const { std::cell::RefCell::new(None) };
}

fn invalidate_roll_scroll_cache() {
    LAST_ROLL_SCROLL_CACHE.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// 卷帘密集总览位图模式的阈值：普通工程继续走虚拟化 repeater（可访问性与
/// 逐音符控件完整）；仅当当前视口同时绘制超过该数量时启用位图层。
pub(super) const ROLL_DENSE_BITMAP_ROW_THRESHOLD: usize = 1024;

/// T-FIX-2020310 的横向剔除 overscan（px）。密集位图按同一 256px 桶烘焙
/// 并额外覆盖左右 2×overscan 宽度，桶内纯平移只改图片 x 偏移，不重建位图。
pub(super) const ROLL_OVERSCAN_PX: f32 = 256.0;

#[inline]
fn dense_cull_left(left: f32) -> f32 {
    ((left - ROLL_OVERSCAN_PX) / ROLL_OVERSCAN_PX).floor() * ROLL_OVERSCAN_PX
}

#[inline]
fn sync_roll_dense_pan(ui: &MainWindow, left: f32) {
    let left = left.max(0.0);
    let offset = dense_cull_left(left) - left;
    set_val_if_changed(
        ui.get_roll_dense_offset_x().to_bits(),
        offset.to_bits(),
        |_| ui.set_roll_dense_offset_x(offset),
    );
}

static ROLL_DENSE_BITMAP_BUILDS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static ROLL_DENSE_BITMAP_ROWS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 密集位图重建次数与累计烘焙行数（测试用可测计数，避免只靠墙钟）。
pub fn roll_dense_bitmap_builds() -> usize {
    ROLL_DENSE_BITMAP_BUILDS.load(std::sync::atomic::Ordering::Relaxed)
}

/// 密集位图累计烘焙音符行数（测试用）。
pub fn roll_dense_bitmap_rows_total() -> usize {
    ROLL_DENSE_BITMAP_ROWS.load(std::sync::atomic::Ordering::Relaxed)
}

/// 重置密集位图测试计数。
pub fn reset_roll_dense_bitmap_stats() {
    ROLL_DENSE_BITMAP_BUILDS.store(0, std::sync::atomic::Ordering::Relaxed);
    ROLL_DENSE_BITMAP_ROWS.store(0, std::sync::atomic::Ordering::Relaxed);
}

#[allow(clippy::too_many_arguments)]
fn dense_fill_rect(
    buf: &mut [slint::Rgba8Pixel],
    stride: usize,
    width: usize,
    height: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: slint::Rgba8Pixel,
) {
    if !(x0.is_finite()
        && y0.is_finite()
        && x1.is_finite()
        && y1.is_finite()
        && width > 0
        && height > 0)
    {
        return;
    }
    let xa = x0.floor().max(0.0).min(width as f32) as usize;
    let ya = y0.floor().max(0.0).min(height as f32) as usize;
    let xb = x1.ceil().max(0.0).min(width as f32) as usize;
    let yb = y1.ceil().max(0.0).min(height as f32) as usize;
    if xa >= xb || ya >= yb {
        return;
    }
    for y in ya..yb {
        let row = &mut buf[y * stride + xa..y * stride + xb];
        row.fill(color);
    }
}

fn dense_px(r: u8, g: u8, b: u8) -> slint::Rgba8Pixel {
    slint::Rgba8Pixel { r, g, b, a: 255 }
}

/// 把当前完整音符/力度模型烘成两张位图（音符网格 + 力度泳道）。仅在密集
/// 总览模式调用；每次只需一次图片属性写入，避免数千子项同步重排/重绘。
pub(super) fn refresh_roll_dense_bitmap(ui: &MainWindow) {
    use slint::Model as _;
    if !ui.get_roll_dense_bitmap() {
        return;
    }
    let grid_w = ui.get_piano_roll_grid_width();
    let grid_h = ui.get_piano_roll_grid_height();
    if !(grid_w.is_finite() && grid_h.is_finite() && grid_w >= 1.0 && grid_h >= 1.0) {
        return;
    }
    let scale = slint::ComponentHandle::window(ui)
        .scale_factor()
        .clamp(1.0, 2.0);
    let left = ui.get_roll_scroll_x().max(0.0);
    let cull_left = dense_cull_left(left);
    let shift = left - cull_left;
    let pan = ui.get_note_pan_offset();
    let overflow = 2.0 * ROLL_OVERSCAN_PX;
    let pw = ((grid_w + overflow) * scale).ceil().max(1.0) as u32;
    let ph = (grid_h * scale).ceil().max(1.0) as u32;
    let (wu, hu) = (pw as usize, ph as usize);
    let mut notes_buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(pw, ph);
    let z = ui.get_roll_y_zoom().clamp(1.0, 2.0);
    let ulids = ui.get_note_ulids();
    let positions = ui.get_note_positions();
    let widths = ui.get_note_widths();
    let ys = ui.get_note_ys();
    let velocities = ui.get_note_velocities();
    let selected = ui.get_note_selected();
    let row_count = ulids
        .row_count()
        .min(positions.row_count())
        .min(widths.row_count())
        .min(ys.row_count())
        .min(velocities.row_count())
        .min(selected.row_count());
    let low = dense_px(69, 96, 127);
    let mid = dense_px(201, 162, 75);
    let high = dense_px(158, 196, 228);
    let sel = dense_px(127, 160, 201);
    {
        let pixels = notes_buf.make_mut_slice();
        for i in 0..row_count {
            let Some(pos) = positions.row_data(i) else {
                continue;
            };
            let Some(w) = widths.row_data(i) else {
                continue;
            };
            let Some(y) = ys.row_data(i) else {
                continue;
            };
            if w <= 0.0 || !pos.is_finite() || !y.is_finite() || !w.is_finite() {
                continue;
            }
            let x0 = (12.0 + pos + pan + shift) * scale;
            let y0 = y * z * scale;
            let x1 = x0 + w * scale;
            let y1 = y0 + 10.0 * z * scale;
            let v = velocities.row_data(i).unwrap_or(0.7);
            let color = if v < 0.35 {
                low
            } else if v < 0.7 {
                mid
            } else {
                high
            };
            dense_fill_rect(pixels, wu, wu, hu, x0, y0, x1, y1, color);
            if selected.row_data(i).unwrap_or(false) {
                let b = 2.0 * scale;
                dense_fill_rect(pixels, wu, wu, hu, x0, y0, x1, y0 + b, sel);
                dense_fill_rect(pixels, wu, wu, hu, x0, y1 - b, x1, y1, sel);
                dense_fill_rect(pixels, wu, wu, hu, x0, y0, x0 + b, y1, sel);
                dense_fill_rect(pixels, wu, wu, hu, x1 - b, y0, x1, y1, sel);
            }
        }
    }
    ui.set_roll_dense_notes_image(slint::Image::from_rgba8(notes_buf));

    let root_w = grid_w + 56.0;
    let vh = 44.0;
    let vw_u = (((root_w + overflow) * scale).ceil().max(1.0)) as u32;
    let vh_u = ((vh * scale).ceil().max(1.0)) as u32;
    let (vwu, vhu) = (vw_u as usize, vh_u as usize);
    let mut vel_buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(vw_u, vh_u);
    let gold = dense_px(176, 138, 54);
    {
        let pixels = vel_buf.make_mut_slice();
        for i in 0..row_count {
            let Some(pos) = positions.row_data(i) else {
                continue;
            };
            let v = velocities.row_data(i).unwrap_or(0.0).clamp(0.0, 1.0);
            let x0 = (56.0 + 12.0 + pos + pan + shift + 30.0) * scale;
            let x1 = x0 + 6.0 * scale;
            // 与非 dense 柱同一最小高度口径：0 力度也要留可见标记（T-FIX-2021402）。
            let bar_h = (28.0 * v).max(crate::bridge::VELOCITY_BAR_MIN_HEIGHT_PX);
            let y0 = (vh - 4.0 - bar_h) * scale;
            let y1 = (vh - 4.0) * scale;
            dense_fill_rect(pixels, vwu, vwu, vhu, x0, y0, x1, y1, gold);
            if selected.row_data(i).unwrap_or(false) {
                let b = 2.0 * scale;
                dense_fill_rect(pixels, vwu, vwu, vhu, x0, y0, x1, y0 + b, sel);
                dense_fill_rect(pixels, vwu, vwu, vhu, x0, y1 - b, x1, y1, sel);
                dense_fill_rect(pixels, vwu, vwu, vhu, x0, y0, x0 + b, y1, sel);
                dense_fill_rect(pixels, vwu, vwu, vhu, x1 - b, y0, x1, y1, sel);
            }
        }
    }
    ui.set_roll_dense_velocity_image(slint::Image::from_rgba8(vel_buf));
    if ui.get_roll_dense_offset_x().to_bits() != (-shift).to_bits() {
        ui.set_roll_dense_offset_x(-shift);
    }
    if ui.get_roll_dense_origin_x().to_bits() != cull_left.to_bits() {
        ui.set_roll_dense_origin_x(cull_left);
    }
    ROLL_DENSE_BITMAP_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    ROLL_DENSE_BITMAP_ROWS.fetch_add(row_count, std::sync::atomic::Ordering::Relaxed);
}

fn roll_model_of<T: Clone + 'static>(model: &ModelRc<T>) -> Option<&VecModel<T>> {
    slint::Model::as_any(model).downcast_ref::<VecModel<T>>()
}

fn roll_set_if_changed<T: PartialEq + Clone + 'static>(
    model: &VecModel<T>,
    row: usize,
    next: T,
) -> bool {
    if model.row_data(row).as_ref() == Some(&next) {
        return false;
    }
    model.set_row_data(row, next);
    true
}

#[derive(Clone, Copy)]
struct RollRowsUpdate {
    /// 除 note-pan-offset 外，是否有任一可见行字段/选区/集合发生变化。
    visual_changed: bool,
}

/// 按 noteId 增量更新卷帘音符模型：保留既有行索引，新增追加到末尾，
/// 删除用末尾行交换填补后 pop，移动只改写该行字段；避免整片段重建导致
/// 1000 音符 repeater 全部失效与整卷帘重绘（T-FIX-2020304）。
fn apply_roll_note_rows_incremental(
    ui: &MainWindow,
    view: &ViewState,
    indices: &[usize],
    left: f32,
    roll_base: u8,
    labels_key: &str,
) -> Option<RollRowsUpdate> {
    let ulids_model = ui.get_note_ulids();
    let pos_model = ui.get_note_positions();
    let width_model = ui.get_note_widths();
    let y_model = ui.get_note_ys();
    let vel_model = ui.get_note_velocities();
    let selected_model = ui.get_note_selected();
    let micro_model = ui.get_note_has_micro_timing();
    let labels_model = ui.get_note_labels();
    let ulids = roll_model_of(&ulids_model)?;
    let pos = roll_model_of(&pos_model)?;
    let widths = roll_model_of(&width_model)?;
    let ys = roll_model_of(&y_model)?;
    let vels = roll_model_of(&vel_model)?;
    let selected_flags = roll_model_of(&selected_model)?;
    let micros = roll_model_of(&micro_model)?;
    let labels = roll_model_of(&labels_model)?;
    let old_len = ulids.row_count();
    if old_len == 0
        || pos.row_count() != old_len
        || widths.row_count() != old_len
        || ys.row_count() != old_len
        || vels.row_count() != old_len
        || selected_flags.row_count() != old_len
        || micros.row_count() != old_len
        || labels.row_count() != old_len
    {
        return None;
    }
    let labels_stale = ui.get_roll_note_labels_cache_key().as_str() != labels_key;
    let selected_model_ui = ui.get_selected_ulids();
    let sel_count = selected_model_ui.row_count();
    // Zero-allocation pure-pan fast path for playback follow (ISS-MY3TF29H-A620E5 / t2020310_follow_fps):
    // when labels are fresh and the visible note set matches row-for-row, skip all HashMap/String allocations.
    if !labels_stale && old_len == indices.len() && sel_count <= 16 {
        let mut small_sel = [const { None }; 16];
        let mut sel_ok = true;
        for (si, slot) in small_sel.iter_mut().take(sel_count).enumerate() {
            if let Some(s) = selected_model_ui.row_data(si) {
                *slot = Some(s);
            } else {
                sel_ok = false;
                break;
            }
        }
        if sel_ok {
            let base_left = pos
                .row_data(0)
                .map_or(left, |p| view.notes[indices[0]].x - p);
            let all_match = indices.iter().enumerate().all(|(row, &idx)| {
                let note = &view.notes[idx];
                let is_sel = sel_count > 0
                    && small_sel[..sel_count]
                        .iter()
                        .any(|s| s.as_ref().is_some_and(|s| s.as_str() == note.id.as_str()));
                ulids
                    .row_data(row)
                    .is_some_and(|cur| cur.as_str() == note.id.as_str())
                    && pos
                        .row_data(row)
                        .is_some_and(|p| (p - (note.x - base_left)).abs() < 0.01)
                    && widths
                        .row_data(row)
                        .is_some_and(|w| w.to_bits() == note.width.to_bits())
                    && ys.row_data(row).is_some_and(|y| {
                        y.to_bits() == view.note_y_with_base(idx, roll_base).to_bits()
                    })
                    && vels
                        .row_data(row)
                        .is_some_and(|v| v.to_bits() == note.velocity_normalized.to_bits())
                    && selected_flags.row_data(row) == Some(is_sel)
                    && micros.row_data(row) == Some(note.has_micro_timing)
            });
            if all_match {
                let offset = base_left - left;
                if ui.get_note_pan_offset().to_bits() != offset.to_bits() {
                    ui.set_note_pan_offset(offset);
                }
                return Some(RollRowsUpdate {
                    visual_changed: false,
                });
            }
        }
    }
    let mut visual_changed = false;
    let mut new_by_id: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::with_capacity(indices.len());
    for (pos_in_indices, &idx) in indices.iter().enumerate() {
        new_by_id.insert(view.notes[idx].id.as_str(), pos_in_indices);
    }
    let mut seen = vec![false; indices.len()];
    let mut survivors: Vec<(usize, usize)> = Vec::with_capacity(old_len);
    let mut dead_rows: Vec<usize> = Vec::new();
    for row in 0..old_len {
        let id = ulids.row_data(row)?;
        if let Some(&pos_in_indices) = new_by_id.get(id.as_str()) {
            seen[pos_in_indices] = true;
            survivors.push((row, indices[pos_in_indices]));
        } else {
            dead_rows.push(row);
        }
    }
    let incoming: Vec<usize> = indices
        .iter()
        .enumerate()
        .filter_map(|(pos_in_indices, &idx)| (!seen[pos_in_indices]).then_some(idx))
        .collect();
    // T-FIX-2020310：positions 存基准帧坐标（pos = note.x - base_left），
    // 跟随平移只改 note-pan-offset，不逐行重写 positions。base_left 由首个
    // 存活行反推；该音符若被移动，base 整体平移、全部行重写一次但有效
    // 坐标恒为 note.x - left。
    let base_left = survivors
        .first()
        .and_then(|&(row, idx)| pos.row_data(row).map(|p| view.notes[idx].x - p))
        .unwrap_or(left);
    let selected_ulids: std::collections::HashSet<SharedString> = if sel_count > 0 {
        selected_model_ui.iter().collect()
    } else {
        std::collections::HashSet::new()
    };
    let grid = view.timecode_grid();
    let lang = current_language();
    let make_label = |idx: usize| {
        let note = &view.notes[idx];
        SharedString::from(crate::bridge::note_accessible_label_in(
            note.pitch,
            note.start_tick,
            note.duration_ticks,
            grid,
            lang,
        ))
    };
    // Step A: Update surviving rows in-place while their original row indices are untouched.
    for &(row, idx) in &survivors {
        let note = &view.notes[idx];
        let is_selected = sel_count > 0 && selected_ulids.contains(note.id.as_str());
        visual_changed |= roll_set_if_changed(pos, row, note.x - base_left);
        visual_changed |= roll_set_if_changed(widths, row, note.width);
        visual_changed |= roll_set_if_changed(ys, row, view.note_y_with_base(idx, roll_base));
        visual_changed |= roll_set_if_changed(vels, row, note.velocity_normalized);
        visual_changed |= roll_set_if_changed(selected_flags, row, is_selected);
        visual_changed |= roll_set_if_changed(micros, row, note.has_micro_timing);
        if labels_stale {
            visual_changed |= roll_set_if_changed(labels, row, make_label(idx));
        }
    }
    // Step B: Recycle dead slots in-place with incoming notes (zero Repeater destroy/create churn).
    let recycle_count = dead_rows.len().min(incoming.len());
    for k in 0..recycle_count {
        let row = dead_rows[k];
        let idx = incoming[k];
        let note = &view.notes[idx];
        let is_selected = sel_count > 0 && selected_ulids.contains(note.id.as_str());
        ulids.set_row_data(row, SharedString::from(note.id.as_str()));
        pos.set_row_data(row, note.x - base_left);
        widths.set_row_data(row, note.width);
        ys.set_row_data(row, view.note_y_with_base(idx, roll_base));
        vels.set_row_data(row, note.velocity_normalized);
        selected_flags.set_row_data(row, is_selected);
        micros.set_row_data(row, note.has_micro_timing);
        labels.set_row_data(row, make_label(idx));
        visual_changed = true;
    }
    // Step C: Append any leftover incoming notes past recycled slots.
    for &idx in &incoming[recycle_count..] {
        let note = &view.notes[idx];
        let is_selected = sel_count > 0 && selected_ulids.contains(note.id.as_str());
        let len = ulids.row_count();
        ulids.insert(len, SharedString::from(note.id.as_str()));
        pos.insert(len, note.x - base_left);
        widths.insert(len, note.width);
        ys.insert(len, view.note_y_with_base(idx, roll_base));
        vels.insert(len, note.velocity_normalized);
        selected_flags.insert(len, is_selected);
        micros.insert(len, note.has_micro_timing);
        labels.insert(len, make_label(idx));
        visual_changed = true;
    }
    // Step D: Swap-remove leftover dead rows in descending order so indices stay valid.
    for &dead_row in dead_rows[recycle_count..].iter().rev() {
        let last = ulids.row_count() - 1;
        if dead_row != last {
            let last_ulid = ulids.row_data(last)?;
            let p = pos.row_data(last)?;
            let w = widths.row_data(last)?;
            let y = ys.row_data(last)?;
            let v = vels.row_data(last)?;
            let s = selected_flags.row_data(last)?;
            let m = micros.row_data(last)?;
            let l = labels.row_data(last)?;
            ulids.set_row_data(dead_row, last_ulid);
            pos.set_row_data(dead_row, p);
            widths.set_row_data(dead_row, w);
            ys.set_row_data(dead_row, y);
            vels.set_row_data(dead_row, v);
            selected_flags.set_row_data(dead_row, s);
            micros.set_row_data(dead_row, m);
            labels.set_row_data(dead_row, l);
        }
        ulids.remove(last);
        pos.remove(last);
        widths.remove(last);
        ys.remove(last);
        vels.remove(last);
        selected_flags.remove(last);
        micros.remove(last);
        labels.remove(last);
        visual_changed = true;
    }
    let offset = base_left - left;
    if ui.get_note_pan_offset().to_bits() != offset.to_bits() {
        ui.set_note_pan_offset(offset);
    }
    if ui.get_roll_note_labels_cache_key().as_str() != labels_key {
        ui.set_roll_note_labels_cache_key(labels_key.into());
    }
    Some(RollRowsUpdate { visual_changed })
}

fn publish_roll_selection_flags(ui: &MainWindow, view: &ViewState, indices: &[usize]) {
    use slint::Model as _;
    invalidate_roll_scroll_cache();
    let selected_model = ui.get_selected_ulids();
    let selected_count = selected_model.row_count();
    let cur = ui.get_note_selected();
    if selected_count == 0 {
        if !update_model_in_place(&cur, indices, |c, _| !*c, |_| false) {
            ui.set_note_selected(ModelRc::new(VecModel::from(vec![false; indices.len()])));
        }
    } else if selected_count > 16 {
        let selected_set: std::collections::HashSet<SharedString> = selected_model.iter().collect();
        if !update_model_in_place(
            &cur,
            indices,
            |c, &idx| *c == selected_set.contains(view.notes[idx].id.as_str()),
            |&idx| selected_set.contains(view.notes[idx].id.as_str()),
        ) {
            let flags: Vec<bool> = indices
                .iter()
                .map(|&idx| selected_set.contains(view.notes[idx].id.as_str()))
                .collect();
            ui.set_note_selected(ModelRc::new(VecModel::from(flags)));
        }
    } else {
        let selected_ulids: Vec<SharedString> = selected_model.iter().collect();
        let is_selected = |id: &str| selected_ulids.iter().any(|s| s.as_str() == id);
        if !update_model_in_place(
            &cur,
            indices,
            |c, &idx| *c == is_selected(view.notes[idx].id.as_str()),
            |&idx| is_selected(view.notes[idx].id.as_str()),
        ) {
            let flags: Vec<bool> = indices
                .iter()
                .map(|&idx| is_selected(view.notes[idx].id.as_str()))
                .collect();
            ui.set_note_selected(ModelRc::new(VecModel::from(flags)));
        }
    }
}

/// 力度数值框应显示的文本：唯一选中音符的**权威**力度（0–127）。
/// 优先在当前可见索引 `visible_indices` 中 O(visible) 命中，再回退全表扫描。
fn selected_velocity_number_text(
    view: &ViewState,
    visible_indices: &[usize],
    single_selected: Option<&str>,
) -> String {
    let Some(selected) = single_selected else {
        return String::new();
    };
    if let Some(&idx) = visible_indices
        .iter()
        .find(|&&idx| view.notes[idx].id == selected)
    {
        return view.notes[idx].velocity.to_string();
    }
    view.notes
        .iter()
        .find(|note| note.id == selected)
        .map(|note| note.velocity.to_string())
        .unwrap_or_default()
}

/// 力度文本（UIA `SetValue` / 数值框回车）的唯一解析口径：整数 0–127。
fn parse_velocity_text(text: &str) -> Result<u8, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(crate::tr!("力度不能为空：请输入 0–127 的整数"));
    }
    let value: i32 = trimmed
        .parse()
        .map_err(|_| crate::trf!("力度必须是 0–127 的整数：收到 {}", format!("{trimmed:?}")))?;
    if !(0..=i32::from(yeban_model::music::MIDI_VELOCITY_MAX)).contains(&value) {
        return Err(crate::trf!("力度必须在 0–127 之间：收到 {}", value));
    }
    Ok(value as u8)
}

/// T-FIX-920：把排列 / 钢琴卷帘共用的横向视口回到 tick 0（标尺起点与可见剪辑一起回来）。
fn reset_horizontal_view_to_start(ui: &MainWindow, undo: Option<&UndoPort>) {
    let tpp = roll_ticks_per_pixel(ui);
    let view = undo.and_then(|port| {
        port.with_project(|project| ViewState::from_project_with_zoom(project, tpp).ok())
            .flatten()
    });
    match view {
        Some(view) => apply_scroll_view(ui, &view, arrangement_viewport_px(ui), 0.0),
        None => {
            ui.set_roll_scroll_x(0.0);
            ui.set_bar_start_index(0);
        }
    }
}

/// L-07：把编曲标尺的可见刻度（小节 / 拍 / 细分）扁平化成 `RulerTick` 模型。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn arrangement_ruler_ticks(
    bar_positions: &[f32],
    bar_start: i32,
    bar_count: i32,
    bar_width_px: f32,
    density: GridDensity,
    beats_per_bar: i32,
) -> Vec<RulerTick> {
    if bar_count <= 0 || bar_width_px <= 0.0 || !bar_width_px.is_finite() {
        return Vec::new();
    }
    let beats = beats_per_bar.max(1);
    let mut ticks = Vec::new();
    for offset in 0..bar_count {
        let absolute = bar_start.saturating_add(offset);
        if absolute % density.line_unit_bars.max(1) != 0 {
            continue;
        }
        let index = usize::try_from(absolute).unwrap_or(usize::MAX);
        let bar_x = bar_positions
            .get(index)
            .copied()
            .filter(|x| x.is_finite())
            .unwrap_or(absolute as f32 * bar_width_px);
        ticks.push(RulerTick { x: bar_x, kind: 0 });
        if !density.show_beat_ticks {
            continue;
        }
        let beat_px = bar_width_px / beats as f32;
        for beat in 1..beats {
            ticks.push(RulerTick {
                x: bar_x + beat as f32 * beat_px,
                kind: 1,
            });
        }
        if density.subdiv_per_beat > 0 {
            let subdiv = density.subdiv_per_beat as f32;
            for beat in 0..beats {
                for sub in 1..density.subdiv_per_beat {
                    ticks.push(RulerTick {
                        x: bar_x + beat as f32 * beat_px + sub as f32 * beat_px / subdiv,
                        kind: 2,
                    });
                }
            }
        }
    }
    ticks
}

fn bar_ruler_readout(bar_positions: &[f32], viewport_width: f32, scroll_x: f32) -> (i32, i32, f32) {
    let bar_width = match bar_positions {
        [first, second, ..] => (second - first).max(0.0),
        _ => 0.0,
    };
    if bar_width <= 0.0 {
        return (
            0,
            i32::try_from(bar_positions.len()).unwrap_or(i32::MAX),
            bar_width,
        );
    }
    let start = if scroll_x.is_finite() && scroll_x > 0.0 {
        ((scroll_x / bar_width).floor().clamp(0.0, 1_000_000.0) as usize).min(bar_positions.len())
    } else {
        0
    };
    let fit = if viewport_width.is_finite() && viewport_width > 0.0 {
        ((viewport_width / bar_width).ceil().clamp(0.0, 4096.0) as usize).saturating_add(2)
    } else {
        bar_positions.len()
    };
    let count = bar_positions.len().saturating_sub(start).min(fit);
    (
        i32::try_from(start).unwrap_or(i32::MAX),
        i32::try_from(count).unwrap_or(i32::MAX),
        bar_width,
    )
}

/// 编曲网格的**密度读数**（五版自适应，Wang 2026-11-17 14:37 按 Logic Pro
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridDensity {
    /// 小节编号步长（小节数，2 的幂）：绝对小节索引 `% label_stride_bars == 0`
    pub label_stride_bars: i32,
    /// 线条单位（小节数，2 的幂）：绝对小节索引 `% line_unit_bars == 0`
    pub line_unit_bars: i32,
    /// 标尺拍刻度可见（单位 = 1 且每拍 >= 8px）。
    pub show_beat_ticks: bool,
    /// 车道／空置行拍线可见（单位 = 1 且每拍 >= 24px）。
    pub show_lane_beats: bool,
    /// 每拍细分刻度份数：0（不画）／2／4。
    pub subdiv_per_beat: i32,
}

/// 见 [`GridDensity`] 的规则说明。`bar_width_px <= 0` 或非有限（投影尚无
pub(crate) fn grid_density(bar_width_px: f32, beats_per_bar: i32) -> GridDensity {
    if !bar_width_px.is_finite() || bar_width_px <= 0.0 {
        return GridDensity {
            label_stride_bars: 1,
            line_unit_bars: 1,
            show_beat_ticks: false,
            show_lane_beats: false,
            subdiv_per_beat: 0,
        };
    }
    let beats = f32::from(i16::try_from(beats_per_bar.clamp(1, 32)).unwrap_or(4));
    let px_per_beat = bar_width_px / beats;
    let mut label_stride_bars: i32 = 1;
    while label_stride_bars < (1 << 20)
        && f64::from(label_stride_bars) * f64::from(bar_width_px) < 96.0
    {
        label_stride_bars *= 2;
    }
    let mut line_unit_bars: i32 = 1;
    while line_unit_bars < (1 << 20) && f64::from(line_unit_bars) * f64::from(bar_width_px) < 15.0 {
        line_unit_bars *= 2;
    }
    let unit_is_single = line_unit_bars == 1;
    let show_beat_ticks = unit_is_single && px_per_beat >= 8.0;
    let show_lane_beats = unit_is_single && px_per_beat >= 24.0;
    let subdiv_per_beat = if !show_beat_ticks {
        0
    } else if px_per_beat / 4.0 >= 8.0 {
        4
    } else if px_per_beat / 2.0 >= 8.0 {
        2
    } else {
        0
    };
    GridDensity {
        label_stride_bars,
        line_unit_bars,
        show_beat_ticks,
        show_lane_beats,
        subdiv_per_beat,
    }
}

/// 获取窗口当前逻辑宽；若窗口尚未布局（宽度 <= 0，如冷启动首帧），退回传入兜底宽度。
fn viewport_width_or_fallback(ui: &MainWindow, fallback: f32) -> f32 {
    let w = ui.window().size().width as f32;
    if w.is_finite() && w > 0.0 {
        w
    } else {
        fallback
    }
}

/// 把窗口**逻辑高**单向注入 `MainWindow.window-h`，窗口尺寸变化时刷新。
fn install_window_height_signal(ui: &MainWindow) {
    use std::cell::RefCell;
    use std::rc::Rc;

    thread_local! {
        static WINDOW_H_TIMER: RefCell<Option<crate::ui_scheduler::UiTimer>> = const { RefCell::new(None) };
    }

    let weak = ui.as_weak();
    let push = Rc::new(move || {
        let ui = try_upgrade_ui!(weak);
        let scale = ui.window().scale_factor();
        let h = ui.window().size().height as f32 / if scale > 0.01 { scale } else { 1.0 };
        if h.is_finite() && h > 0.0 && (ui.get_window_h() - h).abs() > 0.5 {
            ui.set_window_h(h);
        }
    });
    push();

    let tick = Rc::clone(&push);
    let timer = crate::ui_scheduler::UiTimer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(300),
        move || tick(),
    );
    WINDOW_H_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
}

/// `TimelineBlockData` 内嵌 `waveform_peaks: ModelRc<f32>`，`ModelRc` 的
fn timeline_block_equal(a: &TimelineBlockData, b: &TimelineBlockData) -> bool {
    use slint::Model as _;
    a.index == b.index
        && a.track_id == b.track_id
        && a.clip_ulid == b.clip_ulid
        && a.label == b.label
        && a.start_px == b.start_px
        && a.width_px == b.width_px
        && a.is_audio == b.is_audio
        && a.gain_label == b.gain_label
        && a.color == b.color
        && a.base_color == b.base_color
        && a.text_color == b.text_color
        && a.guide_color == b.guide_color
        && a.marker_color == b.marker_color
        && a.fade_color == b.fade_color
        && a.note_count == b.note_count
        && a.fade_in_ticks == b.fade_in_ticks
        && a.fade_out_ticks == b.fade_out_ticks
        && a.waveform_peaks.row_count() == b.waveform_peaks.row_count()
        && (0..b.waveform_peaks.row_count())
            .all(|j| a.waveform_peaks.row_data(j) == b.waveform_peaks.row_data(j))
}

/// T-FIX-1019：写前逐行 diff。`apply_view` 的稳定数组只有在内容真变时才换
fn model_content_equal<T: PartialEq + Clone + 'static>(current: &ModelRc<T>, next: &[T]) -> bool {
    if current.row_count() != next.len() {
        return false;
    }
    (0..next.len()).all(|i| current.row_data(i).as_ref() == next.get(i))
}

/// 内容有变化才写；候选切片不相等时才分配新的 `VecModel` ⇒ 稳态重投影
fn write_slice_if_changed<T: PartialEq + Clone + 'static>(
    current: ModelRc<T>,
    next: &[T],
    write: impl FnOnce(ModelRc<T>),
) {
    if update_model_in_place(&current, next, |c, v| c == v, Clone::clone) {
        return;
    }
    if !model_content_equal(&current, next) {
        write(ModelRc::new(VecModel::from(next.to_vec())));
    }
}

fn write_strings_if_changed(
    current: ModelRc<SharedString>,
    next: &[String],
    write: impl FnOnce(ModelRc<SharedString>),
) {
    if update_string_model_in_place(&current, next) {
        return;
    }
    write(strings(next));
}

fn write_strs_if_changed(
    current: ModelRc<SharedString>,
    next: &[&str],
    write: impl FnOnce(ModelRc<SharedString>),
) {
    if update_model_in_place(
        &current,
        next,
        |c, v| c.as_str() == *v,
        |v| SharedString::from(*v),
    ) {
        return;
    }
    write(static_strings(next));
}

/// 直接从投影切片按列就地比对/更新 Slint 字符串模型，避免每次 `apply_view` 分配临时 `Vec<String>`。
fn write_str_col_if_changed<T>(
    current: ModelRc<SharedString>,
    items: &[T],
    get: impl Fn(&T) -> &str,
    write: impl FnOnce(ModelRc<SharedString>),
) {
    if update_model_in_place(
        &current,
        items,
        |c, item| c.as_str() == get(item),
        |item| SharedString::from(get(item)),
    ) {
        return;
    }
    let next: Vec<SharedString> = items
        .iter()
        .map(|item| SharedString::from(get(item)))
        .collect();
    write(ModelRc::new(VecModel::from(next)));
}

/// 直接从投影切片按列就地比对/更新 Slint 数值/布尔模型，避免每次 `apply_view` 分配临时 `Vec<V>`。
fn write_val_col_if_changed<T, V: PartialEq + Clone + 'static>(
    current: ModelRc<V>,
    items: &[T],
    get: impl Fn(&T) -> V,
    write: impl FnOnce(ModelRc<V>),
) {
    if update_model_in_place(&current, items, |c, item| *c == get(item), &get) {
        return;
    }
    let next: Vec<V> = items.iter().map(&get).collect();
    write(ModelRc::new(VecModel::from(next)));
}

fn write_colors_if_changed(
    current: ModelRc<slint::Color>,
    next: &[RgbColor],
    write: impl FnOnce(ModelRc<slint::Color>),
) {
    if update_model_in_place(&current, next, |c, v| *c == to_color(*v), |v| to_color(*v)) {
        return;
    }
    write(colors(next));
}

pub(super) fn set_str_if_changed(
    current: SharedString,
    next: &str,
    write: impl FnOnce(SharedString),
) {
    if current.as_str() != next {
        write(SharedString::from(next));
    }
}

pub(super) fn set_val_if_changed<T: PartialEq>(current: T, next: T, write: impl FnOnce(T)) {
    if current != next {
        write(next);
    }
}

/// 三个全窗覆盖层面板（音频设置 / 导出 WAV / 插件与 ARA）互斥的**唯一**
/// 口径（T-FIX-2019871）：打开任一面板先关掉另外两个——切换到新面板，
/// 不让点击被已开面板的模态背板静默吞掉，也不让两个面板叠开。
/// 关闭走各面板自己的关闭路径：音频设置关回调停电平计时并丢弃输入
/// 测试流，导出关回调收尾焦点；插件面板无宿主清理，直接落标志。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OverlayPanel {
    AudioSettings,
    ExportWav,
    PluginPanel,
}

pub(super) fn close_other_overlay_panels(ui: &MainWindow, keep: OverlayPanel) {
    if keep != OverlayPanel::AudioSettings && ui.get_audio_settings_open() {
        ui.invoke_close_audio_settings();
    }
    if keep != OverlayPanel::ExportWav && ui.get_export_wav_open() {
        ui.invoke_close_export_wav();
    }
    if keep != OverlayPanel::PluginPanel && ui.get_plugin_panel_open() {
        ui.set_plugin_panel_open(false);
    }
}

/// Esc（`Action::Cancel`）关闭六个模态对话框的**唯一**入口
/// （T-FIX-2019886）：人性化 / drum-pattern / 声音库 / 音频设置 /
/// OTCP / 相位对齐，顺序与 app.slint 根 Esc 链一致，关闭走各对话框
/// 自己的 close 回调（宿主清理不绕过）。命中任一即关并返回 true，
/// 调用方在手势收尾之前调用，模态对话框优先于画布手势。
pub(super) fn close_dialog_on_cancel(ui: &MainWindow) -> bool {
    if ui.get_humanize_open() {
        ui.invoke_close_humanize();
        return true;
    }
    if ui.get_drum_pattern_open() {
        ui.invoke_close_drum_pattern();
        return true;
    }
    if ui.get_sound_library_open() {
        ui.invoke_close_sound_library();
        return true;
    }
    if ui.get_audio_settings_open() {
        ui.invoke_close_audio_settings();
        return true;
    }
    if ui.get_otcp_open() {
        ui.invoke_close_otcp();
        return true;
    }
    if ui.get_phase_align_open() {
        ui.invoke_close_phase_align();
        return true;
    }
    false
}

/// 卷帘当前实际渲染的行数（与 `piano_roll.slint` 的 `roll-rows` 同口径；未布局时回退 16 行）。
pub(super) fn roll_visible_row_count(ui: &MainWindow) -> i32 {
    let base = i32::from(roll_base_pitch(ui));
    let max_rows = (base - 8).max(ROLL_LANE_COUNT);
    let grid_h = ui.get_piano_roll_grid_height();
    let row_h = crate::bridge::PITCH_LANE_HEIGHT_PX * roll_y_zoom(ui);
    if !grid_h.is_finite() || grid_h <= 0.0 || row_h <= 0.0 {
        return ROLL_LANE_COUNT;
    }
    #[allow(clippy::cast_possible_truncation)]
    let visible = (grid_h / row_h).floor() as i32;
    visible.clamp(1, max_rows)
}

/// 卷帘当前纵向音高窗口（**唯一**口径；覆盖全部渲染行含 C2–B3 低音区）。
fn roll_visible_pitch_window(ui: &MainWindow) -> (u8, u8) {
    crate::bridge::visible_pitch_range_for_rows(roll_base_pitch(ui), roll_visible_row_count(ui))
}

/// 设备卡 extra 参数模型就地同步：保持外层 ModelRc 与每个设备内层 VecModel
/// 身份不变，只按列更新变化行。若每次提交都整体 set_device_extra_params，
/// Slint 会销毁并重建 Flickable 内的旋钮 FocusScope，焦点丢失后 Ctrl+Z 不达
/// 快捷键层（T-FIX-2020950）。仅设备数/extra 参数个数变化时才重建模型。
fn sync_device_extra_params(
    ui: &MainWindow,
    extra_params: Vec<Vec<crate::ui::DeviceExtraParamView>>,
) {
    let current = ui.get_device_extra_params();
    let in_place = current
        .as_any()
        .downcast_ref::<VecModel<ModelRc<crate::ui::DeviceExtraParamView>>>()
        .is_some_and(|outer| {
            if outer.row_count() != extra_params.len() {
                return false;
            }
            for (idx, next) in extra_params.iter().enumerate() {
                let Some(inner_rc) = outer.row_data(idx) else {
                    return false;
                };
                let Some(inner) = inner_rc
                    .as_any()
                    .downcast_ref::<VecModel<crate::ui::DeviceExtraParamView>>()
                else {
                    return false;
                };
                if inner.row_count() != next.len() {
                    return false;
                }
                for (j, item) in next.iter().enumerate() {
                    if inner.row_data(j).as_ref() != Some(item) {
                        inner.set_row_data(j, item.clone());
                    }
                }
            }
            true
        });
    if in_place {
        return;
    }
    let extra_models: Vec<ModelRc<crate::ui::DeviceExtraParamView>> = extra_params
        .into_iter()
        .map(|row| ModelRc::new(VecModel::from(row)))
        .collect();
    ui.set_device_extra_params(ModelRc::new(VecModel::from(extra_models)));
}

/// 设备插入后的**只投影展示轨设备架**：避免为了多一张卡而重建整份工程视图。
fn inject_display_device_rack(
    ui: &MainWindow,
    label: &str,
    devices: &[crate::bridge::DeviceRowView],
    eq: Option<&crate::bridge::DeviceEqView>,
    insert_available: bool,
    insert_reason: &str,
) {
    let params = crate::bridge::device_params_for_rows(devices);
    set_str_if_changed(ui.get_device_track_label(), label, |v| {
        ui.set_device_track_label(v)
    });
    write_str_col_if_changed(
        ui.get_device_names(),
        devices,
        |row| row.name.as_str(),
        |model| ui.set_device_names(model),
    );
    write_str_col_if_changed(
        ui.get_device_ids(),
        devices,
        |row| row.device_id.as_str(),
        |model| ui.set_device_ids(model),
    );
    write_val_col_if_changed(
        ui.get_device_instrument_flags(),
        devices,
        |row| row.is_instrument,
        |model| ui.set_device_instrument_flags(model),
    );
    write_val_col_if_changed(
        ui.get_device_bypassed(),
        devices,
        |row| row.bypassed,
        |model| ui.set_device_bypassed(model),
    );
    write_str_col_if_changed(
        ui.get_device_recognised(),
        devices,
        |row| row.recognised.as_str(),
        |model| ui.set_device_recognised(model),
    );
    write_str_col_if_changed(
        ui.get_device_curve_svgs(),
        devices,
        |row| row.curve_svg.as_str(),
        |model| ui.set_device_curve_svgs(model),
    );
    write_str_col_if_changed(
        ui.get_device_live_notes(),
        devices,
        |row| row.live_note.as_str(),
        |model| ui.set_device_live_notes(model),
    );
    write_str_col_if_changed(
        ui.get_device_latencies(),
        devices,
        |row| row.latency.as_str(),
        |model| ui.set_device_latencies(model),
    );
    write_str_col_if_changed(
        ui.get_device_unrecognised(),
        devices,
        |row| row.unrecognised.as_str(),
        |model| ui.set_device_unrecognised(model),
    );
    write_slice_if_changed(ui.get_device_params(), &params, |model| {
        ui.set_device_params(model)
    });
    let extra_params = crate::bridge::device_extra_params_for_rows(devices);
    sync_device_extra_params(ui, extra_params);
    let eq_gain = eq.map_or(0.0, |eq| eq.value_db);
    set_val_if_changed(ui.get_device_eq_available(), eq.is_some(), |v| {
        ui.set_device_eq_available(v)
    });
    set_val_if_changed(ui.get_device_eq_gain_db(), eq_gain, |v| {
        ui.set_device_eq_gain_db(v)
    });
    if eq.is_some() {
        set_val_if_changed(ui.get_eq_low_gain_db(), eq_gain, |v| {
            ui.set_eq_low_gain_db(v)
        });
    }
    set_val_if_changed(
        ui.get_device_eq_min_db(),
        eq.map_or(0.0, |eq| eq.min_db),
        |v| ui.set_device_eq_min_db(v),
    );
    set_val_if_changed(
        ui.get_device_eq_max_db(),
        eq.map_or(0.0, |eq| eq.max_db),
        |v| ui.set_device_eq_max_db(v),
    );
    set_str_if_changed(
        ui.get_device_eq_device_id(),
        eq.map_or("", |eq| eq.device_id.as_str()),
        |v| ui.set_device_eq_device_id(v),
    );
    set_val_if_changed(ui.get_device_insert_available(), insert_available, |v| {
        ui.set_device_insert_available(v)
    });
    set_str_if_changed(ui.get_device_insert_reason(), insert_reason, |v| {
        ui.set_device_insert_reason(v)
    });
}

/// 重新投影展示轨设备架（提交参数/插入设备后的快速路径）。
fn refresh_display_device_rack(ui: &MainWindow, port: &UndoPort) {
    if let Some((label, devices, eq, insert_available, insert_reason)) =
        port.with_project(|project| {
            let track = display_track(ui, project);
            let (label, devices, eq) =
                crate::bridge::device_rack_projection_in(track, current_language());
            let (insert_available, insert_reason) =
                crate::bridge::device_insert_availability_on(track);
            (label, devices, eq, insert_available, insert_reason)
        })
    {
        inject_display_device_rack(
            ui,
            &label,
            &devices,
            eq.as_ref(),
            insert_available,
            &insert_reason,
        );
    } else {
        report_notice(ui, "[设备] 无法读取当前工程，设备架未刷新", true);
    }
}

/// 工程投影 → Slint 主窗口（唯一注入入口）。
/// 域级增量投影掩码（`ADR-0075` P3）：按 UI 功能域切分投影更新，避免局部编辑/滚动/波形刷新触发全量模型遍历。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionDirtyDomains(u8);

impl ProjectionDirtyDomains {
    /// 走带、BPM、调号、拍号与时间码网格域。
    pub(crate) const TRANSPORT: Self = Self(1 << 0);
    /// 轨道列表、行几何、混音台推子/声相/静音/独奏/EQ/采样器报告域。
    pub const TRACKS_MIXER: Self = Self(1 << 1);
    /// Session 场景格、段落、片段列表与资产池域。
    pub const SESSION_CLIPS: Self = Self(1 << 2);
    /// 轨级/母线器件机架、EQ 曲线、动态/侧链、乐器、发送与路由宏域。
    pub const DEVICES_ROUTING: Self = Self(1 << 3);
    /// 时间轴滚动视口、小节刻度、波形/钢琴卷帘与自动化泳道域。
    pub const TIMELINE_AUTOMATION: Self = Self(1 << 4);
    /// 全部域（全量投影）。
    pub const ALL: Self = Self(0b0001_1111);

    /// 合并两组脏域掩码。
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// 检查目标域是否需要刷新。
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

/// 全量投影入口：等价于 [`apply_view_domains`] 传入 [`ProjectionDirtyDomains::ALL`]。
pub fn apply_view(ui: &MainWindow, view: &ViewState, viewport_width: f32, scroll_x: f32) {
    apply_view_domains(
        ui,
        view,
        viewport_width,
        scroll_x,
        ProjectionDirtyDomains::ALL,
    );
}

/// ⭐ 域级增量投影（`ADR-0075` P3）：仅对 `domains` 标记为脏的 UI 域执行模型比对与更新。
pub fn apply_view_domains(
    ui: &MainWindow,
    view: &ViewState,
    viewport_width: f32,
    scroll_x: f32,
    domains: ProjectionDirtyDomains,
) {
    // T-FIX-2019795 F1/F2：滑块值域随内容跨度/窗宽刷新（适配档为 0%），
    // 工程载入、内容增删、窗宽变化后拇指与百分比仍与实际缩放一致。
    refresh_zoom_h_domain(
        ui,
        crate::bridge::fit_ticks_per_pixel_for_span(
            view.content_end_tick(),
            slint::ComponentHandle::window(ui).size().width,
        ),
    );
    if domains.contains(ProjectionDirtyDomains::TRANSPORT) {
        // T-FIX-2016749：标题口径见 `window_title_for_projection`——已有落点
        // 时取文件 stem，否则另存为/打开后下一次投影就把标题刷回工程标题。
        // T-FIX-2021084：未保存标记由 `window_title_for_projection` 之外的
        // 统一基名写入路径保留，投影只更新基名，不冲掉脏态 `*` 前缀。
        let window_title = window_title_for_projection(ui, &view.title);
        project_io::set_window_title_base(ui, &window_title);
        if !ui.get_bpm_field_editing() {
            set_str_if_changed(ui.get_bpm_display(), &view.bpm_display, |v| {
                ui.set_bpm_display(v)
            });
        }
        set_val_if_changed(
            ui.get_bpm_val(),
            i32::try_from((view.bpm_millis + 500) / 1000).unwrap_or(0),
            |v| ui.set_bpm_val(v),
        );
        let scale_label = key_signature_label(view.key_signature, current_language());
        set_str_if_changed(ui.get_scale_text(), &scale_label, |v| ui.set_scale_text(v));
        set_str_if_changed(ui.get_status_chord(), &view.status_chord, |v| {
            ui.set_status_chord(v)
        });
        set_str_if_changed(
            ui.get_scale_key_token(),
            &scale_key_token(view.key_signature),
            |v| ui.set_scale_key_token(v),
        );
        set_str_if_changed(
            ui.get_scale_next_key_token(),
            &scale_key_token(crate::startup_chooser::next_key_choice(view.key_signature)),
            |v| ui.set_scale_next_key_token(v),
        );
        set_val_if_changed(ui.get_count_in_bars(), i32::from(view.count_in_bars), |v| {
            ui.set_count_in_bars(v)
        });
        set_val_if_changed(
            ui.get_launch_quantization(),
            launch_quantization_index(view.launch_quantization),
            |v| ui.set_launch_quantization(v),
        );
        let grid = if view.has_meter_changes && view.bar_grid.is_none() {
            None
        } else {
            view.timecode_grid()
        };
        set_val_if_changed(
            ui.get_timecode_ticks_beat(),
            grid.map_or(0, |grid| i32::try_from(grid.ticks_per_beat()).unwrap_or(0)),
            |v| ui.set_timecode_ticks_beat(v),
        );
        set_val_if_changed(
            ui.get_timecode_ticks_bar(),
            grid.map_or(0, |grid| i32::try_from(grid.ticks_per_bar()).unwrap_or(0)),
            |v| ui.set_timecode_ticks_bar(v),
        );
        if view.has_meter_changes {
            let meter_map = view
                .bar_grid
                .as_ref()
                .map(|grid| slint::ModelRc::new(TransportMeterMap(std::sync::Arc::clone(grid))));
            ui.set_timecode_meter_map(meter_map.unwrap_or_default());
        } else if ui.get_timecode_meter_map().row_count() != 0 {
            ui.set_timecode_meter_map(slint::ModelRc::default());
        }
    }
    if domains.contains(ProjectionDirtyDomains::TRACKS_MIXER) {
        write_str_col_if_changed(
            ui.get_track_names(),
            &view.tracks,
            |track| track.name.as_str(),
            |model| ui.set_track_names(model),
        );
        write_strs_if_changed(ui.get_track_kinds(), &view.track_kinds(), |model| {
            ui.set_track_kinds(model)
        });
        write_str_col_if_changed(
            ui.get_track_ids(),
            &view.tracks,
            |track| track.id.as_str(),
            |model| ui.set_track_ids(model),
        );
        apply_row_geometry(ui, view);
        let pending_reveal = ui.get_pending_reveal_track_id().to_string();
        if !pending_reveal.is_empty() && reveal_arrangement_track(ui, &pending_reveal) {
            ui.set_pending_reveal_track_id("".into());
        }
        write_str_col_if_changed(
            ui.get_track_volumes(),
            &view.tracks,
            |track| track.effective_volume_display.as_str(),
            |model| ui.set_track_volumes(model),
        );
        write_strings_if_changed(ui.get_track_trim_db(), &view.track_trim_db(), |model| {
            ui.set_track_trim_db(model)
        });
        write_val_col_if_changed(
            ui.get_track_volume_fractions(),
            &view.tracks,
            |track| track.effective_volume_fraction,
            |model| ui.set_track_volume_fractions(model),
        );
        write_str_col_if_changed(
            ui.get_track_pans(),
            &view.tracks,
            |track| track.effective_pan_display.as_str(),
            |model| ui.set_track_pans(model),
        );
        write_str_col_if_changed(
            ui.get_track_automation_badges(),
            &view.tracks,
            |track| track.automation_badge.as_str(),
            |model| ui.set_track_automation_badges(model),
        );
        write_val_col_if_changed(
            ui.get_track_pan_values(),
            &view.tracks,
            |track| (track.effective_pan_millis as f32 / 1000.0).clamp(-1.0, 1.0),
            |model| ui.set_track_pan_values(model),
        );
        write_val_col_if_changed(
            ui.get_track_mutes(),
            &view.tracks,
            |track| track.mute,
            |model| ui.set_track_mutes(model),
        );
        write_val_col_if_changed(
            ui.get_track_solos(),
            &view.tracks,
            |track| track.solo,
            |model| ui.set_track_solos(model),
        );
        let next_strip_params = view_to_strip_params(view);
        if !update_model_in_place(
            &ui.get_track_strip_params(),
            &next_strip_params,
            |c, v| c == v,
            Clone::clone,
        ) {
            ui.set_track_strip_params(ModelRc::new(VecModel::from(next_strip_params)));
        }
        let next_eq_rows = view_to_eq_rows(view);
        if !update_model_in_place(
            &ui.get_track_eq_rows(),
            &next_eq_rows,
            |c, v| c == v,
            Clone::clone,
        ) {
            ui.set_track_eq_rows(ModelRc::new(VecModel::from(next_eq_rows)));
        }
        write_str_col_if_changed(
            ui.get_track_sampler_paths(),
            &view.tracks,
            |track| track.sampler_path.as_deref().unwrap_or(""),
            |model| ui.set_track_sampler_paths(model),
        );
        write_val_col_if_changed(
            ui.get_track_sampler_octave_auto(),
            &view.tracks,
            |track| track.sampler_octave_override.is_none(),
            |model| ui.set_track_sampler_octave_auto(model),
        );
        write_val_col_if_changed(
            ui.get_track_sampler_octave_values(),
            &view.tracks,
            |track| track.sampler_octave_override.unwrap_or(0),
            |model| ui.set_track_sampler_octave_values(model),
        );
        let sampler_cols = view.track_sampler_display_columns();
        write_strings_if_changed(
            ui.get_track_sampler_key_ranges(),
            &sampler_cols.key_ranges,
            |model| ui.set_track_sampler_key_ranges(model),
        );
        write_slice_if_changed(
            ui.get_track_sampler_shift_kinds(),
            &sampler_cols.shift_kinds,
            |model| ui.set_track_sampler_shift_kinds(model),
        );
        write_strings_if_changed(
            ui.get_track_sampler_shift_amounts(),
            &sampler_cols.shift_amounts,
            |model| ui.set_track_sampler_shift_amounts(model),
        );
        write_val_col_if_changed(
            ui.get_track_sfz_report_bound(),
            &view.tracks,
            |track| track.sampler_path.is_some(),
            |model| ui.set_track_sfz_report_bound(model),
        );
        write_strings_if_changed(
            ui.get_track_sfz_report_lines(),
            &sampler_cols.report_lines,
            |model| ui.set_track_sfz_report_lines(model),
        );
        write_slice_if_changed(
            ui.get_track_sfz_report_issues(),
            &sampler_cols.report_issues,
            |model| ui.set_track_sfz_report_issues(model),
        );
        // T-FIX-2016008：SFZ 报告行的“未绑定原因”与绑定/试听入口可用性。
        write_strings_if_changed(
            ui.get_track_sfz_report_unbound_reasons(),
            &view.track_sfz_report_unbound_reasons(),
            |model| ui.set_track_sfz_report_unbound_reasons(model),
        );
        write_slice_if_changed(
            ui.get_track_sfz_report_can_bind(),
            &view.track_sfz_report_can_bind(),
            |model| ui.set_track_sfz_report_can_bind(model),
        );
        write_slice_if_changed(
            ui.get_track_sfz_report_can_audition(),
            &view.track_sfz_report_can_audition(),
            |model| ui.set_track_sfz_report_can_audition(model),
        );
        write_slice_if_changed(
            ui.get_track_sfz_report_has_missing_samples(),
            &sampler_cols.report_has_missing_samples,
            |model| ui.set_track_sfz_report_has_missing_samples(model),
        );
    }
    let clip_ids_match = if domains.contains(ProjectionDirtyDomains::SESSION_CLIPS)
        || domains.contains(ProjectionDirtyDomains::TIMELINE_AUTOMATION)
    {
        timeline_block_ids_match(ui, view)
    } else {
        true
    };
    if domains.contains(ProjectionDirtyDomains::SESSION_CLIPS) {
        write_str_col_if_changed(
            ui.get_scene_names(),
            &view.scenes,
            |scene| scene.name.as_str(),
            |model| ui.set_scene_names(model),
        );
        write_colors_if_changed(ui.get_scene_colors(), &view.scene_colors(), |model| {
            ui.set_scene_colors(model)
        });
        write_str_col_if_changed(
            ui.get_scene_color_labels(),
            &view.scenes,
            |scene| scene.color_hex.as_str(),
            |model| ui.set_scene_color_labels(model),
        );
        write_str_col_if_changed(
            ui.get_session_slot_labels(),
            &view.session_slots,
            |slot| slot.label.as_str(),
            |model| ui.set_session_slot_labels(model),
        );
        write_val_col_if_changed(
            ui.get_session_slot_occupied(),
            &view.session_slots,
            |slot| slot.occupied,
            |model| ui.set_session_slot_occupied(model),
        );
        apply_current_scene(ui, view.current_scene.as_ref());
        write_str_col_if_changed(
            ui.get_section_names(),
            &view.sections,
            |section| section.name.as_str(),
            |model| ui.set_section_names(model),
        );
        write_colors_if_changed(ui.get_section_colors(), &view.section_colors(), |model| {
            ui.set_section_colors(model)
        });
        write_str_col_if_changed(
            ui.get_section_color_labels(),
            &view.sections,
            |section| section.color_hex.as_str(),
            |model| ui.set_section_color_labels(model),
        );
        // 这些平行数组只承载 id / 标签 / 哑音 / 几何快照，`.slint` 侧不读；
        // 片段 id 顺序不变时（缩放、滚动、选轨）跳过 4802 行重写，避免整片失效。
        // 选中标志不在此列：选段不改 id，必须每次按选中集刷新。
        if !clip_ids_match {
            write_str_col_if_changed(
                ui.get_clip_ulids(),
                &view.clips,
                |clip| clip.placement_id.as_str(),
                |model| ui.set_clip_ulids(model),
            );
            write_str_col_if_changed(
                ui.get_clip_labels(),
                &view.clips,
                |clip| clip.label.as_str(),
                |model| ui.set_clip_labels(model),
            );
            write_val_col_if_changed(
                ui.get_clip_mutes(),
                &view.clips,
                |clip| clip.muted,
                |model| ui.set_clip_mutes(model),
            );
            write_val_col_if_changed(
                ui.get_clip_positions(),
                &view.clips,
                |clip| clip.x,
                |model| ui.set_clip_positions(model),
            );
            write_val_col_if_changed(
                ui.get_clip_widths(),
                &view.clips,
                |clip| clip.width,
                |model| ui.set_clip_widths(model),
            );
        }
        {
            let selected_clip_model = ui.get_selected_clip_ulids();
            let selected_clip_count = selected_clip_model.row_count();
            if selected_clip_count == 0 {
                // T-FIX-2017774：长度变化走行级 insert/remove，不整份换模型。
                let cleared = vec![false; view.clips.len()];
                if !update_bool_model_in_place(&ui.get_clip_selected_flags(), &cleared) {
                    ui.set_clip_selected_flags(ModelRc::new(VecModel::from(cleared)));
                }
            } else if selected_clip_count > 16 {
                let selected_set: std::collections::HashSet<SharedString> =
                    selected_clip_model.iter().collect();
                write_val_col_if_changed(
                    ui.get_clip_selected_flags(),
                    &view.clips,
                    |clip| selected_set.contains(clip.placement_id.as_str()),
                    |model| ui.set_clip_selected_flags(model),
                );
            } else {
                let selected_clip_ids: Vec<SharedString> = selected_clip_model.iter().collect();
                write_val_col_if_changed(
                    ui.get_clip_selected_flags(),
                    &view.clips,
                    |clip| {
                        selected_clip_ids
                            .iter()
                            .any(|id| id.as_str() == clip.placement_id.as_str())
                    },
                    |model| ui.set_clip_selected_flags(model),
                );
            }
        }
        write_str_col_if_changed(
            ui.get_asset_pool_names(),
            &view.asset_pool,
            |row| row.name.as_str(),
            |model| ui.set_asset_pool_names(model),
        );
        write_str_col_if_changed(
            ui.get_asset_pool_kinds(),
            &view.asset_pool,
            |row| row.kind.as_str(),
            |model| ui.set_asset_pool_kinds(model),
        );
        write_str_col_if_changed(
            ui.get_asset_pool_details(),
            &view.asset_pool,
            |row| row.detail.as_str(),
            |model| ui.set_asset_pool_details(model),
        );
        inject_sidebar(ui, view, &ui.get_sidebar_search());
    }
    if domains.contains(ProjectionDirtyDomains::DEVICES_ROUTING) {
        set_str_if_changed(ui.get_device_track_label(), &view.device_track_label, |v| {
            ui.set_device_track_label(v)
        });
        write_str_col_if_changed(
            ui.get_device_names(),
            &view.devices,
            |row| row.name.as_str(),
            |model| ui.set_device_names(model),
        );
        write_str_col_if_changed(
            ui.get_device_ids(),
            &view.devices,
            |row| row.device_id.as_str(),
            |model| ui.set_device_ids(model),
        );
        write_val_col_if_changed(
            ui.get_device_instrument_flags(),
            &view.devices,
            |row| row.is_instrument,
            |model| ui.set_device_instrument_flags(model),
        );
        write_val_col_if_changed(
            ui.get_device_bypassed(),
            &view.devices,
            |row| row.bypassed,
            |model| ui.set_device_bypassed(model),
        );
        write_str_col_if_changed(
            ui.get_device_recognised(),
            &view.devices,
            |row| row.recognised.as_str(),
            |model| ui.set_device_recognised(model),
        );
        write_str_col_if_changed(
            ui.get_device_curve_svgs(),
            &view.devices,
            |row| row.curve_svg.as_str(),
            |model| ui.set_device_curve_svgs(model),
        );
        write_str_col_if_changed(
            ui.get_device_live_notes(),
            &view.devices,
            |row| row.live_note.as_str(),
            |model| ui.set_device_live_notes(model),
        );
        write_str_col_if_changed(
            ui.get_device_latencies(),
            &view.devices,
            |row| row.latency.as_str(),
            |model| ui.set_device_latencies(model),
        );
        write_str_col_if_changed(
            ui.get_device_unrecognised(),
            &view.devices,
            |row| row.unrecognised.as_str(),
            |model| ui.set_device_unrecognised(model),
        );
        write_slice_if_changed(ui.get_device_params(), &view.device_params(), |model| {
            ui.set_device_params(model)
        });
        let extra_rows = crate::bridge::device_extra_params_for_rows(&view.devices);
        sync_device_extra_params(ui, extra_rows);
        set_str_if_changed(
            ui.get_master_device_label(),
            &view.master_device_label,
            |v| ui.set_master_device_label(v),
        );
        write_str_col_if_changed(
            ui.get_master_device_names(),
            &view.master_devices,
            |row| row.name.as_str(),
            |model| ui.set_master_device_names(model),
        );
        write_str_col_if_changed(
            ui.get_master_device_ids(),
            &view.master_devices,
            |row| row.device_id.as_str(),
            |model| ui.set_master_device_ids(model),
        );
        write_str_col_if_changed(
            ui.get_master_device_recognised(),
            &view.master_devices,
            |row| row.recognised.as_str(),
            |model| ui.set_master_device_recognised(model),
        );
        write_str_col_if_changed(
            ui.get_master_device_unrecognised(),
            &view.master_devices,
            |row| row.unrecognised.as_str(),
            |model| ui.set_master_device_unrecognised(model),
        );
        set_val_if_changed(
            ui.get_master_device_insert_available(),
            view.master_device_insert_available,
            |v| ui.set_master_device_insert_available(v),
        );
        set_str_if_changed(
            ui.get_master_device_insert_reason(),
            &view.master_device_insert_reason,
            |v| ui.set_master_device_insert_reason(v),
        );
        write_val_col_if_changed(
            ui.get_master_device_bypassed(),
            &view.master_devices,
            |row| row.bypassed,
            |model| ui.set_master_device_bypassed(model),
        );
        set_val_if_changed(
            ui.get_master_device_eq_available(),
            view.master_device_eq_available(),
            |v| ui.set_master_device_eq_available(v),
        );
        set_val_if_changed(
            ui.get_master_device_eq_gain_db(),
            view.master_device_eq_gain_db(),
            |v| ui.set_master_device_eq_gain_db(v),
        );
        set_val_if_changed(
            ui.get_master_device_eq_min_db(),
            view.master_device_eq_min_db(),
            |v| ui.set_master_device_eq_min_db(v),
        );
        set_val_if_changed(
            ui.get_master_device_eq_max_db(),
            view.master_device_eq_max_db(),
            |v| ui.set_master_device_eq_max_db(v),
        );
        set_str_if_changed(
            ui.get_master_device_eq_reason(),
            &view.master_device_eq_reason,
            |v| ui.set_master_device_eq_reason(v),
        );
        set_str_if_changed(
            ui.get_master_device_eq_device_id(),
            &view.master_device_eq_device_id(),
            |v| ui.set_master_device_eq_device_id(v),
        );
        set_val_if_changed(
            ui.get_device_eq_available(),
            view.device_eq_available(),
            |v| ui.set_device_eq_available(v),
        );
        set_val_if_changed(ui.get_device_eq_gain_db(), view.device_eq_gain_db(), |v| {
            ui.set_device_eq_gain_db(v)
        });
        if view.device_eq_available() {
            set_val_if_changed(ui.get_eq_low_gain_db(), view.device_eq_gain_db(), |v| {
                ui.set_eq_low_gain_db(v)
            });
        }
        set_val_if_changed(ui.get_device_eq_min_db(), view.device_eq_min_db(), |v| {
            ui.set_device_eq_min_db(v)
        });
        set_val_if_changed(ui.get_device_eq_max_db(), view.device_eq_max_db(), |v| {
            ui.set_device_eq_max_db(v)
        });
        set_str_if_changed(
            ui.get_device_eq_device_id(),
            &view.device_eq_device_id(),
            |v| ui.set_device_eq_device_id(v),
        );
        apply_eq_curve(ui, view);
        apply_dynamics_and_sidechain(ui, view);
        set_val_if_changed(
            ui.get_device_insert_available(),
            view.device_insert_available,
            |v| ui.set_device_insert_available(v),
        );
        set_str_if_changed(
            ui.get_device_insert_reason(),
            &view.device_insert_reason,
            |v| ui.set_device_insert_reason(v),
        );
        set_val_if_changed(
            ui.get_clip_create_available(),
            view.clip_create_available,
            |v| ui.set_clip_create_available(v),
        );
        set_str_if_changed(ui.get_clip_create_reason(), &view.clip_create_reason, |v| {
            ui.set_clip_create_reason(v)
        });
        write_strings_if_changed(ui.get_instrument_names(), &view.instrument_names, |model| {
            ui.set_instrument_names(model)
        });
        set_str_if_changed(ui.get_instrument_label(), &view.instrument_label, |v| {
            ui.set_instrument_label(v)
        });
        set_val_if_changed(
            ui.get_instrument_install_available(),
            view.instrument_install_available,
            |v| ui.set_instrument_install_available(v),
        );
        set_str_if_changed(
            ui.get_instrument_install_reason(),
            &view.instrument_install_reason,
            |v| ui.set_instrument_install_reason(v),
        );
        set_val_if_changed(
            ui.get_sample_library_installed(),
            view.sample_library_installed,
            |v| ui.set_sample_library_installed(v),
        );
        set_str_if_changed(
            ui.get_sample_library_notice(),
            &view.sample_library_notice,
            |v| ui.set_sample_library_notice(v),
        );
        set_val_if_changed(
            ui.get_sample_library_download_visible(),
            view.sample_library_download_visible,
            |v| ui.set_sample_library_download_visible(v),
        );
        set_str_if_changed(
            ui.get_sample_library_root(),
            &view.sample_library_root,
            |v| ui.set_sample_library_root(v),
        );
        write_str_col_if_changed(
            ui.get_send_edge_ids(),
            &view.sends,
            |row| row.edge_id.as_str(),
            |model| ui.set_send_edge_ids(model),
        );
        write_str_col_if_changed(
            ui.get_send_destination_names(),
            &view.sends,
            |row| row.destination_name.as_str(),
            |model| ui.set_send_destination_names(model),
        );
        write_str_col_if_changed(
            ui.get_send_gain_labels(),
            &view.sends,
            |row| row.gain_display.as_str(),
            |model| ui.set_send_gain_labels(model),
        );
        write_val_col_if_changed(
            ui.get_send_gain_dbs(),
            &view.sends,
            |row| row.gain_db.unwrap_or(0.0),
            |model| ui.set_send_gain_dbs(model),
        );
        set_val_if_changed(ui.get_send_gain_min_db(), view.send_gain_min_db(), |v| {
            ui.set_send_gain_min_db(v)
        });
        set_val_if_changed(ui.get_send_gain_max_db(), view.send_gain_max_db(), |v| {
            ui.set_send_gain_max_db(v)
        });
        let (available, reason) = apply_send_destination(ui, view);
        set_val_if_changed(ui.get_send_create_available(), available, |v| {
            ui.set_send_create_available(v)
        });
        set_val_if_changed(
            ui.get_send_create_onestep(),
            view.send_create_onestep,
            |v| ui.set_send_create_onestep(v),
        );
        set_str_if_changed(ui.get_send_create_reason(), reason, |v| {
            ui.set_send_create_reason(v)
        });
        write_strings_if_changed(
            ui.get_routing_node_labels(),
            &view.routing_node_labels(),
            |model| ui.set_routing_node_labels(model),
        );
        write_str_col_if_changed(
            ui.get_routing_node_ids(),
            &view.routing_nodes,
            |node| node.id.as_str(),
            |model| ui.set_routing_node_ids(model),
        );
        write_strings_if_changed(
            ui.get_routing_edge_labels(),
            &view.routing_edge_labels(),
            |model| ui.set_routing_edge_labels(model),
        );
        write_str_col_if_changed(
            ui.get_routing_edge_ids(),
            &view.routing_edges,
            |edge| edge.edge_id.as_str(),
            |model| ui.set_routing_edge_ids(model),
        );
        write_str_col_if_changed(
            ui.get_routing_edge_kinds(),
            &view.routing_edges,
            |edge| edge.kind_code(),
            |model| ui.set_routing_edge_kinds(model),
        );
        write_strings_if_changed(
            ui.get_routing_destination_ids(),
            &view.routing_destination_ids,
            |model| ui.set_routing_destination_ids(model),
        );
        write_strings_if_changed(
            ui.get_routing_destination_names(),
            &view.routing_destination_names,
            |model| ui.set_routing_destination_names(model),
        );
        write_strings_if_changed(
            ui.get_routing_destination_kinds(),
            &view.routing_destination_kinds,
            |model| ui.set_routing_destination_kinds(model),
        );
        set_str_if_changed(
            ui.get_routing_source_label(),
            &view.routing_source_label,
            |v| ui.set_routing_source_label(v),
        );
        write_str_col_if_changed(
            ui.get_macro_names(),
            &view.macros,
            |row| row.name.as_str(),
            |model| ui.set_macro_names(model),
        );
        write_val_col_if_changed(
            ui.get_macro_values(),
            &view.macros,
            |row| row.value,
            |model| ui.set_macro_values(model),
        );
        write_str_col_if_changed(
            ui.get_macro_value_labels(),
            &view.macros,
            |row| row.value_display.as_str(),
            |model| ui.set_macro_value_labels(model),
        );
        write_strings_if_changed(
            ui.get_macro_mapping_summaries(),
            &view.macro_mapping_summaries(),
            |model| ui.set_macro_mapping_summaries(model),
        );
        write_str_col_if_changed(
            ui.get_mod_route_ids(),
            &view.mod_routes,
            |row| row.id.as_str(),
            |model| ui.set_mod_route_ids(model),
        );
        write_str_col_if_changed(
            ui.get_mod_route_sources(),
            &view.mod_routes,
            |row| row.source_label.as_str(),
            |model| ui.set_mod_route_sources(model),
        );
        write_str_col_if_changed(
            ui.get_mod_route_targets(),
            &view.mod_routes,
            |row| row.target_label.as_str(),
            |model| ui.set_mod_route_targets(model),
        );
        write_str_col_if_changed(
            ui.get_mod_route_depths(),
            &view.mod_routes,
            |row| row.depth_label.as_str(),
            |model| ui.set_mod_route_depths(model),
        );
        write_val_col_if_changed(
            ui.get_mod_route_enabled(),
            &view.mod_routes,
            |row| row.enabled,
            |model| ui.set_mod_route_enabled(model),
        );
        write_str_col_if_changed(
            ui.get_chord_item_ids(),
            &view.chord_rows,
            |row| row.id.as_str(),
            |model| ui.set_chord_item_ids(model),
        );
        write_str_col_if_changed(
            ui.get_chord_item_symbols(),
            &view.chord_rows,
            |row| row.symbol.as_str(),
            |model| ui.set_chord_item_symbols(model),
        );
        write_str_col_if_changed(
            ui.get_chord_item_positions(),
            &view.chord_rows,
            |row| row.position_label.as_str(),
            |model| ui.set_chord_item_positions(model),
        );
        write_str_col_if_changed(
            ui.get_chord_item_durations(),
            &view.chord_rows,
            |row| row.duration_label.as_str(),
            |model| ui.set_chord_item_durations(model),
        );
        set_str_if_changed(ui.get_routing_count_label(), &view.track_count_label, |v| {
            ui.set_routing_count_label(v)
        });
        set_val_if_changed(
            ui.get_routing_create_available(),
            view.track_create_available,
            |v| ui.set_routing_create_available(v),
        );
        set_str_if_changed(ui.get_routing_master_label(), &view.master_bus_label, |v| {
            ui.set_routing_master_label(v)
        });
        set_val_if_changed(
            ui.get_routing_delete_available(),
            view.track_delete_available,
            |v| ui.set_routing_delete_available(v),
        );
        set_str_if_changed(
            ui.get_routing_delete_reason(),
            &view.track_delete_reason,
            |v| ui.set_routing_delete_reason(v),
        );
    }
    if domains.contains(ProjectionDirtyDomains::TIMELINE_AUTOMATION) {
        // 时间线标尺 chip 与走带跳转列表同源：任何模型重投影（含 MCP 编辑）
        // 都必须把最新 marker / placement cue 标签写回 UI，不能停在旧标签。
        write_marker_list(ui, &view.markers);
        write_val_col_if_changed(
            ui.get_section_positions(),
            &view.sections,
            |section| section.x,
            |model| ui.set_section_positions(model),
        );
        write_val_col_if_changed(
            ui.get_section_widths(),
            &view.sections,
            |section| section.width,
            |model| ui.set_section_widths(model),
        );
        write_slice_if_changed(ui.get_bar_positions(), &view.bar_positions, |model| {
            ui.set_bar_positions(model)
        });
        set_val_if_changed(
            ui.get_beats_per_bar(),
            i32::from(view.time_signature_numerator),
            |v| ui.set_beats_per_bar(v),
        );
        set_str_if_changed(
            ui.get_time_signature_display(),
            &view.time_signature_display,
            |v| ui.set_time_signature_display(v),
        );
        reframe_roll_pitch_if_scope_changed(ui, view);
        let (min_pitch, max_pitch) = roll_visible_pitch_window(ui);
        set_val_if_changed(ui.get_roll_min_pitch(), i32::from(min_pitch), |v| {
            ui.set_roll_min_pitch(v)
        });
        set_val_if_changed(ui.get_roll_max_pitch(), i32::from(max_pitch), |v| {
            ui.set_roll_max_pitch(v)
        });
        apply_scroll_view(ui, view, viewport_width, scroll_x);
        let content_px =
            crate::bridge::tick_to_px(view.content_end_tick(), roll_ticks_per_pixel(ui))
                .map_or(0.0, |px| px as f32);
        set_val_if_changed(ui.get_arrangement_content_px(), content_px, |v| {
            ui.set_arrangement_content_px(v)
        });
        write_colors_if_changed(ui.get_track_colors(), &view.track_colors(), |model| {
            ui.set_track_colors(model)
        });
        write_str_col_if_changed(
            ui.get_track_color_labels(),
            &view.tracks,
            |track| track.color_hex.as_str(),
            |model| ui.set_track_color_labels(model),
        );
        write_str_col_if_changed(
            ui.get_automation_lane_target_keys(),
            &view.automation_lanes,
            |lane| lane.target_key.as_str(),
            |model| ui.set_automation_lane_target_keys(model),
        );
        write_val_col_if_changed(
            ui.get_automation_lane_track_indexes(),
            &view.automation_lanes,
            |lane| lane.track_index as i32,
            |model| ui.set_automation_lane_track_indexes(model),
        );
        {
            // Group automation lane indices by track once per projection so arrangement.slint
            // avoids O(tracks * lanes) inner loops while preserving z-order and element IDs.
            let mut by_track: Vec<Vec<i32>> = vec![Vec::new(); view.tracks.len()];
            for (lane_index, lane) in view.automation_lanes.iter().enumerate() {
                if let Some(bucket) = by_track.get_mut(lane.track_index) {
                    bucket.push(lane_index as i32);
                }
            }
            let current = ui.get_automation_lane_indices_by_track();
            let same = current.row_count() == by_track.len()
                && by_track.iter().enumerate().all(|(ti, want)| {
                    current.row_data(ti).is_some_and(|have| {
                        have.row_count() == want.len()
                            && want
                                .iter()
                                .enumerate()
                                .all(|(li, &idx)| have.row_data(li) == Some(idx))
                    })
                });
            if !same {
                let outer: Vec<ModelRc<i32>> = by_track
                    .into_iter()
                    .map(|row| ModelRc::new(VecModel::from(row)))
                    .collect();
                ui.set_automation_lane_indices_by_track(ModelRc::new(VecModel::from(outer)));
            }
        }
        let automation_lang = current_language();
        write_strings_if_changed(
            ui.get_automation_lane_labels(),
            &view.automation_lane_labels_in(automation_lang),
            |model| ui.set_automation_lane_labels(model),
        );
        write_str_col_if_changed(
            ui.get_automation_lane_axis_labels(),
            &view.automation_lanes,
            |lane| lane.axis_label.as_str(),
            |model| ui.set_automation_lane_axis_labels(model),
        );
        write_val_col_if_changed(
            ui.get_automation_lane_read_enabled(),
            &view.automation_lanes,
            |lane| lane.read_enabled,
            |model| ui.set_automation_lane_read_enabled(model),
        );
        write_strings_if_changed(
            ui.get_automation_lane_badges(),
            &view.automation_lane_badges_in(automation_lang),
            |model| ui.set_automation_lane_badges(model),
        );
        write_strings_if_changed(
            ui.get_automation_lane_write_labels(),
            &view.automation_lane_write_labels_in(automation_lang),
            |model| ui.set_automation_lane_write_labels(model),
        );
        write_strings_if_changed(
            ui.get_automation_lane_read_labels(),
            &view.automation_lane_read_labels_in(automation_lang),
            |model| ui.set_automation_lane_read_labels(model),
        );
        write_val_col_if_changed(
            ui.get_automation_lane_unapplied(),
            &view.automation_lanes,
            |lane| lane.unapplied,
            |model| ui.set_automation_lane_unapplied(model),
        );
        write_val_col_if_changed(
            ui.get_automation_lane_folded(),
            &view.automation_lanes,
            |lane| lane.folded,
            |model| ui.set_automation_lane_folded(model),
        );
    }
    if domains.contains(ProjectionDirtyDomains::TRACKS_MIXER) {
        apply_master(ui, view);
        if !ui.get_playing() || ui.get_track_meter_peaks().row_count() != view.tracks.len() {
            apply_meters(ui, &silent_snapshot(view));
            crate::meters::notify_ui_meters_reset();
        }
        let next_tracks = view_to_tracks(view);
        if !update_model_in_place(&ui.get_tracks(), &next_tracks, |c, v| c == v, Clone::clone) {
            ui.set_tracks(ModelRc::new(VecModel::from(next_tracks)));
        }
    }
    publish_status_bar(ui, view);
    if domains.contains(ProjectionDirtyDomains::SESSION_CLIPS)
        || domains.contains(ProjectionDirtyDomains::TIMELINE_AUTOMATION)
    {
        // 导航（缩放/选中/滚动）只改几何或选中态，片段 id 集不变，扁平模型
        // 只作为全量长度与选中数组的索引骨架，无需为 4802 个片段重建。
        if !clip_ids_match {
            let next_blocks = view_to_timeline_blocks(view);
            if !update_model_in_place(
                &ui.get_timeline_blocks(),
                &next_blocks,
                timeline_block_equal,
                Clone::clone,
            ) {
                ui.set_timeline_blocks(ModelRc::new(VecModel::from(next_blocks)));
            }
        }
        publish_timeline_blocks_window(ui, view, viewport_width, scroll_x);
        refresh_timeline_block_selected(ui);
    }
}

/// 鼓机目标说明的唯一文案表（按当前 UI 语言取词）。
///
/// ⭐ T-FIX-2016600（裁决 3718 OBS-1）：`drum_gen_ops` 实际新建**两条**轨 ——
/// `{preset} Drums`（MIDI 鼓轨）+ `{preset} Drum Bus`（`TrackKind::AuxReturn`，
/// 承载总线效果，见 `bridge.rs` 的 `format!("{} Drum Bus", preset.name)`）。
/// 目标行必须把两条轨都说出来，九语逐条对齐，不得只报鼓轨。
fn drum_gen_target_text(preset_name: &str, start_bar: u32) -> String {
    use crate::cli::Language;
    match current_language() {
        Language::ZhCn => format!(
            "目标：新建鼓轨「{preset_name} Drums」，并新建一条「{preset_name} Drum Bus」辅助返回轨承载总线效果 · 第 {start_bar} 小节起 · 保留工程 BPM"
        ),
        Language::EnUs => format!(
            "Target: new drum track “{preset_name} Drums”, plus an auxiliary return “{preset_name} Drum Bus” carrying the bus effects · from bar {start_bar} · keep project BPM"
        ),
        Language::FrFr => format!(
            "Cible : nouvelle piste de batterie « {preset_name} Drums », plus un retour auxiliaire « {preset_name} Drum Bus » portant les effets de bus · à partir de la mesure {start_bar} · conserver le BPM du projet"
        ),
        Language::EsEs => format!(
            "Destino: nueva pista de batería «{preset_name} Drums», más un retorno auxiliar «{preset_name} Drum Bus» con los efectos de bus · desde el compás {start_bar} · conservar el BPM del proyecto"
        ),
        Language::PtBr => format!(
            "Destino: nova pista de bateria «{preset_name} Drums», mais um retorno auxiliar «{preset_name} Drum Bus» com os efeitos de bus · a partir do compasso {start_bar} · manter o BPM do projeto"
        ),
        Language::JaJp => format!(
            "ターゲット：ドラムトラック「{preset_name} Drums」を新規作成し、バス効果を載せる「{preset_name} Drum Bus」AUXリターンも新規作成 · 第{start_bar}小節から · プロジェクトBPMを維持"
        ),
        Language::KoKr => format!(
            "대상: 드럼 트랙 “{preset_name} Drums” 새로 만들기, 버스 효과를 담는 “{preset_name} Drum Bus” 보조 리턴도 새로 만들기 · {start_bar}마디부터 · 프로젝트 BPM 유지"
        ),
        Language::RuRu => format!(
            "Цель: создать дорожку ударных «{preset_name} Drums» и вспомогательный возврат «{preset_name} Drum Bus» с эффектами шины · с такта {start_bar} · сохранить BPM проекта"
        ),
        Language::DeDe => format!(
            "Ziel: neue Drum-Spur „{preset_name} Drums“ anlegen, dazu einen Aux-Return „{preset_name} Drum Bus“ für die Bus-Effekte · ab Takt {start_bar} · Projekt-BPM beibehalten"
        ),
    }
}

/// 鼓机落点从第 1 小节开始（`drum_gen_ops` 的 `AddClipPlacement` 固定 tick 0）。
const DRUM_GEN_START_BAR: u32 = 1;

/// ⭐ 任务单 `#283`：**当前场景**的唯一写者（Session View 的高亮 + 无障碍选中态）。
pub fn apply_current_scene(ui: &MainWindow, current: Option<&CurrentScene>) {
    set_val_if_changed(
        ui.get_current_scene_index(),
        current.map_or(-1, CurrentScene::ui_index),
        |v| ui.set_current_scene_index(v),
    );
    let name = current.map_or("", |scene| scene.name.as_str());
    set_str_if_changed(ui.get_current_scene_name(), name, |v| {
        ui.set_current_scene_name(v)
    });
    if current.is_none() {
        set_str_if_changed(ui.get_scene_launch_status(), "", |v| {
            ui.set_scene_launch_status(v)
        });
    }
}

fn apply_send_destination<'a>(ui: &MainWindow, view: &'a ViewState) -> (bool, &'a str) {
    if ui.get_send_aux_project_id().as_str() != view.project_id {
        ui.set_send_aux_project_id(view.project_id.as_str().into());
        ui.set_send_aux_selected_id(SharedString::default());
    }
    write_strings_if_changed(ui.get_send_aux_ids(), &view.send_aux_ids, |model| {
        ui.set_send_aux_ids(model);
    });
    write_strings_if_changed(ui.get_send_aux_names(), &view.send_aux_names, |model| {
        ui.set_send_aux_names(model);
    });

    let mut selected = ui.get_send_aux_selected_id();
    if selected.is_empty() {
        let auto = crate::bridge::preferred_send_aux_destination(
            &view.send_aux_ids,
            &view.send_aux_reasons,
            selected.as_str(),
        );
        if !auto.is_empty() {
            selected = auto.into();
            ui.set_send_aux_selected_id(selected.clone());
        }
    }
    let index = if selected.is_empty() {
        None
    } else {
        view.send_aux_ids
            .iter()
            .position(|id| id == selected.as_str())
    };
    let (index, available, reason) = match index {
        Some(index) => {
            let reason = view.send_aux_reasons[index];
            (index as i32, reason.is_empty(), reason)
        }
        None if selected.is_empty() && view.send_aux_ids.is_empty() => (
            0,
            view.send_create_available,
            view.send_create_reason.as_str(),
        ),
        None if selected.is_empty() => (-1, false, ""),
        None => (-1, false, crate::bridge::SEND_CREATE_INVALID_AUX_REASON),
    };
    ui.set_send_aux_index(index);
    (available, reason)
}

/// ⭐ G-E1 / G-E2：EQ 频响曲线及读数文本的注入 helper（不计入 `apply_view` 内部的 `ui.set_*` 预算行数）。
pub(crate) fn apply_eq_curve(ui: &MainWindow, view: &ViewState) {
    set_str_if_changed(ui.get_eq_curve_svg(), view.eq_curve_svg(), |v| {
        ui.set_eq_curve_svg(v)
    });
    set_str_if_changed(ui.get_eq_curve_fill_svg(), view.eq_curve_fill_svg(), |v| {
        ui.set_eq_curve_fill_svg(v)
    });
    let info = view.eq_curve_info_in(current_language());
    set_str_if_changed(ui.get_eq_curve_info(), &info, |v| ui.set_eq_curve_info(v));
}

/// ⭐ G-S1 / G-D4 / G-D5 / G-D6：动态与侧链控制扩展的注入 helper（不计入 `apply_view` 内部的 `ui.set_*` 预算行数）。
pub(crate) fn apply_dynamics_and_sidechain(ui: &MainWindow, view: &ViewState) {
    let sidechain_label = view.sidechain_key_label_in(current_language());
    set_str_if_changed(ui.get_sidechain_key_label(), &sidechain_label, |v| {
        ui.set_sidechain_key_label(v)
    });
    set_val_if_changed(
        ui.get_sidechain_available(),
        view.sidechain_available(),
        |v| ui.set_sidechain_available(v),
    );
    set_str_if_changed(ui.get_compressor_info(), view.compressor_info(), |v| {
        ui.set_compressor_info(v)
    });
    set_str_if_changed(ui.get_comp_curve_svg(), view.compressor_curve_svg(), |v| {
        ui.set_comp_curve_svg(v)
    });
    set_val_if_changed(
        ui.get_compressor_available(),
        view.compressor_available(),
        |v| ui.set_compressor_available(v),
    );
    set_str_if_changed(ui.get_limiter_info(), view.limiter_info(), |v| {
        ui.set_limiter_info(v)
    });
    set_val_if_changed(ui.get_limiter_available(), view.limiter_available(), |v| {
        ui.set_limiter_available(v)
    });
    set_str_if_changed(ui.get_shaper_info(), view.shaper_info(), |v| {
        ui.set_shaper_info(v)
    });
    set_val_if_changed(ui.get_shaper_available(), view.shaper_available(), |v| {
        ui.set_shaper_available(v)
    });
}

// ============================================================================
// 子模块拆分（T2-2：保持 crate::host::* 全部公共与 crate 级接口 100% 兼容）
// ============================================================================

mod scroll_window;
use scroll_window::{HScrollDragCoalescer, visible_bar_multiple_window};
mod tracks_mixer;
pub use tracks_mixer::AudioDeviceChoices;
pub use tracks_mixer::AudioEnumeration;
pub use tracks_mixer::DeviceDirection;
pub use tracks_mixer::DraftTick;
pub use tracks_mixer::FADER_A11Y_STEP_DB;
pub use tracks_mixer::InstrumentProbeState;
pub use tracks_mixer::MIXER_FADER_FINE_DB_PER_PX;
pub use tracks_mixer::MIXER_FADER_TRAVEL_PX;
pub use tracks_mixer::MIXER_PAN_TRAVEL_PX;
pub use tracks_mixer::MixerSwitch;
pub use tracks_mixer::TRIM_MAX_DB;
pub use tracks_mixer::TRIM_MIN_DB;
pub use tracks_mixer::TrackHeightBound;
pub use tracks_mixer::apply_pending_instrument_probe;
pub use tracks_mixer::apply_row_geometry;
pub use tracks_mixer::apply_stored_buffer_size;
pub use tracks_mixer::apply_stored_sample_rate;
pub use tracks_mixer::audio_buffer_size_labels;
pub use tracks_mixer::audio_device_choices;
pub use tracks_mixer::audio_device_status_line;
pub use tracks_mixer::audio_output_index_for_device;
pub use tracks_mixer::audio_panel_enumeration_notice;
pub use tracks_mixer::audio_sample_rate_index;
pub use tracks_mixer::audio_sample_rate_labels;
pub use tracks_mixer::audio_sample_rate_labels_in;
pub use tracks_mixer::audio_sample_rate_notice;
pub use tracks_mixer::audio_sample_rate_notice_in;
pub use tracks_mixer::audio_sample_rate_text;
pub use tracks_mixer::audio_sample_rate_unsupported_text;
pub use tracks_mixer::audio_sample_rate_unsupported_text_in;
pub use tracks_mixer::autosave_draft_tick;
pub use tracks_mixer::backend_errors_growth_notice;
pub use tracks_mixer::backend_errors_growth_notice_in;
pub use tracks_mixer::backend_errors_status_segment;
pub use tracks_mixer::backend_errors_status_segment_in;
pub use tracks_mixer::backend_errors_unacknowledged;
pub use tracks_mixer::cancel_automation_point_drag;
pub use tracks_mixer::cancel_track_reorder;
pub use tracks_mixer::degraded_device_notice;
pub use tracks_mixer::device_watch_user_notice;
pub use tracks_mixer::disclose_track_height_bound;
pub use tracks_mixer::dragged_fader_db;
pub use tracks_mixer::dragged_fader_db_fine;
pub use tracks_mixer::dragged_fader_fraction;
pub use tracks_mixer::dragged_pan;
pub use tracks_mixer::dragged_track_base_px;
pub use tracks_mixer::end_track_height_drag;
pub use tracks_mixer::fader_db_from_fraction;
pub use tracks_mixer::fader_db_from_set_value;
pub use tracks_mixer::fader_db_from_text;
pub use tracks_mixer::input_monitor_probe_open_count;
pub use tracks_mixer::input_monitor_runtime_enabled;
pub use tracks_mixer::input_monitor_view_text;
pub use tracks_mixer::input_monitor_view_text_in;
pub use tracks_mixer::input_test_auto_retry_due;
pub use tracks_mixer::migrated_device_key;
pub use tracks_mixer::next_octave_override;
pub use tracks_mixer::pan_from_set_value;
pub use tracks_mixer::poll_autosave_events;
pub use tracks_mixer::project_with_view_state;
pub use tracks_mixer::pump_waveform_analysis;
pub use tracks_mixer::pump_waveform_analysis_budgeted;
pub use tracks_mixer::refresh_input_monitor_view;
pub use tracks_mixer::refresh_view_after_project_change;
pub use tracks_mixer::reproject_now;
pub use tracks_mixer::retarget_autosave_target;
pub use tracks_mixer::roll_ticks_per_pixel;
pub use tracks_mixer::set_input_monitor_port;
pub use tracks_mixer::set_roll_ticks_per_pixel;
pub use tracks_mixer::set_track_height_override;
pub use tracks_mixer::set_track_height_percent;
pub use tracks_mixer::stepped_fader_db;
pub use tracks_mixer::sync_audio_buffer_readout;
pub use tracks_mixer::toggle_input_monitor;
pub use tracks_mixer::track_height_drag_bound;
pub use tracks_mixer::track_height_layout;
pub use tracks_mixer::trim_db_from_text;
pub use tracks_mixer::wait_for_pending_instrument_probe;
pub use tracks_mixer::wire_arrangement_hscroll;
pub use tracks_mixer::wire_arrangement_scroll_y;
pub use tracks_mixer::wire_arrangement_wheel;
pub use tracks_mixer::wire_audio_settings;
pub use tracks_mixer::wire_automation_lane_add_point;
pub use tracks_mixer::wire_automation_lane_click;
pub use tracks_mixer::wire_automation_lane_cycle_curve;
pub use tracks_mixer::wire_automation_lane_cycle_write_mode;
pub use tracks_mixer::wire_automation_lane_delete;
pub use tracks_mixer::wire_automation_lane_drag;
pub use tracks_mixer::wire_automation_lane_toggle_fold;
pub use tracks_mixer::wire_automation_lane_toggle_read;
pub use tracks_mixer::wire_autosave_and_recovery;
pub use tracks_mixer::wire_autosave_and_recovery_with_runtime;
pub use tracks_mixer::wire_clip_gain_apply;
pub use tracks_mixer::wire_clip_launch;
pub use tracks_mixer::wire_clip_rename;
pub use tracks_mixer::wire_export_wav_browse;
pub use tracks_mixer::wire_input_monitor;
pub use tracks_mixer::wire_mixer_edit;
pub use tracks_mixer::wire_mixer_sampler_browse;
pub use tracks_mixer::wire_plugin_jsfx_browse;
pub use tracks_mixer::wire_scene_launch;
pub use tracks_mixer::wire_track_arm;
pub use tracks_mixer::wire_track_folders;
pub use tracks_mixer::wire_track_height_drag;
pub use tracks_mixer::wire_track_rename;
pub use tracks_mixer::wire_track_reorder;
pub use tracks_mixer::wire_track_select;
pub use tracks_mixer::wire_zoom_controls;
#[allow(unused_imports)]
use tracks_mixer::*;
mod devices_transport;
mod waveform_editor;
pub use devices_transport::ArrangementFollow;
pub use devices_transport::CountInPrior;
pub use devices_transport::DefaultProposal;
pub use devices_transport::DrawerIntent;
pub use devices_transport::EngineCountInPort;
pub use devices_transport::EnginePublishOutcome;
pub use devices_transport::HEAD_DOUBLE_TAP_WINDOW;
pub use devices_transport::HeadCommand;
pub use devices_transport::MeterNotice;
pub use devices_transport::MeterPump;
pub use devices_transport::ProductionLoop;
pub use devices_transport::ProductionTick;
pub use devices_transport::RecordWiring;
pub use devices_transport::TimeSignatureCommitError;
pub use devices_transport::UiRecordOutcome;
pub use devices_transport::action_needs_engine;
pub use devices_transport::apply_clip_selection;
pub use devices_transport::apply_clip_selection_with_region;
pub use devices_transport::apply_engine_error;
pub use devices_transport::apply_meters;
pub use devices_transport::apply_proposal_drawer;
pub use devices_transport::apply_transport;
pub use devices_transport::clip_marquee_hits;
pub use devices_transport::current_loop_plan;
pub use devices_transport::default_project_file_name;
pub use devices_transport::default_proposal_for;
pub use devices_transport::finish_recording_before_exit;
pub use devices_transport::follow_scroll;
pub use devices_transport::follow_scroll_centered;
pub use devices_transport::forget_saved_project;
pub use devices_transport::head_command;
pub use devices_transport::head_command_at_end;
pub use devices_transport::input_monitor_status_text;
pub use devices_transport::is_meter_notice;
pub use devices_transport::loop_range_is_valid;
pub use devices_transport::meter_pause_notice;
pub use devices_transport::meter_pause_notice_text;
pub use devices_transport::parse_time_signature_text;
pub use devices_transport::playback_end_reached;
pub use devices_transport::pump_meters;
pub use devices_transport::record_count_in;
pub use devices_transport::record_count_in_ticks;
pub use devices_transport::recording_in_progress;
pub use devices_transport::refresh_timeline_block_selected;
pub use devices_transport::remember_saved_project;
pub use devices_transport::resolve_record_gate;
pub use devices_transport::restore_startup_playhead;
pub use devices_transport::ruler_bar_tick;
pub use devices_transport::ruler_seek_tick;
pub use devices_transport::ruler_seek_tick_from_text;
pub use devices_transport::ruler_seek_tick_on_grid;
pub use devices_transport::ruler_seek_tick_with_scroll;
pub use devices_transport::ruler_span_ticks;
pub use devices_transport::ruler_step_tick;
pub use devices_transport::saved_project_snapshot;
pub use devices_transport::startup_device_open_failure_text;
pub use devices_transport::startup_device_open_kind_text;
pub use devices_transport::time_signature_commit_ops_for;
pub use devices_transport::timecode_commit_tick_from_text;
pub use devices_transport::wire_audition_toggle;
pub use devices_transport::wire_bpm_commit;
pub use devices_transport::wire_clip_create;
pub use devices_transport::wire_clip_scope;
pub use devices_transport::wire_device_rack;
pub use devices_transport::wire_input;
pub use devices_transport::wire_keys;
pub use devices_transport::wire_macro_panel;
pub use devices_transport::wire_marker_actions;
pub use devices_transport::wire_proposal_drawer;
pub use devices_transport::wire_record;
pub use devices_transport::wire_record_at;
pub use devices_transport::wire_routing_graph;
pub use devices_transport::wire_ruler_seek;
pub use devices_transport::wire_section_seek;
pub use devices_transport::wire_send_strip;
pub use devices_transport::wire_sidebar_contents;
pub use devices_transport::wire_time_signature_commit;
pub use devices_transport::wire_timecode_commit;
pub use devices_transport::wire_track_strip;
pub use devices_transport::wire_transport;
pub use devices_transport::wire_transport_with_record;
pub use devices_transport::wire_view_callbacks;
#[allow(unused_imports)]
use devices_transport::*;
mod project_io;
pub use project_io::DropImportKind;
pub use project_io::ModulePaths;
pub use project_io::NO_ACTIVE_PROJECT_CODE;
pub use project_io::NewProjectError;
pub use project_io::NewProjectTarget;
pub use project_io::OpenArchiveFacts;
pub use project_io::OpenProjectAfter;
pub use project_io::OpenProjectLoadOutcome;
pub use project_io::OpenProjectLoadProgress;
pub use project_io::OpenProjectLoadState;
pub use project_io::PLUGIN_LOAD_TIMEOUT;
pub use project_io::PluginLoadOutcome;
pub use project_io::PluginLoadState;
pub use project_io::PortOpenProject;
pub use project_io::StartupOpenLoad;
pub use project_io::announce_offline_only_plugins;
pub use project_io::announce_save_in_progress;
pub use project_io::apply_opened_project_save_status;
pub use project_io::apply_pending_open_project;
pub use project_io::apply_pending_plugin_load;
pub use project_io::apply_save_outcome;
pub use project_io::arm_unsaved_guard;
pub use project_io::audio_clip_skip_notice;
pub use project_io::autosave_archive;
pub use project_io::cancel_active_audio_import;
pub use project_io::close_startup_chooser;
pub use project_io::create_new_project_file;
pub use project_io::default_export_wav_file_name;
#[cfg(any(test, feature = "test-support"))]
pub use project_io::demo_cover_decode_count_for_test;
pub use project_io::demo_download_in_progress_status;
pub use project_io::drop_import_kind;
pub use project_io::drop_import_path;
pub use project_io::ensure_default_parent_dir;
pub use project_io::export_format_requires_bw64;
pub use project_io::export_in_progress_message;
pub use project_io::export_progress_elapsed_message;
pub use project_io::export_progress_start_message;
pub use project_io::export_wav_default_target;
pub use project_io::export_wav_default_target_for_current;
pub use project_io::import_audio_path;
pub use project_io::import_audio_paths_queued;
pub use project_io::install_drop_open_runtime;
pub use project_io::install_drop_open_state;
pub use project_io::live_note_target_of;
pub use project_io::live_track_of;
pub use project_io::midi_export_in_progress_message;
pub use project_io::midi_export_progress_receipt;
pub use project_io::midi_progress_start_message;
pub use project_io::new_project_archive;
pub use project_io::new_project_archive_with_clock;
pub use project_io::new_project_target;
pub use project_io::open_dropped_project;
pub use project_io::open_forwarded_project;
pub use project_io::open_startup_chooser;
pub use project_io::overwrite_new_project_file;
#[cfg(any(test, feature = "test-support"))]
pub use project_io::poll_startup_demo_scan_for_test;
#[cfg(any(test, feature = "test-support"))]
pub use project_io::poll_startup_template_scan_for_test;
pub use project_io::recovery_history_status;
pub use project_io::refresh_save_status_after_edit;
pub use project_io::refresh_save_status_from_authority;
pub use project_io::remember_startup_open_state;
pub use project_io::report_export_success;
pub use project_io::report_midi_export_progress;
pub use project_io::report_module_failure;
pub use project_io::report_notice;
pub use project_io::report_pending_settings_warnings;
pub use project_io::report_rejected;
pub use project_io::report_rejected_with_reason;
pub use project_io::report_stems_export_success;
pub use project_io::report_stems_progress;
pub use project_io::report_wav_progress;
#[cfg(any(test, feature = "test-support"))]
pub use project_io::reset_demo_cover_decode_count_for_test;
pub use project_io::save_target_after_open;
pub use project_io::seed_export_wav_path;
pub use project_io::selected_track_entity;
pub use project_io::stems_cancel_requested_message;
pub use project_io::stems_cancelled_message;
pub use project_io::stems_conflict_message;
pub use project_io::stems_export_in_progress_message;
pub use project_io::stems_failure_message;
pub use project_io::stems_mkdir_failure_message;
pub use project_io::stems_no_project_message;
pub use project_io::stems_not_in_progress_message;
pub use project_io::stems_open_dir_action_label;
pub use project_io::stems_overwrite_cancelled_message;
pub use project_io::stems_progress_preparing_label;
pub use project_io::stems_progress_text;
pub use project_io::stems_render_failure_message;
pub use project_io::stems_success_message;
pub use project_io::user_visible_path;
pub use project_io::wait_for_pending_open_project;
pub use project_io::wait_for_pending_plugin_load;
pub use project_io::wav_bit_depth_token;
pub use project_io::wav_progress_receipt;
pub use project_io::window_title_for_projection;
pub use project_io::wire_asset_pool_placement;
pub use project_io::wire_drop_import;
pub use project_io::wire_import_audio;
pub use project_io::wire_new_project;
pub use project_io::wire_open_project;
pub use project_io::wire_project_templates;
pub use project_io::wire_save;
pub use project_io::wire_save_with_engine;
pub use project_io::wire_startup_chooser;
pub use project_io::wire_startup_chooser_async;
pub use project_io::wire_startup_open_load;
#[allow(unused_imports)]
use project_io::*;
mod exports_library;
pub use exports_library::CycleSwitch;
pub use exports_library::EngineCommandContext;
pub use exports_library::LiveNoteCommit;
pub use exports_library::LiveNoteCommitReport;
pub use exports_library::MidiInCapture;
pub use exports_library::MidiInState;
#[cfg(feature = "in-process-mcp")]
pub use exports_library::PresetListHook;
pub use exports_library::SfzLoadOutcome;
pub use exports_library::SfzLoadState;
pub use exports_library::SoundCatalogHook;
pub use exports_library::SoundInstalledScanHook;
pub use exports_library::SoundInstalledScanRun;
pub use exports_library::SoundInstalledSnapshot;
pub use exports_library::StemsProgressSnapshot;
pub use exports_library::UNDO_TREE_MAX_NODES;
pub use exports_library::action_has_implementation;
#[allow(unused_imports)]
pub(crate) use exports_library::apply_action_for_criteria;
pub use exports_library::apply_branch_name;
pub use exports_library::apply_engine_command;
pub use exports_library::apply_metronome_mirror;
pub use exports_library::apply_pending_midi_in;
pub use exports_library::apply_pending_stems_progress;
pub use exports_library::apply_stems_export_outcome;
pub use exports_library::apply_undo;
pub use exports_library::arm_wav_export_cancel_for_test;
pub use exports_library::cancel_and_wait_stems_export;
pub use exports_library::cancel_and_wait_wav_export;
pub use exports_library::cancel_stems_export;
pub use exports_library::cancel_wav_export;
pub use exports_library::drain_pending_load_sfz;
pub use exports_library::horizontal_scroll_for_anchor;
pub use exports_library::live_note_commit_status;
pub use exports_library::load_sfz_in_flight;
pub(crate) use exports_library::marker_list_items_for_project;
pub use exports_library::midi_export_in_flight;
pub use exports_library::module_paths_for_project;
pub use exports_library::next_count_in_bars;
pub use exports_library::preset_scope_for_track;
pub use exports_library::reorder_insertion_index;
pub use exports_library::request_sfz_load_cancel;
pub use exports_library::reset_midi_export_in_flight_for_test;
pub use exports_library::reset_wav_export_in_flight_for_test;
pub use exports_library::row_anchor;
pub use exports_library::set_module_project_dir;
#[cfg(feature = "in-process-mcp")]
pub use exports_library::set_preset_list_hook;
pub use exports_library::sfz_load_progress;
pub use exports_library::sfz_load_state;
pub use exports_library::spawn_startup_stale_export_temp_sweep;
pub use exports_library::stems_export_in_flight;
pub use exports_library::stems_progress_snapshot;
pub use exports_library::stems_progress_tick_posts;
pub use exports_library::sync_transport_range_views;
pub use exports_library::tick_at_content_px;
pub use exports_library::track_index_at_y;
pub use exports_library::undo_refusal_feedback;
pub use exports_library::vertical_scroll_for_anchor;
pub use exports_library::vertical_zoom_target_percent;
pub use exports_library::wait_for_pending_export;
pub use exports_library::wait_for_pending_load_sfz;
pub use exports_library::wait_for_pending_midi_in;
pub use exports_library::wav_export_in_flight;
pub use exports_library::wire_beat_import;
pub use exports_library::wire_drum_gen_dialog;
pub use exports_library::wire_humanize_dialog;
pub use exports_library::wire_module_actions;
pub use exports_library::wire_module_actions_for_project;
pub use exports_library::wire_module_actions_for_project_shared;
pub use exports_library::wire_module_actions_with;
pub use exports_library::wire_module_actions_with_capture;
pub use exports_library::wire_module_actions_with_shared;
#[cfg(not(feature = "in-process-mcp"))]
pub use exports_library::wire_preset_library;
#[cfg(feature = "in-process-mcp")]
pub use exports_library::wire_preset_library;
pub use exports_library::wire_project_info;
pub use exports_library::wire_rename_project;
pub use exports_library::wire_sound_library_dialog;
pub use exports_library::wire_sound_library_dialog_with;
pub use exports_library::wire_sound_library_dialog_with_installed_scan;
pub use exports_library::wire_vst3_catalog;
pub(crate) use exports_library::write_marker_list;
pub use exports_library::zoom_fit_track_height_percent;
pub use exports_library::zoom_h_fraction;
pub use exports_library::zoom_h_ticks_per_pixel;
pub use exports_library::zoom_scroll_anchored_at_playhead;
pub use exports_library::zoom_v_fraction;
pub use exports_library::zoom_v_percent;
#[allow(unused_imports)]
use exports_library::*;
pub use exports_library::{ZoomReproject, zoom_reproject_schedule};
mod roll_editing;
pub use roll_editing::CLIP_FADE_STEP_TICKS;
pub use roll_editing::ClipEditRefusal;
pub use roll_editing::ClipFadeContainmentNotice;
pub use roll_editing::ClipFadeMenu;
pub use roll_editing::ClipFadeSide;
pub use roll_editing::ClipLoopEdit;
pub use roll_editing::ClipTrimEdge;
pub use roll_editing::ClipboardPasteError;
pub use roll_editing::ClipboardVerb;
pub use roll_editing::McpStatusView;
pub use roll_editing::NoteClipboardVerb;
pub use roll_editing::NotePasteFailure;
pub use roll_editing::PENCIL_EXISTING_NOTE_SELECTED_STATUS;
pub use roll_editing::PENCIL_NO_CLIP_ON_DISPLAYED_TRACK_REASON;
pub use roll_editing::PENCIL_NO_DISPLAYED_TRACK_REASON;
pub use roll_editing::PENCIL_NO_PLAN_REASON;
pub use roll_editing::PENCIL_NO_PROJECTION_REASON;
pub use roll_editing::PENCIL_NOTE_ALREADY_EXISTS_REASON;
pub use roll_editing::PENCIL_TOOL_DIGIT;
pub use roll_editing::PITCH_NAMES;
pub use roll_editing::PasteRoute;
pub use roll_editing::PencilRefusal;
pub use roll_editing::ROLL_GRID_NOTE_COUNT;
pub use roll_editing::ROLL_SNAP_GRID_TICKS;
pub use roll_editing::RollGridMode;
pub use roll_editing::STATUS_DEVICE_SILENT;
pub use roll_editing::STATUS_SELECTION_EMPTY;
pub use roll_editing::STATUS_SELECTION_EMPTY_EN;
pub use roll_editing::apply_debug_output;
pub use roll_editing::apply_github_proxy;
pub use roll_editing::apply_language;
pub use roll_editing::apply_language_and_save;
pub use roll_editing::apply_platform_labels;
pub use roll_editing::apply_roll_grid_selection;
pub use roll_editing::apply_texture;
pub use roll_editing::apply_theme;
pub use roll_editing::apply_theme_and_save;
pub use roll_editing::apply_window_layout;
pub use roll_editing::arr_snap_ticks_from_ui;
pub use roll_editing::automation_clipboard_has_content;
pub use roll_editing::build_main_window;
pub use roll_editing::build_main_window_with_console_tab;
pub use roll_editing::bundled_source_language_is_noop;
pub use roll_editing::cancel_clip_drag;
pub use roll_editing::cancel_clip_fade_drag;
pub use roll_editing::cancel_clip_trim;
pub use roll_editing::cancel_note_drag;
pub use roll_editing::cancel_velocity_drag;
pub use roll_editing::clear_micro_timing_ops_for;
pub use roll_editing::clip_delete_ops_for;
pub use roll_editing::clip_delete_ops_for_many;
pub use roll_editing::clip_drag_preview_dx_px;
pub use roll_editing::clip_drag_target_tick;
pub use roll_editing::clip_drag_target_tick_with_grid;
pub use roll_editing::clip_duration_ops_for;
pub use roll_editing::clip_duration_ops_for_many;
pub use roll_editing::clip_extension_ops_for_notes;
pub use roll_editing::clip_fade_containment_notices;
pub use roll_editing::clip_fade_menu_targets;
pub use roll_editing::clip_fade_ops_for;
pub use roll_editing::clip_fade_ops_for_many;
pub use roll_editing::clip_fade_ticks_for_drag;
pub use roll_editing::clip_loop_ops_for_many;
pub use roll_editing::clip_move_ops_for_many;
pub use roll_editing::clip_ms_nudge_ops_for;
pub use roll_editing::clip_ms_nudge_ops_for_many;
pub use roll_editing::clip_mute_ops_for;
pub use roll_editing::clip_mute_ops_for_many;
pub use roll_editing::clip_split_ops_for;
pub use roll_editing::clip_split_ops_for_many;
pub use roll_editing::clip_trim_ops_for;
pub use roll_editing::clip_trim_target_duration;
pub use roll_editing::clip_trim_target_duration_with_grid;
pub use roll_editing::clip_trim_to_playhead_ops_for;
pub use roll_editing::clipboard_copy_automation;
pub use roll_editing::clipboard_copy_from_context;
pub use roll_editing::clipboard_copy_notes;
pub use roll_editing::clipboard_copy_selected;
pub use roll_editing::clipboard_cut;
pub use roll_editing::clipboard_cut_automation_from_port;
pub use roll_editing::clipboard_cut_from_context;
pub use roll_editing::clipboard_cut_notes;
pub use roll_editing::clipboard_paste;
pub use roll_editing::clipboard_paste_automation;
pub use roll_editing::clipboard_paste_automation_from_port;
pub use roll_editing::clipboard_paste_display_tracks;
pub use roll_editing::clipboard_paste_from_context;
pub use roll_editing::clipboard_paste_kind_mismatch;
pub use roll_editing::clipboard_paste_kind_mismatch_reason;
pub use roll_editing::clipboard_paste_missing_audio_asset;
pub use roll_editing::clipboard_paste_notes;
pub use roll_editing::clipboard_paste_ops_for_entries;
pub use roll_editing::clipboard_paste_ops_for_entry;
pub use roll_editing::clipboard_paste_rescale_offset_samples;
pub use roll_editing::clipboard_paste_sample_rate_disclosure;
pub use roll_editing::current_language;
pub use roll_editing::debug_tools_flag;
pub use roll_editing::delete_ops_for;
pub use roll_editing::duplicate_clip_placement_ops_for;
pub use roll_editing::duplicate_ops_for;
pub use roll_editing::ensure_stems_output_dir;
pub use roll_editing::fit_window_to_work_area;
pub use roll_editing::humanize_clip_ops_for;
pub use roll_editing::language_reselect_needed;
pub use roll_editing::merge_clip_ops_for;
pub use roll_editing::midi_entry_feedback;
pub use roll_editing::mixer_nudge_delta_for;
pub use roll_editing::mixer_nudge_ops_for;
pub use roll_editing::move_note_op_for;
pub use roll_editing::note_bounds_extension_op_for;
pub use roll_editing::note_clipboard_has_content;
pub use roll_editing::note_clipboard_notes_for;
pub use roll_editing::note_cut_payload_for;
pub use roll_editing::note_drag_move_ops_for;
pub use roll_editing::note_drag_resize_ops_for;
pub use roll_editing::note_move_delta_for;
pub use roll_editing::note_paste_failure_reason;
pub use roll_editing::note_paste_failure_text;
pub use roll_editing::note_paste_locate_tick;
pub use roll_editing::note_paste_ops_for;
pub use roll_editing::note_tail_hit;
pub use roll_editing::now_ms;
pub use roll_editing::nudge_delta_for;
pub use roll_editing::nudge_delta_for_with_grid;
pub use roll_editing::nudge_ops_for;
pub use roll_editing::paste_route;
pub use roll_editing::pencil_attempt_for;
pub use roll_editing::pencil_attempt_for_selected;
pub use roll_editing::pencil_attempt_for_selected_with_base;
pub use roll_editing::pencil_op_for;
pub use roll_editing::prepare_startup_language;
pub use roll_editing::publish_mcp_activity;
pub use roll_editing::publish_mcp_status;
pub use roll_editing::quantize_clip_ops_for;
pub use roll_editing::quantize_clip_ops_for_with_swing;
pub use roll_editing::quantize_tick_with_swing;
pub use roll_editing::report_clipboard;
pub use roll_editing::report_note_clipboard;
pub use roll_editing::report_note_paste_failure;
pub use roll_editing::report_roll_edit_rejected;
pub use roll_editing::reset_window_layout;
pub use roll_editing::resize_duration_delta_for;
pub use roll_editing::resize_duration_delta_for_with_grid;
pub use roll_editing::resize_duration_ops_for;
pub use roll_editing::roll_grid_base_ticks;
pub use roll_editing::roll_grid_first_tick;
pub use roll_editing::roll_grid_step_ticks;
pub use roll_editing::roll_grid_ticks_for;
pub use roll_editing::roll_grid_ticks_from_ui;
pub use roll_editing::roll_marquee_hits;
pub use roll_editing::roll_note_drag_bounds_message;
pub use roll_editing::roll_note_drag_identity_message;
pub use roll_editing::roll_nudge_rejected_message;
pub use roll_editing::roll_snap_ticks_for;
pub use roll_editing::roll_snap_ticks_from_ui;
pub use roll_editing::save_window_layout;
pub use roll_editing::set_current_language;
pub use roll_editing::snapshot_window_layout;
pub use roll_editing::split_ops_for;
pub use roll_editing::stems_output_dir;
pub use roll_editing::stems_project_path;
pub use roll_editing::sync_selected_track_has_automation;
pub use roll_editing::toggle_track_polarity_ops_for;
pub use roll_editing::toggle_track_switch_ops_for;
pub use roll_editing::velocity_drag_ops_for;
pub use roll_editing::velocity_op_for;
pub use roll_editing::velocity_restore_default_ops_for;
pub use roll_editing::wire_clip_audio_transform;
pub use roll_editing::wire_clip_drag;
pub use roll_editing::wire_clip_fade;
pub use roll_editing::wire_clip_loop;
pub use roll_editing::wire_roll_edit;
pub use roll_editing::wire_roll_grid;
pub use roll_editing::wire_tool_select;
pub use roll_editing::wire_undo;
#[allow(unused_imports)]
use roll_editing::*;
mod audio_tools;
pub use audio_tools::{
    denoise_stereo_pcm, encode_pcm_to_wav_bytes, plan_generated_audio_clip_ops,
    plan_generated_stem_ops, plan_silence_clip_ops,
};
mod optional_components;
pub use optional_components::{
    refresh_optional_components_language, wire_optional_components,
    wire_optional_components_with_registry, wire_optional_components_with_root,
};
mod aether_help;
#[cfg(debug_assertions)]
pub use aether_help::AraBindCallbackProbe;
pub use aether_help::commit_device_param;
pub use aether_help::publish_missing_sounds_for_project;
pub use aether_help::rescue_after_pack_installed;
pub use aether_help::reset_plugin_panel_for_project_switch;
pub use aether_help::rewire_aether_actions_after_project_switch;
pub use aether_help::seed_plugin_panel_rows;
pub use aether_help::should_auto_open_missing_sounds;
pub use aether_help::spawn_missing_sounds_for_project;
pub use aether_help::spawn_missing_sounds_for_specs;
pub use aether_help::sync_aether_display;
pub use aether_help::wire_aether_actions;
pub use aether_help::wire_aether_callbacks;
pub use aether_help::wire_clip_fade_handle;
pub use aether_help::wire_edit_surfaces;
pub use aether_help::wire_help_system;
pub use aether_help::wire_meter_over_clear;
pub use aether_help::wire_missing_sounds_dialog;
pub use aether_help::wire_plugin_panel;
pub use aether_help::wire_quit_guard;
pub use aether_help::wire_trigger_shortcut;
pub use aether_help::wire_ui_only_fallbacks;
#[allow(unused_imports)]
use aether_help::*;

mod tests;
pub use devices_transport::CountInEnginePort;
pub use devices_transport::RecordOutcomePort;
pub use project_io::OpenProjectRuntime;
pub use tests::apply_expression_lane_point;
pub use tests::poll_audio_asset_hot_reload;
pub use tests::run_vocal_polish_mono;
pub use tests::switch_undo_branch;
#[allow(unused_imports)]
use tests::*;

#[cfg(test)]
mod t_fix_2020269_tests {
    use super::{ViewState, roll_note_labels_cache_key};
    use crate::cli::Language;

    #[test]
    fn roll_note_label_cache_key_tracks_language_and_meter_but_not_zoom() {
        let view = ViewState::empty();
        let base = roll_note_labels_cache_key(&view, Language::ZhCn);
        assert_eq!(base, roll_note_labels_cache_key(&view, Language::ZhCn));
        assert_eq!(
            base,
            roll_note_labels_cache_key(&ViewState::empty(), Language::ZhCn),
            "equivalent projections must share the semantic label cache key"
        );
        assert_ne!(base, roll_note_labels_cache_key(&view, Language::EnUs));
        let mut zoomed = view.clone();
        zoomed.ticks_per_pixel = zoomed.ticks_per_pixel.saturating_add(1);
        assert_eq!(
            base,
            roll_note_labels_cache_key(&zoomed, Language::ZhCn),
            "zoom alone must not invalidate accessible note labels"
        );
        let mut metered = view;
        metered.time_signature_numerator = 3;
        assert_ne!(
            base,
            roll_note_labels_cache_key(&metered, Language::ZhCn),
            "meter change must invalidate accessible note labels"
        );
    }
}
