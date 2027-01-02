//! `YebanProjectV1` → 视图状态的**投影层**（纯函数，零 Slint 依赖）。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

pub use yeban_model::samples::{demo_id, demo_project};

/// 内置演示在**播放面**上的循环铺底（T-FIX-886）。
#[must_use]
pub fn demo_project_for_playback() -> YebanProjectV1 {
    with_looped_demo_bed(demo_project(), 16)
}

/// `filled` 样例的播放面铺底（T-FIX-886）：Lead 的 1 小节循环铺满 160 小节。
#[must_use]
pub fn filled_project_for_playback() -> YebanProjectV1 {
    with_looped_demo_bed(yeban_model::samples::filled_project(), 160)
}

/// 把工程里**第一条 MIDI 摆放**扩成 `bars` 小节的循环铺底。
fn with_looped_demo_bed(mut project: YebanProjectV1, bars: u64) -> YebanProjectV1 {
    const BEATS_PER_BAR: u64 = 4;
    let bar_ticks = BEATS_PER_BAR.saturating_mul(PPQ);
    let target_end = bar_ticks.saturating_mul(bars);

    let midi_clip_ids: BTreeSet<EntityId> = project
        .clip_pool
        .iter()
        .filter(|(_, entry)| matches!(entry.content, ClipContent::Midi { .. }))
        .map(|(id, _)| *id)
        .collect();

    let mut chosen: Option<((u64, EntityId, EntityId), u64, u64)> = None;
    for (track_id, track) in &project.tracks {
        for (placement_id, placement) in &track.clips {
            if !midi_clip_ids.contains(&placement.clip_id) {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
            let ClipContent::Midi { notes } = &entry.content else {
                continue;
            };
            let note_end = some_or_continue!(
                notes
                    .values()
                    .map(|note| note.start_tick.saturating_add(note.duration_ticks))
                    .max()
            );
            let key = (placement.start_tick, *track_id, *placement_id);
            if chosen
                .as_ref()
                .is_none_or(|(best_key, _, _)| key < *best_key)
            {
                chosen = Some((key, placement.start_tick, note_end));
            }
        }
    }
    let Some(((_, track_id, placement_id), start_tick, note_end)) = chosen else {
        return project;
    };

    let placement = some_or_return!(
        project
            .tracks
            .get_mut(&track_id)
            .and_then(|track| track.clips.get_mut(&placement_id)),
        project
    );

    let loop_start = if placement.loop_config.enabled {
        placement.loop_config.start_tick
    } else {
        0
    };
    let loop_end = if placement.loop_config.enabled {
        placement.loop_config.end_tick
    } else {
        note_end
    };
    if loop_end <= loop_start {
        return project;
    }
    placement.loop_config = LoopConfig {
        enabled: true,
        start_tick: loop_start,
        end_tick: loop_end,
    };
    placement.duration_ticks = target_end.saturating_sub(start_tick);
    // Distribute sections evenly across the looped playback span and loop secondary
    // audio placements so Intro/Verse/Chorus/Outro stay musically populated end-to-end.
    let section_count = project.sections.len() as u64;
    if let Some(span) = target_end.checked_div(section_count) {
        let mut sorted_ids: Vec<EntityId> = project.sections.keys().copied().collect();
        sorted_ids.sort_by_key(|id| project.sections[id].start_tick);
        for (idx, sec_id) in sorted_ids.into_iter().enumerate() {
            if let Some(sec) = project.sections.get_mut(&sec_id) {
                let start = span.saturating_mul(idx as u64);
                sec.start_tick = start;
                sec.end_tick = if idx as u64 + 1 == section_count {
                    target_end
                } else {
                    start.saturating_add(span)
                };
            }
        }
    }
    let audio_loop_targets: Vec<(EntityId, EntityId)> = project
        .tracks
        .iter()
        .flat_map(|(tid, track)| {
            track
                .clips
                .iter()
                .filter(|(pid, _)| !(*tid == track_id && **pid == placement_id))
                .filter(|(_, pl)| {
                    project
                        .clip_pool
                        .get(&pl.clip_id)
                        .is_some_and(|c| matches!(c.content, ClipContent::Audio { .. }))
                })
                .map(|(pid, _)| (*tid, *pid))
        })
        .collect();
    for (tid, pid) in audio_loop_targets {
        if let Some(pl) = project
            .tracks
            .get_mut(&tid)
            .and_then(|t| t.clips.get_mut(&pid))
        {
            let natural = pl.duration_ticks.max(bar_ticks / 4);
            let remaining = target_end.saturating_sub(pl.start_tick);
            if remaining > natural {
                pl.loop_config = LoopConfig {
                    enabled: true,
                    start_tick: 0,
                    end_tick: natural,
                };
                pl.duration_ticks = remaining;
            }
        }
    }
    project
}

use yeban_model::music::MidiNote;
pub use yeban_model::note_plan::{NotePlan, plan_to_add_note};
use yeban_model::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, ClipContent,
    ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind, LoopConfig, ParameterValue,
    RoutingEdge, RoutingKind, SceneV3, SectionV3, TimeSignature, TrackKind, TrackV3,
    YebanProjectV1,
};
use yeban_model::{AssetHash, EntityId, Op, SamplerBinding};

/// 960 PPQ 整数时钟（`[MODEL-AST-001]`）—— 从模型层再导出，避免两处各写一个字面量。
pub use yeban_model::PPQ;

/// 默认缩放：**每 30 tick 一个逻辑像素**。
pub const DEFAULT_TICKS_PER_PIXEL: u64 = 30;

/// 横向缩放的**下界**（`ticks_per_pixel` 的最小合法值）：1 tick / 逻辑像素 = 最大放大。
pub const MIN_TICKS_PER_PIXEL: u64 = 1;

/// 横向缩放的**上界**（`ticks_per_pixel` 的最大合法值）：960 tick / 逻辑像素。
pub const MAX_TICKS_PER_PIXEL: u64 = 960;

/// 把任意 `ticks_per_pixel` 夹进 [`MIN_TICKS_PER_PIXEL`]..=[`MAX_TICKS_PER_PIXEL`]。
#[must_use]
pub fn clamp_ticks_per_pixel(ticks_per_pixel: u64) -> u64 {
    ticks_per_pixel.clamp(MIN_TICKS_PER_PIXEL, MAX_TICKS_PER_PIXEL)
}

/// 把"要撑满视口的 tick 跨度"换算成夹紧后的 `ticks_per_pixel`（**纯函数**，整数口径）。
#[must_use]
pub fn ticks_per_pixel_to_fit(span_ticks: u64, viewport_px: u32) -> Option<u64> {
    if span_ticks == 0 || viewport_px == 0 {
        return None;
    }
    Some(clamp_ticks_per_pixel(
        span_ticks.div_ceil(u64::from(viewport_px)),
    ))
}

/// 全曲刚好装进视口时的 `ticks_per_pixel`，作为**缩小端**的动态上限。
#[must_use]
pub fn fit_ticks_per_pixel_for_span(span_ticks: u64, viewport_px: u32) -> u64 {
    ticks_per_pixel_to_fit(span_ticks, viewport_px).unwrap_or(MAX_TICKS_PER_PIXEL)
}

/// 横向单步缩放的目标值（**纯函数**，供宿主与判据共用）。
#[must_use]
pub fn stepped_ticks_per_pixel(current: u64, zoom_in: bool, max_ticks_per_pixel: u64) -> u64 {
    let current = clamp_ticks_per_pixel(current);
    let max = clamp_ticks_per_pixel(max_ticks_per_pixel);
    if zoom_in {
        let target = (current * 3) / 4;
        clamp_ticks_per_pixel(if target >= current {
            current.saturating_sub(1)
        } else {
            target
        })
    } else {
        let target = (current * 4).div_ceil(3);
        clamp_ticks_per_pixel(if target <= current {
            current.saturating_add(1).min(max)
        } else {
            target.min(max)
        })
    }
}

/// 一个剪辑 / 段落在时间轴上的最小可见宽度（逻辑像素）。
pub const MIN_BLOCK_WIDTH_PX: f32 = 1.0;

/// 标尺至少画出这么多小节线（规范 §4.2 的最小可视密度；工程更长时按需增加）。
pub const MIN_BAR_COUNT: usize = 16;

/// 卷帘可见的音高车道数。
pub const PITCH_LANE_COUNT: i32 = 16;

/// 车道窗口下界的 MIDI 音高：`C4 = 60`。
pub const PITCH_LANE_BASE: u8 = 60;

/// 一条车道在逻辑像素里的高度（与 `piano_roll.slint` 的 `14px * lane_index` 对齐）。
pub const PITCH_LANE_HEIGHT_PX: f32 = 14.0;

/// 音符块在车道内的纵向内缩（与 `piano_roll.slint` 的 `+ 6px` 对齐）。
pub const NOTE_INSET_Y_PX: f32 = 2.0;

/// 音符块的绘制高度（逻辑像素；与 `piano_roll.slint` 的 `height: 10px` 同源）。
pub const NOTE_BLOCK_HEIGHT_PX: f32 = 10.0;

/// 网格画布内部音符的横向起点（逻辑像素；与 `tokens.slint` 的 `space-5: 12px` 同源）。
pub const NOTE_ORIGIN_X_PX: f32 = 12.0;

/// T-FIX-1083：卷帘音符的**最小命中容差**（只放大命中矩形，⛔ 不改绘制尺寸）。
pub const NOTE_HIT_TOLERANCE_X_PX: f32 = 4.0;

/// T-FIX-2016007：纵向命中容差由 1.0 提到 3.0——标准 10px 音符的有效命中高
/// 随之由 12px 提到 16px，达到 [`NOTE_MIN_HIT_HEIGHT_PX`] 的下限。车道高
/// 14px，相邻音符的命中矩形因此在两车道交界处重叠 2px，见 [`pick_note_hit`]
/// 的最近视觉矩形裁决（不误触相邻音高）。
pub const NOTE_HIT_TOLERANCE_Y_PX: f32 = 3.0;

/// T-FIX-2016007：音符有效命中区的**最小宽度**（逻辑像素）。短音符（十六分
/// 音符默认缩放下仅 8px 宽）按容差扩张后仍不足 24px 时，以视觉矩形中心为
/// 准向两侧补足到 24px；宽音符只按容差扩张，不另放大。
pub const NOTE_MIN_HIT_WIDTH_PX: f32 = 24.0;

/// T-FIX-2016007：音符有效命中区的**最小高度**（逻辑像素），与纵向容差
/// 配合保证标准 10px 音符的命中高不低于 16px。
pub const NOTE_MIN_HIT_HEIGHT_PX: f32 = 16.0;

/// T-FIX-2016007：单个音符的**有效命中矩形**（左、上、右、下，逻辑像素）。
/// 视觉矩形先按 [`NOTE_HIT_TOLERANCE_X_PX`] / [`NOTE_HIT_TOLERANCE_Y_PX`]
/// 向四周扩张，再以视觉矩形中心为准补足到
/// [`NOTE_MIN_HIT_WIDTH_PX`] × [`NOTE_MIN_HIT_HEIGHT_PX`] 的下限；绘制尺寸
/// 本身不动，命中容差与视觉尺寸分离。
#[must_use]
pub fn note_hit_rect(left: f32, width: f32, top: f32, height: f32) -> (f32, f32, f32, f32) {
    let width = width.max(0.0);
    let height = height.max(0.0);
    let mut hit_left = left - NOTE_HIT_TOLERANCE_X_PX;
    let mut hit_right = left + width + NOTE_HIT_TOLERANCE_X_PX;
    let mut hit_top = top - NOTE_HIT_TOLERANCE_Y_PX;
    let mut hit_bottom = top + height + NOTE_HIT_TOLERANCE_Y_PX;
    if hit_right - hit_left < NOTE_MIN_HIT_WIDTH_PX {
        let center = left + width / 2.0;
        hit_left = center - NOTE_MIN_HIT_WIDTH_PX / 2.0;
        hit_right = center + NOTE_MIN_HIT_WIDTH_PX / 2.0;
    }
    if hit_bottom - hit_top < NOTE_MIN_HIT_HEIGHT_PX {
        let center = top + height / 2.0;
        hit_top = center - NOTE_MIN_HIT_HEIGHT_PX / 2.0;
        hit_bottom = center + NOTE_MIN_HIT_HEIGHT_PX / 2.0;
    }
    (hit_left, hit_top, hit_right, hit_bottom)
}

/// 点到矩形的平方距离（点在矩形内为 0）。
fn point_rect_dist_sq(x: f32, y: f32, left: f32, top: f32, right: f32, bottom: f32) -> f32 {
    let dx = if x < left {
        left - x
    } else if x > right {
        x - right
    } else {
        0.0
    };
    let dy = if y < top {
        top - y
    } else if y > bottom {
        y - bottom
    } else {
        0.0
    };
    dx * dx + dy * dy
}

/// T-FIX-2016007：在候选音符中按命中规则选出最佳者。点击选中与拖拽起手
/// 共用本函数，两条路径必须一致，否则会出现“选中了却拖不动 / 拖动了却
/// 没选中”的分裂。规则：指针必须落在该音符的有效命中矩形
/// （[`note_hit_rect`]）内；多个命中时取离**视觉矩形**最近者（视觉矩形内
/// 距离为 0，扩张区内的点归属最近的视觉矩形，不误触相邻音高）；平局取离
/// 视觉矩形中心最近者；再平局取先出现者。旧行为是“最后一个命中的胜出”
/// （按 x 序），与指针距离无关。
/// 候选元组为 `(下标, 视觉左, 视觉宽, 视觉顶, 视觉高)`。
#[must_use]
pub fn pick_note_hit<I>(candidates: I, x: f32, y: f32) -> Option<usize>
where
    I: IntoIterator<Item = (usize, f32, f32, f32, f32)>,
{
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let mut best: Option<(usize, f32, f32)> = None;
    for (index, left, width, top, height) in candidates {
        let width = width.max(0.0);
        let height = height.max(0.0);
        let (hit_left, hit_top, hit_right, hit_bottom) = note_hit_rect(left, width, top, height);
        if x < hit_left || x > hit_right || y < hit_top || y > hit_bottom {
            continue;
        }
        let dist = point_rect_dist_sq(x, y, left, top, left + width, top + height);
        let center_x = left + width / 2.0;
        let center_y = top + height / 2.0;
        let center_dist = (x - center_x) * (x - center_x) + (y - center_y) * (y - center_y);
        let better = match best {
            None => true,
            Some((_, best_dist, best_center)) => {
                dist < best_dist || (dist == best_dist && center_dist < best_center)
            }
        };
        if better {
            best = Some((index, dist, center_dist));
        }
    }
    best.map(|(index, _, _)| index)
}

/// 卷帘左侧琴键列的宽度（逻辑像素）—— 与 `ui/console/piano_roll.slint` 里琴键列的
pub const ROLL_KEY_COLUMN_WIDTH_PX: f32 = 56.0;

/// 音符层在网格画布内的**横向**内缩（逻辑像素）—— 与 `piano_roll.slint` 音符的
pub const NOTE_INSET_X_PX: f32 = 12.0;

/// 卷帘表头（工具行 28px + T-FIX-1130 小节标尺 18px）高度（逻辑像素）—— 与
pub const ROLL_HEADER_HEIGHT_PX: f32 = 46.0;

/// 卷帘**绘制坐标 → 宿主坐标**的**唯一**换算点。
#[must_use]
pub fn painted_to_host(x: f32, y: f32) -> (f32, f32) {
    (
        x - ROLL_KEY_COLUMN_WIDTH_PX - NOTE_INSET_X_PX,
        y - ROLL_HEADER_HEIGHT_PX,
    )
}

/// [`painted_to_host`] 的反向：宿主坐标 → 绘制坐标。
#[must_use]
pub fn host_to_painted(x: f32, y: f32) -> (f32, f32) {
    (
        x + ROLL_KEY_COLUMN_WIDTH_PX + NOTE_INSET_X_PX,
        y + ROLL_HEADER_HEIGHT_PX,
    )
}

/// 音高 → 车道索引：**整数**、上界钳制 `0`（高音在上），向下自然延伸覆盖全部渲染行（C2–B3 等低音区）。
/// 与 `piano_roll.slint` 的 `row-pitch(row) = base-midi-pitch + 15 - row` 严格互逆。
#[must_use]
pub fn pitch_lane_with_base(pitch: u8, base_pitch: u8) -> i32 {
    let top_pitch = i32::from(base_pitch) + (PITCH_LANE_COUNT - 1);
    (top_pitch - i32::from(pitch)).max(0)
}

/// 按实际渲染行数计算的可见音高窗口（`row_count >= PITCH_LANE_COUNT` 时向下扩展覆盖 C2–B3 等低音行）。
/// 当 `row_count == PITCH_LANE_COUNT`（16）时与 [`visible_pitch_range_for`] 完全一致。
#[must_use]
pub fn visible_pitch_range_for_rows(base_pitch: u8, row_count: i32) -> (u8, u8) {
    let rows = row_count.max(PITCH_LANE_COUNT);
    let top = (i32::from(base_pitch) + (PITCH_LANE_COUNT - 1)).clamp(0, 127);
    let bottom = (top - (rows - 1)).max(0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (bottom as u8, top as u8)
}

/// 可见音高窗口的**唯一**算术（[`ViewState::visible_pitch_range`] 与 host 共用）。
#[must_use]
pub fn visible_pitch_range_for(base_pitch: u8, lane_count: i32) -> (u8, u8) {
    let lanes = if lane_count <= 0 {
        eprintln!(
            "[yeban-app] visible_pitch_range: lane_count={lane_count} 不是正整数 ⇒ 按 1 条泳道处理（钳位）"
        );
        1
    } else {
        lane_count
    };
    let span = u8::try_from(lanes - 1).unwrap_or(u8::MAX);
    let wanted_max = i32::from(base_pitch).saturating_add(lanes - 1);
    if wanted_max > i32::from(u8::MAX) {
        eprintln!(
            "[yeban-app] visible_pitch_range: base={base_pitch} lanes={lanes} 越过 MIDI 127 ⇒ 上界钳到 127"
        );
    }
    (base_pitch, base_pitch.saturating_add(span).min(127))
}

/// `[UI-NOTE-002]` Map a MIDI pitch to the default C4 (`PITCH_LANE_BASE`) piano-roll lane index.
#[must_use]
pub fn pitch_lane(pitch: u8) -> i32 {
    pitch_lane_with_base(pitch, PITCH_LANE_BASE)
}

/// `[UI-NOTE-002/003]` **泳道 → 音高**（[`pitch_lane`] 的反向）。
#[must_use]
pub fn pitch_for_lane_with_base(lane: i32, base_pitch: u8) -> Option<u8> {
    if !(0..PITCH_LANE_COUNT).contains(&lane) {
        return None;
    }
    let offset = PITCH_LANE_COUNT - 1 - lane;
    let base = i32::from(base_pitch);
    u8::try_from(base + offset).ok()
}

/// T-FIX-764：把卷帘试听行号映射到音高，口径与 [`pitch_for_lane_with_base`] 完全一致
#[must_use]
pub fn pitch_for_roll_row_with_base(row: i32, base_pitch: u8) -> Option<u8> {
    if row < 0 {
        return None;
    }
    let pitch = i32::from(base_pitch) + (PITCH_LANE_COUNT - 1) - row;
    u8::try_from(pitch).ok().filter(|pitch| *pitch <= 127)
}

/// `[UI-NOTE-002/003]` Map a piano-roll lane index (`0..15`) to a MIDI pitch anchored at [`PITCH_LANE_BASE`].
#[must_use]
pub fn pitch_for_lane(lane: i32) -> Option<u8> {
    pitch_for_lane_with_base(lane, PITCH_LANE_BASE)
}

/// `[UI-NOTE-002/003]` **y → 泳道**：`pitch_lane_y` 的反向, 供铅笔/力度工具把点击落到某一行。
#[must_use]
pub fn lane_at_y(y: f32) -> Option<i32> {
    if !y.is_finite() {
        return None;
    }
    let lane = ((y - NOTE_INSET_Y_PX) / PITCH_LANE_HEIGHT_PX).floor();
    if lane < 0.0 || lane >= PITCH_LANE_COUNT as f32 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(lane as i32)
}

/// 覆盖全部渲染行（含 C2–B3 等低音区，上限 128 个 MIDI 音高）的 **y → 行号** 反向映射（#10）。
#[must_use]
pub fn lane_at_y_unbounded(y: f32) -> Option<i32> {
    if !y.is_finite() {
        return None;
    }
    let lane = ((y - NOTE_INSET_Y_PX) / PITCH_LANE_HEIGHT_PX).floor();
    if !(0.0..128.0).contains(&lane) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(lane as i32)
}

/// 音高 → 音符块顶边的相对 y（逻辑像素）。整数车道索引经**一次**乘法得到，不做累加。
#[must_use]
pub fn pitch_lane_y_with_base(pitch: u8, base_pitch: u8) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let lane = pitch_lane_with_base(pitch, base_pitch) as f32;
    PITCH_LANE_HEIGHT_PX * lane + NOTE_INSET_Y_PX
}

/// `[UI-NOTE-002]` Map a MIDI pitch to its note top Y coordinate using [`PITCH_LANE_BASE`].
#[must_use]
pub fn pitch_lane_y(pitch: u8) -> f32 {
    pitch_lane_y_with_base(pitch, PITCH_LANE_BASE)
}

/// 没有色标（`TrackV3::color == None`）或色标非法时的回退色。
pub const DEFAULT_TRACK_COLOR_HEX: &str = "#2C3A63";

pub use yeban_model::color::{RgbColor, parse_hex_color};

/// [`DEFAULT_TRACK_COLOR_HEX`] 的 `u8` 三元组形态（两者由判据逐字对账，不靠人眼）。
pub const DEFAULT_TRACK_COLOR: RgbColor = RgbColor::new(0x2c, 0x3a, 0x63);

/// 解析色标，失败即回退到 [`DEFAULT_TRACK_COLOR`]。
#[must_use]
pub fn track_color_or_default(raw: Option<&str>) -> RgbColor {
    raw.and_then(parse_hex_color).unwrap_or(DEFAULT_TRACK_COLOR)
}

/// sRGB 通道线性化（WCAG 2.1 相对亮度的通道式）。
fn srgb_channel_linear(value: u8) -> f32 {
    let v = f32::from(value) / 255.0;
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// 相对亮度（WCAG 2.1 定义，与 `tests/arrangement_grid_density.rs` 同式）。
#[must_use]
pub fn relative_luminance(color: RgbColor) -> f32 {
    0.2126 * srgb_channel_linear(color.red)
        + 0.7152 * srgb_channel_linear(color.green)
        + 0.0722 * srgb_channel_linear(color.blue)
}

/// 两色对比度（WCAG：`(L1+0.05)/(L2+0.05)`，亮者作分子）。
#[must_use]
pub fn contrast_ratio(a: RgbColor, b: RgbColor) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// RGB → HSL（`h`/`s`/`l` 均在 `0..=1`，`h` 为色相圈比例）。
fn rgb_to_hsl(color: RgbColor) -> (f32, f32, f32) {
    let r = f32::from(color.red) / 255.0;
    let g = f32::from(color.green) / 255.0;
    let b = f32::from(color.blue) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() < f32::EPSILON {
        let mut h = (g - b) / d;
        if g < b {
            h += 6.0;
        }
        h / 6.0
    } else if (max - g).abs() < f32::EPSILON {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, s, l)
}

/// HSL → RGB（[`rgb_to_hsl`] 的逆；通道四舍五入到 `u8`）。
fn hsl_to_rgb(h: f32, s: f32, l: f32) -> RgbColor {
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    if s == 0.0 {
        let v = channel(l);
        return RgbColor::new(v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 1.0 / 2.0 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    RgbColor::new(
        channel(hue_to_rgb(h + 1.0 / 3.0)),
        channel(hue_to_rgb(h)),
        channel(hue_to_rgb(h - 1.0 / 3.0)),
    )
}

/// 纯白（片段内标记与文字候选）。
pub const CLIP_WHITE: RgbColor = RgbColor::new(0xff, 0xff, 0xff);
/// 纯黑（片段内文字/导线候选）。
pub const CLIP_BLACK: RgbColor = RgbColor::new(0x00, 0x00, 0x00);
/// 片段名近白文字（现行 `#f1f5f9`，达标时优先保留）。
pub const CLIP_TEXT_NEAR_WHITE: RgbColor = RgbColor::new(0xf1, 0xf5, 0xf9);
/// RGB → HSV（`h` 在 0..360 度，`s`/`v` 在 `0..=1`）。
fn rgb_to_hsv(color: RgbColor) -> (f32, f32, f32) {
    let r = f32::from(color.red) / 255.0;
    let g = f32::from(color.green) / 255.0;
    let b = f32::from(color.blue) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d.abs() < f32::EPSILON {
        0.0
    } else if (max - r).abs() < f32::EPSILON {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() < f32::EPSILON {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

/// HSV → RGB（[`rgb_to_hsv`] 的逆；通道四舍五入到 `u8`）。
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> RgbColor {
    let channel = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    RgbColor::new(channel(r + m), channel(g + m), channel(b + m))
}

/// ⭐ 片段底色（九版，Wang 2026-11-17 16:43 亲定，照 Logic Pro 区域）：
#[must_use]
pub fn clip_base_color(track: RgbColor) -> RgbColor {
    if contrast_ratio(CLIP_WHITE, track) >= 3.05 {
        return track;
    }
    let (h, s, mut l) = rgb_to_hsl(track);
    loop {
        l = (l - 0.02).max(0.0);
        let candidate = hsl_to_rgb(h, s, l);
        if contrast_ratio(CLIP_WHITE, candidate) >= 3.05 || l <= 0.0 {
            return candidate;
        }
    }
}

/// ⭐ 片段内文字色（九版）：按底色明暗选（照 Logic 按区域色选黑/白
#[must_use]
pub fn clip_text_color(base: RgbColor) -> RgbColor {
    for candidate in [CLIP_TEXT_NEAR_WHITE, CLIP_WHITE, CLIP_BLACK] {
        if contrast_ratio(candidate, base) >= 4.5 {
            return candidate;
        }
    }
    CLIP_BLACK
}

/// ⭐ 片段内标记色（十版，Wang 2026-11-17 18:28 亲定，照 Logic Pro
#[must_use]
pub fn clip_marker_color(track: RgbColor) -> RgbColor {
    let (h, s, _v) = rgb_to_hsv(track);
    hsv_to_rgb(h, s / 3.0, 0.99)
}

/// ⭐ 片段淡入/淡出范围着色（T-FIX-2008095）：从片段**实色底**派生，
#[must_use]
pub fn clip_fade_color(track: RgbColor) -> RgbColor {
    const FADE_SHADE_WEIGHT: f32 = 0.50;
    let base = clip_base_color(track);
    let shade = clip_marker_color(track);
    let mix = |base: u8, shade: u8| -> u8 {
        (f32::from(base) * (1.0 - FADE_SHADE_WEIGHT) + f32::from(shade) * FADE_SHADE_WEIGHT)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    RgbColor::new(
        mix(base.red, shade.red),
        mix(base.green, shade.green),
        mix(base.blue, shade.blue),
    )
}

/// 投影过程中可恢复的输入问题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    /// `ticks_per_pixel == 0`：除零，且没有任何合法解释。
    ZeroTicksPerPixel,
    /// 起始 tick + `duration_ticks` 越过 `u64::MAX`（剪辑摆放与 MIDI 音符共用这一条）。
    TickOverflow {
        /// 溢出发生的起始 tick。
        start_tick: u64,
    },
    /// tick 换算出的像素数超出 `u32`。
    PixelOverflow {
        /// 越界的 tick。
        tick: u64,
    },
    /// 像素换算回 tick 时越过 `u64::MAX`。
    TickBackOverflow {
        /// 越界的像素。
        px: u32,
    },
    /// 拍号的分母为 0（小节长度无法定义）。
    ZeroTimeSignatureDenominator,
    /// 小节长度计算溢出。
    BarLengthOverflow,
}

impl fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroTicksPerPixel => formatter.write_str(&crate::tr!("ticks_per_pixel 不能为 0")),
            Self::TickOverflow { start_tick } => write!(
                formatter,
                "起始 tick {start_tick} 与 duration_ticks 相加越过 u64::MAX"
            ),
            Self::PixelOverflow { tick } => {
                write!(formatter, "tick {tick} 换算出的像素数超出 u32 范围")
            }
            Self::TickBackOverflow { px } => {
                write!(formatter, "像素 {px} 换算回 tick 时越过 u64::MAX")
            }
            Self::ZeroTimeSignatureDenominator => {
                formatter.write_str(&crate::tr!("拍号分母不能为 0"))
            }
            Self::BarLengthOverflow => formatter.write_str("小节长度计算溢出"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// `tick → 逻辑像素`：**整数**除法（向下取整）。
pub fn tick_to_px(tick: u64, ticks_per_pixel: u64) -> Result<u32, BridgeError> {
    if ticks_per_pixel == 0 {
        return Err(BridgeError::ZeroTicksPerPixel);
    }
    u32::try_from(tick / ticks_per_pixel).map_err(|_| BridgeError::PixelOverflow { tick })
}

/// `[UI-NOTE-003]`（第 234 轮的决定）**点击 tick 落在哪个片段**。
#[must_use]
pub fn clip_at_tick(
    placements: &[(u64, u64, yeban_model::ids::EntityId)],
    tick: u64,
) -> Option<yeban_model::ids::EntityId> {
    let mut hit = None;
    for (start_tick, duration_ticks, clip_id) in placements {
        let end = start_tick.saturating_add(*duration_ticks);
        if tick >= *start_tick && tick < end {
            hit = Some(*clip_id);
        }
    }
    hit
}

/// `[UI-NOTE-003]` 力度车道容器的高度（`.slint` 的 `y: parent.height - 44px; height: 44px;`）。
pub const VELOCITY_LANE_HEIGHT_PX: f32 = 44.0;

/// `[UI-NOTE-003]` 满力度（127）时的力度柱高（`.slint` 的 `28px * velocity` 里的 28）。
pub const VELOCITY_BAR_MAX_HEIGHT_PX: f32 = 28.0;

/// `[UI-NOTE-003]` 力度柱的可见/可命中最小高度（`.slint` 的 `max(6px, …)`）。
/// velocity=0（及极低力度）时柱体按此高度画成底沿标记并保留拖拽命中区，
/// 否则柱高为 0、泳道空白且鼠标无法把力度从 0 拖回来（T-FIX-2021402）。
/// 这只是显示与命中下限，不改变实际 velocity 值（无障碍读数仍为原值）。
pub const VELOCITY_BAR_MIN_HEIGHT_PX: f32 = 6.0;

/// `[UI-NOTE-003]` 力度车道底沿留白（`.slint` 的 `parent.height - 4px - …` 里的 4）。
pub const VELOCITY_LANE_BOTTOM_MARGIN_PX: f32 = 4.0;

/// `[UI-NOTE-003]` 力度柱宽（`.slint` 的 `width: 6px`）。
pub const VELOCITY_BAR_WIDTH_PX: f32 = 6.0;

/// `[UI-NOTE-003]` 力度柱左沿相对"琴键列 + 内缩"的偏移（`.slint` 的 `+ 30px`）。
pub const VELOCITY_BAR_OFFSET_X_PX: f32 = 30.0;

/// `[UI-NOTE-003]` 力度车道的**几何**（界面侧的值集中在这里, 免得命中测试去猜）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VelocityLaneGeometry {
    /// 车道容器高度（`.slint` 的 `parent.height`，实测 44px）。
    pub lane_height: f32,
    /// 柱体左沿相对车道左沿的偏移（56 + `Tokens.space-5` + 30）。
    pub offset_x: f32,
    /// 柱体宽（6px）。
    pub bar_width: f32,
    /// 满力度时的柱高（28px）。
    pub bar_max_height: f32,
}

impl VelocityLaneGeometry {
    /// `.slint` 的**唯一**一份力度车道几何（生产唯一构造点；⛔ 调用方不得各写一份字面量）。
    #[must_use]
    pub const fn roll_velocity_lane() -> Self {
        Self {
            lane_height: VELOCITY_LANE_HEIGHT_PX,
            offset_x: ROLL_KEY_COLUMN_WIDTH_PX + NOTE_INSET_X_PX + VELOCITY_BAR_OFFSET_X_PX,
            bar_width: VELOCITY_BAR_WIDTH_PX,
            bar_max_height: VELOCITY_BAR_MAX_HEIGHT_PX,
        }
    }

    /// `[UI-NOTE-003]` 某归一化力度下柱体的显示/命中高度：按比例高，
    /// 但不低于 [`VELOCITY_BAR_MIN_HEIGHT_PX`]，使 0 力度仍有可见标记与
    /// 可抓的拖拽区（与 `.slint` 及 dense 位图同一口径，T-FIX-2021402）。
    #[must_use]
    pub fn bar_height(self, velocity_normalized: f32) -> f32 {
        (self.bar_max_height * velocity_normalized).max(VELOCITY_BAR_MIN_HEIGHT_PX)
    }

    /// `[UI-NOTE-003]` **车道内 y → 绝对力度**（`0..=127`）—— `.slint` 画柱的那个映射的反函数。
    #[must_use]
    pub fn velocity_at_lane_y(self, lane_y: f32) -> Option<u8> {
        if !lane_y.is_finite() {
            return None;
        }
        let bottom = self.lane_height - VELOCITY_LANE_BOTTOM_MARGIN_PX;
        let fraction = ((bottom - lane_y) / self.bar_max_height).clamp(0.0, 1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let velocity = (fraction * f32::from(yeban_model::music::MIDI_VELOCITY_MAX)).round() as u8;
        Some(velocity.min(yeban_model::music::MIDI_VELOCITY_MAX))
    }

    /// `[UI-NOTE-003]` **车道内拖拽增量**：以起抓点为原点按指针位移换算
    /// （保留抓手在柱内的偏移），不经抓手柱的 `0..=127` 钳制截断——
    /// 同一选区同一位移不论抓哪根柱增量一致，极端位移可达全选区上下限。
    /// 向上拖（`current_lane_y < grab_lane_y`）为正；非有限输入返回 `None`。
    #[must_use]
    pub fn velocity_drag_delta(self, grab_lane_y: f32, current_lane_y: f32) -> Option<i32> {
        if !grab_lane_y.is_finite() || !current_lane_y.is_finite() {
            return None;
        }
        let scale = f32::from(yeban_model::music::MIDI_VELOCITY_MAX) / self.bar_max_height;
        Some(((grab_lane_y - current_lane_y) * scale).round() as i32)
    }
}

/// 仅包含行高/自动化带几何的轻量投影（供行高拖拽与纵向缩放 120Hz 热路径使用，跳过音符/片段/设备/SVG/文件系统）。
#[derive(Debug, Clone)]
pub struct RowGeometryProjection {
    /// 每条非主总线轨道的行顶沿 y（逻辑像素）。
    pub track_ys: Vec<f32>,
    /// 每条非主总线轨道的行高（逻辑像素）。
    pub track_heights: Vec<f32>,
    /// 编排行区总内容高度（逻辑像素）。
    pub track_sheet_height: f32,
    /// 每条自动化泳道带顶沿 y。
    pub automation_lane_band_ys: Vec<f32>,
    /// 每条自动化泳道带高。
    pub automation_lane_band_heights: Vec<f32>,
    /// 每条自动化泳道的折线 SVG 路径命令。
    pub automation_path_commands: Vec<String>,
}

/// 只计算轨道行高与自动化泳道带几何（与 [`ViewState::from_project_with_zoom_cursor_layout_and_selection`] 逐位一致）。
pub fn project_row_geometry(
    project: &YebanProjectV1,
    ticks_per_pixel: u64,
    cursor_tick: u64,
    layout: &TrackHeightLayout,
    folded: &HashSet<String>,
) -> Result<RowGeometryProjection, BridgeError> {
    if ticks_per_pixel == 0 {
        return Err(BridgeError::ZeroTicksPerPixel);
    }
    let rows = track_rows_with_layout(project, layout);
    let mut track_ys = Vec::with_capacity(rows.len());
    let mut track_heights = Vec::with_capacity(rows.len());
    let mut max_bottom = 0.0_f32;
    for row in &rows {
        let h = row.drawn_height();
        track_ys.push(row.y);
        track_heights.push(h);
        max_bottom = max_bottom.max(row.y + h);
    }
    let lanes = crate::automation::project_lanes_with_rows_folded(
        project,
        &rows,
        ticks_per_pixel,
        cursor_tick,
        folded,
    )?;
    let automation_lane_band_ys = lanes.iter().map(|lane| lane.band_y).collect();
    let automation_lane_band_heights = lanes.iter().map(|lane| lane.band_height).collect();
    let automation_path_commands = lanes
        .iter()
        .map(|lane| lane.path_commands.clone())
        .collect();
    Ok(RowGeometryProjection {
        track_ys,
        track_heights,
        track_sheet_height: max_bottom - crate::automation::TRACK_LANE_TOP_PX,
        automation_lane_band_ys,
        automation_lane_band_heights,
        automation_path_commands,
    })
}

macro_rules! view_col {
    ($doc:literal; $name:ident => $ty:ty; $field:ident | $var:ident | $expr:expr) => {
        #[doc = $doc]
        #[must_use]
        pub fn $name(&self) -> Vec<$ty> {
            self.$field.iter().map(|$var| $expr).collect()
        }
    };
}

impl ViewState {
    /// `[UI-NOTE-003]` **铅笔的决策**：在视口坐标 `(x, y)` 处画音符, 应当落在哪个 **(tick, pitch)**。
    #[must_use]
    pub fn pencil_plan_with_base(
        &self,
        scroll_x: f32,
        x: f32,
        y: f32,
        grid_ticks: u64,
        base_pitch: u8,
    ) -> Option<NotePlan> {
        pencil_plan_for_zoom(
            self.ticks_per_pixel,
            self.ppq,
            scroll_x,
            x,
            y,
            grid_ticks,
            base_pitch,
        )
    }

    /// `[UI-NOTE-003]` **铅笔的决策**（使用默认基准音高 [`PITCH_LANE_BASE`]）。
    #[must_use]
    pub fn pencil_plan(&self, scroll_x: f32, x: f32, y: f32, grid_ticks: u64) -> Option<NotePlan> {
        self.pencil_plan_with_base(scroll_x, x, y, grid_ticks, PITCH_LANE_BASE)
    }

    /// `[UI-NOTE-003]` **力度柱命中**：车道内的点落在哪个音符的力度柱上。
    #[must_use]
    pub fn velocity_bar_hit_test(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        x: f32,
        y: f32,
        geometry: VelocityLaneGeometry,
    ) -> Option<usize> {
        let mut hit: Option<usize> = None;
        for index in self.notes_visible_in(scroll_x, viewport_width) {
            let note = &self.notes[index];
            let left = geometry.offset_x + note.x - scroll_x.max(0.0);
            let height = geometry.bar_height(note.velocity_normalized);
            let top = geometry.lane_height - VELOCITY_LANE_BOTTOM_MARGIN_PX - height;
            if x >= left && x <= left + geometry.bar_width && y >= top && y <= top + height {
                hit = Some(index);
            }
        }
        hit
    }

    /// `[UI-NOTE-002/003]` **视口坐标 → 吸附后的 tick**：编辑工具问"这一点落在哪个网格"的答案。
    #[must_use]
    pub fn snapped_tick_at(&self, scroll_x: f32, x: f32, grid_ticks: u64) -> u64 {
        let px = scroll_x.max(0.0) + x.max(0.0);
        if !px.is_finite() || px > u32::MAX as f32 {
            return 0;
        }
        let tick = px_to_tick(px as u32, self.ticks_per_pixel).unwrap_or(0);
        snap_tick(tick, grid_ticks)
    }
}

/// 不构造整工程 [`ViewState`] 的 $O(1)$ 铅笔落点计算。
#[must_use]
pub fn pencil_plan_for_zoom(
    ticks_per_pixel: u64,
    ppq: u64,
    scroll_x: f32,
    x: f32,
    y: f32,
    grid_ticks: u64,
    base_pitch: u8,
) -> Option<NotePlan> {
    let lane = lane_at_y_unbounded(y)?;
    let pitch = pitch_for_roll_row_with_base(lane, base_pitch)?;
    let px = scroll_x.max(0.0) + x.max(0.0);
    let start_tick = if !px.is_finite() || px > u32::MAX as f32 {
        0
    } else {
        let tick = px_to_tick(px as u32, ticks_per_pixel).unwrap_or(0);
        snap_tick(tick, grid_ticks)
    };
    Some(NotePlan {
        start_tick,
        pitch,
        duration_ticks: ppq,
    })
}

/// `[UI-NOTE-002/003]` 把 tick **吸附**到网格：四舍五入到最近的 `grid_ticks` 倍数。
#[must_use]
pub fn snap_tick(tick: u64, grid_ticks: u64) -> u64 {
    if grid_ticks == 0 {
        return tick;
    }
    let remainder = tick % grid_ticks;
    if remainder == 0 {
        return tick;
    }
    let down = tick - remainder;
    if remainder >= grid_ticks - remainder {
        down.saturating_add(grid_ticks)
    } else {
        down
    }
}

/// `逻辑像素 → tick`：整数乘法，**用 `checked_mul`**。
pub fn px_to_tick(px: u32, ticks_per_pixel: u64) -> Result<u64, BridgeError> {
    if ticks_per_pixel == 0 {
        return Err(BridgeError::ZeroTicksPerPixel);
    }
    u64::from(px)
        .checked_mul(ticks_per_pixel)
        .ok_or(BridgeError::TickBackOverflow { px })
}

/// `[MODEL-AST-001]` 一小节有多少 tick（960 PPQ × 分子 × 4 ÷ 分母）。
pub fn bar_length_ticks(time_signature: TimeSignature) -> Result<u64, BridgeError> {
    if time_signature.denominator == 0 {
        return Err(BridgeError::ZeroTimeSignatureDenominator);
    }
    PPQ.checked_mul(u64::from(time_signature.numerator))
        .and_then(|value| value.checked_mul(4))
        .map(|value| value / u64::from(time_signature.denominator))
        .ok_or(BridgeError::BarLengthOverflow)
}

/// 时间码的**格式化网格**（拍号 → 每拍 / 每小节的 tick 数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimecodeGrid {
    /// 一拍（一个分母音符）的 tick 数。
    ticks_per_beat: u64,
    /// 一小节的 tick 数（`ticks_per_beat × 分子`，**精确**，见 [`Self::from_time_signature`]）。
    ticks_per_bar: u64,
}

impl TimecodeGrid {
    /// 从拍号（分子 / 分母）推出网格；模型层拒绝该拍号时返回 `None`。
    #[must_use]
    pub fn from_time_signature(numerator: u8, denominator: u8) -> Option<Self> {
        let ticks_per_bar =
            yeban_model::SessionRuntimeState::ticks_per_bar(numerator, denominator)?;
        let ticks_per_beat = ticks_per_bar.checked_div(u64::from(numerator))?;
        if ticks_per_beat == 0 {
            return None;
        }
        Some(Self {
            ticks_per_beat,
            ticks_per_bar,
        })
    }

    /// 从**已经投影出来的两个整数**重建网格。
    #[must_use]
    pub fn from_injected(ticks_per_beat: i32, ticks_per_bar: i32) -> Option<Self> {
        let ticks_per_beat = u64::try_from(ticks_per_beat).ok()?;
        let ticks_per_bar = u64::try_from(ticks_per_bar).ok()?;
        if ticks_per_beat == 0 || ticks_per_bar < ticks_per_beat {
            return None;
        }
        Some(Self {
            ticks_per_beat,
            ticks_per_bar,
        })
    }

    /// 一拍的 tick 数。
    #[must_use]
    pub const fn ticks_per_beat(self) -> u64 {
        self.ticks_per_beat
    }

    /// 一小节的 tick 数。
    #[must_use]
    pub const fn ticks_per_bar(self) -> u64 {
        self.ticks_per_bar
    }

    /// tick → 时间码文本（`BBB.BB.TTT`：小节.**拍**.拍内 tick，全部 1 起 / 0 起，
    #[must_use]
    pub fn timecode_at(self, ticks: u64) -> String {
        self.timecode_at_with_grid(ticks, None)
    }

    /// tick → 时间码文本，拍号变化按**逐小节网格**取。
    #[must_use]
    pub fn timecode_at_with_grid(
        self,
        ticks: u64,
        bar_grid: Option<&yeban_model::BarGrid>,
    ) -> String {
        let Some(grid) = bar_grid else {
            let bar = ticks / self.ticks_per_bar + 1;
            let in_bar = ticks % self.ticks_per_bar;
            let beat = in_bar / self.ticks_per_beat + 1;
            let in_beat = in_bar % self.ticks_per_beat;
            return format!("{bar:03}.{beat:02}.{in_beat:03}");
        };
        grid.timecode_at(ticks)
    }
}

/// `[MODEL-AST-001]` tick → 时间码文本的**唯一实现**（网格来自投影，见 [`TimecodeGrid`]）。
#[must_use]
pub fn timecode_for_ticks(grid: Option<TimecodeGrid>, ticks: u64) -> String {
    timecode_for_ticks_with_grid(grid, None, ticks)
}

/// [`timecode_for_ticks`] 的逐小节版本：`bar_grid` 为 `None` 时逐字节同旧路径。
#[must_use]
pub fn timecode_for_ticks_with_grid(
    grid: Option<TimecodeGrid>,
    bar_grid: Option<&yeban_model::BarGrid>,
    ticks: u64,
) -> String {
    match grid {
        Some(grid) => grid.timecode_at_with_grid(ticks, bar_grid),
        None => format!("tick {ticks}"),
    }
}

/// `[ROAD-M3-002]` 裁剪后的**全部平行数组**（**同一索引集**）。
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleNotes {
    /// 每条音符所属的**片段池条目身份**（与其余数组同索引集；只用于作用域过滤）。
    pub clip_ids: Vec<String>,
    /// 音符块左沿 x。
    pub positions: Vec<f32>,
    /// 音符块宽。
    pub widths: Vec<f32>,
    /// 音符块顶沿 y。
    pub ys: Vec<f32>,
    /// 音高车道索引。
    pub rows: Vec<i32>,
    /// `note-{ulid}-rect` 的 `{ulid}` 段（语义元素 ID 的一半）。
    pub ulids: Vec<String>,
    /// 归一化力度（0.0..=1.0）。
    pub velocities: Vec<f32>,
    /// 微时值是否非零（与 [`Self::ulids`] 同索引集；T-FIX-675：卷帘标记面）。
    pub has_micro_timing: Vec<bool>,
    /// 人可读的无障碍标签（与 [`Self::ulids`] 同索引集；T-FIX-2005216）。
    pub labels: Vec<String>,
}

impl VisibleNotes {
    /// 只保留 clip_ids 落在 allowed 里的音符（作用域 = 选中轨）。
    pub fn retain_clip_ids(&mut self, allowed: &BTreeSet<&str>) {
        let keep: Vec<usize> = (0..self.ulids.len())
            .filter(|&index| allowed.contains(self.clip_ids[index].as_str()))
            .collect();
        if keep.len() == self.ulids.len() {
            return;
        }
        self.clip_ids = keep.iter().map(|&i| self.clip_ids[i].clone()).collect();
        self.positions = keep.iter().map(|&i| self.positions[i]).collect();
        self.widths = keep.iter().map(|&i| self.widths[i]).collect();
        self.ys = keep.iter().map(|&i| self.ys[i]).collect();
        self.rows = keep.iter().map(|&i| self.rows[i]).collect();
        self.ulids = keep.iter().map(|&i| self.ulids[i].clone()).collect();
        self.velocities = keep.iter().map(|&i| self.velocities[i]).collect();
        self.has_micro_timing = keep.iter().map(|&i| self.has_micro_timing[i]).collect();
        self.labels = keep.iter().map(|&i| self.labels[i].clone()).collect();
    }

    /// 只保留**完整落在** `[0, grid_height]` 网格画布内的音符块。
    pub fn retain_note_boxes_within(&mut self, grid_height: f32, note_height: f32) {
        if !grid_height.is_finite() || grid_height <= 0.0 || note_height <= 0.0 {
            return;
        }
        let keep: Vec<usize> = (0..self.ulids.len())
            .filter(|&index| {
                let y = self.ys[index];
                y.is_finite() && y >= 0.0 && y + note_height <= grid_height
            })
            .collect();
        if keep.len() == self.ulids.len() {
            return;
        }
        self.clip_ids = keep.iter().map(|&i| self.clip_ids[i].clone()).collect();
        self.positions = keep.iter().map(|&i| self.positions[i]).collect();
        self.widths = keep.iter().map(|&i| self.widths[i]).collect();
        self.ys = keep.iter().map(|&i| self.ys[i]).collect();
        self.rows = keep.iter().map(|&i| self.rows[i]).collect();
        self.ulids = keep.iter().map(|&i| self.ulids[i].clone()).collect();
        self.velocities = keep.iter().map(|&i| self.velocities[i]).collect();
        self.has_micro_timing = keep.iter().map(|&i| self.has_micro_timing[i]).collect();
        self.labels = keep.iter().map(|&i| self.labels[i].clone()).collect();
    }

    /// 可见音符数（各数组长度相同，故用一个函数报告）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    /// 是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }
}

/// 编排车道行的纵向几何（**投影算一次**，前缀和；所有纵向消费者读同一份）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowGeometry {
    /// 行顶沿 y（逻辑像素）。第 0 行 = [`crate::automation::TRACK_LANE_TOP_PX`]。
    pub y: f32,
    /// 行槽高（相邻两行顶沿之差）。默认布局下 = [`crate::automation::TRACK_LANE_HEIGHT_PX`]。
    pub stride: f32,
    /// 这一行的**整数**有效行高（逻辑像素）—— `RowGeometry` 的**整数真相**。
    pub height_px: u32,
}

/// 包头 / 车道矩形相对行槽高的上下留白（逻辑像素）。
pub const TRACK_ROW_GAP_PX: f32 = 2.0;

/// 剪辑矩形相对车道行的上下内缩（逻辑像素）。
pub const CLIP_ROW_INSET_PX: f32 = 4.0;

/// 编排视图一条车道的**默认**行高（整数逻辑像素）—— `ADR-0004` Q2 点名的
pub const DEFAULT_TRACK_HEIGHT_PX: u32 = 56;

/// 有效行高的**下界**（整数逻辑像素）。
pub const MIN_TRACK_HEIGHT_PX: u32 = 44;

/// 有效行高的**上界**（整数逻辑像素）。
pub const MAX_TRACK_HEIGHT_PX: u32 = 320;

/// 全局高度缩放级的**默认**百分比（`100` = 不缩放）。
pub const DEFAULT_TRACK_HEIGHT_PERCENT: u32 = 100;

/// 一次投影里**唯一**的有效行高计算（纯函数，本机可判据）—— `ADR-0004` Q2-B。
#[must_use]
pub fn effective_track_height_px(base_px: u32, percent: u32) -> u32 {
    (base_px.saturating_mul(percent) / 100).clamp(MIN_TRACK_HEIGHT_PX, MAX_TRACK_HEIGHT_PX)
}

impl RowGeometry {
    /// 包头 / 车道矩形的可画高（逻辑像素）= 行槽高 − 上下留白。
    #[must_use]
    pub fn drawn_height(self) -> f32 {
        (self.stride - TRACK_ROW_GAP_PX).max(0.0)
    }

    /// 剪辑矩形的顶沿 y（逻辑像素）= 行顶沿 + 上下内缩。
    #[must_use]
    pub fn clip_y(self) -> f32 {
        self.y + CLIP_ROW_INSET_PX
    }

    /// 剪辑矩形的可画高（逻辑像素）= 车道矩形高 − 上下内缩。
    #[must_use]
    pub fn clip_height(self) -> f32 {
        (self.drawn_height() - 2.0 * CLIP_ROW_INSET_PX).max(0.0)
    }
}

/// 轨道高度的**视图状态**（`ADR-0004` Q1-C 的"视图那一半" + Q4-A 第 2 层）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackHeightLayout {
    percent: u32,
    per_track_px: BTreeMap<String, u32>,
}

impl Default for TrackHeightLayout {
    /// 默认布局：乘子 100、无每轨覆盖 —— 即 S0 的几何（判据钉住逐位相等）。
    fn default() -> Self {
        Self {
            percent: DEFAULT_TRACK_HEIGHT_PERCENT,
            per_track_px: BTreeMap::new(),
        }
    }
}

impl TrackHeightLayout {
    /// 一个每轨高度覆盖的键（轨道身份的 26 字符规范文本）是否合法。
    #[must_use]
    fn is_valid_key(track_id: &str) -> bool {
        !track_id.is_empty()
    }

    /// 全局高度缩放级的百分比（100 = 不缩放）。
    #[must_use]
    pub fn percent(&self) -> u32 {
        self.percent
    }

    /// 每轨基准高的覆盖表（身份 → 整数逻辑像素）。
    #[must_use]
    pub fn overrides(&self) -> &BTreeMap<String, u32> {
        &self.per_track_px
    }

    /// 本布局是否就是默认布局（乘子 100 且无覆盖）—— 默认路径的快速判据。
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    /// 设置全局高度缩放级；返回"是否真的变了"（同一个值 ⇒ `false`，调用方不必重投影）。
    pub fn set_percent(&mut self, percent: u32) -> bool {
        if self.percent == percent {
            return false;
        }
        self.percent = percent;
        true
    }

    /// 去掉一条轨道的每轨覆盖（回到 [`DEFAULT_TRACK_HEIGHT_PX`]）；返回是否真的变了。
    pub fn remove_track_px(&mut self, track_id: &str) -> bool {
        self.per_track_px.remove(track_id).is_some()
    }

    /// 设置/替换一条轨道的**基准**高（整数逻辑像素，乘子尚未作用）。
    pub fn set_track_px(&mut self, track_id: &str, px: u32) -> bool {
        if px == 0 {
            return self.remove_track_px(track_id);
        }
        if !Self::is_valid_key(track_id) {
            return false;
        }
        self.per_track_px.insert(track_id.to_owned(), px) != Some(px)
    }

    /// 一条轨道的**基准**高：有覆盖用覆盖，否则用 [`DEFAULT_TRACK_HEIGHT_PX`]。
    #[must_use]
    pub fn base_px(&self, track_id: &str) -> u32 {
        self.per_track_px
            .get(track_id)
            .copied()
            .unwrap_or(DEFAULT_TRACK_HEIGHT_PX)
    }

    /// 一条轨道的**有效**行高（整数逻辑像素）—— 投影里唯一的那次计算。
    #[must_use]
    pub fn effective_px(&self, track_id: &str) -> u32 {
        effective_track_height_px(self.base_px(track_id), self.percent)
    }

    /// 从宿主窗口的**三个**视图态属性构造布局（纯函数；`host::track_height_layout` 是唯一调用点）。
    #[must_use]
    pub fn from_view_state(ids: &[String], pxs: &[f32], percent: i32) -> Self {
        let mut layout = Self {
            percent: u32::try_from(percent).unwrap_or(0),
            per_track_px: BTreeMap::new(),
        };
        for (id, px) in ids.iter().zip(pxs.iter()) {
            if !Self::is_valid_key(id) || !px.is_finite() {
                continue;
            }
            let rounded = px.round();
            if rounded <= 0.0 {
                continue;
            }
            if let Ok(px) = u32::try_from(rounded as i64) {
                layout.per_track_px.insert(id.clone(), px);
            }
        }
        layout
    }
}

/// 投影**全部非主总线轨道**的行几何（`BTreeMap` 键序 ⇒ 与 [`TrackView::index`] 同序），
#[must_use]
pub fn track_rows_with_layout(
    project: &YebanProjectV1,
    layout: &TrackHeightLayout,
) -> Vec<RowGeometry> {
    let mut rows = Vec::new();
    let mut y = crate::automation::TRACK_LANE_TOP_PX;
    for id in project.display_track_ids() {
        let track = some_or_continue!(project.tracks.get(&id));
        let hidden = track_hidden_by_folder(project, track);
        let height_px = if hidden {
            0
        } else {
            layout.effective_px(&track.id.to_canonical_string())
        };
        #[allow(clippy::cast_precision_loss)] // ≤ MAX_TRACK_HEIGHT_PX = 320 ≪ 2^24 ⇒ 精确
        let stride = height_px as f32;
        rows.push(RowGeometry {
            y,
            stride,
            height_px,
        });
        y += stride;
    }
    rows
}

/// 投影**全部非主总线轨道**的行几何，行高用**默认布局**（无每轨覆盖、乘子 100）。
#[must_use]
pub fn track_rows(project: &YebanProjectV1) -> Vec<RowGeometry> {
    track_rows_with_layout(project, &TrackHeightLayout::default())
}

/// 通道 EQ 的单段**投影**（T-FIX-2005121，EQ-B）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelEqBandView {
    /// 本段所有规范参数名都在设备参数表里（别名也算）。
    pub connected: bool,
    /// 增益（dB）。
    pub gain: f32,
    /// 转折 / 中心频率（Hz）。
    pub freq: f32,
    /// 品质因数；低架 / 高架没有 Q ⇒ `None`。
    pub q: Option<f32>,
}

/// 一条轨的**通道 EQ 投影**（设备参数是唯一事实源）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelEqView {
    /// 提供这六段的设备身份（26 字符文本）—— 写入面按身份在权威链里重解析槽位。
    pub device_id: String,
    /// EQ 级开关（`eq_enabled`；缺参数 ⇒ `true`，与 DSP 的“缺省开启”一致）。
    pub enabled: bool,
    /// 六段，顺序固定：低 / 中 / 第二中 / 第三中 / 第四中 / 高。
    pub bands: [ChannelEqBandView; CHANNEL_EQ_BAND_COUNT],
}

/// 视图里的一个轨道（**不是**模型实体 —— 它是投影结果，可以带界面派生字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct TrackView {
    /// 视图内的轨道序号（0 起，**已排除**主总线）。进 `track-{i}-*` 的语义 ID。
    pub index: usize,
    /// `EntityId` 的 26 字符规范文本。
    pub id: String,
    /// 显示名（`TrackV3::name`）。
    pub name: String,
    /// 轨道类型（`midi` / `audio` / `aux-return` / `master`），`.slint` 用它选图标位。
    pub kind: &'static str,
    /// 界面色标（`TrackV3::color`；`None` = 未设色，投影时回退品牌分支 `#2C3A63`，不是当前主题的 line-strong）。
    pub color: Option<String>,
    /// 已解析（或已回退）的色标 RGB —— `.slint` 的 `[color]` 数组由它构造。
    pub color_rgb: RgbColor,
    /// 规范化的 `#RRGGBB` 文本（回退色也在这里），进控件树标签与判据。
    pub color_hex: String,
    /// 静音（`TrackV3::mute`）。
    pub mute: bool,
    /// 独奏（`TrackV3::solo`）。
    pub solo: bool,
    /// 独奏安全（`TrackV3::solo_safe`）。
    pub solo_safe: bool,
    /// 极性反转（`TrackV3::invert_polarity`，T-FIX-2012329；`None` = 不反转）。
    pub invert_polarity: bool,
    /// T-FIX-2005608：显示父级（`TrackV3::folder_id` 的规范文本）。
    pub folder_id: Option<String>,
    /// T-FIX-2005608：在父子森林中的深度（根轨 = 0）。
    pub folder_depth: usize,
    /// T-FIX-2006437：该轨是否有直接子轨（界面据此显示折叠箭头）。
    pub has_children: bool,
    /// T-FIX-2006437：该轨作为文件夹时是否折叠（`TrackV3::folder_collapsed`）。
    pub folder_collapsed: bool,
    /// T-FIX-2006437：该轨当前是否被祖先文件夹折叠隐藏（自身折叠不影响自身）。
    pub visible: bool,
    /// 录音就绪（`TrackV3::is_armed()`，T-FIX-2005076）。
    pub armed: bool,
    /// 冻结（`TrackV3::is_frozen()`，T-FIX-2020518）：轨道头 frozen 徽标与
    /// freeze/unfreeze 菜单状态文案的数据来源，GUI 不得再对冻结轨无披露。
    pub frozen: bool,
    /// 硬件输入通道路由显示文本（`TrackV3::input_channels`）。
    pub input_routing_label: String,
    /// ⭐ SFZ 采样器绑定的**路径原文**（`TrackV3::sampler`，`#76` 的模型字段）。
    pub sampler_path: Option<String>,
    /// ⭐ 阶段 2：采样器绑定的**手动八度覆盖**（`SamplerBinding::effective_octave_override`
    pub sampler_octave_override: Option<i32>,
    /// 音量 (dB)，原样保留模型值。
    pub volume_db: f32,
    /// 音量的显示文本（`{:.1}` dB）。
    pub volume_display: String,
    /// 推子位置（0.0–1.0），由 [`volume_fraction`] 从 `volume_db` 派生。
    pub volume_fraction: f32,
    /// 声相，模型是 `-1.0..=1.0` 的 `f32`；投影成**整数千分之一**以避免在界面层碰浮点。
    pub pan_millis: i32,
    /// 声相的显示文本（`"C"` / `"L50"` / `"R30"`）—— `.slint` 直接画它，界面不做任何算术。
    pub pan_display: String,
    /// ⭐ T-FIX-2005111：**读开投影**（`AutomationLane::read_enabled` 为真且有音量/声相泳道时）。
    pub automation_read: bool,
    /// 通道条上的自动化角标文本：`"READ"`（读开）/ `"AUTO"`（有泳道但读关）/ `""`（无泳道）。
    pub automation_badge: String,
    /// 求值后的音量 (dB)：读开且该 tick 有值 ⇒ 自动化值；否则等于 [`Self::volume_db`]。
    pub effective_volume_db: f32,
    /// 求值后的音量显示文本（`"{:.1}"`）。
    pub effective_volume_display: String,
    /// 求值后的推子位置（0.0–1.0）。
    pub effective_volume_fraction: f32,
    /// 求值后的声相千分之一（读开且有声相泳道时取自动化值）。
    pub effective_pan_millis: i32,
    /// 求值后的声相显示文本。
    pub effective_pan_display: String,
    /// 该轨道上的摆放数量（`TrackV3::clips` 的长度）。
    pub clip_count: usize,
    /// 该轨真实设备链的显示名（`TrackV3::devices` 的 `DeviceDefinition::name`，链序）。
    pub devices: Vec<String>,
    /// T-FIX-2016008：该轨是否装有发声乐器设备（`InternalInstrument` /
    /// `ExternalInstrument`；效果器不算）。SFZ 报告据此区分“内置乐器发声”
    /// 与“无发声设备”。
    pub has_instrument_device: bool,
    /// ⭐ T-FIX-2005121：该轨第一台**通道 EQ 设备**的六段真实参数投影。
    pub channel_eq: Option<ChannelEqView>,
    /// 通道条上除 EQ 六段之外的参数行（压缩 / 动态 EQ / 滤波 / 宽度；无设备 ⇒ 空行文本）。
    pub channel_strip_params: Vec<ChannelStripParamRow>,
    /// 通道条链首 trim（`input_gain_db`，dB）的投影。
    pub channel_trim_db: Option<f32>,
    /// 该轨道在路由图中的主输出目标名（如 `"Master"` / `"Strings Bus"` / `"Unrouted"`）。
    pub bus_name: String,
    /// 是否为 `master_bus_track_id` 指向的主总线。
    pub is_master: bool,
    /// 编排车道的**行顶沿 y**（逻辑像素）—— 由 [`track_rows`] 的前缀和给出。
    pub y: f32,
    /// 编排车道的**行矩形高**（逻辑像素）= 行槽高 − [`TRACK_ROW_GAP_PX`]。
    pub height: f32,
    /// 这一行的**有效行高**（整数逻辑像素，`ADR-0004` S1）—— 投影的**整数真相**：
    pub row_height_px: u32,
}

/// 卷帘选区摘要（T-FIX-1084）：状态栏「选区信息」格的一次性数据源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionSummary {
    /// 选中音符颗数（> 0）。
    pub count: u32,
    /// 选中音符的最小 MIDI 音高（0..=127）。
    pub min_pitch: u8,
    /// 选中音符的最大 MIDI 音高（0..=127，`>= min_pitch`）。
    pub max_pitch: u8,
    /// 选中音符所在剪辑的轨名，去重按名字排序（可能为空：选中音符的 clip 不在投影里）。
    pub track_names: Vec<String>,
    /// tick 并集起点。
    pub start_tick: u64,
    /// tick 并集终点（>= start_tick）。
    pub end_tick: u64,
}

/// 工程**实际参与离线渲染**的轨道名披露（T-FIX-2020937）：与可闻范围
/// 共用同一静音/独奏判定；`participating` 为过滤后仍可发声的渲染轨，
/// `excluded` 为带内容但被静音/独奏过滤排除的轨。名称按 `track_order` 稳定排序。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectRenderTrackDisclosure {
    /// 过滤后参与渲染的轨道名。
    pub participating: Vec<String>,
    /// 带内容但被静音/独奏过滤排除的轨道名。
    pub excluded: Vec<String>,
}

/// 汇总工程实际参与渲染与静音/独奏排除的轨道名（同一有效判定口径）。
#[must_use]
pub fn project_render_track_disclosure(project: &YebanProjectV1) -> ProjectRenderTrackDisclosure {
    let any_solo = project.any_solo_excluding_master();
    let mut ordered: Vec<EntityId> = Vec::with_capacity(project.tracks.len());
    let mut seen = std::collections::BTreeSet::new();
    for id in &project.track_order {
        if project.tracks.contains_key(id) && seen.insert(*id) {
            ordered.push(*id);
        }
    }
    for id in project.tracks.keys() {
        if seen.insert(*id) {
            ordered.push(*id);
        }
    }
    let mut disclosure = ProjectRenderTrackDisclosure::default();
    for id in ordered {
        if id == project.master_bus_track_id {
            continue;
        }
        let Some(track) = project.tracks.get(&id) else {
            continue;
        };
        if track.sampler.is_none() && track.clips.is_empty() {
            continue;
        }
        let audible = project.track_is_audible_with(id, any_solo);
        let has_audible_content = track.sampler.is_some()
            || track
                .clips
                .values()
                .any(|placement| project.placement_is_audible(placement));
        if audible && has_audible_content {
            disclosure.participating.push(track.name.clone());
        } else {
            disclosure.excluded.push(track.name.clone());
        }
    }
    disclosure
}

/// 零分配计算工程所有非主总线轨道上未静音片段的最远末端 tick（Batch 16 #19：与
/// `ViewState::from_project(project)?.audible_end_tick()` 逐位一致，免去离线渲染末尾构建整棵 GUI 视图）。
#[must_use]
pub fn project_audible_end_tick(project: &YebanProjectV1) -> u64 {
    let any_solo = project.any_solo_excluding_master();
    let mut max_end = 0u64;
    for (id, track) in &project.tracks {
        if *id == project.master_bus_track_id || !project.track_is_audible_with(*id, any_solo) {
            continue;
        }
        for placement in track.clips.values() {
            if project.placement_is_audible(placement) {
                let mut end = placement
                    .start_tick
                    .saturating_add(placement.duration_ticks);
                if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                    && let Some(notes) = entry.content.notes()
                    && placement.loop_repeat().is_none()
                {
                    for note in notes.values() {
                        let note_end = placement
                            .start_tick
                            .saturating_add(note.start_tick)
                            .saturating_add(note.duration_ticks);
                        end = end.max(note_end);
                    }
                }
                if end > max_end {
                    max_end = end;
                }
            }
        }
    }
    max_end
}

/// 视图里的一个 MIDI 音符（`MidiNote` + 它落在哪个片段池条目上 + 投影算出的位置）。
/// 26 字节栈内联 ULID 规范文本（零堆分配、可 `Copy`、`Deref<Target = str>`）。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InlineUlid([u8; 26]);

impl InlineUlid {
    /// 从 [`EntityId`] 零分配编码 26 字节规范 ULID 文本。
    #[must_use]
    pub fn from_entity_id(id: EntityId) -> Self {
        Self(id.to_canonical_bytes())
    }

    /// 借用 26 字符规范文本切片。
    #[must_use]
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("")
    }
}

impl std::ops::Deref for InlineUlid {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl AsRef<str> for InlineUlid {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl std::borrow::Borrow<str> for InlineUlid {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Display for InlineUlid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::fmt::Debug for InlineUlid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

impl PartialEq<str> for InlineUlid {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for InlineUlid {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for InlineUlid {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl PartialEq<InlineUlid> for String {
    fn eq(&self, other: &InlineUlid) -> bool {
        self.as_str() == other.as_str()
    }
}

impl PartialEq<InlineUlid> for &str {
    fn eq(&self, other: &InlineUlid) -> bool {
        *self == other.as_str()
    }
}

/// 视图里的一个 MIDI 音符（卷帘与力度泳道共享同一份投影）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteView {
    /// 视图内序号（片段池键序 → 音符键序，去重保序）。
    pub index: usize,
    /// `MidiNote::id` 的 26 字符规范文本 —— `note-{ulid}-rect` 的 `{ulid}` 段（栈内联零堆分配）。
    pub id: InlineUlid,
    /// 来自哪个片段池条目（`ClipPoolEntry::id`），栈内联 `Copy` 消除十万音符逐条 `Arc` 原子增减与逐项 Drop。
    pub clip_id: InlineUlid,
    /// 起始 tick（`MidiNote::start_tick`）。
    pub start_tick: u64,
    /// 结束 tick（`start_tick + duration_ticks`，`checked_add`）。
    pub end_tick: u64,
    /// 时值（tick）。
    pub duration_ticks: u64,
    /// 音高 0..=127。
    pub pitch: u8,
    /// 力度 0..=127（模型原值）。
    pub velocity: u8,
    /// 力度归一化到 0.0–1.0（力度泳道按比例画柱高）。
    pub velocity_normalized: f32,
    /// 该音符的微时值是否**非零**（`micro_timing_ticks` 为 `Some(非 0)`）。
    pub has_micro_timing: bool,
    /// 音符块左沿相对时间轴 0 的 x（逻辑像素，`tick_to_px(start_tick)`）。
    pub x: f32,
    /// 音符块宽（逻辑像素，下限 [`MIN_BLOCK_WIDTH_PX`]）。
    pub width: f32,
    /// 音高车道索引（0 = 最上面一条；由 [`pitch_lane`] 整数映射）。
    pub row: i32,
    /// 音符块顶沿的相对 y（逻辑像素，= `PITCH_LANE_HEIGHT_PX × row + NOTE_INSET_Y_PX`）。
    pub y: f32,
}

/// 视图里的一个剪辑摆放（`ClipPlacement` + 它落在哪条轨 / 哪个片段池条目上）。
#[derive(Debug, Clone, PartialEq)]
pub struct ClipView {
    /// 视图内的剪辑序号（0 起，按"轨道序 → 摆放身份"排序）。
    pub index: usize,
    /// 摆放身份（`ClipPlacement::id`）的规范文本 —— `[UI-TEST-001]` 的 `clip-{ulid}-header`。
    pub placement_id: String,
    /// 片段池身份（`ClipPlacement::clip_id`），用于显示名与内容类型。
    pub clip_id: String,
    /// 落在哪条视图轨道上（[`TrackView::index`]）。
    pub track_index: usize,
    /// 该轨道的显示名。
    pub track_name: String,
    /// 片段池条目的显示名（`ClipPoolEntry::name`）。
    pub clip_name: String,
    /// 片段内容类型：`midi` / `audio`。
    pub content: &'static str,
    /// 音频片段的资产哈希（CAS 键，`ClipContent::Audio::asset`）。
    pub asset_hash: Option<String>,
    /// 界面标签：**片段名**（空名时 `"未命名片段"`）。轨道名由轨道头单独显示，
    pub label: String,
    /// 起始 tick（`ClipPlacement::start_tick`）。
    pub start_tick: u64,
    /// 结束 tick（`start_tick + duration_ticks`，`checked_add`）。
    pub end_tick: u64,
    /// 摆放时值 (tick)。
    pub duration_ticks: u64,
    /// 淡入时长 (tick，`ClipPlacement::fade_in_ticks`，未设置 ⇒ 0)。
    pub fade_in_ticks: u64,
    /// 淡出时长 (tick，`ClipPlacement::fade_out_ticks`，未设置 ⇒ 0)。
    pub fade_out_ticks: u64,
    /// 时间轴相对 x（逻辑像素，0 = tick 0）。
    pub x: f32,
    /// 块宽（逻辑像素，下限 [`MIN_BLOCK_WIDTH_PX`]）。
    pub width: f32,
    /// 块顶沿相对 y（逻辑像素）= 所在行的 [`RowGeometry::clip_y`]。
    pub y: f32,
    /// 块高（逻辑像素）= 所在行的 [`RowGeometry::clip_height`]（旧 `.slint` 的 `46px`）。
    pub height: f32,
    /// 车道序号（= [`ClipView::track_index`]，进 `canonical_lines` 的 `lane=`）。
    pub lane: i32,
    /// 是否静音（`ClipPlacement::muted`）。
    pub muted: bool,
    /// 当前是否可闻（轨与摆放均通过 mute/solo 门控）。
    pub audible: bool,
    /// 音频片段的真实增益 (dB)，取自片段池条目 `ClipContent::Audio.gain_db`
    pub gain_db: Option<f32>,
    /// 音频片段在素材内的起始帧（`ClipPlacement::source_start_samples`，`None` ⇒ 0）。
    pub source_start_samples: u64,
    /// 这次摆放消费的素材帧数（`duration_ticks` 由 `ticks_to_frames` 换算）。
    pub source_frames: u64,
    /// 音频片段弹性拉伸比（`ClipContent::Audio::stretch_ratio`；非音频为 1.0）。
    pub audio_stretch_ratio: f32,
    /// 音频片段音高移动音分数（`ClipContent::Audio::pitch_shift_cents`；非音频为 0.0）。
    pub audio_pitch_shift_cents: f32,
    /// 音频片段是否反转（`ClipContent::Audio::reverse`）。
    pub audio_reverse: bool,
    /// 循环是否启用（`ClipPlacement::loop_config.enabled`）。
    pub loop_enabled: bool,
    /// 循环起点 tick（未启用时仍如实带出配置值）。
    pub loop_start_tick: u64,
    /// 循环终点 tick（未启用时仍如实带出配置值）。
    pub loop_end_tick: u64,
    /// MIDI 片段池条目的音符总数（音频片段为 0；投影期 O(1) 写入，免去 `apply_view` 遍历全工程音符）。
    pub note_count: usize,
}

/// 视图里的一个曲式段落（`SectionV3`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SectionView {
    /// 视图内序号（`BTreeMap` 键序 ⇒ 身份升序 ⇒ 跨进程稳定）。
    pub index: usize,
    /// 段落身份规范文本。
    pub id: String,
    /// 段落名（`Intro` / `Verse` / …）。
    pub name: String,
    /// 起始 tick。
    pub start_tick: u64,
    /// 结束 tick。
    pub end_tick: u64,
    /// 时间轴相对 x（逻辑像素）。
    pub x: f32,
    /// 卡片宽（逻辑像素，下限 [`MIN_BLOCK_WIDTH_PX`]）。
    pub width: f32,
    /// 界面色标。
    pub color: Option<String>,
    /// 已解析（或已回退）的色标 RGB —— 与轨道 / 场景色标**同一处**解析。
    pub color_rgb: RgbColor,
    /// 规范化的 `#RRGGBB` 文本（回退色也在这里），进控件树标签与判据。
    pub color_hex: String,
}

/// 素材池面板一行里展示的**资产哈希前缀长度**（64 位十六进制的前 8 位）。
pub const ASSET_PREFIX_CHARS: usize = 8;

/// 视图里的一个**素材池条目**（`YebanProjectV1::clip_pool` 的一行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetPoolRowView {
    /// 片段池身份规范文本（`ClipPoolEntry::id`）。
    pub clip_id: String,
    /// 显示名（`ClipPoolEntry::name`）。
    pub name: String,
    /// 内容类型（`"音频"` / `"MIDI"`）。
    pub kind: String,
    /// 该行**拿得到**的字段：音频 = 字节数／资产前缀／增益；MIDI = 音符条数。
    pub detail: String,
    /// 一整行无障碍标签（`"{name} · {kind} · {detail}"`）。
    pub label: String,
}

/// 设备卡上**一个**可写且已识别的参数（设备架旋钮的落点）。
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceWritableParamView {
    /// 设备参数里的**原拼写**（宿主按设备身份＋这个拼写写回；内置乐器的 `cutoff`
    pub name: String,
    /// 人话标签（契约 `doc` 第一分句，如“衰减长度”；T-FIX-2005113）。
    pub label: String,
    /// 当前值（引擎值，未归一化）。
    pub value: f32,
    /// 有效值域下界（只来自效果器契约）。
    pub min: f32,
    /// 有效值域上界。
    pub max: f32,
    /// 单位（`""` = 无量纲）。
    pub unit: String,
    /// 在 `DeviceDefinition::params` 里的下标（模型层寻址用；宿主仍按身份/名字重查）。
    pub param_index: usize,
}

/// 设备机架里的一格设备 —— **当前展示轨** `TrackV3::devices` 的一条。
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRowView {
    /// 在 `TrackV3::devices` 里的下标（`Op::InsertDevice` / `RemoveDevice` 的寻址单位）。
    pub slot_index: usize,
    /// 设备身份规范文本（`DeviceDefinition::id`）。
    pub device_id: String,
    /// 显示名（`DeviceDefinition::name`）。
    pub name: String,
    /// 是否为乐器设备（内部/外部乐器）；效果器卡片的页脚按钮应打开参数编辑面而非音色菜单。
    pub is_instrument: bool,
    /// 是否旁通（`DeviceDefinition::bypassed`）。
    pub bypassed: bool,
    /// 已识别参数的**用户文案**：`"EQ：低架增益 6 dB、低架转折频率 200 Hz"`
    pub recognised: String,
    /// 未生效参数的用户文案：`"1 个参数未生效：cutoff"`（只报名字，值是诊断串、
    pub unrecognised: String,
    /// ⭐ **实时执行口径**（ISS-MX4ODDR1-B73574）：外置插件在本仓**只离线执行**，
    pub live_note: String,
    /// ⭐ T-FIX-2005134：外置插件的**延迟读数** —— `"延迟 0 采样"`（`DeviceDefinition::
    pub latency: String,
    /// ⭐ **C2**：这台设备的真实参数曲线（420×100 SVG Path）；无参数数据
    pub curve_svg: String,
    /// 本台第一个**可写且已识别**的参数（设备卡第一旋钮的唯一数据形态）；一个都没有 ⇒ `None`。
    pub first_writable: Option<DeviceWritableParamView>,
    /// 本台第二个**可写且已识别**的参数（设备卡第二旋钮的唯一数据形态）；不足两个 ⇒ `None`。
    pub second_writable: Option<DeviceWritableParamView>,
    /// 本台第 3..N 个**可写且已识别**的参数（#17：使多参数设备如 Reverb/Delay/Compressor 全部参数可达）。
    pub extra_writable: Vec<DeviceWritableParamView>,
}

/// 设备行 → 第 3..N 旋钮嵌套模型（与 [`device_params_for_rows`] 同口径）。
#[must_use]
pub fn device_extra_params_for_rows(
    devices: &[DeviceRowView],
) -> Vec<Vec<crate::ui::DeviceExtraParamView>> {
    devices
        .iter()
        .map(|row| {
            row.extra_writable
                .iter()
                .map(|param| crate::ui::DeviceExtraParamView {
                    device_id: row.device_id.as_str().into(),
                    name: param.name.as_str().into(),
                    label: param.label.as_str().into(),
                    value: param.value,
                    minimum: param.min,
                    maximum: param.max,
                    unit: param.unit.as_str().into(),
                    value_text: device_param_value_text(param).into(),
                })
                .collect()
        })
        .collect()
}

/// 设备行 → 设备卡旋钮模型（与 [`ViewState::device_params`] 同一口径）。
#[must_use]
pub fn device_params_for_rows(devices: &[DeviceRowView]) -> Vec<crate::ui::DeviceParamView> {
    devices
        .iter()
        .map(|row| {
            let first = row.first_writable.as_ref();
            let second = row.second_writable.as_ref();
            crate::ui::DeviceParamView {
                device_id: row.device_id.as_str().into(),
                name: first.map_or("", |param| param.name.as_str()).into(),
                label: first.map_or("", |param| param.label.as_str()).into(),
                value: first.map_or(0.0, |param| param.value),
                minimum: first.map_or(0.0, |param| param.min),
                maximum: first.map_or(0.0, |param| param.max),
                unit: first.map_or("", |param| param.unit.as_str()).into(),
                value_text: first
                    .map_or_else(String::new, device_param_value_text)
                    .into(),
                second_name: second.map_or("", |param| param.name.as_str()).into(),
                second_label: second.map_or("", |param| param.label.as_str()).into(),
                second_value: second.map_or(0.0, |param| param.value),
                second_minimum: second.map_or(0.0, |param| param.min),
                second_maximum: second.map_or(0.0, |param| param.max),
                second_unit: second.map_or("", |param| param.unit.as_str()).into(),
                second_value_text: second
                    .map_or_else(String::new, device_param_value_text)
                    .into(),
            }
        })
        .collect()
}

impl DeviceRowView {
    /// 一整行无障碍标签：`"{name} · 已旁通/生效"`。
    #[must_use]
    pub fn label(&self) -> String {
        let base = format!(
            "{} · {}",
            self.name,
            if self.bypassed { "已旁通" } else { "生效" }
        );
        if self.live_note.is_empty() {
            base
        } else {
            format!("{base} · {}", self.live_note)
        }
    }
}

/// 设备机架上那一格**可编辑**的 EQ 低架增益（`eq_low_gain`）。
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceEqView {
    /// ⭐ `#182`：设备身份（`DeviceDefinition::id` 的 26 字符文本）—— 手势唯一的寻址单位。
    pub device_id: String,
    /// 设备链下标（模型层 `AutomationTarget::DeviceParam` 的字段；⛔ 不用来寻址）。
    pub slot_index: usize,
    /// 该设备 `params` 里的下标。
    pub param_index: usize,
    /// 设备显示名（界面标题用）。
    pub device_name: String,
    /// 当前值 (dB)，模型原值。
    pub value_db: f32,
    /// 有效值域下界 (dB)，来自契约。
    pub min_db: f32,
    /// 有效值域上界 (dB)，来自契约。
    pub max_db: f32,
}

/// 发送条里的一行 —— **展示轨**上的一条 `RoutingKind::SendToAux` 边。
#[derive(Debug, Clone, PartialEq)]
pub struct SendRowView {
    /// 路由边身份规范文本（`RoutingEdge::id`，26 字符 ULID）—— 三个手势的寻址单位。
    pub edge_id: String,
    /// 目的地音轨身份。
    destination_id: EntityId,
    /// 目的地音轨显示名（`RoutingEdge::destination_node` 指向的 `TrackV3::name`）。
    pub destination_name: String,
    /// 边增益（`RoutingEdge::gain_db`；`None` = 单位增益）。
    pub gain_db: Option<f32>,
    /// 增益的显示文本：`Some(v)` ⇒ `"{v} dB"`，`None` ⇒ `"单位增益"`。
    pub gain_display: String,
}

impl SendRowView {
    /// 一整行无障碍标签：`"{目的地} · {增益}"`。
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} · {}", self.destination_name, self.gain_display)
    }
}

/// 路由图一个节点的投影行（T-FIX-2005296）。
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingNodeView {
    /// 节点身份规范文本（`EntityId`，26 字符 ULID）。
    pub id: String,
    /// 节点显示名（`TrackV3::name`；不在 `tracks` 里时为 `"未知节点 {ulid}"`）。
    pub name: String,
    /// 节点类型显示（`"音轨"` / `"辅助返回"` / `"主总线"`）。
    pub kind_label: String,
}

impl RoutingNodeView {
    /// 一整行无障碍标签：`"{名} · {类型}"`。
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} · {}", self.name, self.kind_label)
    }
}

/// 路由图一条边的投影行（T-FIX-2005296）。
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingEdgeView {
    /// 边身份规范文本（`RoutingEdge::id`）。
    pub edge_id: String,
    /// 源节点身份规范文本。
    pub source_id: String,
    /// 目标节点身份规范文本。
    pub destination_id: String,
    /// 源节点显示名。
    pub source_name: String,
    /// 目标节点显示名。
    pub destination_name: String,
    /// 边类型（与模型 `RoutingKind` 同义）。
    pub kind: RoutingKind,
    /// 边增益（`None` = 单位增益）。
    pub gain_db: Option<f32>,
}

impl RoutingEdgeView {
    /// 一整行无障碍标签：`"{源} → {目标} · {类型} · {增益}"`，不含身份文本。
    #[must_use]
    pub fn label(&self) -> String {
        format!(
            "{} → {} · {} · {}",
            self.source_name,
            self.destination_name,
            routing_kind_label(self.kind),
            send_gain_display(self.gain_db)
        )
    }

    /// 边类型给界面的短码（`"output"` / `"bus-output"` / `"send"` / `"sidechain"`）。
    #[must_use]
    pub fn kind_code(&self) -> &'static str {
        match self.kind {
            RoutingKind::TrackToBus => "output",
            RoutingKind::BusToMaster => "bus-output",
            RoutingKind::SendToAux => "send",
            RoutingKind::Sidechain => "sidechain",
        }
    }
}

/// 路由边类型的显示名（**唯一**的格式化实现；界面不许另写一份）。
#[must_use]
pub fn routing_kind_label(kind: RoutingKind) -> &'static str {
    match kind {
        RoutingKind::TrackToBus => "输出",
        RoutingKind::BusToMaster => "总线输出",
        RoutingKind::SendToAux => "发送",
        RoutingKind::Sidechain => "侧链",
    }
}

/// 路由节点类型的显示名（**唯一**的格式化实现）。
#[must_use]
pub fn routing_node_kind_label(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Midi | TrackKind::Audio => "音轨",
        TrackKind::AuxReturn => "辅助返回",
        TrackKind::Master => "主总线",
    }
}

/// 发送增益的显示文本（**唯一**的格式化实现）。
fn send_gain_display(gain_db: Option<f32>) -> String {
    gain_db.map_or_else(|| "单位增益".to_owned(), |gain_db| format!("{gain_db} dB"))
}

/// 宏的一条**级联去向**（`MacroMapping`）的显示行。
#[derive(Debug, Clone, PartialEq)]
pub struct MacroMappingView {
    /// 目标的一行显示名（[`automation_target_display`]，界面层唯一实现）。
    pub target_label: String,
    /// `depth` 的显示文本（带符号；单位 = 目标单位，`MacroMapping::depth` 的口径）。
    pub depth_display: String,
}

impl MacroMappingView {
    /// 一条映射的显示文本：`"{目标} {带符号深度}"`。
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} {}", self.target_label, self.depth_display)
    }
}

/// 宏面板里的一行 —— **展示轨**的 `TrackV3::macros` 一条。
#[derive(Debug, Clone, PartialEq)]
pub struct MacroRowView {
    /// 宏在 `TrackV3::macros` 里的下标（`SetMacro` 的 `macro_index`）。
    pub macro_index: usize,
    /// 宏名（`MacroParameter::name`）。
    pub name: String,
    /// 宏当前位置 0.0..=1.0（`MacroParameter::value`，滑块位置就是它）。
    pub value: f32,
    /// 位置的显示文本（[`macro_value_display`]）。
    pub value_display: String,
    /// 这个宏的级联去向（`MacroParameter::mappings`，按模型顺序）。
    pub mappings: Vec<MacroMappingView>,
}

impl MacroRowView {
    /// 一整行无障碍标签：`"{宏名} · {位置}"`。
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} · {}", self.name, self.value_display)
    }

    /// 级联去向的一行摘要：`"音量 +6 · 声相 -0.5"`；没有映射 ⇒ 空串
    #[must_use]
    pub fn mapping_summary(&self) -> String {
        self.mappings
            .iter()
            .map(MacroMappingView::label)
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// 带上级联去向的一整行无障碍标签：`"{宏名} · {位置} · → {去向}"`。
    #[must_use]
    pub fn accessible_label(&self) -> String {
        let summary = self.mapping_summary();
        if summary.is_empty() {
            self.label()
        } else {
            format!("{} · → {summary}", self.label())
        }
    }
}

/// 发送增益的九语短名（顺序 = [`crate::cli::Language::ALL`]；T-FIX-2016199 新撰，
/// 非 `.po` 词条——`automation.rs` 的 `TARGET_SEND_IN` 带边身份，此处通用名不带）。
const SEND_GAIN_IN: [&str; 9] = [
    "发送增益",
    "Send gain",
    "Gain d'envoi",
    "Ganancia de envío",
    "Ganho de envio",
    "送信ゲイン",
    "전송 게인",
    "Усиление посыла",
    "Send-Gain",
];

/// 自动化目标的一行显示名（界面层**唯一**实现）。
#[must_use]
pub fn automation_target_display(target: &AutomationTarget) -> String {
    automation_target_display_in(target, crate::host::current_language())
}

/// [`automation_target_display`] 的语言化版本（T-FIX-2016199）：Volume / Pan /
/// DeviceParam / Macro / MidiCc 复用 [`crate::automation::AutomationTargetDisplay::label_in`]
///（`name: None` 保通用形，不取文档名——行文与旧版一致）；SendGain 用 [`SEND_GAIN_IN`]。
#[must_use]
pub fn automation_target_display_in(
    target: &AutomationTarget,
    lang: crate::cli::Language,
) -> String {
    use crate::automation::AutomationTargetDisplay;
    match target {
        AutomationTarget::TrackVolume { .. } => AutomationTargetDisplay::Volume.label_in(lang),
        AutomationTarget::TrackPan { .. } => AutomationTargetDisplay::Pan.label_in(lang),
        AutomationTarget::SendGain { .. } => SEND_GAIN_IN[lang.index()].to_owned(),
        AutomationTarget::DeviceParam {
            slot_index,
            param_index,
            ..
        } => AutomationTargetDisplay::DeviceParam {
            slot: *slot_index,
            param: *param_index,
            name: None,
        }
        .label_in(lang),
        AutomationTarget::Macro { macro_index, .. } => AutomationTargetDisplay::Macro {
            index: *macro_index,
            name: None,
        }
        .label_in(lang),
        AutomationTarget::MidiCc { controller, .. } => AutomationTargetDisplay::MidiCc {
            controller: *controller,
        }
        .label_in(lang),
    }
}

/// 级联深度的显示文本：恒带符号（`"+6"` / `"-0.5"` / `"+0"`）。
#[must_use]
pub fn macro_depth_display(depth: f32) -> String {
    format!("{depth:+}")
}

/// 宏映射的写入状态锚点（历史 + 现状，带落点）。
pub const MACRO_MAPPING_PANEL_NOT_WIRED: &str = "宏映射编辑入口已接线（写路径已存在：Op::SetMacroMappings，T-FIX-96 已落地；T-FIX-257 面板已接建立 / 改绑 / 删除，GUI 一律经 Op 提交，不许绕过 Op 直改模型）";

/// 旧名存档（ISS-MWTZ18HO 名实对齐）：写路径落地（T-FIX-96）后，`NO_WRITE_PATH` 一名
#[must_use]
pub fn macro_mapping_panel_not_wired() -> &'static str {
    MACRO_MAPPING_PANEL_NOT_WIRED
}

/// 宏位置的显示文本（**唯一**的格式化实现）：0.0..=1.0 映射成 `"0%".."100%"`。
#[must_use]
pub fn macro_value_display(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

/// 宏映射编辑器的固定行数（`.slint` 的 `for ... in 8` 与注册表**同一份**读数）。
pub const MACRO_MAPPING_EDITOR_ROWS: usize = 8;

/// 目标选择器的固定行数（`.slint` 的 `for ... in 12` 与注册表**同一份**读数）。
pub const MACRO_MAPPING_CHOICE_ROWS: usize = 12;

/// 目标选择器的一行：稳定键 + 显示名 + 模型目标。
#[derive(Debug, Clone, PartialEq)]
pub struct MacroTargetChoice {
    /// 稳定键（`volume` / `pan` / `send-{edge}` / `device-{slot}-{param}` / `macro-{i}`）。
    pub key: String,
    /// 界面显示名（`音量` / `声相` / `发送 → 混响` / `EQ · Freq` / `宏 1 · 起音`）。
    pub label: String,
    /// 模型目标本体（宿主提交 `Op::SetMacroMappings` 时用它）。
    pub target: AutomationTarget,
}

/// 宏映射选择器“发送 → {名}”的九语模板（顺序 = [`crate::cli::Language::ALL`]；
/// T-FIX-2016199 新撰；`{1}` = 去向轨名，用户数据不译）。
const SEND_TO_IN: [&str; 9] = [
    "发送 → {1}",
    "Send → {1}",
    "Envoi → {1}",
    "Envío → {1}",
    "Envio → {1}",
    "送信 → {1}",
    "전송 → {1}",
    "Отправка → {1}",
    "Send → {1}",
];
/// 宏映射选择器设备 fallback 词（顺序 = [`crate::cli::Language::ALL`]；词取
/// `automation.rs` 的 `TARGET_DEVICE_IN`，T-FIX-2016199）。
const DEVICE_WORD_IN: [&str; 9] = [
    "设备",
    "device",
    "appareil",
    "dispositivo",
    "dispositivo",
    "デバイス",
    "장치",
    "устройство",
    "Gerät",
];
/// 见 [`DEVICE_WORD_IN`]（参数 fallback 词）。
const PARAM_WORD_IN: [&str; 9] = [
    "参数",
    "param",
    "paramètre",
    "parámetro",
    "parâmetro",
    "パラメータ",
    "파라미터",
    "параметр",
    "Parameter",
];
/// 见 [`DEVICE_WORD_IN`]（宏 fallback 词；取 `TARGET_MACRO_IN`）。
const MACRO_WORD_IN: [&str; 9] = [
    "宏",
    "macro",
    "macro",
    "macro",
    "macro",
    "マクロ",
    "매크로",
    "макрос",
    "Makro",
];

/// 展示轨上可被宏映射的目标（音量 / 声相 / 每条发送 / 每个设备参数 / 其它宏）。
#[must_use]
pub fn macro_mapping_choices(
    project: &YebanProjectV1,
    track: &TrackV3,
    editing_macro: usize,
) -> Vec<MacroTargetChoice> {
    macro_mapping_choices_in(
        project,
        track,
        editing_macro,
        crate::host::current_language(),
    )
}

/// [`macro_mapping_choices`] 的语言化版本（T-FIX-2016199）。
#[must_use]
pub fn macro_mapping_choices_in(
    project: &YebanProjectV1,
    track: &TrackV3,
    editing_macro: usize,
    lang: crate::cli::Language,
) -> Vec<MacroTargetChoice> {
    let index = lang.index();
    let mut choices: Vec<MacroTargetChoice> = Vec::new();
    let mut push = |target: AutomationTarget, label: String| {
        choices.push(MacroTargetChoice {
            key: crate::automation::target_key(&target),
            label,
            target,
        });
    };
    push(
        AutomationTarget::TrackVolume { track_id: track.id },
        crate::automation::AutomationTargetDisplay::Volume.label_in(lang),
    );
    push(
        AutomationTarget::TrackPan { track_id: track.id },
        crate::automation::AutomationTargetDisplay::Pan.label_in(lang),
    );
    for edge in project.routing_graph.edges.values() {
        if edge.kind != RoutingKind::SendToAux || edge.source_node != track.id {
            continue;
        }
        let destination = project.tracks.get(&edge.destination_node).map_or_else(
            || {
                crate::automation::AutomationTargetDisplay::Send {
                    edge_id: edge.id.to_canonical_string(),
                }
                .label_in(lang)
            },
            |destination| crate::automation::fill(SEND_TO_IN[index], &[&destination.name]),
        );
        push(
            AutomationTarget::SendGain {
                track_id: track.id,
                edge_id: edge.id,
            },
            destination,
        );
    }
    for (slot_index, device) in track.devices.iter().enumerate() {
        let device_name = if device.name.is_empty() {
            format!("{} {slot_index}", DEVICE_WORD_IN[index])
        } else {
            device.name.clone()
        };
        for (param_index, param) in device.params.iter().enumerate() {
            let param_name = if param.name.is_empty() {
                format!("{} {param_index}", PARAM_WORD_IN[index])
            } else {
                param.name.clone()
            };
            push(
                AutomationTarget::DeviceParam {
                    track_id: track.id,
                    slot_index,
                    param_index,
                },
                format!("{device_name} · {param_name}"),
            );
        }
    }
    for (macro_index, macro_parameter) in track.macros.iter().enumerate() {
        if macro_index == editing_macro {
            continue;
        }
        push(
            AutomationTarget::Macro {
                track_id: track.id,
                macro_index,
            },
            format!(
                "{} {macro_index} · {}",
                MACRO_WORD_IN[index], macro_parameter.name
            ),
        );
    }
    choices
}

/// 新建映射时种下的深度（**界面缺省值**，不是模型事实）。
#[must_use]
pub fn macro_mapping_default_depth(target: &AutomationTarget) -> f32 {
    match target.nominal_unit() {
        yeban_model::project::AutomationUnit::Decibels => 6.0,
        yeban_model::project::AutomationUnit::Bipolar => 0.5,
        yeban_model::project::AutomationUnit::Normalized => 1.0,
        yeban_model::project::AutomationUnit::Native => 1.0,
    }
}

/// 在映射列表末尾**建立**一条到 `target` 的映射。
#[must_use]
pub fn add_macro_mapping(
    current: &[yeban_model::project::MacroMapping],
    target: AutomationTarget,
) -> Option<Vec<yeban_model::project::MacroMapping>> {
    if current.iter().any(|mapping| mapping.target == target) {
        return None;
    }
    let mut next = current.to_vec();
    next.push(yeban_model::project::MacroMapping {
        depth: macro_mapping_default_depth(&target),
        target,
    });
    Some(next)
}

/// **删除**第 `index` 条映射；下标失效 ⇒ `None`。
#[must_use]
pub fn remove_macro_mapping(
    current: &[yeban_model::project::MacroMapping],
    index: usize,
) -> Option<Vec<yeban_model::project::MacroMapping>> {
    if index >= current.len() {
        return None;
    }
    let mut next = current.to_vec();
    next.remove(index);
    Some(next)
}

/// 把第 `index` 条映射**改绑**到 `target`。
#[must_use]
pub fn rebind_macro_mapping(
    current: &[yeban_model::project::MacroMapping],
    index: usize,
    target: AutomationTarget,
) -> Option<Vec<yeban_model::project::MacroMapping>> {
    let mapping = current.get(index)?;
    if mapping.target == target {
        return None;
    }
    if current
        .iter()
        .enumerate()
        .any(|(other_index, other)| other_index != index && other.target == target)
    {
        return None;
    }
    let depth = if mapping.target.nominal_unit() == target.nominal_unit() {
        mapping.depth
    } else {
        macro_mapping_default_depth(&target)
    };
    let mut next = current.to_vec();
    next[index] = yeban_model::project::MacroMapping { target, depth };
    Some(next)
}

/// 宏面板的投影本体：展示轨的宏逐条变成一行（下标 = 模型里的 `macros` 索引顺序）。
fn macro_projection(track: Option<&TrackV3>) -> Vec<MacroRowView> {
    let track = some_or_return!(track, Vec::new());
    track
        .macros
        .iter()
        .enumerate()
        .map(|(macro_index, macro_parameter)| MacroRowView {
            macro_index,
            name: macro_parameter.name.clone(),
            value: macro_parameter.value,
            value_display: macro_value_display(macro_parameter.value),
            mappings: macro_parameter
                .mappings
                .iter()
                .map(|mapping| MacroMappingView {
                    target_label: automation_target_display(&mapping.target),
                    depth_display: macro_depth_display(mapping.depth),
                })
                .collect(),
        })
        .collect()
}

/// "新建发送"不可用时逐字写出的原因：工程里**没有非主总线音轨**可作发送源。
pub const SEND_CREATE_NO_TRACK_REASON: &str = "没有可显示的音轨，无法新建发送";

/// "新建发送"不可用时逐字写出的原因：工程里**没有** `TrackKind::AuxReturn` 轨。
pub const SEND_CREATE_NO_AUX_REASON: &str =
    "没有辅助返回轨（AuxReturn），无法新建发送（用上方「+ 辅助返回」建一条）";

/// "新建发送"不可用时逐字写出的原因：展示轨到那条 aux **已经有**一条
pub const SEND_CREATE_DUPLICATE_REASON: &str = "该发送已存在（源与目的地相同），无法重复新建";

/// "新建发送"不可用 / 提交被拒时逐字写出的原因：源轨是辅助返回或主总线。
pub const SEND_CREATE_SOURCE_KIND_REASON: &str =
    "发送源轨必须是 MIDI 或音频轨，辅助返回与主总线不能建发送";

/// 发送源轨能不能建 `SendToAux` 边 —— 三处 planner 共用的**唯一**源轨类型判据。
fn send_source_kind_allowed(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::Midi | TrackKind::Audio)
}

/// 发送增益的取用值域 (dB) —— **模型给的**，⛔ 不是界面里新写的一份范围表。
#[must_use]
pub fn send_gain_range() -> (f32, f32) {
    (
        yeban_model::NOMINAL_GAIN_MIN_DB,
        yeban_model::NOMINAL_GAIN_MAX_DB,
    )
}

/// 发送条展示的**兜底**轨 —— 与设备机架**同一条**规则（[`device_rack_track`]：
#[must_use]
pub fn send_strip_track(project: &YebanProjectV1) -> Option<&TrackV3> {
    device_rack_track(project)
}

/// "新建发送"的目的地 —— 身份序（`BTreeMap` 键序）第一条 `TrackKind::AuxReturn` 轨。
#[must_use]
pub fn send_aux_target(project: &YebanProjectV1) -> Option<&TrackV3> {
    project
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::AuxReturn)
}

/// "新建发送"可选目的地的**权威清单**（T-FIX-2003388）：全部 `TrackKind::AuxReturn` 轨，
#[must_use]
pub fn send_aux_candidates(project: &YebanProjectV1) -> Vec<(EntityId, String)> {
    project
        .tracks
        .values()
        .filter(|track| track.kind == TrackKind::AuxReturn)
        .map(|track| (track.id, track.name.clone()))
        .collect()
}

/// 按**身份**选一条 `AuxReturn` 作为发送目的地（T-FIX-2003388）。
#[must_use]
pub fn send_aux_target_by_id<'a>(
    project: &'a YebanProjectV1,
    dest_id: &str,
) -> Option<&'a TrackV3> {
    if dest_id.is_empty() {
        return send_aux_target(project);
    }
    let id = dest_id.parse::<EntityId>().ok()?;
    project
        .tracks
        .get(&id)
        .filter(|track| track.kind == TrackKind::AuxReturn)
}

/// 所选返回轨已经移除、身份无效，或已不再是辅助返回轨。
pub const SEND_CREATE_INVALID_AUX_REASON: &str = "所选发送目的地已不可用，请重新选择辅助返回轨";

fn send_aux_missing_reason(dest_id: &str) -> &'static str {
    if dest_id.is_empty() {
        SEND_CREATE_NO_AUX_REASON
    } else {
        SEND_CREATE_INVALID_AUX_REASON
    }
}

fn send_exists(project: &YebanProjectV1, source: EntityId, destination: EntityId) -> bool {
    project.routing_graph.edges.values().any(|edge| {
        edge.kind == RoutingKind::SendToAux
            && edge.source_node == source
            && edge.destination_node == destination
    })
}

/// 发送条 + "新建发送"可用性的投影本体（[`ViewState`] 与宿主提交路径**共用**这一份口径）。
#[must_use]
fn send_strip_projection(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (Vec<SendRowView>, bool, String) {
    let track = some_or_return!(
        track,
        (Vec::new(), false, SEND_CREATE_NO_TRACK_REASON.to_owned())
    );
    let sends = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == RoutingKind::SendToAux && edge.source_node == track.id)
        .map(|edge| SendRowView {
            destination_id: edge.destination_node,
            edge_id: edge.id.to_canonical_string(),
            destination_name: project.tracks.get(&edge.destination_node).map_or_else(
                || format!("未知节点 {}", edge.destination_node.to_canonical_string()),
                |destination| destination.name.clone(),
            ),
            gain_db: edge.gain_db,
            gain_display: send_gain_display(edge.gain_db),
        })
        .collect();
    let (available, reason) = send_create_availability_on(project, Some(track));
    (sends, available, reason)
}

/// 路由图视图的投影结果（T-FIX-2005296；具名 struct 而非 4 元组，
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingGraphProjection {
    /// 节点行（按 `routing_graph.nodes` 的字典序）。
    pub nodes: Vec<RoutingNodeView>,
    /// 边行（按键序）。
    pub edges: Vec<RoutingEdgeView>,
    /// 目标清单：全部 `AuxReturn` 轨 ＋ 主总线（`BTreeMap` 身份序）。
    pub destinations: Vec<(EntityId, String)>,
    /// 与 `destinations` 同序的节点类型（`"aux"` / `"master"`）：发送边改线时只显示 `aux`。
    pub destination_kinds: Vec<String>,
    /// 源标签：展示轨名（无展示轨时为空串，界面显示空态）。
    pub source_label: String,
}

/// 路由图视图的投影（T-FIX-2005296；[`ViewState`] 与宿主提交路径**共用**这一份口径）。
#[must_use]
pub fn routing_graph_projection(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> RoutingGraphProjection {
    let node_name = |id: &EntityId| {
        project.tracks.get(id).map_or_else(
            || format!("未知节点 {}", id.to_canonical_string()),
            |track| track.name.clone(),
        )
    };
    let nodes = project
        .routing_graph
        .nodes
        .iter()
        .map(|id| RoutingNodeView {
            id: id.to_canonical_string(),
            name: node_name(id),
            kind_label: project
                .tracks
                .get(id)
                .map_or("未知", |track| routing_node_kind_label(track.kind))
                .to_owned(),
        })
        .collect();
    let edges = project
        .routing_graph
        .edges
        .values()
        .map(|edge| RoutingEdgeView {
            edge_id: edge.id.to_canonical_string(),
            source_id: edge.source_node.to_canonical_string(),
            destination_id: edge.destination_node.to_canonical_string(),
            source_name: node_name(&edge.source_node),
            destination_name: node_name(&edge.destination_node),
            kind: edge.kind,
            gain_db: edge.gain_db,
        })
        .collect();
    let destinations: Vec<(EntityId, String)> = project
        .tracks
        .values()
        .filter(|track| track.kind == TrackKind::AuxReturn || track.kind == TrackKind::Master)
        .map(|track| (track.id, track.name.clone()))
        .collect();
    let destination_kinds: Vec<String> = destinations
        .iter()
        .map(
            |(id, _)| match project.tracks.get(id).map(|track| track.kind) {
                Some(TrackKind::AuxReturn) => "aux".to_owned(),
                Some(TrackKind::Master) => "master".to_owned(),
                _ => "unknown".to_owned(),
            },
        )
        .collect();
    let source_label = track.map_or_else(String::new, |track| track.name.clone());
    RoutingGraphProjection {
        nodes,
        edges,
        destinations,
        destination_kinds,
        source_label,
    }
}

/// 路由边身份解析失败时的逐字原因（与发送条 `report_rejected_with_reason` 同口径）。
pub const ROUTE_BAD_EDGE_ID_REASON: &str = "路由边身份不是合法的身份文本";
/// 路由源身份解析失败时的逐字原因。
pub const ROUTE_BAD_SOURCE_ID_REASON: &str = "路由源身份不是合法的身份文本";
/// 路由目标身份解析失败时的逐字原因。
pub const ROUTE_BAD_DEST_ID_REASON: &str = "路由目标身份不是合法的身份文本";
/// 目标节点不在路由图里（或目标轨不存在）。
pub const ROUTE_DEST_NOT_IN_GRAPH_REASON: &str = "目标节点不在路由图里";
/// 路由源节点不在路由图里。
pub const ROUTE_SOURCE_NOT_IN_GRAPH_REASON: &str = "路由源节点不在路由图里";
/// 自环。
pub const ROUTE_SELF_LOOP_REASON: &str = "不能把边连回自己";
/// 目标没有变化（改线到同一目的地）。
pub const ROUTE_NO_CHANGE_REASON: &str = "目标没有变化";
/// 重复边。
pub const ROUTE_DUPLICATE_REASON: &str = "该连接已存在（源与目的地相同），无法重复新建";
/// 输出目标类型不对。
pub const ROUTE_OUTPUT_DEST_REASON: &str = "输出目标必须是总线或主输出";
/// 发送目标类型不对。
pub const ROUTE_SEND_DEST_REASON: &str = "发送目标必须是辅助返回轨";
/// 总线输出目标不对。
pub const ROUTE_BUS_OUTPUT_DEST_REASON: &str = "总线只能输出到主输出";
/// 侧链边不能在路由图里改目标。
pub const ROUTE_SIDECHAIN_REWIRE_REASON: &str = "侧链边的目标不能在路由图里改（请用侧链专用入口）";

fn route_edge_by_id<'a>(
    project: &'a YebanProjectV1,
    edge_id: &str,
) -> Result<&'a RoutingEdge, String> {
    let id = edge_id
        .parse::<EntityId>()
        .map_err(|_| ROUTE_BAD_EDGE_ID_REASON.to_owned())?;
    project
        .routing_graph
        .edges
        .get(&id)
        .ok_or_else(|| crate::tr!("路由边不存在（可能已被删除）"))
}

/// 在图谱的克隆上预演一次\"断开旧边 + 接入新边\"：模型层 [`RoutingGraph::validate`]
fn route_probe_acyclic(
    project: &YebanProjectV1,
    removed: Option<EntityId>,
    added: &RoutingEdge,
) -> Result<(), String> {
    let mut probe = project.routing_graph.clone();
    if let Some(id) = removed {
        probe.edges.remove(&id);
    }
    probe.edges.insert(added.id, *added);
    probe.validate().map_err(|err| err.to_string())
}

/// 断开一条路由边的**一次提交** `Op` 批（T-FIX-2005296；宿主与判据共用这一份口径）。
pub fn route_disconnect_ops(project: &YebanProjectV1, edge_id: &str) -> Result<Vec<Op>, String> {
    let edge = route_edge_by_id(project, edge_id)?;
    Ok(vec![Op::DisconnectRouting {
        edge_id: edge.id,
        previous_edge: *edge,
    }])
}

/// 把一条路由边改到新目标的**一次提交** `Op` 批（T-FIX-2005296）。
pub fn route_rewire_ops(
    project: &YebanProjectV1,
    edge_id: &str,
    dest_id: &str,
) -> Result<Vec<Op>, String> {
    let edge = *route_edge_by_id(project, edge_id)?;
    let dest = dest_id
        .parse::<EntityId>()
        .map_err(|_| ROUTE_BAD_DEST_ID_REASON.to_owned())?;
    if dest == edge.destination_node {
        return Err(ROUTE_NO_CHANGE_REASON.to_owned());
    }
    if edge.kind == RoutingKind::SendToAux
        && let Some(source_track) = project.tracks.get(&edge.source_node)
        && !send_source_kind_allowed(source_track.kind)
    {
        return Err(SEND_CREATE_SOURCE_KIND_REASON.to_owned());
    }
    if dest == edge.source_node {
        return Err(ROUTE_SELF_LOOP_REASON.to_owned());
    }
    let dest_track = project
        .tracks
        .get(&dest)
        .ok_or_else(|| ROUTE_DEST_NOT_IN_GRAPH_REASON.to_owned())?;
    if !project.routing_graph.nodes.contains(&dest) {
        return Err(ROUTE_DEST_NOT_IN_GRAPH_REASON.to_owned());
    }
    match edge.kind {
        RoutingKind::TrackToBus => {
            if dest_track.kind != TrackKind::AuxReturn && dest_track.kind != TrackKind::Master {
                return Err(ROUTE_OUTPUT_DEST_REASON.to_owned());
            }
        }
        RoutingKind::BusToMaster => {
            if dest_track.kind != TrackKind::Master {
                return Err(ROUTE_BUS_OUTPUT_DEST_REASON.to_owned());
            }
        }
        RoutingKind::SendToAux => {
            if dest_track.kind != TrackKind::AuxReturn {
                return Err(ROUTE_SEND_DEST_REASON.to_owned());
            }
            if let Some(source_track) = project.tracks.get(&edge.source_node)
                && !send_source_kind_allowed(source_track.kind)
            {
                return Err(SEND_CREATE_SOURCE_KIND_REASON.to_owned());
            }
        }
        RoutingKind::Sidechain => {
            return Err(ROUTE_SIDECHAIN_REWIRE_REASON.to_owned());
        }
    }
    if project.routing_graph.edges.values().any(|other| {
        other.id != edge.id
            && other.source_node == edge.source_node
            && other.destination_node == dest
            && other.kind == edge.kind
    }) {
        return Err(ROUTE_DUPLICATE_REASON.to_owned());
    }
    let new_edge = RoutingEdge {
        id: EntityId::new(),
        source_node: edge.source_node,
        destination_node: dest,
        kind: edge.kind,
        gain_db: edge.gain_db,
        source_lane: edge.source_lane,
        dest_lane: edge.dest_lane,
    };
    route_probe_acyclic(project, Some(edge.id), &new_edge)?;
    Ok(vec![
        Op::DisconnectRouting {
            edge_id: edge.id,
            previous_edge: edge,
        },
        Op::ConnectRouting { edge: new_edge },
    ])
}

/// 为源轨添加一条连接的**一次提交** `Op` 批（T-FIX-2005296）。
pub fn route_connect_ops(
    project: &YebanProjectV1,
    source_id: &str,
    dest_id: &str,
    kind: &str,
) -> Result<Vec<Op>, String> {
    let source = source_id
        .parse::<EntityId>()
        .map_err(|_| ROUTE_BAD_SOURCE_ID_REASON.to_owned())?;
    let dest = dest_id
        .parse::<EntityId>()
        .map_err(|_| ROUTE_BAD_DEST_ID_REASON.to_owned())?;
    if source == dest {
        return Err(ROUTE_SELF_LOOP_REASON.to_owned());
    }
    let source_track = project
        .tracks
        .get(&source)
        .ok_or_else(|| ROUTE_SOURCE_NOT_IN_GRAPH_REASON.to_owned())?;
    let dest_track = project
        .tracks
        .get(&dest)
        .ok_or_else(|| ROUTE_DEST_NOT_IN_GRAPH_REASON.to_owned())?;
    if !project.routing_graph.nodes.contains(&source)
        || !project.routing_graph.nodes.contains(&dest)
    {
        return Err(ROUTE_DEST_NOT_IN_GRAPH_REASON.to_owned());
    }
    let edge_kind = match (kind, source_track.kind, dest_track.kind) {
        (
            "output",
            TrackKind::Midi | TrackKind::Audio,
            TrackKind::AuxReturn | TrackKind::Master,
        ) => RoutingKind::TrackToBus,
        ("output", TrackKind::AuxReturn, TrackKind::Master) => RoutingKind::BusToMaster,
        ("send", TrackKind::Midi | TrackKind::Audio, TrackKind::AuxReturn) => {
            RoutingKind::SendToAux
        }
        ("output", TrackKind::AuxReturn, _) => {
            return Err(ROUTE_BUS_OUTPUT_DEST_REASON.to_owned());
        }
        ("output", _, _) => return Err(ROUTE_OUTPUT_DEST_REASON.to_owned()),
        ("send", TrackKind::AuxReturn | TrackKind::Master, _) => {
            return Err(SEND_CREATE_SOURCE_KIND_REASON.to_owned());
        }
        ("send", _, _) => return Err(ROUTE_SEND_DEST_REASON.to_owned()),
        _ => return Err(crate::tr!("未知的连接类型")),
    };
    if project.routing_graph.edges.values().any(|other| {
        other.source_node == source && other.destination_node == dest && other.kind == edge_kind
    }) {
        return Err(ROUTE_DUPLICATE_REASON.to_owned());
    }
    let new_edge = RoutingEdge {
        id: EntityId::new(),
        source_node: source,
        destination_node: dest,
        kind: edge_kind,
        gain_db: None,
        source_lane: None,
        dest_lane: None,
    };
    route_probe_acyclic(project, None, &new_edge)?;
    Ok(vec![Op::ConnectRouting { edge: new_edge }])
}

/// 自动选择发送目的地：未手选时优先挑第一个**尚未连接**的辅助返回；
/// 若所有返回都已连接则返回空串（界面保持未选，不把已连接误报成一次失败的新建）。
#[must_use]
pub fn preferred_send_aux_destination(ids: &[String], reasons: &[&str], selected: &str) -> String {
    if !selected.is_empty() {
        return selected.to_owned();
    }
    ids.iter()
        .zip(reasons.iter())
        .find(|(_, reason)| reason.is_empty())
        .map_or_else(String::new, |(id, _)| id.clone())
}

/// "新建发送"的可用性 ＋ 不可用时的**逐字**原因（[`ViewState`] 与宿主提交路径共用的
#[must_use]
pub fn send_create_availability(project: &YebanProjectV1) -> (bool, String) {
    send_create_availability_on(project, send_strip_track(project))
}

/// ⭐ 任务单 `#192`：同 [`send_create_availability`]，但**主语显式**（选中轨 or 兜底）。
#[must_use]
pub fn send_create_availability_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (bool, String) {
    send_create_availability_for(project, track, "")
}

/// 按所选返回轨的身份判断发送能否建立。空身份保留默认目的地。
#[must_use]
pub fn send_create_availability_for(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
    dest_id: &str,
) -> (bool, String) {
    let track = some_or_return!(track, (false, SEND_CREATE_NO_TRACK_REASON.to_owned()));
    if !send_source_kind_allowed(track.kind) {
        return (false, SEND_CREATE_SOURCE_KIND_REASON.to_owned());
    }
    let aux = some_or_return!(
        send_aux_target_by_id(project, dest_id),
        (false, send_aux_missing_reason(dest_id).to_owned())
    );
    if send_exists(project, track.id, aux.id) {
        return (false, SEND_CREATE_DUPLICATE_REASON.to_owned());
    }
    (true, String::new())
}

/// 发送增益手势的**权威寻址**（宿主提交路径用它，⛔ 不信界面上的行下标）。
#[must_use]
pub fn send_gain_target(
    project: &YebanProjectV1,
    edge_id: yeban_model::ids::EntityId,
) -> Option<(Option<f32>, f32, f32)> {
    send_gain_target_on(project, send_strip_track(project), edge_id)
}

/// ⭐ 任务单 `#192`：同 [`send_gain_target`]，但**主语显式**（选中轨 or 兜底）。
#[must_use]
pub fn send_gain_target_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
    edge_id: yeban_model::ids::EntityId,
) -> Option<(Option<f32>, f32, f32)> {
    let track = track?;
    let edge = project.routing_graph.edges.get(&edge_id)?;
    if edge.kind != RoutingKind::SendToAux || edge.source_node != track.id {
        return None;
    }
    let (min_db, max_db) = send_gain_range();
    Some((edge.gain_db, min_db, max_db))
}

/// 界面可**新建**的三种轨。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewTrackKind {
    /// MIDI / 乐器轨（[`TrackKind::Midi`]）。
    Midi,
    /// 音频轨（[`TrackKind::Audio`]）。
    Audio,
    /// 辅助返回轨（[`TrackKind::AuxReturn`]）—— 建完之后"新建发送"才可能可用。
    AuxReturn,
    /// 文件夹轨（T-FIX-2006437）：MIDI 种类、无默认乐器，只作为子轨的显示父级。
    Folder,
}

impl NewTrackKind {
    /// 落进 `TrackV3::kind` 的模型枚举。
    #[must_use]
    pub const fn track_kind(self) -> TrackKind {
        match self {
            Self::Midi => TrackKind::Midi,
            Self::Audio => TrackKind::Audio,
            Self::AuxReturn => TrackKind::AuxReturn,
            Self::Folder => TrackKind::Midi,
        }
    }

    /// 新轨到主总线那条边的 [`RoutingKind`]（语义见 `yeban-engine` 的 `routing.rs`：
    #[must_use]
    pub const fn routing_kind(self) -> RoutingKind {
        match self {
            Self::Midi | Self::Audio => RoutingKind::TrackToBus,
            Self::AuxReturn => RoutingKind::BusToMaster,
            Self::Folder => RoutingKind::TrackToBus,
        }
    }

    /// 显示名前缀（**名字不是身份**：身份是 `EntityId`，见 [`track_create_ops`]）。
    const fn name_prefix(self) -> &'static str {
        match self {
            Self::Midi => "MIDI",
            Self::Audio => "Audio",
            Self::AuxReturn => "Aux",
            Self::Folder => "Folder",
        }
    }

    /// 这条现有轨是否计入该种新轨默认名的序号（[`new_track_name`] 的唯一计数口径）。
    fn counts_toward_name(self, track: &TrackV3) -> bool {
        match self {
            // 文件夹轨没有独立模型种类（`kind` 同为 `TrackKind::Midi`），
            // 空文件夹也无人以 `folder_id` 指向它，只能按默认名识别已有
            // 文件夹轨独立计数；否则普通 MIDI 轨数会把首个 Folder 编号
            // 顶跳号（审计 T-AUDIT-20261212-596 B1）。
            Self::Folder => track.kind == TrackKind::Midi && is_default_folder_name(&track.name),
            // 镜像面：默认名 `Folder`/`Folder <n>` 的 Midi 轨属于文件夹，不占
            // MIDI 序号（否则 `Folder 1` + `MIDI 1` 之后的新 MIDI 轨会跳成
            // `MIDI 3`，审计 2017773 残留）。
            Self::Midi => track.kind == TrackKind::Midi && !is_default_folder_name(&track.name),
            _ => track.kind == self.track_kind(),
        }
    }
}

/// 默认文件夹名：`Folder` 或 `Folder <数字>`（[`NewTrackKind::Folder`] 的计数识别）。
fn is_default_folder_name(name: &str) -> bool {
    name == "Folder"
        || name.strip_prefix("Folder ").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// 这条轨是否文件夹轨 —— 文件夹没有独立模型种类，判据只有三条：已有子轨以
/// `folder_id` 指向它、它带折叠态（`folder_collapsed` 只由文件夹折叠写入）、
/// 或它是默认名的 MIDI 轨（空文件夹无人指向、也未必折叠过，只能按默认名
/// 识别，见 [`NewTrackKind::counts_toward_name`] 的 Folder 臂注释）。
/// 「移入上方文件夹轨」选目标必须用这个口径：只认「已有子轨」会跳过紧邻的
/// 空文件夹、把子轨改投更外层祖先（ISS-MYCEWDGS-D9CF3A）。
#[must_use]
pub fn is_folder_track(track: &TrackV3, has_children: bool) -> bool {
    has_children
        || track.folder_collapsed.is_some()
        || (track.kind == TrackKind::Midi && is_default_folder_name(&track.name))
}

/// 界面建轨失败时逐字写出的原因：工程里**没有主总线**。
pub const TRACK_CREATE_NO_MASTER_REASON: &str =
    "工程没有主总线，无法建轨（0 轨空工程请先打开一个带主总线的工程）";

/// 建轨是否可用 —— **唯一**判据是"工程有一条 `TrackKind::Master` 轨，且
#[must_use]
pub fn track_create_available(project: &YebanProjectV1) -> bool {
    project
        .tracks
        .get(&project.master_bus_track_id)
        .is_some_and(|track| track.kind == TrackKind::Master)
}

/// 轨 / 路由段里那一行主总线说明（**投影给界面看**，不是界面自己拼的）。
#[must_use]
pub fn master_bus_label(project: &YebanProjectV1) -> String {
    match project
        .tracks
        .get(&project.master_bus_track_id)
        .filter(|track| track.kind == TrackKind::Master)
    {
        Some(master) => format!("主总线：{}（不可删除）", master.name),
        None => TRACK_CREATE_NO_MASTER_REASON.to_owned(),
    }
}

/// 主总线设备链标题九语模板（顺序 = [`crate::cli::Language::ALL`]；T-FIX-2016199 新撰；
/// `{1}` = 主总线轨名，用户数据不译）。
const MASTER_LABEL_IN: [&str; 9] = [
    "主总线 {1} · 设备链",
    "Master bus {1} · Device chain",
    "Bus master {1} · Chaîne d'appareils",
    "Bus maestro {1} · Cadena de dispositivos",
    "Barramento mestre {1} · Cadeia de dispositivos",
    "マスターバス {1} · デバイスチェーン",
    "마스터 버스 {1} · 장치 체인",
    "Мастер-шина {1} · Цепочка устройств",
    "Master-Bus {1} · Gerätekette",
];

/// ⭐ 任务单 `#180`：主总线设备链那一栏的标题（**投影给界面看**，不是界面自己拼的）。
#[must_use]
pub fn master_device_track_label(project: &YebanProjectV1) -> String {
    master_device_track_label_in(project, crate::host::current_language())
}

/// [`master_device_track_label`] 的语言化版本（T-FIX-2016199；无主总线分支沿用共享常量）。
#[must_use]
pub fn master_device_track_label_in(
    project: &YebanProjectV1,
    lang: crate::cli::Language,
) -> String {
    match master_device_track(project) {
        Some(master) => crate::automation::fill(MASTER_LABEL_IN[lang.index()], &[&master.name]),
        None => MASTER_DEVICE_INSERT_NO_MASTER_REASON.to_owned(),
    }
}

/// 界面删轨失败时逐字写出的原因：工程里**没有可显示的音轨**。
pub const TRACK_DELETE_NO_TRACK_REASON: &str = "工程里没有可显示的音轨，无法删除";

/// 界面删轨失败时逐字写出的原因：唯一的音轨是**主总线**（`master_bus_track_id`）。
pub const TRACK_DELETE_MASTER_REASON: &str = "主总线（Master）不可删除";

/// 新轨的显示名：`"{前缀} {同类现有轨数 + 1}"`（如 `"MIDI 5"` / `"Aux 1"`）。
/// Folder 的「同类」只数已有文件夹轨（见 [`NewTrackKind::counts_toward_name`]），
/// 不被普通 MIDI 轨数顶跳号。
#[must_use]
pub fn new_track_name(project: &YebanProjectV1, kind: NewTrackKind) -> String {
    let existing = project
        .tracks
        .values()
        .filter(|track| kind.counts_toward_name(track))
        .count();
    format!("{} {}", kind.name_prefix(), existing + 1)
}

/// ⭐ 缺陷 **D-UI-4** 的默认音色：内置乐器（wavetable 多音合成器）的设备名。
pub use yeban_model::builtin_instrument::BUILTIN_INSTRUMENT_NAME;

/// 一台**可以直接发声**的内置乐器（身份新分配）。
#[must_use]
pub fn builtin_instrument_device() -> DeviceDefinition {
    yeban_model::builtin_instrument::builtin_instrument_device(EntityId::new())
}

/// 界面可选的六个内置合成器音色：`(预设键, 显示名)`。
pub const INSTRUMENT_PRESET_CHOICES: [(&str, &str); 6] = [
    ("synth:hollow", "Hollow Lead"),
    ("synth:organ", "Warm Organ"),
    ("synth:vocal", "Choir Pad"),
    ("synth:metallic", "FM Bell"),
    ("synth:glass", "Glass Pluck"),
    ("synth:bass", "Sub Bass"),
];

pub(crate) type PresetParamSpec = (&'static str, f32, Option<&'static str>);
pub(crate) type SynthPresetSpec = (String, Vec<PresetParamSpec>);

pub(crate) fn synth_preset_definition(preset_key: &str) -> Option<SynthPresetSpec> {
    let key = preset_key.strip_prefix("synth:").unwrap_or(preset_key);
    let (name, cutoff, res, drive, w1, w2, l1, d1, l2, d2) = match key {
        "hollow" => (
            "Hollow Lead",
            2400.0,
            0.2,
            0.0,
            0.0,
            0.0,
            0.9,
            -4.0,
            0.35,
            5.0,
        ),
        "organ" => (
            "Warm Organ",
            1800.0,
            0.15,
            0.1,
            1.0,
            1.0,
            0.8,
            -5.0,
            0.6,
            6.0,
        ),
        "vocal" => (
            "Choir Pad",
            2200.0,
            0.25,
            0.0,
            2.0,
            0.0,
            0.85,
            -8.0,
            0.55,
            8.0,
        ),
        "metallic" => (
            "FM Bell", 4200.0, 0.3, 0.15, 3.0, 4.0, 0.85, -3.0, 0.5, 11.0,
        ),
        "glass" => (
            "Glass Pluck",
            3600.0,
            0.2,
            0.0,
            4.0,
            4.0,
            0.85,
            -4.0,
            0.45,
            4.0,
        ),
        "bass" => (
            "Sub Bass", 420.0, 0.35, 0.25, 0.0, 1.0, 0.95, 0.0, 0.35, -5.0,
        ),
        _ => return None,
    };
    Some((
        name.to_owned(),
        vec![
            ("cutoff_hz", cutoff, Some("Hz")),
            ("resonance", res, None),
            ("drive", drive, None),
            ("osc1_wave", w1, None),
            ("osc2_wave", w2, None),
            ("osc1_level", l1, None),
            ("osc1_detune_cents", d1, None),
            ("osc2_level", l2, None),
            ("osc2_detune_cents", d2, None),
        ],
    ))
}

/// 零下载内置物理建模工厂乐器条目（`yeban-folk` 39 件 + `yeban-modal` 耦合引擎等）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhysicalInstrumentItem {
    /// 工厂预置唯一标识（如 `sys:yeban-folk:erhu-concert`）。
    pub id: String,
    /// 界面显示名（含中英文名称）。
    pub name: String,
    /// 所属内置引擎 slug（`yeban-folk` 或 `yeban-modal`）。
    pub instrument: String,
}

/// 枚举全部零下载物理建模工厂乐器（`yeban-folk` 与 `yeban-modal`）。
#[must_use]
pub fn builtin_physical_instruments() -> Vec<PhysicalInstrumentItem> {
    #[cfg(feature = "in-process-mcp")]
    {
        yeban_mcp::domain::preset::factory_presets()
            .into_iter()
            .filter(|preset| matches!(preset.instrument.as_str(), "yeban-folk" | "yeban-modal"))
            .map(|preset| PhysicalInstrumentItem {
                id: preset.id,
                name: preset.name,
                instrument: preset.instrument,
            })
            .collect()
    }
    #[cfg(not(feature = "in-process-mcp"))]
    {
        Vec::new()
    }
}

/// 按显示名或工厂预置 ID 反查零下载物理建模预置 ID（供左栏浏览器点击加载）。
#[must_use]
pub fn find_physical_instrument_preset_id(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    builtin_physical_instruments()
        .into_iter()
        .find(|item| {
            item.id.eq_ignore_ascii_case(trimmed) || item.name.eq_ignore_ascii_case(trimmed)
        })
        .map(|item| item.id)
}

/// 按工厂预置 ID 取人类可读显示名（供预览/应用状态提示）。
#[must_use]
pub fn physical_instrument_preset_label(preset_id: &str) -> Option<String> {
    let trimmed = preset_id.trim();
    if !trimmed.starts_with("sys:yeban-folk:") && !trimmed.starts_with("sys:yeban-modal:") {
        return None;
    }
    #[cfg(feature = "in-process-mcp")]
    {
        yeban_mcp::domain::preset::factory_preset(trimmed).map(|preset| preset.name)
    }
    #[cfg(not(feature = "in-process-mcp"))]
    {
        None
    }
}

/// 把某条轨替换成 `preset_key` 指定的内置合成器或物理建模乐器音色，返回（显示名，可撤销 Op 批次）。
pub fn instrument_preset_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    preset_key: &str,
) -> Result<(String, Vec<Op>), String> {
    let track = project
        .tracks
        .get(&track_id)
        .ok_or_else(|| crate::trf!("轨道 {} 不存在", track_id.to_canonical_string()))?;
    #[cfg(feature = "in-process-mcp")]
    if (preset_key.starts_with("sys:yeban-folk:") || preset_key.starts_with("sys:yeban-modal:"))
        && let Some(preset) = yeban_mcp::domain::preset::factory_preset(preset_key)
    {
        let plan = yeban_mcp::domain::preset::build_apply_ops(
            project,
            &track_id,
            &preset,
            &["instrument", "strip", "macros"],
        )
        .map_err(|fault| match fault {
            yeban_mcp::domain::error::Fault::Domain { message, .. } => message,
            yeban_mcp::domain::error::Fault::Impl { error } => error.message,
        })?;
        return Ok((preset.name, plan.ops));
    }
    let Some((name, param_specs)) = synth_preset_definition(preset_key) else {
        return Err(crate::trf!("未识别的预设: {}", preset_key));
    };
    let mut ops = Vec::new();
    for (slot_index, dev) in track.devices.iter().enumerate().rev() {
        if dev.kind == DeviceKind::InternalInstrument {
            ops.push(Op::RemoveDevice {
                track_id,
                slot_index,
                previous_device: dev.clone(),
            });
        }
    }
    if let Some(old_sampler) = &track.sampler {
        ops.push(Op::SetTrackSampler {
            track_id,
            old_sampler: Some(old_sampler.clone()),
            new_sampler: None,
        });
    }
    let device = DeviceDefinition {
        id: EntityId::new(),
        name: name.clone(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: param_specs
            .into_iter()
            .map(|(pname, value, unit)| ParameterValue {
                name: pname.to_owned(),
                value,
                unit: unit.map(str::to_owned),
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    };
    ops.push(Op::InsertDevice {
        track_id,
        slot_index: 0,
        device,
    });
    Ok((name, ops))
}

/// 建轨的**完整** `Op` 批次（⛔ 不是"只 `AddTrack`"）。
pub fn track_create_ops(
    project: &YebanProjectV1,
    kind: NewTrackKind,
) -> Result<Vec<Op>, &'static str> {
    track_create_plan(project, kind).map(|(_, ops)| ops)
}

/// [`track_create_ops`] 的**带身份**版本：额外把新轨的 `EntityId` 交回来。
fn track_create_plan(
    project: &YebanProjectV1,
    kind: NewTrackKind,
) -> Result<(EntityId, Vec<Op>), &'static str> {
    let master = project
        .tracks
        .get(&project.master_bus_track_id)
        .filter(|track| track.kind == TrackKind::Master)
        .ok_or(TRACK_CREATE_NO_MASTER_REASON)?;
    let track_id = EntityId::new();
    let track = TrackV3 {
        id: track_id,
        name: new_track_name(project, kind),
        kind: kind.track_kind(),
        ..TrackV3::default()
    };
    let edge = RoutingEdge {
        id: EntityId::new(),
        source_node: track_id,
        destination_node: master.id,
        kind: kind.routing_kind(),
        gain_db: None,
        source_lane: None,
        dest_lane: None,
    };
    let mut ops = Vec::with_capacity(5);
    ops.push(Op::AddTrack { track, index: None });
    if kind == NewTrackKind::Midi {
        ops.push(Op::InsertDevice {
            track_id,
            slot_index: 0,
            device: builtin_instrument_device(),
        });
    }
    ops.push(Op::AddRoutingNode { node: track_id });
    if !project.routing_graph.nodes.contains(&master.id) {
        ops.push(Op::AddRoutingNode { node: master.id });
    }
    ops.push(Op::ConnectRouting { edge });
    Ok((track_id, ops))
}

/// 新建发送的**一次提交** `Op` 批（ISS-MX4RFXFK-735470）。
pub fn send_create_ops(project: &YebanProjectV1, track: &TrackV3) -> Result<Vec<Op>, String> {
    send_create_ops_for(project, track, "")
}

/// 为选中的辅助返回轨建立发送边。空身份使用默认目的地，没有返回轨时可同时建轨。
pub fn send_create_ops_for(
    project: &YebanProjectV1,
    track: &TrackV3,
    dest_id: &str,
) -> Result<Vec<Op>, String> {
    if !send_source_kind_allowed(track.kind) {
        return Err(SEND_CREATE_SOURCE_KIND_REASON.to_owned());
    }
    let mut ops = Vec::new();
    let destination = match send_aux_target_by_id(project, dest_id) {
        Some(aux) => {
            if send_exists(project, track.id, aux.id) {
                return Err(SEND_CREATE_DUPLICATE_REASON.to_owned());
            }
            aux.id
        }
        None if !dest_id.is_empty() => return Err(send_aux_missing_reason(dest_id).to_owned()),
        None => {
            let (id, plan) = track_create_plan(project, NewTrackKind::AuxReturn)
                .map_err(|reason| reason.to_owned())?;
            ops.extend(plan);
            id
        }
    };
    let mut in_batch: Vec<EntityId> = Vec::new();
    for op in &ops {
        match op {
            Op::AddTrack { track, .. } => in_batch.push(track.id),
            Op::AddRoutingNode { node } => in_batch.push(*node),
            _ => {}
        }
    }
    for node in [track.id, destination] {
        if !project.routing_graph.nodes.contains(&node) && !in_batch.contains(&node) {
            ops.push(Op::AddRoutingNode { node });
        }
    }
    ops.push(Op::ConnectRouting {
        edge: RoutingEdge {
            id: EntityId::new(),
            source_node: track.id,
            destination_node: destination,
            kind: RoutingKind::SendToAux,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    });
    Ok(ops)
}

/// 删轨的**兜底**目标 —— 与设备机架 / 发送条**同一条**兜底轨（[`device_rack_track`]）。
#[must_use]
pub fn track_delete_target(project: &YebanProjectV1) -> Option<&TrackV3> {
    device_rack_track(project)
}

/// 删轨的可用性 ＋ 不可用时的**逐字**原因（兜底目标；见 [`track_delete_availability_on`]）。
#[must_use]
pub fn track_delete_availability(project: &YebanProjectV1) -> (bool, String) {
    track_delete_availability_on(project, track_delete_target(project))
}

/// ⭐ 任务单 `#192`：删轨的可用性，**主语显式**（选中轨 or 兜底）。
#[must_use]
pub fn track_delete_availability_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (bool, String) {
    let reason = track_delete_reason_on(project, track);
    (reason.is_empty(), reason.to_owned())
}

/// 删轨不可用时的**逐字**原因（兜底目标；见 [`track_delete_reason_on`]）——
#[must_use]
pub fn track_delete_reason(project: &YebanProjectV1) -> &'static str {
    track_delete_reason_on(project, track_delete_target(project))
}

/// ⭐ 任务单 `#192`：删轨不可用时的**逐字**原因，**主语显式**。
#[must_use]
pub fn track_delete_reason_on(project: &YebanProjectV1, track: Option<&TrackV3>) -> &'static str {
    let Some(track) = track else {
        return if project.tracks.is_empty() {
            TRACK_DELETE_NO_TRACK_REASON
        } else {
            TRACK_DELETE_MASTER_REASON
        };
    };
    if track.id == project.master_bus_track_id {
        return TRACK_DELETE_MASTER_REASON;
    }
    // T-FIX-2017657（审计 465 M-1）：有子轨的文件夹父轨可删，子轨改挂
    // 祖父级（无祖父级升根），同撤销步还原，不再拒绝。
    ""
}

/// 删展示轨的**一条** `Op::RemoveTrack`：模型原子收走该轨的路由节点与**全部**
pub fn track_delete_ops(project: &YebanProjectV1) -> Result<Vec<Op>, &'static str> {
    track_delete_ops_on(project, track_delete_target(project))
}

/// ⭐ 任务单 `#192`：同 [`track_delete_ops`]，但**主语显式**（选中轨 or 兜底）。
pub fn track_delete_ops_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> Result<Vec<Op>, &'static str> {
    let track = some_or_return!(track, Err(track_delete_reason_on(project, None)));
    if track.id == project.master_bus_track_id {
        return Err(TRACK_DELETE_MASTER_REASON);
    }
    let previous_index = project
        .display_track_ids()
        .iter()
        .position(|id| *id == track.id);
    let (previous_routing_node, previous_routing_edges) =
        project.routing_removal_snapshot(&track.id);
    Ok(vec![Op::RemoveTrack {
        track_id: track.id,
        previous_track: track.clone(),
        previous_index,
        previous_routing_node,
        previous_routing_edges,
        previous_child_track_ids: project.child_track_ids(&track.id),
        previous_cues: project.placement_cues_on_track(&track.id),
        // ISS-MYA7PGBE-165754：存活轨 SendGain 泳道随删轨级联删除。
        previous_send_gain_lanes: project.send_gain_lanes_orphaned_by_track_removal(&track.id),
    }])
}

/// 批量删轨前收集所有会被冻结守卫拒绝的轨道：选中冻结轨本身、与选中轨
/// 相连的路由边另一端的冻结轨、映射到这些相连边 SendGain 的冻结宏轨。
/// 去重后按显示轨顺序排列，拒绝文案才能逐条点名而不是只报第一条。
fn track_delete_frozen_blockers(project: &YebanProjectV1, track_ids: &[EntityId]) -> Vec<EntityId> {
    let mut blockers = Vec::new();
    let mut push = |id: EntityId| {
        if !blockers.contains(&id) {
            blockers.push(id);
        }
    };
    for track_id in track_ids {
        let Some(track) = project.tracks.get(track_id) else {
            continue;
        };
        if track.is_frozen() {
            push(*track_id);
        }
        let mut incident_edges = Vec::new();
        for edge in project.routing_graph.edges.values() {
            if edge.source_node != *track_id && edge.destination_node != *track_id {
                continue;
            }
            incident_edges.push(edge.id);
            for endpoint in [edge.source_node, edge.destination_node] {
                if project
                    .tracks
                    .get(&endpoint)
                    .is_some_and(|track| track.is_frozen())
                {
                    push(endpoint);
                }
            }
        }
        for (macro_id, macro_track) in &project.tracks {
            if !macro_track.is_frozen() {
                continue;
            }
            let touches_incident = macro_track.macros.iter().any(|macro_parameter| {
                macro_parameter.mappings.iter().any(|mapping| {
                    matches!(
                        mapping.target,
                        AutomationTarget::SendGain { edge_id, .. }
                            if incident_edges.contains(&edge_id)
                    )
                })
            });
            if touches_incident {
                push(*macro_id);
            }
        }
    }
    let order: BTreeMap<EntityId, usize> = project
        .display_track_ids()
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    blockers.sort_by_key(|id| order.get(id).copied().unwrap_or(usize::MAX));
    blockers
}

/// 冻结拒绝的唯一文案出口：一条前缀、中文/当前 locale、只用轨名，绝不把
/// 内部 ULID 或英文 ModelError 原文带进 toast / module-receipt。
fn track_delete_frozen_rejection(project: &YebanProjectV1, blockers: &[EntityId]) -> String {
    let lang = crate::host::current_language();
    let names: Vec<String> = blockers
        .iter()
        .filter_map(|id| project.tracks.get(id))
        .map(|track| track.name.clone())
        .collect();
    if names.len() == 1 {
        return crate::i18n::trf_in(
            lang,
            "批量删除轨道被拒绝：轨道「{}」已冻结，请先解冻",
            &[names[0].clone()],
        );
    }
    let separator = if lang == crate::cli::Language::EnUs {
        ", "
    } else {
        "、"
    };
    crate::i18n::trf_in(
        lang,
        "批量删除轨道被拒绝：{} 条轨道已冻结（{}），请先解冻",
        &[names.len().to_string(), names.join(separator)],
    )
}

/// T-FIX-2020528：多选轨道批量删除的 ops 批次。`RemoveTrack` 前置校验要求
/// `previous_index` 与活文档一致，逐条按原工程构造会因先删轨的索引漂移
/// 整批被拒（旧批量删除按钮静默无效果的根源）；这里在克隆工程上逐条
/// 构造并 apply，后一条的索引/子轨/路由快照都以中间态为准。任一目标
/// 不可删（冻结/主总线/不存在）整组响亮拒绝，不产出半成品批次。
/// T-FIX-2020976：返回的已是单前缀本地化用户文案（冻结轨按轨名逐条点名），
/// 调用方直接展示，不再二次拼前缀或暴露内部 id/英文错误。
pub fn track_delete_ops_for_many(
    project: &YebanProjectV1,
    track_ids: &[EntityId],
) -> Result<Vec<Op>, String> {
    let blockers = track_delete_frozen_blockers(project, track_ids);
    if !blockers.is_empty() {
        return Err(track_delete_frozen_rejection(project, &blockers));
    }
    let lang = crate::host::current_language();
    let mut sim = project.clone();
    let mut ops = Vec::new();
    for track_id in track_ids {
        let track_ops = track_delete_ops_on(&sim, sim.tracks.get(track_id)).map_err(|reason| {
            crate::i18n::trf_in(
                lang,
                "批量删除轨道被拒绝：{}",
                &[crate::i18n::tr_in(lang, reason)],
            )
        })?;
        for op in &track_ops {
            op.apply(&mut sim).map_err(|error| {
                eprintln!("[yeban-app] failed to apply batch track deletion: {error}");
                crate::i18n::tr_in(
                    lang,
                    "批量删除轨道被拒绝：所选轨道当前不可删除，请检查选择后重试。",
                )
            })?;
        }
        ops.extend(track_ops);
    }
    Ok(ops)
}

/// 复制轨道的**完整** `Op` 批次（T-FIX-2019626 F1）：新轨插在源轨正下方，
/// 片段（含 take 组）深拷贝为独立片段池条目，设备/逐件链换新身份，自动化与
/// 宏映射的目标重映射到新轨（发送增益泳道随复制的出边一起重映射），源轨的
/// 全部出边（到总线/发送/侧链键）复制一份。录音准备与冻结不随复制（副本
/// 不应与源轨同时待录，冻结渲染也不属于副本）；文件夹子轨、场景插槽与指向
/// 源轨的入边不复制。返回（新轨身份，新轨名，ops）；拒绝理由响亮返回，
/// ⛔ 不产出半成品批次。
pub fn track_duplicate_ops(
    project: &YebanProjectV1,
    source_id: EntityId,
) -> Result<(EntityId, String, Vec<Op>), String> {
    let source = project
        .tracks
        .get(&source_id)
        .ok_or_else(|| crate::tr!("复制轨道被拒绝：源轨道不在当前工程里"))?;
    if source_id == project.master_bus_track_id || source.kind == TrackKind::Master {
        return Err(crate::tr!("复制轨道被拒绝：主总线不可复制"));
    }
    let new_track_id = EntityId::new();
    let base_name = crate::trf!("{} 副本", source.name);
    let mut new_name = base_name.clone();
    let mut suffix = 2_u32;
    while project.tracks.values().any(|track| track.name == new_name) {
        new_name = format!("{base_name} {suffix}");
        suffix += 1;
    }

    // 出边先行：自动化/宏映射的 SendGain 目标要靠这张旧边→新边表重映射。
    let mut edge_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    let mut new_edges: Vec<RoutingEdge> = Vec::new();
    for edge in project.routing_graph.edges.values() {
        if edge.source_node == source_id && edge.destination_node != source_id {
            let mut copy = *edge;
            copy.id = EntityId::new();
            copy.source_node = new_track_id;
            edge_map.insert(edge.id, copy.id);
            new_edges.push(copy);
        }
    }
    let remap_target = |target: AutomationTarget| -> Option<AutomationTarget> {
        Some(match target {
            AutomationTarget::TrackVolume { .. } => AutomationTarget::TrackVolume {
                track_id: new_track_id,
            },
            AutomationTarget::TrackPan { .. } => AutomationTarget::TrackPan {
                track_id: new_track_id,
            },
            AutomationTarget::SendGain { edge_id, .. } => AutomationTarget::SendGain {
                track_id: new_track_id,
                edge_id: *edge_map.get(&edge_id)?,
            },
            AutomationTarget::DeviceParam {
                slot_index,
                param_index,
                ..
            } => AutomationTarget::DeviceParam {
                track_id: new_track_id,
                slot_index,
                param_index,
            },
            AutomationTarget::Macro { macro_index, .. } => AutomationTarget::Macro {
                track_id: new_track_id,
                macro_index,
            },
            AutomationTarget::MidiCc {
                controller,
                channel,
                ..
            } => AutomationTarget::MidiCc {
                track_id: new_track_id,
                controller,
                channel,
            },
        })
    };
    let remap_macros = |macros: &[yeban_model::project::MacroParameter]| {
        macros
            .iter()
            .map(|macro_parameter| {
                let mut copy = macro_parameter.clone();
                copy.mappings = macro_parameter
                    .mappings
                    .iter()
                    .filter_map(|mapping| {
                        remap_target(mapping.target).map(|target| {
                            yeban_model::project::MacroMapping {
                                target,
                                depth: mapping.depth,
                            }
                        })
                    })
                    .collect();
                copy
            })
            .collect::<Vec<_>>()
    };

    // 片段池条目深拷贝（同一旧条目被多条摆放/take 引用时只拷一份，
    // 保留源轨内部的链接结构；与源轨不再共享，改副本不回写源轨）。
    let mut clip_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    let mut add_clip_ops: Vec<Op> = Vec::new();
    let duplicate_entry = |old_id: EntityId,
                           clip_map: &mut BTreeMap<EntityId, EntityId>,
                           add_clip_ops: &mut Vec<Op>|
     -> Result<EntityId, String> {
        if let Some(new_id) = clip_map.get(&old_id) {
            return Ok(*new_id);
        }
        let entry = project
            .clip_pool
            .get(&old_id)
            .ok_or_else(|| crate::tr!("复制轨道被拒绝：源轨片段内容不在片段池里"))?;
        let mut copy = entry.clone();
        copy.id = EntityId::new();
        if let ClipContent::Midi { notes } = &mut copy.content {
            let old_notes: Vec<_> = notes.values().cloned().collect();
            notes.clear();
            for mut note in old_notes {
                note.id = EntityId::new();
                notes.insert(note.id, note);
            }
        }
        let new_id = copy.id;
        clip_map.insert(old_id, new_id);
        add_clip_ops.push(Op::AddClip { clip: copy });
        Ok(new_id)
    };

    let mut new_track = source.clone();
    new_track.id = new_track_id;
    new_track.name = new_name.clone();
    new_track.armed = None;
    new_track.frozen = None;
    // T-FIX-2021093：旧设备→副本设备表，自动化泳道的 bound_device_id
    // 必须随设备换新身份一并重映射（与 MCP duplicateTrack 同口径）。
    let mut device_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    for device in &mut new_track.devices {
        let old_id = device.id;
        device.id = EntityId::new();
        device_map.insert(old_id, device.id);
    }
    let copy_device_ids: Vec<EntityId> = new_track.devices.iter().map(|device| device.id).collect();
    for chain in &mut new_track.lane_chains {
        for device in &mut chain.devices {
            device.id = EntityId::new();
        }
    }
    new_track.macros = remap_macros(&source.macros);
    if let Some(preset) = &mut new_track.preset
        && let Some(previous) = &mut preset.previous
    {
        previous.macros = remap_macros(&previous.macros);
        for device in &mut previous.devices {
            device.id = EntityId::new();
        }
    }
    new_track.automation_lanes = source
        .automation_lanes
        .values()
        .filter_map(|lane| {
            let target = remap_target(lane.target)?;
            let mut copy = lane.clone();
            copy.target = target;
            copy.bound_device_id = match lane.bound_device_id {
                Some(old_id) => Some(device_map.get(&old_id).copied().unwrap_or(old_id)),
                None => match target {
                    AutomationTarget::DeviceParam { slot_index, .. } => {
                        copy_device_ids.get(slot_index).copied()
                    }
                    _ => None,
                },
            };
            copy.points = lane
                .points
                .values()
                .map(|point| {
                    let mut point = *point;
                    point.id = EntityId::new();
                    (point.id, point)
                })
                .collect();
            Some((target, copy))
        })
        .collect();

    let mut new_clips: BTreeMap<EntityId, ClipPlacement> = BTreeMap::new();
    let mut take_ops: Vec<Op> = Vec::new();
    for placement in source.clips.values() {
        let mut copy = *placement;
        copy.id = EntityId::new();
        copy.clip_id = duplicate_entry(placement.clip_id, &mut clip_map, &mut add_clip_ops)?;
        if let Some(group) = project.take_groups.get(&placement.id) {
            let mut takes = Vec::with_capacity(group.takes.len());
            for take in &group.takes {
                takes.push(duplicate_entry(*take, &mut clip_map, &mut add_clip_ops)?);
            }
            let new_group = yeban_model::project::TakeGroup {
                id: copy.id,
                takes,
                active_take: group.active_take,
                comp_regions: group.comp_regions.clone(),
            };
            take_ops.push(Op::SetClipTakes {
                track_id: new_track_id,
                placement_id: copy.id,
                old_clip_id: copy.clip_id,
                new_clip_id: copy.clip_id,
                old_group: None,
                new_group: Some(new_group),
            });
        }
        new_clips.insert(copy.id, copy);
    }
    new_track.clips = new_clips;

    let index = project
        .display_track_ids()
        .iter()
        .position(|id| *id == source_id)
        .map(|position| position + 1);
    let mut ops = add_clip_ops;
    ops.push(Op::AddTrack {
        track: new_track,
        index,
    });
    ops.push(Op::AddRoutingNode { node: new_track_id });
    let mut extra_nodes: Vec<EntityId> = Vec::new();
    for edge in &new_edges {
        if !project.routing_graph.nodes.contains(&edge.destination_node)
            && !extra_nodes.contains(&edge.destination_node)
        {
            extra_nodes.push(edge.destination_node);
            ops.push(Op::AddRoutingNode {
                node: edge.destination_node,
            });
        }
    }
    ops.extend(
        new_edges
            .into_iter()
            .map(|edge| Op::ConnectRouting { edge }),
    );
    ops.extend(take_ops);
    Ok((new_track_id, new_name, ops))
}

/// 界面能**一键装上**的内置效果器（`DeviceKind::InternalEffect`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinEffect {
    /// 六段塑形 EQ（契约分组 `eq`，含后两段与每段 `eq_*_ms` 声场路由）—— 含 `eq_low_gain` ⇒ 装上之后 `#157` 的滑块立刻可用。
    Eq,
    /// 插入式 Freeverb（契约分组 `reverb`）—— 参数是 `reverb_*`。
    Reverb,
    /// 内置软膝压缩器（契约分组 `dynamics`）。
    Compressor,
    /// 插入式乒乓延迟（契约分组 `delay`）—— 参数是 `delay_*`（T-FIX-2016086）。
    Delay,
    /// 卷积混响（契约分组 `convolution`）。
    ConvolutionReverb,
    /// 采样延迟/相位对齐（契约分组 `sampleDelay`）。
    SampleDelay,
    /// 软/硬削波器（契约分组 `clipper`）。
    Clipper,
    /// 磁带饱和（契约分组 `tape`）。
    Tape,
    /// 母带限制器（契约分组 `limiter`）。
    Limiter,
    /// 噪声门 / 侧链闪避器（契约分组 `gate`）。
    NoiseGate,
    /// 吉他/贝斯箱头 + 箱体 IR 模拟（契约分组 `ampCab`）。
    AmpCab,
    /// 3 段多段压缩与动态塑形（契约分组 `multibandComp`）。
    MultibandComp,
    /// 专属齿音消除器（契约分组 `deesser`）。
    DeEsser,
    /// 立体声调制合唱（契约分组 `chorus`）。
    Chorus,
    /// 梳状调制镶边（契约分组 `flanger`）。
    Flanger,
    /// 全湿调制颤音（契约分组 `vibrato`）。
    Vibrato,
    /// 立体声微移调人声加厚器（契约分组 `microPitch`）。
    MicroPitch,
    /// 前瞻式自动人声电平骑乘（契约分组 `vocal_rider`）。
    VocalRider,
    /// 实时共振峰移调/人声质地塑形器（契约分组 `vocal_shifter`）。
    VocalShifter,
    /// 梳状滤波共振（契约分组 `comb`，T-FIX-2019759）。
    Comb,
    /// 瞬态塑形（契约分组 `transient`，T-FIX-2019759）。
    Transient,
    /// 位深/采样率碾碎（契约分组 `crusher`，T-FIX-2019759）。
    Crusher,
    /// 噪声源（契约分组 `noise`，T-FIX-2019759）。
    Noise,
}

/// 契约分组里**没有**一键插入变体、且属设计如此的组（T-FIX-2019759 定性）：
/// 三组都是每轨恒有的通道条内部级（`yeban_mix::strip_of` 投影），不是可再
/// 插入一台的独立器件——单独装一台只会造出第二个通道条来源。参数经通道条
/// 面板、MCP 参数名或预制写入既有通道条。新增契约组必须二选一登记：
/// 给 [`BuiltinEffect`] 加变体，或在此表写明豁免原因，判据
/// `every_effect_group_has_rack_insert_or_exemption` 守之。
pub const RACK_INSERT_EXEMPT_GROUPS: [(&str, &str); 4] = [
    (
        "channelStrip",
        "通道条本体：每轨恒有，参数写既有通道条，不另装一台",
    ),
    (
        "filter",
        "通道条低通级：随通道条恒有，经通道条面板或 MCP 参数名调节",
    ),
    (
        "dynEq",
        "通道条动态 EQ 级：随通道条恒有，经通道条面板或 MCP 参数名调节",
    ),
    (
        "exciter",
        "激励器级：暂无一键插入变体，参数经 MCP insertDevice 或预制写入",
    ),
];

impl BuiltinEffect {
    /// 全部一键插入变体（判据与入口面对账的唯一清单，T-FIX-2019759）。
    pub const ALL: [Self; 23] = [
        Self::Eq,
        Self::Reverb,
        Self::Compressor,
        Self::Delay,
        Self::ConvolutionReverb,
        Self::SampleDelay,
        Self::Clipper,
        Self::Tape,
        Self::Limiter,
        Self::NoiseGate,
        Self::AmpCab,
        Self::MultibandComp,
        Self::DeEsser,
        Self::Chorus,
        Self::Flanger,
        Self::Vibrato,
        Self::MicroPitch,
        Self::VocalRider,
        Self::VocalShifter,
        Self::Comb,
        Self::Transient,
        Self::Crusher,
        Self::Noise,
    ];

    /// 契约里的分组 id（[`crate::effect_params::EFFECT_GROUPS`] 的 `id` 字段）。
    #[must_use]
    pub const fn group_id(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Reverb => "reverb",
            Self::Compressor => "dynamics",
            Self::Delay => "delay",
            Self::ConvolutionReverb => "convolution",
            Self::SampleDelay => "sampleDelay",
            Self::Clipper => "clipper",
            Self::Tape => "tape",
            Self::Limiter => "limiter",
            Self::NoiseGate => "gate",
            Self::AmpCab => "ampCab",
            Self::MultibandComp => "multibandComp",
            Self::DeEsser => "deesser",
            Self::Chorus => "chorus",
            Self::Flanger => "flanger",
            Self::Vibrato => "vibrato",
            Self::MicroPitch => "microPitch",
            Self::VocalRider => "vocal_rider",
            Self::VocalShifter => "vocal_shifter",
            Self::Comb => "comb",
            Self::Transient => "transient",
            Self::Crusher => "crusher",
            Self::Noise => "noise",
        }
    }

    /// 写进 `DeviceDefinition::name` 的显示名。
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Eq => "EQ",
            Self::Reverb => "Reverb",
            Self::Compressor => "Compressor",
            Self::Delay => "Delay",
            Self::ConvolutionReverb => "Convolution Reverb",
            Self::SampleDelay => "Sample Delay",
            Self::Clipper => "Clipper",
            Self::Tape => "Tape Saturation",
            Self::Limiter => "Limiter",
            Self::NoiseGate => "Noise Gate",
            Self::AmpCab => "Amp & Cab",
            Self::MultibandComp => "Multiband Compressor",
            Self::DeEsser => "De-Esser",
            Self::Chorus => "Chorus",
            Self::Flanger => "Flanger",
            Self::Vibrato => "Vibrato",
            Self::MicroPitch => "Micro-Pitch Doubler",
            Self::VocalRider => "Vocal Rider",
            Self::VocalShifter => "Vocal Shifter",
            Self::Comb => "Comb Filter",
            Self::Transient => "Transient Shaper",
            Self::Crusher => "Bit Crusher",
            Self::Noise => "Noise Source",
        }
    }

    /// 对应 `track_instrument_change` 接受的规范 `fx:*` 动作标识（唯一真源）。
    #[must_use]
    pub const fn fx_action_id(self) -> &'static str {
        match self {
            Self::Eq => "fx:eq",
            Self::Reverb => "fx:reverb",
            Self::Compressor => "fx:compressor",
            Self::Delay => "fx:delay",
            Self::ConvolutionReverb => "fx:convolution",
            Self::SampleDelay => "fx:sample-delay",
            Self::Clipper => "fx:clipper",
            Self::Tape => "fx:tape",
            Self::Limiter => "fx:limiter",
            Self::NoiseGate => "fx:gate",
            Self::AmpCab => "fx:amp-cab",
            Self::MultibandComp => "fx:multiband",
            Self::DeEsser => "fx:deesser",
            Self::Chorus => "fx:chorus",
            Self::Flanger => "fx:flanger",
            Self::Vibrato => "fx:vibrato",
            Self::MicroPitch => "fx:micro-pitch",
            Self::VocalRider => "fx:vocal-rider",
            Self::VocalShifter => "fx:vocal-shifter",
            Self::Comb => "fx:comb",
            Self::Transient => "fx:transient",
            Self::Crusher => "fx:crusher",
            Self::Noise => "fx:noise",
        }
    }

    /// 左栏浏览器效果器条目的中文说明（同时作为中英文关键词检索源）。
    #[must_use]
    pub const fn browser_desc(self) -> &'static str {
        match self {
            Self::Eq => "内置六段塑形均衡器（EQ）",
            Self::Reverb => "内置算法混响（Freeverb）",
            Self::Compressor => "内置软膝动态压缩器（Compressor）",
            Self::Delay => "内置乒乓立体声延迟（Delay）",
            Self::ConvolutionReverb => "内置卷积混响（Convolution Reverb）",
            Self::SampleDelay => "内置采样延迟 / 相位对齐（Sample Delay）",
            Self::Clipper => "内置软/硬削波器（Clipper）",
            Self::Tape => "内置磁带饱和（Tape Saturation）",
            Self::Limiter => "内置母带真峰值限制器（Limiter）",
            Self::NoiseGate => "内置噪声门 / 侧链闪避器（Noise Gate）",
            Self::AmpCab => "内置吉他箱头与箱体模拟（Amp & Cab）",
            Self::MultibandComp => "内置三段多段压缩器（Multiband Compressor）",
            Self::DeEsser => "内置齿音消除器（De-Esser）",
            Self::Chorus => "内置立体声调制合唱（Chorus）",
            Self::Flanger => "内置梳状调制镶边（Flanger）",
            Self::Vibrato => "内置全湿调制颤音（Vibrato）",
            Self::MicroPitch => "内置立体声微移调加厚（Micro-Pitch）",
            Self::VocalRider => "内置自动人声电平骑乘（Vocal Rider）",
            Self::VocalShifter => "内置共振峰移调塑形器（Vocal Shifter）",
            Self::Comb => "内置梳状滤波共振（Comb Filter）",
            Self::Transient => "内置瞬态塑形器（Transient Shaper）",
            Self::Crusher => "内置位深/采样率碾碎（Bit Crusher）",
            Self::Noise => "内置噪声源（Noise Source）",
        }
    }
}

/// 钢琴卷帘底部表情泳道类型（支持力度、调制轮、表情、延音与弯音）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PianoRollExpressionLane {
    /// 音符力度（Velocity）。
    Velocity,
    /// 调制轮（MIDI CC1）。
    ModWheel,
    /// 表情控制（MIDI CC11）。
    Expression,
    /// 延音踏板（MIDI CC64）。
    Sustain,
    /// 弯音轮（Pitch Bend，映射为 0..=127 归一化点，64 为中心）。
    PitchBend,
}

impl PianoRollExpressionLane {
    /// 该表情泳道对应的 MIDI CC 控制器编号（`Velocity` 无独立 CC）。
    #[must_use]
    pub const fn midi_cc(self) -> Option<u8> {
        match self {
            Self::Velocity => None,
            Self::ModWheel => Some(1),
            Self::Expression => Some(11),
            Self::Sustain => Some(64),
            Self::PitchBend => Some(120),
        }
    }
}

/// 在钢琴卷帘 CC/表情泳道里写入一个自动化点（`normalized` 范围为 `0.0..=1.0`，映射到 `0..=127`）。
pub fn expression_lane_point_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    lane: PianoRollExpressionLane,
    tick: u64,
    normalized: f32,
) -> Result<Vec<Op>, &'static str> {
    let Some(controller) = lane.midi_cc() else {
        return Err("力度泳道请使用音符力度编辑操作");
    };
    let track = project
        .tracks
        .get(&track_id)
        .ok_or("目标音轨不在当前工程里")?;
    let target = yeban_model::AutomationTarget::MidiCc {
        track_id,
        channel: None,
        controller,
    };
    let value = (normalized.clamp(0.0, 1.0) * 127.0).round();
    let mut ops = Vec::new();
    let old_lane = track.automation_lanes.get(&target).cloned();
    let mut new_lane = old_lane
        .clone()
        .unwrap_or_else(|| yeban_model::AutomationLane::implicit(target));
    new_lane.read_enabled = true;
    if let Some(existing) = new_lane.points.values_mut().find(|p| p.tick == tick) {
        existing.value = value;
    } else {
        let id = EntityId::new();
        new_lane.points.insert(
            id,
            yeban_model::AutomationPoint {
                id,
                tick,
                value,
                curve: yeban_model::CurveType::Linear,
            },
        );
    }
    ops.push(Op::SetAutomationLane {
        target,
        old_lane,
        new_lane,
    });
    Ok(ops)
}

/// 音轨冻结 / 原地并轨（Freeze / Bounce in Place）：将已渲染好的音频片段放置到目标音频轨，
/// 并在同一批可撤销操作里自动静音源轨道。
pub fn freeze_track_bounce_ops(
    project: &YebanProjectV1,
    source_track_id: EntityId,
    bounce_track_id: EntityId,
    bounce_placement: yeban_model::ClipPlacement,
) -> Result<Vec<Op>, &'static str> {
    let source = project
        .tracks
        .get(&source_track_id)
        .ok_or("源音轨不在当前工程里")?;
    if !project.tracks.contains_key(&bounce_track_id) {
        return Err("目标并轨音频轨不在当前工程里");
    }
    let mut ops = Vec::with_capacity(2);
    if !source.mute {
        ops.push(Op::SetTrackMute {
            track_id: source_track_id,
            old_mute: source.mute,
            new_mute: true,
        });
    }
    ops.push(Op::AddClipPlacement {
        track_id: bounce_track_id,
        placement: bounce_placement,
    });
    Ok(ops)
}

/// "装设备"不可用时的**逐字**原因：工程里没有可显示的音轨（展示轨不存在）。
pub const DEVICE_INSERT_NO_TRACK_REASON: &str = "没有可显示的音轨，无法装设备";

/// "装设备"不可用时的**逐字**原因：共享参数契约里找不到该分组（契约被改坏时的响亮失败）。
pub const DEVICE_INSERT_NO_CONTRACT_REASON: &str = "效果器契约里没有这一组参数，无法装设备";

/// "删设备"不可用时的**逐字**原因：工程里没有可显示的音轨。
pub const DEVICE_REMOVE_NO_TRACK_REASON: &str = "没有可显示的音轨，无法删除设备";
/// ⭐ T-FIX-2005343：通道条插槽行内移除——没有可编辑的展示轨。
pub const INSERT_REMOVE_NO_TRACK_REASON: &str = "没有可显示的音轨，无法移除插槽";
/// ⭐ T-FIX-2005343：通道条插槽行内移除——槽位下标已不在设备链里。
pub const INSERT_REMOVE_OUT_OF_RANGE_REASON: &str = "这个插槽已不在设备链里，无法移除";

/// "删设备"不可用时的**逐字**原因：界面报的设备身份已经不在展示轨的设备链里。
pub const DEVICE_REMOVE_NOT_FOUND_REASON: &str = "这台设备已不在工程里，无法删除";

/// "移动设备（重排设备链）"不可用时的**逐字**原因：工程里没有可显示的音轨。
pub const DEVICE_MOVE_NO_TRACK_REASON: &str = "没有可显示的音轨，无法调整设备顺序";

/// "移动设备"不可用时的**逐字**原因：界面报的设备身份已经不在展示轨的设备链里。
pub const DEVICE_MOVE_NOT_FOUND_REASON: &str = "这台设备已不在工程里，无法调整顺序";

/// "移动设备"不可用时的**逐字**原因：设备已在链条端点，朝该方向没有相邻位可换。
pub const DEVICE_MOVE_AT_EDGE_REASON: &str = "设备已在这一端，无法再移动";

/// "给主总线重排设备"不可用时的**逐字**原因：工程里没有主总线。
pub const MASTER_DEVICE_MOVE_NO_MASTER_REASON: &str = "工程没有主总线，无法调整设备顺序";

/// "给主总线重排设备"不可用时的**逐字**原因：界面报的设备身份已不在主总线上。
pub const MASTER_DEVICE_MOVE_NOT_FOUND_REASON: &str = "这台设备已不在主总线上，无法调整顺序";

/// ⭐ 任务单 `#180`："给**主总线**装设备"不可用时的**逐字**原因：工程里没有主总线
pub const MASTER_DEVICE_INSERT_NO_MASTER_REASON: &str = "工程没有主总线，无法给主总线装设备";

/// ⭐ 任务单 `#180`："删**主总线**上的设备"不可用时的**逐字**原因：工程里没有主总线。
pub const MASTER_DEVICE_REMOVE_NO_MASTER_REASON: &str = "工程没有主总线，无法删除主总线上的设备";

/// ⭐ 任务单 `#180`："删**主总线**上的设备"不可用时的**逐字**原因：界面报的设备身份
pub const MASTER_DEVICE_REMOVE_NOT_FOUND_REASON: &str = "这台设备已不在主总线上，无法删除";

/// "切换设备旁通"不可用时的**逐字**原因：工程里没有可显示的音轨（展示轨不存在）。
pub const DEVICE_BYPASS_NO_TRACK_REASON: &str = "没有可显示的音轨，无法切换设备旁通";

/// "切换设备旁通"不可用时的**逐字**原因：界面报的设备身份已经不在设备链里。
pub const DEVICE_BYPASS_NO_DEVICE_REASON: &str = "这台设备已不在设备链里，无法切换旁通";

/// ⭐ 任务单 `#181`：切换**主总线**设备旁通时没有主总线的**逐字**原因。
pub const MASTER_DEVICE_BYPASS_NO_MASTER_REASON: &str = "工程没有主总线，无法切换主总线设备的旁通";

/// ⭐ 任务单 `#181`：**主总线**上那一台已经不在了的**逐字**原因。
pub const MASTER_DEVICE_BYPASS_NO_DEVICE_REASON: &str =
    "这台设备已不在主总线的设备链里，无法切换旁通";

/// ⭐ 任务单 `#181`：主总线 EQ 滑块不可用时的**逐字**原因：工程里没有主总线。
pub const MASTER_DEVICE_EQ_NO_MASTER_REASON: &str = "工程没有主总线，无法调节主总线的 eq_low_gain";

/// ⭐ 任务单 `#181`：主总线 EQ 滑块不可用时的**逐字**原因：主总线上没有带
pub const MASTER_DEVICE_EQ_NO_TARGET_REASON: &str = "主总线上没有带 eq_low_gain 的设备";

/// ⭐ 任务单 `#182`：EQ 手势**按身份**解析不到目标时的**逐字**原因（展示轨那条腿）。
pub const DEVICE_EQ_DEVICE_GONE_REASON: &str =
    "这台设备已不在设备链里或已没有 eq_low_gain，无法调节";

/// ⭐ 任务单 `#182`：同上，主语换成主总线那条腿。
pub const MASTER_DEVICE_EQ_DEVICE_GONE_REASON: &str =
    "这台设备已不在主总线的设备链里或已没有 eq_low_gain，无法调节";

/// "建片段"不可用时的**逐字**原因：工程里没有可显示的音轨（片段要摆在它上面）。
pub const CLIP_CREATE_NO_TRACK_REASON: &str = "没有可显示的音轨，无法建片段";

/// "建片段"不可用时的**逐字**原因：拍号分母为 0 / 小节长度溢出（算不出 4 小节）。
pub const CLIP_CREATE_BAD_TIME_SIGNATURE_REASON: &str = "拍号非法，无法计算片段长度";

/// T-FIX-2005572（审计 010）：拍号非法原因的九语表；下标顺序与
pub const CLIP_CREATE_BAD_TIME_SIGNATURE_REASON_IN: [&str; 9] = [
    "拍号非法，无法计算片段长度",
    "invalid time signature, cannot compute clip length",
    "Signature temporelle invalide, impossible de calculer la longueur du clip",
    "indicación de compás no válida, no se puede calcular la longitud del clip",
    "Fórmula de compasso inválida, não é possível calcular o comprimento do clipe",
    "拍子が不正で、クリップ長を計算できません",
    "박자가 잘못되어 클립 길이를 계산할 수 없습니다",
    "некорректный размер такта, нельзя вычислить длину клипа",
    "ungültige Taktart, Clip-Länge nicht berechenbar",
];

/// 把建片段拒绝原因按当前语言取词：只有拍号非法原因有九语表，其余原因
#[must_use]
pub fn clip_create_reason_in(reason: &str, lang: crate::cli::Language) -> &str {
    if reason != CLIP_CREATE_BAD_TIME_SIGNATURE_REASON {
        return reason;
    }
    let index = crate::cli::Language::ALL
        .iter()
        .position(|candidate| *candidate == lang)
        .unwrap_or(0);
    CLIP_CREATE_BAD_TIME_SIGNATURE_REASON_IN[index]
}

/// 一键建出的空 MIDI 片段的**小节数**（4 小节；tick 数由工程的拍号算出，⛔ 不手抄）。
pub const CLIP_CREATE_BARS: u64 = 4;

/// `T-FIX-918`：可发现的 MIDI 录入入口的**原子落点**方案。
#[derive(Debug, Clone)]
pub struct MidiEntryPlan {
    /// 一次性提交的 `Op` 批次（幂等时为空）。
    pub ops: Vec<Op>,
    /// 目标 MIDI 轨身份（新建或复用）。
    pub track_id: EntityId,
    /// 片段摆放身份（新建或复用），供宿主设为选中态。
    pub placement_id: EntityId,
    /// 是否新建了 MIDI 轨（决定可见提示措辞）。
    pub created_track: bool,
    /// 是否新建了片段（决定可见提示措辞）。
    pub created_clip: bool,
}

/// 从工程里找一条**非主总线 MIDI 轨**：优先选中轨（`selected`），否则身份序第一条。
fn midi_entry_track<'a>(
    project: &'a YebanProjectV1,
    selected: Option<&str>,
) -> Option<&'a TrackV3> {
    let is_midi = |t: &&TrackV3| t.kind == TrackKind::Midi && t.id != project.master_bus_track_id;
    selected
        .filter(|id| !id.is_empty())
        .and_then(|id| id.parse::<EntityId>().ok())
        .and_then(|id| project.tracks.get(&id))
        .filter(is_midi)
        .or_else(|| project.tracks.values().find(is_midi))
}

/// 该轨上 tick 0 是否已有 MIDI 片段（幂等判据：有就不重复摆）。
fn track_has_midi_clip_at_zero(project: &YebanProjectV1, track: &TrackV3) -> Option<EntityId> {
    track
        .clips
        .values()
        .find(|placement| {
            placement.start_tick == 0
                && matches!(
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .map(|entry| &entry.content),
                    Some(ClipContent::Midi { .. })
                )
        })
        .map(|placement| placement.id)
}

/// 在给定轨 tick 0 摆一条 4 小节空 MIDI 片段（两条 `Op`：AddClip + AddClipPlacement）。
/// 返回 `(ops, clip_id, placement_id)`；建片段口径全仓只此一处（录入入口与实时
/// MIDI 首音自动建片段共用，T-FIX-2019395）。
pub fn empty_midi_clip_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
) -> Result<(Vec<Op>, EntityId, EntityId), &'static str> {
    let bar_ticks = bar_length_ticks(project.time_signature)
        .map_err(|_| CLIP_CREATE_BAD_TIME_SIGNATURE_REASON)?;
    let duration_ticks = bar_ticks
        .checked_mul(CLIP_CREATE_BARS)
        .ok_or(CLIP_CREATE_BAD_TIME_SIGNATURE_REASON)?;
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();
    let clip = ClipPoolEntry {
        id: clip_id,
        name: new_clip_name(project),
        content: ClipContent::Midi {
            notes: BTreeMap::new(),
        },
    };
    let placement = ClipPlacement {
        id: placement_id,
        clip_id,
        start_tick: 0,
        duration_ticks,
        loop_config: LoopConfig::default(),
        muted: false,
        solo: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    Ok((
        vec![
            Op::AddClip { clip },
            Op::AddClipPlacement {
                track_id,
                placement,
            },
        ],
        clip_id,
        placement_id,
    ))
}

/// [`MidiEntryPlan`] 的纯函数实现，见该结构文档。
pub fn midi_entry_ops(
    project: &YebanProjectV1,
    selected: Option<&str>,
) -> Result<MidiEntryPlan, &'static str> {
    if let Some(track) = midi_entry_track(project, selected) {
        if let Some(placement_id) = track_has_midi_clip_at_zero(project, track) {
            return Ok(MidiEntryPlan {
                ops: Vec::new(),
                track_id: track.id,
                placement_id,
                created_track: false,
                created_clip: false,
            });
        }
        let (ops, _clip_id, placement_id) = empty_midi_clip_ops(project, track.id)?;
        return Ok(MidiEntryPlan {
            ops,
            track_id: track.id,
            placement_id,
            created_track: false,
            created_clip: true,
        });
    }

    let (track_id, mut ops) = track_create_plan(project, NewTrackKind::Midi)?;
    let (clip_ops, _clip_id, placement_id) = empty_midi_clip_ops(project, track_id)?;
    ops.extend(clip_ops);
    Ok(MidiEntryPlan {
        ops,
        track_id,
        placement_id,
        created_track: true,
        created_clip: true,
    })
}

/// "装设备"的可用性 ＋ 不可用时的**逐字**原因（可用时是空串）。
#[must_use]
pub fn device_insert_availability(project: &YebanProjectV1) -> (bool, String) {
    device_insert_availability_on(device_rack_track(project))
}

/// ⭐ 任务单 `#192`：**主语显式**的"装设备"可用性（选中轨 or 兜底）。
#[must_use]
pub fn device_insert_availability_on(track: Option<&TrackV3>) -> (bool, String) {
    let reason = if track.is_some() {
        ""
    } else {
        DEVICE_INSERT_NO_TRACK_REASON
    };
    (reason.is_empty(), reason.to_owned())
}

/// "建片段"的可用性 ＋ 不可用时的**逐字**原因（可用时是空串）。
#[must_use]
pub fn clip_create_availability(project: &YebanProjectV1) -> (bool, String) {
    clip_create_availability_on(device_rack_track(project))
}

/// ⭐ 任务单 `#192`：**主语显式**的"建片段"可用性（选中轨 or 兜底）。
#[must_use]
pub fn clip_create_availability_on(track: Option<&TrackV3>) -> (bool, String) {
    let reason = if track.is_some() {
        ""
    } else {
        CLIP_CREATE_NO_TRACK_REASON
    };
    (reason.is_empty(), reason.to_owned())
}

/// ⭐ 任务单 `#180`："给**主总线**装设备"的可用性 ＋ 不可用时的**逐字**原因。
#[must_use]
pub fn master_device_insert_availability(project: &YebanProjectV1) -> (bool, String) {
    let reason = if master_device_track(project).is_some() {
        ""
    } else {
        MASTER_DEVICE_INSERT_NO_MASTER_REASON
    };
    (reason.is_empty(), reason.to_owned())
}

/// ⭐ 任务单 `#181`：**主总线**的 EQ 滑块可用性 ＋ 不可用时的**逐字**原因。
#[must_use]
pub fn master_device_eq_availability(project: &YebanProjectV1) -> (bool, String) {
    let reason = if master_device_track(project).is_none() {
        MASTER_DEVICE_EQ_NO_MASTER_REASON
    } else if master_device_eq_low_gain_target(project).is_none() {
        MASTER_DEVICE_EQ_NO_TARGET_REASON
    } else {
        ""
    };
    (reason.is_empty(), reason.to_owned())
}

/// 按效果器契约构造一台内置效果器：参数逐条取 `spec.default` / `spec.unit`。
#[must_use]
pub fn builtin_effect_device(effect: BuiltinEffect) -> Option<DeviceDefinition> {
    let group = crate::effect_params::EFFECT_GROUPS
        .iter()
        .find(|group| group.id == effect.group_id())?;
    let mut params: Vec<ParameterValue> = group
        .params
        .iter()
        .map(|spec| {
            #[allow(clippy::cast_possible_truncation)] // 契约里的缺省值是 f64 字面量
            let value = spec.default as f32;
            ParameterValue {
                name: spec.name.to_owned(),
                value,
                unit: if spec.unit.is_empty() {
                    None
                } else {
                    Some(spec.unit.to_owned())
                },
                param_id: None,
            }
        })
        .collect();
    // ⭐ T-FIX-2016086：契约里 `delay_mix` 缺省 0.0 = 整级不建（`delay_mix = 0`
    // 时渲染链不实例化延迟级），一键装上的延迟会听不见；Reverb 的 `reverb_wet`
    // 缺省 0.25 就是可听的。只在这一键插入构造点把混音覆写为 0.3（与
    // `delay_time_s` / `delay_feedback` 缺省 0.3 同量级），契约缺省本身不动，
    // 已有工程与 MCP 显式参数不受影响。
    if effect == BuiltinEffect::Delay {
        for param in &mut params {
            if param.name == "delay_mix" {
                param.value = 0.3;
            }
        }
    }
    // ⭐ T-FIX-2017160：门设备的**插入种子**。契约缺省与 DSP 缺省已统一到引擎缺省
    // （−80 dB / 20:1 / 1 ms / 20 ms / 100 ms，见 `yeban_dsp::gate::spec`），但那组值同时
    // 服务「设备缺参数回退」与「人声去噪」，插入时改用它会让新插的门比历来更凶
    // （range −80 近乎整级静音）。插入点按 `NoiseGateParams::INSERT_SEED` 播种，
    // 可听行为与 T-FIX-2017160 之前逐值一致。
    if effect == BuiltinEffect::NoiseGate {
        let seed = yeban_dsp::gate::NoiseGateParams::INSERT_SEED;
        for param in &mut params {
            param.value = match param.name.as_str() {
                "gate_threshold_db" => seed.threshold_db,
                "gate_range_db" => seed.range_db,
                "gate_ratio" => seed.ratio,
                "gate_attack_s" => seed.attack_s,
                "gate_hold_s" => seed.hold_s,
                "gate_release_s" => seed.release_s,
                "gate_hysteresis_db" => seed.hysteresis_db,
                "gate_hpf_hz" => seed.hpf_hz,
                "gate_lpf_hz" => seed.lpf_hz,
                "gate_mode" => 0.0,
                // 契约里将来给门加新参数时：不认识的按契约缺省留着，别静默改成 0。
                _ => continue,
            };
        }
    }
    // ⭐ T-FIX-2019995：多段压缩/齿音消除契约缺省与 DSP 缺省统一到透明/旁通
    // （三段比 1:1、range 0 dB）后，插入点按各自 `INSERT_SEED` 播种，
    // 可听行为与统一前的契约缺省逐值一致（与门设备同例）。
    if effect == BuiltinEffect::MultibandComp {
        let seed = yeban_dsp::multiband_comp::MultibandCompParams::INSERT_SEED;
        for param in &mut params {
            param.value = match param.name.as_str() {
                "mb_low_xover_hz" => seed.low_crossover_hz,
                "mb_high_xover_hz" => seed.high_crossover_hz,
                "mb_low_thresh_db" => seed.low_threshold_db,
                "mb_low_ratio" => seed.low_ratio,
                "mb_low_makeup_db" => seed.low_gain_db,
                "mb_mid_thresh_db" => seed.mid_threshold_db,
                "mb_mid_ratio" => seed.mid_ratio,
                "mb_mid_makeup_db" => seed.mid_gain_db,
                "mb_high_thresh_db" => seed.high_threshold_db,
                "mb_high_ratio" => seed.high_ratio,
                "mb_high_makeup_db" => seed.high_gain_db,
                "mb_attack_ms" => seed.attack_ms,
                "mb_release_ms" => seed.release_ms,
                "mb_mix" => seed.mix,
                "mb_solo_band" => f32::from(seed.solo_band),
                "mb_sc_low_only" => {
                    if seed.sidechain_low_only {
                        1.0
                    } else {
                        0.0
                    }
                }
                "mb_sc_band_mask" => f32::from(seed.sidechain_band_mask),
                "mb_sc_band_lo_hz" => seed.sidechain_band_lo_hz,
                "mb_sc_band_hi_hz" => seed.sidechain_band_hi_hz,
                "mb_sc_duck_db" => seed.sidechain_duck_db,
                _ => continue,
            };
        }
    }
    if effect == BuiltinEffect::DeEsser {
        let seed = yeban_dsp::deesser::DeEsserParams::INSERT_SEED;
        for param in &mut params {
            param.value = match param.name.as_str() {
                "deesser_freq_hz" => seed.freq_hz,
                "deesser_q" => seed.q,
                "deesser_threshold_db" => seed.threshold_db,
                "deesser_range_db" => seed.range_db,
                "deesser_ratio" => seed.ratio,
                "deesser_split_band" => {
                    if seed.split_band {
                        1.0
                    } else {
                        0.0
                    }
                }
                "deesser_listen" => {
                    if seed.listen {
                        1.0
                    } else {
                        0.0
                    }
                }
                _ => continue,
            };
        }
    }
    // ⭐ T-FIX-2019759：瞬态/碾碎/噪声三组契约缺省是逐位旁通
    // （attack 0、bits 16、level 0），一键装上听不见，与 Delay 同例只在
    // 插入构造点播可听种子，契约缺省不动。梳状滤波缺省 mix 0.5 本就可听。
    let insert_seed: Option<(&str, f32)> = match effect {
        BuiltinEffect::Transient => Some(("transient_attack", 0.5)),
        BuiltinEffect::Crusher => Some(("crush_bits", 8.0)),
        BuiltinEffect::Noise => Some(("noise_level", 0.1)),
        _ => None,
    };
    if let Some((name, value)) = insert_seed {
        for param in &mut params {
            if param.name == name {
                param.value = value;
            }
        }
    }
    Some(DeviceDefinition {
        id: EntityId::new(),
        name: effect.display_name().to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params,
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    })
}

/// 装一台内置效果器的**完整** `Op`：追加到展示轨设备链的**末尾**。
pub fn device_insert_ops(
    project: &YebanProjectV1,
    effect: BuiltinEffect,
) -> Result<Vec<Op>, &'static str> {
    device_insert_ops_on(device_rack_track(project), effect)
}

/// ⭐ 任务单 `#192`：同 [`device_insert_ops`]，但**主语显式**（选中轨 or 兜底）。
pub fn device_insert_ops_on(
    track: Option<&TrackV3>,
    effect: BuiltinEffect,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(DEVICE_INSERT_NO_TRACK_REASON)?;
    Ok(vec![insert_device_op_on(track, effect)?])
}

/// ⭐ 任务单 `#180`：装一台内置效果器到**主总线**设备链的**末尾**。
pub fn master_device_insert_ops(
    project: &YebanProjectV1,
    effect: BuiltinEffect,
) -> Result<Vec<Op>, &'static str> {
    let track = master_device_track(project).ok_or(MASTER_DEVICE_INSERT_NO_MASTER_REASON)?;
    Ok(vec![insert_device_op_on(track, effect)?])
}

/// 设备插入 Op 的**唯一**构造点（展示轨与主总线共用；`track` 是唯一自变量）。
fn insert_device_op_on(track: &TrackV3, effect: BuiltinEffect) -> Result<Op, &'static str> {
    let device = builtin_effect_device(effect).ok_or(DEVICE_INSERT_NO_CONTRACT_REASON)?;
    Ok(Op::InsertDevice {
        track_id: track.id,
        slot_index: track.devices.len(),
        device,
    })
}

/// 删一台设备的**完整** `Op`：按**设备身份**在展示轨里重新寻址。
pub fn device_remove_ops(
    project: &YebanProjectV1,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    device_remove_ops_on(device_rack_track(project), device_id)
}

/// ⭐ 任务单 `#192`：同 [`device_remove_ops`]，但**主语显式**（选中轨 or 兜底）。
pub fn device_remove_ops_on(
    track: Option<&TrackV3>,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(DEVICE_REMOVE_NO_TRACK_REASON)?;
    Ok(vec![remove_device_op_on(
        track,
        device_id,
        DEVICE_REMOVE_NOT_FOUND_REASON,
    )?])
}

/// ⭐ T-FIX-2005343：**通道条插槽行内移除**——按槽位下标删一台展示轨设备。
pub fn insert_remove_ops_on(
    track: Option<&TrackV3>,
    slot_index: usize,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(INSERT_REMOVE_NO_TRACK_REASON)?;
    let device = track
        .devices
        .get(slot_index)
        .ok_or(INSERT_REMOVE_OUT_OF_RANGE_REASON)?;
    device_remove_ops_on(Some(track), device.id)
}

/// ⭐ 任务单 `#180`：按**设备身份**删一台**主总线**上的设备。
pub fn master_device_remove_ops(
    project: &YebanProjectV1,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    let track = master_device_track(project).ok_or(MASTER_DEVICE_REMOVE_NO_MASTER_REASON)?;
    Ok(vec![remove_device_op_on(
        track,
        device_id,
        MASTER_DEVICE_REMOVE_NOT_FOUND_REASON,
    )?])
}

/// 设备删除 Op 的**唯一**构造点（展示轨与主总线共用；`track` / `not_found_reason`
fn remove_device_op_on(
    track: &TrackV3,
    device_id: EntityId,
    not_found_reason: &'static str,
) -> Result<Op, &'static str> {
    let slot_index = track
        .devices
        .iter()
        .position(|device| device.id == device_id)
        .ok_or(not_found_reason)?;
    let previous_device = track.devices[slot_index].clone();
    Ok(Op::RemoveDevice {
        track_id: track.id,
        slot_index,
        previous_device,
    })
}

/// 重排**展示轨**设备链：把界面报的那台设备朝 `direction` 挪一格。
pub fn device_move_ops_on(
    track: Option<&TrackV3>,
    device_id: EntityId,
    direction: i32,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(DEVICE_MOVE_NO_TRACK_REASON)?;
    Ok(vec![move_device_op_on(
        track,
        device_id,
        direction,
        DEVICE_MOVE_NOT_FOUND_REASON,
    )?])
}

/// 重排**主总线**设备链：与 [`device_move_ops_on`] 同一实现体，唯一自变量是轨。
pub fn master_device_move_ops(
    project: &YebanProjectV1,
    device_id: EntityId,
    direction: i32,
) -> Result<Vec<Op>, &'static str> {
    let track = master_device_track(project).ok_or(MASTER_DEVICE_MOVE_NO_MASTER_REASON)?;
    Ok(vec![move_device_op_on(
        track,
        device_id,
        direction,
        MASTER_DEVICE_MOVE_NOT_FOUND_REASON,
    )?])
}

/// 设备移动 Op 的**唯一**构造点（展示轨与主总线共用；`track` / `not_found_reason` 是自变量）。
fn move_device_op_on(
    track: &TrackV3,
    device_id: EntityId,
    direction: i32,
    not_found_reason: &'static str,
) -> Result<Op, &'static str> {
    if direction != -1 && direction != 1 {
        return Err("设备移动方向只能是 -1 或 +1");
    }
    let from_slot = track
        .devices
        .iter()
        .position(|device| device.id == device_id)
        .ok_or(not_found_reason)?;
    let to_slot = from_slot as i32 + direction;
    if to_slot < 0 || to_slot as usize >= track.devices.len() {
        return Err(DEVICE_MOVE_AT_EDGE_REASON);
    }
    Ok(Op::MoveDevice {
        track_id: track.id,
        from_slot,
        to_slot: to_slot as usize,
    })
}

/// 切换**展示轨**某台设备旁通的 `Op`（旁通手势的唯一入口）。
pub fn device_bypass_ops(
    project: &YebanProjectV1,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    device_bypass_ops_on(device_rack_track(project), device_id)
}

/// ⭐ 任务单 `#192`：同 [`device_bypass_ops`]，但**主语显式**（选中轨 or 兜底）。
pub fn device_bypass_ops_on(
    track: Option<&TrackV3>,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(DEVICE_BYPASS_NO_TRACK_REASON)?;
    Ok(vec![bypass_op_on(
        track,
        device_id,
        DEVICE_BYPASS_NO_DEVICE_REASON,
    )?])
}

/// ⭐ T-FIX-2005323：设备链「全部旁通」没有可选设备（空链）时的可见拒绝原因。
pub const DEVICE_BYPASS_ALL_NO_DEVICES_REASON: &str = "这条设备链里没有设备，无法全部旁通";

/// ⭐ T-FIX-2005323：设备链已经全部旁通 ⇒ 再点一次是 Δ0，响亮拒绝而不是空批。
pub const DEVICE_BYPASS_ALL_ALREADY_REASON: &str = "这条设备链已经全部旁通，没有可改的设备";

/// ⭐ T-FIX-2005323：把一条设备链上的所有**生效中**设备旁通掉，装进**一条**
pub fn device_bypass_all_ops_on(
    project: &YebanProjectV1,
    track_id: EntityId,
) -> Result<Op, &'static str> {
    let track = project
        .tracks
        .get(&track_id)
        .ok_or(DEVICE_BYPASS_NO_TRACK_REASON)?;
    if track.devices.is_empty() {
        return Err(DEVICE_BYPASS_ALL_NO_DEVICES_REASON);
    }
    let ops: Vec<Op> = track
        .devices
        .iter()
        .filter(|device| !device.bypassed)
        .map(|device| Op::SetDeviceBypassed {
            track_id: track.id,
            device_id: device.id,
            old_bypassed: false,
            new_bypassed: true,
        })
        .collect();
    if ops.is_empty() {
        return Err(DEVICE_BYPASS_ALL_ALREADY_REASON);
    }
    Ok(Op::Batch {
        ops,
        description: "bypass all devices".to_owned(),
    })
}

/// 与 [`device_bypass_all_ops_on`] 同一条实现，主语用**显示轨**（选中轨 or 兜底）。
pub fn device_bypass_all_ops(
    project: &YebanProjectV1,
    selected: Option<&str>,
) -> Result<Op, &'static str> {
    let track = display_track(project, selected).ok_or(DEVICE_BYPASS_NO_TRACK_REASON)?;
    device_bypass_all_ops_on(project, track.id)
}

/// ⭐ 任务单 `#181`：切换**主总线**某台设备旁通的 `Op`。
pub fn master_device_bypass_ops(
    project: &YebanProjectV1,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    let track = master_device_track(project).ok_or(MASTER_DEVICE_BYPASS_NO_MASTER_REASON)?;
    Ok(vec![bypass_op_on(
        track,
        device_id,
        MASTER_DEVICE_BYPASS_NO_DEVICE_REASON,
    )?])
}

/// 旁通 Op 的**唯一**构造点（展示轨与主总线共用；`track` / `device_id` /
fn bypass_op_on(
    track: &TrackV3,
    device_id: EntityId,
    not_found_reason: &'static str,
) -> Result<Op, &'static str> {
    let device = track
        .devices
        .iter()
        .find(|device| device.id == device_id)
        .ok_or(not_found_reason)?;
    Ok(Op::SetDeviceBypassed {
        track_id: track.id,
        device_id: device.id,
        old_bypassed: device.bypassed,
        new_bypassed: !device.bypassed,
    })
}

/// 新建空 MIDI 片段的显示名：`"Clip {现有 clip_pool 条目数 + 1}"`。
#[must_use]
pub fn new_clip_name(project: &YebanProjectV1) -> String {
    format!("Clip {}", project.clip_pool.len() + 1)
}

/// 建一个**空的 MIDI 片段**并把它摆到展示轨的 tick 0：一次提交里两条 `Op`。
pub fn clip_create_ops(project: &YebanProjectV1) -> Result<Vec<Op>, &'static str> {
    clip_create_ops_on(project, device_rack_track(project))
}

/// ⭐ 任务单 `#192`：同 [`clip_create_ops`]，但**主语显式**（选中轨 or 兜底）。
pub fn clip_create_ops_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(CLIP_CREATE_NO_TRACK_REASON)?;
    let bar_ticks = bar_length_ticks(project.time_signature)
        .map_err(|_| CLIP_CREATE_BAD_TIME_SIGNATURE_REASON)?;
    let duration_ticks = bar_ticks
        .checked_mul(CLIP_CREATE_BARS)
        .ok_or(CLIP_CREATE_BAD_TIME_SIGNATURE_REASON)?;
    let clip_id = EntityId::new();
    let clip = ClipPoolEntry {
        id: clip_id,
        name: new_clip_name(project),
        content: ClipContent::Midi {
            notes: BTreeMap::new(),
        },
    };
    let placement = ClipPlacement {
        id: EntityId::new(),
        clip_id,
        start_tick: 0,
        duration_ticks,
        loop_config: LoopConfig::default(),
        muted: false,
        solo: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    Ok(vec![
        Op::AddClip { clip },
        Op::AddClipPlacement {
            track_id: track.id,
            placement,
        },
    ])
}

/// 鼓机生成轨的显示名：风格 + 角色（与片段名约定一致：MainA 不加角色后缀）。
#[must_use]
pub fn drum_gen_track_name(
    preset: &yeban_theory::DrumStylePreset,
    role: yeban_theory::DrumLoopRole,
) -> String {
    if role == yeban_theory::DrumLoopRole::MainA {
        format!("{} Drums", preset.name)
    } else {
        format!("{} {} Drums", preset.name, preset.drum_loop(role).name)
    }
}

/// 换风格时保留角色选择：当前序号在乐句范围内则保留，否则回 MainA。
#[must_use]
pub fn drum_gen_preserved_loop_index(current: i32) -> i32 {
    if (0..yeban_theory::DrumLoopRole::ALL.len() as i32).contains(&current) {
        current
    } else {
        yeban_theory::DrumLoopRole::MainA as i32
    }
}

/// 生成片段的显示名：风格 + 五个关键参数，便于在片段池/时间线上回溯。
fn drum_gen_clip_name(
    preset: &yeban_theory::DrumStylePreset,
    params: &yeban_theory::DrumGenParams,
) -> String {
    let swing = params.swing_permille.unwrap_or(preset.swing_permille);
    format!(
        "{} · C{} I{} S{}‰ · {}小节 · seed {}",
        preset.name, params.complexity, params.intensity, swing, params.bars, params.seed
    )
}

/// 从生成批次里取新片段的显示名与音符数（成功回执用；不给界面猜）。
#[must_use]
pub fn drum_gen_clip_summary(ops: &[Op]) -> Option<(String, usize)> {
    ops.iter().find_map(|op| match op {
        Op::AddClip { clip } => Some((
            clip.name.clone(),
            clip.content.notes().map_or(0, |n| n.len()),
        )),
        _ => None,
    })
}

/// 鼓机生成成功回执的**唯一**格式化处。
#[must_use]
pub fn drum_gen_receipt_text(
    preset: &yeban_theory::DrumStylePreset,
    role: yeban_theory::DrumLoopRole,
    summary: Option<&(String, usize)>,
    bars: u32,
    target_name: &str,
) -> String {
    let loop_name = preset.drum_loop(role).name_zh.as_str();
    let mut text = match summary {
        Some((clip_name, notes)) => format!(
            "[鼓机] 已生成「{clip_name}」 · 风格「{}」 · 乐句「{loop_name}」（{}） · {bars} 小节 · {notes} 个音符",
            preset.name_zh,
            role.as_str(),
        ),
        None => format!(
            "[鼓机] 已生成「{target_name}」 · 风格「{}」 · 乐句「{loop_name}」（{}） · {bars} 小节",
            preset.name_zh,
            role.as_str(),
        ),
    };
    text.shrink_to_fit();
    text
}

/// 鼓机生成的 `Op` 批次构造（与 MCP 工具 `yeban_generate_drum_pattern` 同一
pub fn drum_gen_ops(
    project: &YebanProjectV1,
    preset: &yeban_theory::DrumStylePreset,
    params: &yeban_theory::DrumGenParams,
    target: Option<&TrackV3>,
) -> Result<Vec<Op>, String> {
    drum_gen_ops_for_role(
        project,
        preset,
        params,
        target,
        yeban_theory::DrumLoopRole::MainA,
    )
}

/// 将指定乐句生成成与默认鼓机路径相同的工程操作。
pub fn drum_gen_ops_for_role(
    project: &YebanProjectV1,
    preset: &yeban_theory::DrumStylePreset,
    params: &yeban_theory::DrumGenParams,
    target: Option<&TrackV3>,
    role: yeban_theory::DrumLoopRole,
) -> Result<Vec<Op>, String> {
    let uncovered = yeban_theory::uncovered_pattern_keys(preset);
    if !uncovered.is_empty() {
        let lanes: Vec<String> = uncovered
            .iter()
            .map(|(role, key)| format!("{role}(key {key})"))
            .collect();
        return Err(format!(
            "风格 `{}` 的这些鼓道有击点但绑不到音色（生成会无声）: {}",
            preset.id,
            lanes.join(", ")
        ));
    }
    let lane_violations = yeban_theory::lane_chain_generation_violations(preset);
    if !lane_violations.is_empty() {
        return Err(format!(
            "风格 `{}` 的逐件链不可生成: {}",
            preset.id,
            lane_violations.join("; ")
        ));
    }
    let levels = yeban_theory::factory_drum_levels(preset);
    let mut ops: Vec<Op> = Vec::new();
    let (track_id, has_instrument) = match target {
        Some(track) => {
            if track.id == project.master_bus_track_id {
                return Err(crate::tr!("不能往主总线轨上生成鼓型片段"));
            }
            if track.kind != TrackKind::Midi {
                return Err(crate::tr!("目标轨不是 MIDI 轨，不能放鼓型片段"));
            }
            (
                track.id,
                track.sampler.is_some() || !track.devices.is_empty(),
            )
        }
        None => {
            let master = project
                .tracks
                .get(&project.master_bus_track_id)
                .filter(|track| track.kind == TrackKind::Master)
                .ok_or_else(|| TRACK_CREATE_NO_MASTER_REASON.to_owned())?;
            let track_id = EntityId::new();
            ops.push(Op::AddTrack {
                track: TrackV3 {
                    id: track_id,
                    name: drum_gen_track_name(preset, role),
                    kind: TrackKind::Midi,
                    volume_db: levels.track_volume_db,
                    ..TrackV3::default()
                },
                index: None,
            });
            ops.push(Op::AddRoutingNode { node: track_id });
            if !project.routing_graph.nodes.contains(&master.id) {
                ops.push(Op::AddRoutingNode { node: master.id });
            }
            let drum_destination = match &preset.bus {
                Some(bus) => {
                    let bus_id = EntityId::new();
                    ops.push(Op::AddTrack {
                        track: TrackV3 {
                            id: bus_id,
                            name: format!("{} Drum Bus", preset.name),
                            kind: TrackKind::AuxReturn,
                            volume_db: levels.bus_volume_db,
                            ..TrackV3::default()
                        },
                        index: None,
                    });
                    ops.push(Op::AddRoutingNode { node: bus_id });
                    let use_aux_room = bus.room.is_some()
                        && preset
                            .lane_chains
                            .iter()
                            .any(|lc| lc.room_send.is_some_and(|v| v > 0.0));
                    for (slot_index, spec) in
                        yeban_theory::drum_bus_device_specs_for_preset(bus, use_aux_room)
                            .into_iter()
                            .enumerate()
                    {
                        ops.push(Op::InsertDevice {
                            track_id: bus_id,
                            slot_index,
                            device: DeviceDefinition {
                                id: EntityId::new(),
                                name: spec.name.to_owned(),
                                kind: DeviceKind::InternalEffect,
                                bypassed: false,
                                params: spec
                                    .params
                                    .into_iter()
                                    .map(|(name, value)| ParameterValue {
                                        name,
                                        value,
                                        unit: None,
                                        param_id: None,
                                    })
                                    .collect(),
                                latency_samples: 0,
                                plugin: None,
                                ir_asset: None,
                            },
                        });
                    }
                    ops.push(Op::ConnectRouting {
                        edge: RoutingEdge {
                            id: EntityId::new(),
                            source_node: bus_id,
                            destination_node: master.id,
                            kind: RoutingKind::BusToMaster,
                            gain_db: None,
                            source_lane: None,
                            dest_lane: None,
                        },
                    });
                    if use_aux_room && let Some(room) = &bus.room {
                        let room_id = EntityId::new();
                        ops.push(Op::AddTrack {
                            track: TrackV3 {
                                id: room_id,
                                name: format!("{} Drum Room", preset.name),
                                kind: TrackKind::AuxReturn,
                                volume_db: 0.0,
                                ..TrackV3::default()
                            },
                            index: None,
                        });
                        ops.push(Op::AddRoutingNode { node: room_id });
                        let room_spec = yeban_theory::drum_room_return_device_spec(room);
                        ops.push(Op::InsertDevice {
                            track_id: room_id,
                            slot_index: 0,
                            device: DeviceDefinition {
                                id: EntityId::new(),
                                name: room_spec.name.to_owned(),
                                kind: DeviceKind::InternalEffect,
                                bypassed: false,
                                params: room_spec
                                    .params
                                    .into_iter()
                                    .map(|(name, value)| ParameterValue {
                                        name,
                                        value,
                                        unit: None,
                                        param_id: None,
                                    })
                                    .collect(),
                                latency_samples: 0,
                                plugin: None,
                                ir_asset: None,
                            },
                        });
                        ops.push(Op::ConnectRouting {
                            edge: RoutingEdge {
                                id: EntityId::new(),
                                source_node: room_id,
                                destination_node: bus_id,
                                kind: RoutingKind::TrackToBus,
                                gain_db: None,
                                source_lane: None,
                                dest_lane: None,
                            },
                        });
                        for lc in &preset.lane_chains {
                            if let Some(send) = lc.room_send
                                && send > 0.0
                                && let Some(&first_key) = lc.keys.first()
                            {
                                let send_db = 20.0 * send.log10();
                                ops.push(Op::ConnectRouting {
                                    edge: RoutingEdge {
                                        id: EntityId::new(),
                                        source_node: track_id,
                                        destination_node: room_id,
                                        kind: RoutingKind::SendToAux,
                                        gain_db: Some(send_db),
                                        source_lane: Some(first_key),
                                        dest_lane: None,
                                    },
                                });
                            }
                        }
                    }
                    bus_id
                }
                None => master.id,
            };
            ops.push(Op::ConnectRouting {
                edge: RoutingEdge {
                    id: EntityId::new(),
                    source_node: track_id,
                    destination_node: drum_destination,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            });
            (track_id, false)
        }
    };

    let mut kit_added_device = false;
    let mut device_param_names: Vec<Vec<String>> = target.map_or_else(Vec::new, |track| {
        track
            .devices
            .iter()
            .map(|device| {
                device
                    .params
                    .iter()
                    .map(|param| param.name.clone())
                    .collect()
            })
            .collect()
    });
    let replacing_default_synth = target
        .and_then(yeban_model::builtin_instrument::default_synth_slot)
        .is_some();
    if !has_instrument || replacing_default_synth {
        if replacing_default_synth {
            let track = target.expect("既有轨才有默认合成器可替");
            let slot =
                yeban_model::builtin_instrument::default_synth_slot(track).expect("默认合成器槽位");
            ops.push(Op::RemoveDevice {
                track_id,
                slot_index: slot,
                previous_device: track.devices[slot].clone(),
            });
        }
        match yeban_theory::kit_setup(preset) {
            yeban_theory::DrumKitSetup::AcousticSfz { sfz_path } => {
                ops.push(Op::SetTrackSampler {
                    track_id,
                    old_sampler: None,
                    new_sampler: Some(SamplerBinding {
                        path: sfz_path.to_owned(),
                        note_octave_override: None,
                    }),
                });
                if replacing_default_synth {
                    device_param_names.remove(0);
                }
            }
            yeban_theory::DrumKitSetup::SynthDevice {
                device_name,
                params: device_params,
            } => {
                kit_added_device = true;
                ops.push(Op::InsertDevice {
                    track_id,
                    slot_index: 0,
                    device: DeviceDefinition {
                        id: EntityId::new(),
                        name: device_name.to_owned(),
                        kind: DeviceKind::InternalInstrument,
                        bypassed: false,
                        params: device_params
                            .iter()
                            .map(|(name, value)| ParameterValue {
                                name: name.clone(),
                                value: *value,
                                unit: None,
                                param_id: None,
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                        ir_asset: None,
                    },
                });
                let kit_param_names: Vec<String> =
                    device_params.iter().map(|(name, _)| name.clone()).collect();
                if replacing_default_synth {
                    device_param_names[0] = kit_param_names;
                } else {
                    device_param_names.push(kit_param_names);
                }
            }
            yeban_theory::DrumKitSetup::Hybrid {
                sfz_path,
                device_name,
                params: device_params,
            } => {
                ops.push(Op::SetTrackSampler {
                    track_id,
                    old_sampler: None,
                    new_sampler: Some(SamplerBinding {
                        path: sfz_path.to_owned(),
                        note_octave_override: None,
                    }),
                });
                kit_added_device = true;
                ops.push(Op::InsertDevice {
                    track_id,
                    slot_index: 0,
                    device: DeviceDefinition {
                        id: EntityId::new(),
                        name: device_name.to_owned(),
                        kind: DeviceKind::InternalInstrument,
                        bypassed: false,
                        params: device_params
                            .iter()
                            .map(|(name, value)| ParameterValue {
                                name: name.clone(),
                                value: *value,
                                unit: None,
                                param_id: None,
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                        ir_asset: None,
                    },
                });
                let kit_param_names: Vec<String> =
                    device_params.iter().map(|(name, _)| name.clone()).collect();
                if replacing_default_synth {
                    device_param_names[0] = kit_param_names;
                } else {
                    device_param_names.push(kit_param_names);
                }
            }
        }
    }

    if let Some(fx) = &preset.fx {
        let present = target.map_or_else(yeban_theory::DrumFxFamilies::default, |track| {
            drum_fx_families_present(&track.devices)
        });
        let mut slot_index = target.map_or(0, |track| track.devices.len());
        if replacing_default_synth {
            slot_index -= 1;
        }
        if kit_added_device {
            slot_index += 1;
        }
        for device in drum_fx_devices(fx, present) {
            device_param_names.push(
                device
                    .params
                    .iter()
                    .map(|param| param.name.clone())
                    .collect(),
            );
            ops.push(Op::InsertDevice {
                track_id,
                slot_index,
                device,
            });
            slot_index += 1;
        }
    }

    if !preset.lane_chains.is_empty() {
        let existing_chains = target.map_or_else(Vec::new, |track| track.lane_chains.clone());
        if existing_chains.is_empty() {
            let lane_chains: Vec<yeban_model::LaneChainDef> = preset
                .lane_chains
                .iter()
                .map(|chain| yeban_model::LaneChainDef {
                    keys: chain.keys.clone(),
                    name: chain.name.clone(),
                    devices: drum_lane_devices(chain),
                    pan: chain.pan,
                    gain_db: chain.gain_db,
                    mute: false,
                    solo: false,
                })
                .collect();
            ops.push(Op::SetTrackLaneChains {
                track_id,
                old_lane_chains: existing_chains,
                new_lane_chains: lane_chains,
            });
            let mut existing_sidechains: std::collections::BTreeSet<(u8, u8)> = project
                .routing_graph
                .edges
                .values()
                .filter_map(|edge| {
                    (edge.kind == RoutingKind::Sidechain
                        && edge.source_node == track_id
                        && edge.destination_node == track_id)
                        .then(|| edge.source_lane.zip(edge.dest_lane))
                        .flatten()
                })
                .collect();
            for chain in preset.lane_chains.iter() {
                let sidechain = some_or_continue!(&chain.sidechain);
                let (Some(&source_key), Some(&dest_key)) =
                    (sidechain.key_keys.first(), chain.keys.first())
                else {
                    continue;
                };
                if !existing_sidechains.insert((source_key, dest_key)) {
                    continue;
                }
                ops.push(Op::ConnectRouting {
                    edge: RoutingEdge {
                        id: EntityId::new(),
                        source_node: track_id,
                        destination_node: track_id,
                        kind: RoutingKind::Sidechain,
                        gain_db: None,
                        source_lane: Some(source_key),
                        dest_lane: Some(dest_key),
                    },
                });
            }
        }
    }

    for segment in &preset.automation {
        let landing = some_or_return!(
            segment.landing(&device_param_names),
            Err(format!(
                "风格 `{}` 的自动化目标 `{}` 在生成后的鼓轨上找不到落点（目标参数不在轨上器件中）",
                preset.id,
                segment.target.describe()
            ))
        );
        let auto_target = match landing {
            yeban_theory::DrumAutomationLanding::TrackVolume => {
                AutomationTarget::TrackVolume { track_id }
            }
            yeban_theory::DrumAutomationLanding::TrackPan => {
                AutomationTarget::TrackPan { track_id }
            }
            yeban_theory::DrumAutomationLanding::DeviceParam {
                slot_index,
                param_index,
            } => AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            },
        };
        if target.is_some_and(|track| track.automation_lanes.contains_key(&auto_target)) {
            continue;
        }
        let curve = drum_automation_curve(segment.curve);
        let points: BTreeMap<EntityId, AutomationPoint> = segment
            .points
            .iter()
            .map(|point| {
                let id = EntityId::new();
                (
                    id,
                    AutomationPoint {
                        id,
                        tick: point.tick,
                        value: point.value,
                        curve,
                    },
                )
            })
            .collect();
        ops.push(Op::SetAutomationLane {
            target: auto_target,
            old_lane: None,
            new_lane: AutomationLane {
                target: auto_target,
                points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
                bound_device_id: None,
            },
        });
    }

    let generated = yeban_theory::generate_drum_pattern_for_role(preset, params, role)
        .map_err(|error| crate::trf!("鼓型生成失败: {}", error))?;
    if generated.is_empty() {
        return Err(format!(
            "风格 `{}` 的 {} 在当前参数下生成不出任何鼓点",
            preset.id,
            role.as_str()
        ));
    }
    let mut notes = BTreeMap::new();
    for note in &generated {
        let id = EntityId::new();
        let midi = MidiNote {
            velocity: note.velocity,
            pitch_bend_curve: if note.pitch_semitones == 0 {
                Vec::new()
            } else {
                vec![(0, i16::from(note.pitch_semitones) * 100)]
            },
            ..MidiNote::new(id, note.tick, note.gm_key, note.duration_ticks)
        };
        notes.insert(id, midi);
    }
    let clip_id = EntityId::new();
    let mut clip_name = drum_gen_clip_name(preset, params);
    if role != yeban_theory::DrumLoopRole::MainA {
        clip_name.push_str(" · ");
        clip_name.push_str(&preset.drum_loop(role).name);
    }
    ops.push(Op::AddClip {
        clip: ClipPoolEntry {
            id: clip_id,
            name: clip_name,
            content: ClipContent::Midi { notes },
        },
    });
    ops.push(Op::AddClipPlacement {
        track_id,
        placement: ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks: u64::from(params.bars) * yeban_theory::TICKS_PER_BAR,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    });
    Ok(ops)
}

/// 鼓机预听草稿的身份（`T-FIX-1434` 返工版 + Batch 15 #27 支持复用选中 MIDI 轨）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrumPreviewDraft {
    /// 本对话框这一轮新建的轨（鼓轨在前，可选的鼓总线轨在后）；复用既有轨时为空。
    pub track_ids: Vec<EntityId>,
    /// 本对话框这一轮复用的既有 MIDI 轨（未新建轨时为 `Some`，清理时只移草稿片段不删轨）。
    pub target_track_id: Option<EntityId>,
    /// 本对话框这一轮放进片段池的片段。
    pub clip_id: EntityId,
}

/// 从一次生成批次里抄出草稿身份，只认 `AddTrack` / `AddClip` / `AddClipPlacement`。
#[must_use]
pub fn drum_gen_draft_from_ops(ops: &[Op]) -> Option<DrumPreviewDraft> {
    let mut track_ids: Vec<EntityId> = Vec::new();
    let mut clip_id: Option<EntityId> = None;
    let mut placed_track_id: Option<EntityId> = None;
    for op in ops {
        match op {
            Op::AddTrack { track, .. } => track_ids.push(track.id),
            Op::AddClip { clip } => clip_id = Some(clip.id),
            Op::AddClipPlacement {
                track_id,
                placement,
            } if Some(placement.clip_id) == clip_id => {
                placed_track_id = Some(*track_id);
            }
            _ => {}
        }
    }
    let (Some(clip_id), Some(placed_track_id)) = (clip_id, placed_track_id) else {
        return None;
    };
    if track_ids.is_empty() {
        return Some(DrumPreviewDraft {
            track_ids,
            target_track_id: Some(placed_track_id),
            clip_id,
        });
    }
    if !track_ids.contains(&placed_track_id) {
        return None;
    }
    Some(DrumPreviewDraft {
        track_ids,
        target_track_id: None,
        clip_id,
    })
}

/// 构造"移除上一条预听草稿"的可逆 `Op` 批次（`T-FIX-1434` 返工版 + Batch 15 #27）。
pub fn drum_gen_draft_cleanup_ops(
    project: &YebanProjectV1,
    draft: &DrumPreviewDraft,
) -> Result<Vec<Op>, String> {
    let previous_clip = some_or_return!(
        project.clip_pool.get(&draft.clip_id).cloned(),
        Err(
            "预听草稿的片段已不在工程里（可能被撤销或删除）；请关闭并重新打开鼓机对话框再试"
                .to_owned(),
        )
    );
    let mut ops = Vec::new();
    let mut draft_tracks: Vec<TrackV3> = Vec::new();
    let missing_track_err = || {
        "预听草稿的轨已不在工程里（可能被撤销或删除）；请关闭并重新打开鼓机对话框再试".to_owned()
    };
    if draft.track_ids.is_empty()
        && let Some(target_tid) = draft.target_track_id
    {
        let track = some_or_return!(project.tracks.get(&target_tid), Err(missing_track_err()));
        for (placement_id, placement) in &track.clips {
            if placement.clip_id == draft.clip_id {
                ops.push(Op::RemoveClipPlacement {
                    track_id: target_tid,
                    placement_id: *placement_id,
                    previous_placement: *placement,
                    previous_cue: project.placement_cues.get(placement_id).cloned(),
                });
            }
        }
    }
    for track_id in &draft.track_ids {
        let track = some_or_return!(project.tracks.get(track_id), Err(missing_track_err()));
        for (placement_id, placement) in &track.clips {
            if placement.clip_id != draft.clip_id {
                return Err(format!(
                    "预听草稿轨「{}」上出现了不是本对话框生成的片段；未替换（工程没有变化）",
                    track.name
                ));
            }
            ops.push(Op::RemoveClipPlacement {
                track_id: *track_id,
                placement_id: *placement_id,
                previous_placement: *placement,
                previous_cue: project.placement_cues.get(placement_id).cloned(),
            });
        }
        let mut previous_track = track.clone();
        previous_track.clips.clear();
        draft_tracks.push(previous_track);
    }
    let mut draft_id_set: BTreeSet<EntityId> = draft.track_ids.iter().copied().collect();
    if let Some(target_tid) = draft.target_track_id {
        draft_id_set.insert(target_tid);
    }
    for track in project.tracks.values() {
        if draft_id_set.contains(&track.id) {
            continue;
        }
        if track
            .clips
            .values()
            .any(|placement| placement.clip_id == draft.clip_id)
        {
            return Err(format!(
                "预听草稿的片段被摆到了用户轨「{}」上；未替换（工程没有变化）",
                track.name
            ));
        }
    }
    ops.push(Op::RemoveClip {
        clip_id: draft.clip_id,
        previous_clip,
    });
    if draft_tracks.is_empty() {
        return Ok(ops);
    }
    let own_track_id_set: BTreeSet<EntityId> = draft.track_ids.iter().copied().collect();
    for edge in project.routing_graph.edges.values() {
        if own_track_id_set.contains(&edge.source_node)
            || own_track_id_set.contains(&edge.destination_node)
        {
            ops.push(Op::DisconnectRouting {
                edge_id: edge.id,
                previous_edge: *edge,
            });
        }
    }
    let routing_nodes: BTreeSet<EntityId> = project.routing_graph.nodes.iter().copied().collect();
    for track in &draft_tracks {
        if routing_nodes.contains(&track.id) {
            ops.push(Op::RemoveRoutingNode { node: track.id });
        }
    }
    let display_ids = project.display_track_ids();
    let mut indexed: Vec<(usize, &TrackV3)> = draft_tracks
        .iter()
        .map(|track| {
            (
                display_ids
                    .iter()
                    .position(|id| *id == track.id)
                    .unwrap_or(usize::MAX),
                track,
            )
        })
        .collect();
    indexed.sort_by_key(|(index, _)| std::cmp::Reverse(*index));
    // ISS-MYA7PGBE-165754：草稿轨的 incident 边已在同批先行断开，
    // 存活轨上指向这些边的 SendGain 泳道按原工程快照进各 RemoveTrack
    // 载荷级联删除；同一泳道只归第一条命中的草稿轨，避免重复删除。
    let mut claimed_lane_targets: BTreeSet<yeban_model::AutomationTarget> = BTreeSet::new();
    for (index, track) in indexed {
        let previous_send_gain_lanes: Vec<_> = project
            .send_gain_lanes_orphaned_by_track_removal(&track.id)
            .into_iter()
            .filter(|lane| {
                let yeban_model::AutomationTarget::SendGain {
                    track_id: lane_track,
                    ..
                } = lane.target
                else {
                    return false;
                };
                !draft_id_set.contains(&lane_track) && claimed_lane_targets.insert(lane.target)
            })
            .collect();
        ops.push(Op::RemoveTrack {
            track_id: track.id,
            previous_track: track.clone(),
            previous_index: (index != usize::MAX).then_some(index),
            previous_routing_node: false,
            previous_routing_edges: Vec::new(),
            previous_child_track_ids: project
                .child_track_ids(&track.id)
                .into_iter()
                .filter(|child_id| !draft_id_set.contains(child_id))
                .collect(),
            previous_cues: project.placement_cues_on_track(&track.id),
            previous_send_gain_lanes,
        });
    }
    Ok(ops)
}

/// 扫一遍轨上已有器件，按**参数名**判哪些效果族已经在场：非旁通的
fn drum_fx_families_present(devices: &[DeviceDefinition]) -> yeban_theory::DrumFxFamilies {
    use yeban_dsp::device_param::{
        CrusherField, DelayField, NoiseField, ReverbField, StripField, TapeField, TransientField,
    };
    let mut present = yeban_theory::DrumFxFamilies::default();
    for device in devices {
        if device.bypassed || device.kind != DeviceKind::InternalEffect {
            continue;
        }
        for param in &device.params {
            present.strip |= StripField::from_name(&param.name).is_some();
            present.tape |= TapeField::from_name(&param.name).is_some();
            present.reverb |= ReverbField::from_name(&param.name).is_some();
            present.delay |= DelayField::from_name(&param.name).is_some();
            present.transient |= TransientField::from_name(&param.name).is_some();
            present.crusher |= CrusherField::from_name(&param.name).is_some();
            present.noise |= NoiseField::from_name(&param.name).is_some();
        }
    }
    present
}

/// 把一份器件配方落成本路径的器件（身份随机分配）。整轨 `fx` 与逐件链
fn drum_spec_device(spec: yeban_theory::DrumFxDeviceSpec) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: spec.name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: spec
            .params
            .into_iter()
            .map(|(name, value)| ParameterValue {
                name,
                value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

/// 预置自动化曲线（theory 侧镜像枚举）→ 模型 `CurveType`；生成路径
fn drum_automation_curve(curve: yeban_theory::DrumAutomationCurve) -> yeban_model::CurveType {
    match curve {
        yeban_theory::DrumAutomationCurve::Linear => yeban_model::CurveType::Linear,
        yeban_theory::DrumAutomationCurve::Exponential => yeban_model::CurveType::Exponential,
        yeban_theory::DrumAutomationCurve::Logarithmic => yeban_model::CurveType::Logarithmic,
        yeban_theory::DrumAutomationCurve::SCurve => yeban_model::CurveType::SCurve,
    }
}

/// 把预置 `fx` 段的器件配方（[`yeban_theory::drum_fx_device_specs`]，
fn drum_fx_devices(
    fx: &yeban_theory::DrumFxPreset,
    present: yeban_theory::DrumFxFamilies,
) -> Vec<DeviceDefinition> {
    yeban_theory::drum_fx_device_specs(fx, present)
        .into_iter()
        .map(drum_spec_device)
        .collect()
}

/// 把一条逐件链预置的器件配方（[`yeban_theory::drum_lane_device_specs`]，
fn drum_lane_devices(chain: &yeban_theory::DrumLaneChainPreset) -> Vec<DeviceDefinition> {
    yeban_theory::drum_lane_device_specs(chain)
        .into_iter()
        .map(drum_spec_device)
        .collect()
}

/// 解析摆放音频片段的目标轨：显式选中了某轨时尊重用户选择（非 `Audio` 轨由上游拒绝，
#[must_use]
pub fn target_audio_track<'a>(
    project: &'a YebanProjectV1,
    selected_track_id: Option<&str>,
) -> Option<&'a TrackV3> {
    if let Some(id_str) = selected_track_id.filter(|s| !s.is_empty())
        && let Ok(id) = id_str.parse::<EntityId>()
        && let Some(track) = project.tracks.get(&id)
        && track.id != project.master_bus_track_id
    {
        return Some(track);
    }
    project
        .tracks
        .values()
        .find(|t| t.kind == TrackKind::Audio)
        .or_else(|| device_rack_track(project))
}

/// 素材池里要摆放的那一条音频片段。
fn audio_pool_clip_for_placement<'a>(
    project: &'a YebanProjectV1,
    clip_id: Option<&str>,
) -> Result<(EntityId, &'a ClipPoolEntry), &'static str> {
    let id_text = some_or_return!(
        clip_id,
        project
            .clip_pool
            .iter()
            .rev()
            .find(|(_, entry)| matches!(entry.content, ClipContent::Audio { .. }))
            .map(|(id, entry)| (*id, entry))
            .ok_or("素材池中尚无音频片段，请先导入音频文件")
    );
    let id = id_text
        .parse::<EntityId>()
        .map_err(|_| "素材池条目身份无效，请重新打开素材池")?;
    let entry = project
        .clip_pool
        .get(&id)
        .ok_or("素材池里没有这条片段，请刷新后重试")?;
    if !matches!(entry.content, ClipContent::Audio { .. }) {
        return Err("仅音频片段可以摆放到音频轨");
    }
    Ok((id, entry))
}

/// 构造一条音频摆放 `Op`（目标轨按身份／名字给出，⛔ 不再借用临时 `TrackV3`）。
fn audio_clip_placement_op(
    project: &YebanProjectV1,
    clip_id: Option<&str>,
    track_id: EntityId,
    track_name: &str,
    start_tick: u64,
    duration_ticks: Option<u64>,
) -> Result<(Op, String, String), String> {
    let (clip_id, clip_entry) = audio_pool_clip_for_placement(project, clip_id)?;
    if let Some(track) = project.tracks.get(&track_id)
        && track
            .clips
            .values()
            .any(|p| p.clip_id == clip_id && p.start_tick == start_tick)
    {
        return Err(crate::tr!(
            "该素材已在该轨的这个起点摆放，未重复叠加；请移动播放头或换起点"
        ));
    }
    let duration_ticks = duration_ticks.filter(|&d| d > 0).unwrap_or_else(|| {
        bar_length_ticks(project.time_signature)
            .unwrap_or(yeban_model::ids::PPQ * 4)
            .saturating_mul(CLIP_CREATE_BARS)
            .max(1)
    });
    let placement = ClipPlacement {
        id: EntityId::new(),
        clip_id,
        start_tick,
        duration_ticks,
        loop_config: LoopConfig::default(),
        muted: false,
        solo: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    Ok((
        Op::AddClipPlacement {
            track_id,
            placement,
        },
        clip_entry.name.clone(),
        track_name.to_owned(),
    ))
}

/// 把素材池里的一条音频片段摆放到目标 `Audio` 轨（`place-audio-clip` 命令计划）。
pub fn audio_clip_placement_ops_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
    start_tick: u64,
    duration_ticks: Option<u64>,
) -> Result<(Vec<Op>, String, String), String> {
    audio_clip_placement_ops_for_clip_on(project, None, track, start_tick, duration_ticks)
}

/// [`audio_clip_placement_ops_on`] 的指定片段版本（素材池行双击 / 行动作）。
pub fn audio_clip_placement_ops_for_clip_on(
    project: &YebanProjectV1,
    clip_id: Option<&str>,
    track: Option<&TrackV3>,
    start_tick: u64,
    duration_ticks: Option<u64>,
) -> Result<(Vec<Op>, String, String), String> {
    let track = some_or_return!(track, Err("没有可用的目标音轨".to_owned()));
    if track.kind != TrackKind::Audio {
        return Err("仅 Audio 轨可摆放音频片段，请先选中一条音频轨".to_owned());
    }
    let (op, clip_name, track_name) = audio_clip_placement_op(
        project,
        clip_id,
        track.id,
        &track.name,
        start_tick,
        duration_ticks,
    )?;
    Ok((vec![op], clip_name, track_name))
}

/// **新建一条音频轨并在播放头摆放**一条素材池音频片段（一个用户动作 = 一次提交）。
pub fn audio_clip_placement_ops_on_new_audio_track(
    project: &YebanProjectV1,
    clip_id: Option<&str>,
    start_tick: u64,
    duration_ticks: Option<u64>,
) -> Result<(Vec<Op>, EntityId, String, String), String> {
    let mut ops = track_create_ops(project, NewTrackKind::Audio)?;
    let (track_id, track_name) = ops
        .iter()
        .find_map(|op| match op {
            Op::AddTrack { track, .. } if track.kind == TrackKind::Audio => {
                Some((track.id, track.name.clone()))
            }
            _ => None,
        })
        .ok_or_else(|| "新建音频轨失败：建轨批次里没有音频轨".to_owned())?;
    let (placement_op, clip_name, _) = audio_clip_placement_op(
        project,
        clip_id,
        track_id,
        &track_name,
        start_tick,
        duration_ticks,
    )?;
    ops.push(placement_op);
    Ok((ops, track_id, clip_name, track_name))
}

/// 界面能**一键装上**的一份 SFZ 乐器。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinInstrument {
    /// 按钮上看得到的短名（⛔ 不是身份；身份仍是 [`TrackV3::sampler`] 的路径）。
    pub name: &'static str,
    /// 仓库内真实存在的 SFZ 路径（相对仓库根，逐字进模型）。
    pub path: &'static str,
}

/// 界面一键可装的 SFZ 乐器**候选**清单（⛔ 不是按钮行的事实源）。
pub const BUILTIN_INSTRUMENTS: [BuiltinInstrument; 2] = [
    BuiltinInstrument {
        name: "Shifty Pluck",
        path: "assets/samples/karoryfer-cowsynth/cowsynth_shifty_pluck.sfz",
    },
    BuiltinInstrument {
        name: "Lonely Organ",
        path: "assets/samples/karoryfer-cowsynth/cowsynth_lonely_organ.sfz",
    },
];

/// "装乐器"不可用时的**逐字**原因：工程里没有可显示的音轨（展示轨不存在）。
pub const INSTRUMENT_INSTALL_NO_TRACK_REASON: &str = "没有可显示的音轨，无法装乐器";

/// ⭐ **本单的核心逐字原因**：目标 SFZ 的样本字节不在仓库 ⇒ 装了会让本轨**静音**。
pub const INSTRUMENT_INSTALL_NO_SAMPLES_REASON: &str =
    "该 SFZ 的样本文件不在仓库（0 个样本字节），装了会让本轨静音；请用自带样本的 SFZ";

/// 目标 SFZ 文本本身读不到 / 不是合法 SFZ 时的**逐字**原因。
pub const INSTRUMENT_INSTALL_UNREADABLE_SFZ_REASON: &str =
    "该 SFZ 读不出来（文件不在仓库或不是合法 SFZ），装了会让本轨静音；请用自带样本的 SFZ";

/// 内置候选**一份都不可装**时的**逐字**原因（今天就是这一档：0 个样本字节）。
pub const INSTRUMENT_INSTALL_NO_BUILTIN_REASON: &str =
    "仓内没有带样本的 SFZ（内置清单为空）；请用自带样本的 SFZ（Tab 1 的 SFZ 路径 ＋ SET）";

/// 点击之后、后台线程还在读样本时的**中间态**前缀。
pub const INSTRUMENT_INSTALL_CHECKING_PREFIX: &str = "检查中…：";

/// 已经有一条探测在飞时的**逐字**回执（⛔ 不并发、⛔ 不静默丢掉第二次点击）。
pub const INSTRUMENT_INSTALL_BUSY_STATUS: &str =
    "检查中…：上一条还在后台读样本（⛔ 不并发；完成后再点）";

/// 探测完成、但目标轨在这期间被删掉时的**逐字**回执。
pub const INSTRUMENT_INSTALL_TRACK_GONE_STATUS: &str =
    "装不了：目标轨已经不在了（工程在这期间变了）";

/// 探测通过、但 `commit_ops` 被模型拒绝时的**逐字**回执。
pub const INSTRUMENT_INSTALL_COMMIT_REJECTED_STATUS: &str = "装不了：提交被模型拒绝（工程未改）";

/// 权威会话此刻没有活跃工程时的**逐字**回执。
pub const INSTRUMENT_INSTALL_NO_PROJECT_STATUS: &str = "装不了：权威会话此刻没有活跃工程";

/// 探测开始时的**中间态**整串（点击后**同步**写进界面 ⇒ 立刻可观察）。
#[must_use]
pub fn instrument_checking_status(name: &str) -> String {
    format!("{INSTRUMENT_INSTALL_CHECKING_PREFIX}{name}（后台读样本，界面不卡）")
}

/// 装成功之后的整串回执。
#[must_use]
pub fn instrument_installed_status(name: &str) -> String {
    format!("已装上：{name}")
}

/// 目标轨上**已经是**这份乐器（值没变 ⇒ 不提交、⛔ 不留空撤销步）时的回执。
#[must_use]
pub fn instrument_already_installed_status(name: &str) -> String {
    format!("已经是这份乐器：{name}（工程未改）")
}

/// 字节级探测**失败**时的**核心原因**（⛔ 不含"点哪里"的界面指引）。
pub const MISSING_SAMPLE_PREVIEW: usize = 8;

/// ⭐ T-FIX-2003039：两处入口（装乐器 / 换音色）共用的「文件名 + 总数」原因文案。
#[must_use]
pub fn instrument_missing_samples_reason(name: &str, total: usize, paths: &[String]) -> String {
    let mut reason = format!("装不了：{name} 缺样本（{total} 个文件");
    if !paths.is_empty() {
        reason.push('：');
        reason.push_str(&paths.join("、"));
        if total > paths.len() {
            reason.push_str("……");
        }
    }
    reason.push('）');
    reason
}

/// ⭐ T-FIX-2003039：两处入口共用的完整界面文案（原因 + 下一步）。
#[must_use]
pub fn instrument_missing_samples_status(name: &str, total: usize, paths: &[String]) -> String {
    format!(
        "{}—— 点右侧“下载采样库”补齐后重试",
        instrument_missing_samples_reason(name, total, paths)
    )
}

/// 字节级探测失败时的**原因文案**（不含下一步指引）。
pub fn instrument_probe_failure_reason(name: &str, outcome: &InstrumentSampleProbe) -> String {
    match outcome {
        InstrumentSampleProbe::Installable { .. } => String::new(),
        InstrumentSampleProbe::UnreadableSfz => {
            format!("装不了：{name} 的 SFZ 读不出来（文件不在库里或不是合法 SFZ）")
        }
        InstrumentSampleProbe::MissingSamples {
            missing_files,
            missing_sample_paths,
            silent_regions,
            decoded_samples,
        } => {
            if *missing_files > 0 {
                instrument_missing_samples_reason(name, *missing_files, missing_sample_paths)
            } else if *silent_regions > 0 {
                format!("装不了：{name} 有 {silent_regions} 个区域没有样本")
            } else {
                format!("装不了：{name} 的 {decoded_samples} 份样本都解不出 PCM")
            }
        }
    }
}

/// 字节级探测**失败**时的**界面整串**回执 —— ⭐ `#211` 的核心：拒绝原因进界面。
#[must_use]
pub fn instrument_probe_failure_status(name: &str, outcome: &InstrumentSampleProbe) -> String {
    let reason = instrument_probe_failure_reason(name, outcome);
    match outcome {
        InstrumentSampleProbe::MissingSamples {
            missing_files,
            missing_sample_paths,
            ..
        } if *missing_files > 0 => {
            instrument_missing_samples_status(name, *missing_files, missing_sample_paths)
        }
        _ => reason,
    }
}

/// 判"样本字节是否存在"时交给 [`crate::sfz_load::decode_sfz_plan`] 的引擎采样率。
const INSTRUMENT_PROBE_ENGINE_HZ: f32 = 48_000.0;

/// ⭐ **本模块不再有第二份路径解析**（任务单 `#168`）：探测与渲染都调
pub fn sfz_samples_present(path: &str) -> Result<(), &'static str> {
    match probe_instrument_samples(path) {
        InstrumentSampleProbe::Installable { .. } => Ok(()),
        InstrumentSampleProbe::MissingSamples { .. } => Err(INSTRUMENT_INSTALL_NO_SAMPLES_REASON),
        InstrumentSampleProbe::UnreadableSfz => Err(INSTRUMENT_INSTALL_UNREADABLE_SFZ_REASON),
    }
}

/// 原声鼓组依赖的**可选采样库**（发布清单里 `bundled=false`、`optional=true` 的
pub const ACOUSTIC_SAMPLE_LIBRARY_ID: &str = "virtuosity-drums-basic";

/// 原声鼓组缺采样库时给用户看的**下一步**（对话框的 kit-note 用它，⛔ 不写成失败）。
pub const ACOUSTIC_SAMPLE_LIBRARY_HINT: &str =
    "需安装/补齐 Virtuosity Drums 采样库（发布清单当前只含 basic kit，约 443 MB，CC0）";

/// 鼓机风格所绑 SFZ 的采样文件盘点结果（见 [`acoustic_kit_sample_inventory`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcousticKitSampleStatus {
    /// 电子合成鼓组，不依赖外部采样。
    NotAcoustic,
    /// 电子/原声之外的意料外装配（保留给未来风格的响亮兜底）。
    Unreadable {
        /// 绑定的 SFZ 原文路径。
        sfz_path: String,
        /// 解析或读取失败原因。
        reason: String,
    },
    /// 采样文件全部在场。
    Ready {
        /// 引用的采样文件数。
        referenced: usize,
    },
    /// 采样文件缺失（`missing == referenced` 即当前仓库的"全悬空"）。
    Missing {
        /// 引用的采样文件数。
        referenced: usize,
        /// 缺失的文件数。
        missing: usize,
    },
}

/// 盘点一个鼓机风格所绑 SFZ 的**采样文件存在性**（⛔ 不解码 PCM）。
pub fn acoustic_kit_sample_inventory(
    preset: &yeban_theory::DrumStylePreset,
) -> Result<crate::sfz_load::SampleFileInventory, String> {
    let sfz_path = match yeban_theory::kit_setup(preset) {
        yeban_theory::DrumKitSetup::AcousticSfz { sfz_path }
        | yeban_theory::DrumKitSetup::Hybrid { sfz_path, .. } => sfz_path,
        yeban_theory::DrumKitSetup::SynthDevice { .. } => {
            return Err(crate::tr!("电子合成鼓组不依赖 SFZ 采样"));
        }
    };
    let resolved =
        crate::sfz_load::resolve_sampler_path(&sfz_path, crate::sfz_load::SfzRoots::none())
            .map_err(|error| crate::trf!("采样库 SFZ 路径解析失败（{}）：{}", sfz_path, error))?;
    crate::sfz_load::sample_file_inventory(&resolved)
        .map_err(|error| crate::trf!("鼓组 SFZ 读不出来（{}）：{}", sfz_path, error))
}

/// 把 [`acoustic_kit_sample_inventory`] 折成界面/回执用的三档状态。
#[must_use]
pub fn acoustic_kit_sample_status(
    preset: &yeban_theory::DrumStylePreset,
) -> AcousticKitSampleStatus {
    match acoustic_kit_sample_inventory(preset) {
        Err(_) if preset.kit_family == yeban_theory::KitFamily::Electronic => {
            AcousticKitSampleStatus::NotAcoustic
        }
        Err(reason) => AcousticKitSampleStatus::Unreadable {
            sfz_path: preset.sfz_path.clone().unwrap_or_default(),
            reason,
        },
        Ok(inventory) if inventory.missing == 0 => AcousticKitSampleStatus::Ready {
            referenced: inventory.referenced,
        },
        Ok(inventory) => AcousticKitSampleStatus::Missing {
            referenced: inventory.referenced,
            missing: inventory.missing,
        },
    }
}

/// ⭐ 任务单 `#211`：一次字节级探测的**结构化**结果（⛔ 不是 `bool`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstrumentSampleProbe {
    /// 每个 `sample=`（**内建 `*silence` 除外**）都解出了 PCM、且没有任何缺样本 ⇒ **可装**。
    Installable {
        /// 真的解出的样本份数（只用于报告，⛔ 不是判据的替代）。
        decoded_samples: usize,
    },
    /// 样本缺失 / 解不出 PCM ⇒ 不可装（装了会让本轨静音）。
    MissingSamples {
        /// `SfzDecodeReport::missing_sample_paths` 的条数（引擎口径的**缺文件**路径数）。
        missing_files: usize,
        /// ⭐ T-FIX-2003039：前 [`MISSING_SAMPLE_PREVIEW`] 条缺失文件名（`sample=` 原文），
        missing_sample_paths: Vec<String>,
        /// `SfzDecodeReport::silent_region_count`（不产生采样输出的区域数；
        silent_regions: usize,
        /// 真的解出的样本份数（可能是 0）。
        decoded_samples: usize,
    },
    /// SFZ 文本本身读不到 / 路径解析不到 / 文本非法。
    UnreadableSfz,
}

/// ⭐ 阶段 2：一条轨的采样器**显示读数**（键位范围 + 移位徽标）。
#[derive(Clone, Default)]
struct SamplerDisplay {
    /// 移位后实际覆盖键位范围（`"C2–C6"`）；读不到 ⇒ 空串。
    key_range_text: String,
    /// 徽标种类：0 无 / 1 自动检测 / 2 手动覆盖 / 3 文件声明。
    shift_kind: i32,
    /// 总移位量文本（`"+12"` ＝ (a) 首值 ＋ 外部移位）；无徽标 ⇒ 空串。
    shift_amount: String,
    /// ⭐ T-FIX-999：装载报告面板文本（空 ⇒ 干净；由 `SfzLoadReport::panel_lines`
    report_lines: Vec<String>,
    /// ⭐ T-FIX-999：本轨装载报告是否有实际告警/缺口（面板用警示色）。
    report_issue: bool,
    /// ⭐ T-FIX-2016790：本轨是否有缺失样本（面板据此显示修复入口）。
    has_missing_samples: bool,
    /// Cached first missing sample & total count to avoid re-running `load_sfz_adapted` on UI thread.
    first_missing_sample: Option<crate::sfz_load::MissingSample>,
    missing_sample_count: usize,
}

#[derive(Clone)]
struct CachedSamplerDisplay {
    display: SamplerDisplay,
    /// `None` = 成功装载的持久缓存；`Some(at)` = 缺失/失败的短 TTL 负缓存，
    /// 避免每次 `apply_view` 在 UI 线程重复执行磁盘 `stat` 与 SFZ 探测。
    failed_at: Option<std::time::Instant>,
}

const SAMPLER_DISPLAY_NEGATIVE_TTL: std::time::Duration = std::time::Duration::from_secs(2);

static SAMPLER_DISPLAY_CACHE: std::sync::Mutex<
    BTreeMap<(String, Option<i32>), CachedSamplerDisplay>,
> = std::sync::Mutex::new(BTreeMap::new());

/// ⭐ T-FIX-2016790：失效一条采样器路径的显示缓存（缺样本修复后面板文本
/// 必须立即重算，不得残留修复前的「缺失样本」行——成功装载条目不在
/// 失败负缓存清理范围内，故按 key 精确移除）。
pub fn invalidate_sampler_display_for(path: &str, octave_override: Option<i32>) {
    if let Ok(mut cache) = SAMPLER_DISPLAY_CACHE.lock() {
        cache.remove(&(path.to_owned(), octave_override));
    }
}

/// 清除采样器显示缓存中的失败负缓存（音源包安装/缺失音色修复后立即重新探测）。
pub fn invalidate_sampler_display_cache() {
    if let Ok(mut cache) = SAMPLER_DISPLAY_CACHE.lock() {
        cache.retain(|_, entry| entry.failed_at.is_none());
    }
}

/// Return the cached first missing sample and total missing count for a sampler path
/// without re-reading or parsing the SFZ file on the UI thread.
#[must_use]
pub fn cached_first_missing_sample(
    path: &str,
    octave_override: Option<i32>,
) -> Option<(crate::sfz_load::MissingSample, usize)> {
    let key = (path.to_owned(), octave_override);
    let cache = SAMPLER_DISPLAY_CACHE.lock().ok()?;
    let entry = cache.get(&key)?;
    if entry.failed_at.is_some() {
        return None;
    }
    Some((
        entry.display.first_missing_sample.clone()?,
        entry.display.missing_sample_count,
    ))
}

/// ⭐ 一次性批量产出全部采样器显示 5 列，避免 `apply_view` 每轨重复 5 次加锁与拷贝。
#[derive(Debug, Default, Clone)]
pub struct SamplerDisplayColumns {
    /// 每条轨的移位后覆盖键位范围文本。
    pub key_ranges: Vec<String>,
    /// 每条轨的移位徽标种类。
    pub shift_kinds: Vec<i32>,
    /// 每条轨的移位量文本。
    pub shift_amounts: Vec<String>,
    /// 每条轨的 SFZ 装载报告文本。
    pub report_lines: Vec<String>,
    /// 每条轨的 SFZ 装载报告是否有告警/缺口。
    pub report_issues: Vec<bool>,
    /// 每条轨是否有缺失样本（修复入口可见性）。
    pub report_has_missing_samples: Vec<bool>,
}

/// ⭐ 后台预热一条采样器路径的显示读数，避免 UI 线程首次投影工程时同步解析 SFZ 导致卡顿。
pub fn prewarm_sampler_display(path: &str, octave_override: Option<i32>) {
    let _ = sampler_display_for_key(path, octave_override);
}

/// ⭐ 阶段 2：取一条轨的显示读数（进程缓存，键 ＝ `(路径原文, 覆盖)`）。
fn sampler_display(track: &TrackView) -> SamplerDisplay {
    let path = some_or_return!(&track.sampler_path, SamplerDisplay::default());
    sampler_display_for_key(path, track.sampler_octave_override)
}

/// T-FIX-2016008：未绑定采样器时 SFZ 报告行显示的原因。已绑定采样器时
/// 返回空串（面板沿用装载报告行）。原因按“轨道类型 → 是否有乐器设备 →
/// 是否有片段”分层，避免把四种不同的“未绑定”混成同一句。
fn sfz_report_unbound_reason(track: &TrackView) -> String {
    if track.sampler_path.is_some() {
        return String::new();
    }
    match track.kind {
        "audio" => crate::tr!("音频轨：直接播放音频片段，无需采样器").to_owned(),
        "aux-return" => crate::tr!("辅助返回轨：接收发送音频，无需采样器").to_owned(),
        _ if track.has_instrument_device => crate::tr!("内置乐器发声，无需 SFZ 采样器").to_owned(),
        _ if track.clip_count > 0 => {
            crate::tr!("未绑定采样器 · 本轨有 MIDI 片段但无发声设备，播放静音").to_owned()
        }
        _ => crate::tr!("未绑定采样器 · 本轨暂无片段").to_owned(),
    }
}

fn sampler_display_for_key(path: &str, octave_override: Option<i32>) -> SamplerDisplay {
    let key = (path.to_owned(), octave_override);
    let now = std::time::Instant::now();
    if let Ok(cache) = SAMPLER_DISPLAY_CACHE.lock()
        && let Some(entry) = cache.get(&key)
        && entry
            .failed_at
            .is_none_or(|at| now.duration_since(at) < SAMPLER_DISPLAY_NEGATIVE_TTL)
    {
        return entry.display.clone();
    }
    // ⭐ T-FIX-2016037：装载失败的报告行带上失败原因（0 region 等），只写路径用户看不出修什么。
    let failed_display = |path: &str, detail: &str| SamplerDisplay {
        report_lines: vec![crate::trf!("装载失败：{}{}", path, detail)],
        report_issue: true,
        ..SamplerDisplay::default()
    };
    let resolved =
        match crate::sfz_load::resolve_sampler_path(path, crate::sfz_load::SfzRoots::none()) {
            Ok(resolved) => resolved,
            Err(_) => {
                let display = failed_display(path, "");
                if let Ok(mut cache) = SAMPLER_DISPLAY_CACHE.lock() {
                    cache.insert(
                        key,
                        CachedSamplerDisplay {
                            display: display.clone(),
                            failed_at: Some(std::time::Instant::now()),
                        },
                    );
                }
                return display;
            }
        };
    let (report, _instrument) = match crate::sfz_load::load_sfz_adapted(
        &resolved,
        None,
        INSTRUMENT_PROBE_ENGINE_HZ,
        octave_override,
    ) {
        Ok(loaded) => loaded,
        Err(error) => {
            let display = failed_display(path, &format!("：{error}"));
            if let Ok(mut cache) = SAMPLER_DISPLAY_CACHE.lock() {
                cache.insert(
                    key,
                    CachedSamplerDisplay {
                        display: display.clone(),
                        failed_at: Some(std::time::Instant::now()),
                    },
                );
            }
            return display;
        }
    };
    // ⭐ T-FIX-2016039：缺失样本同样是实际缺口，面板须用警示色（之前只看
    // 解析告警/include 缺口，缺样本的轨在报告里显示为干净）。
    let report_issue = report.warnings.total > 0
        || !report.include_issues.is_empty()
        || !report.missing_samples.is_empty();
    let report_lines = report.panel_lines();
    let declared_first = report
        .declared_shifts
        .first()
        .map_or(0, |&(_, shift)| shift);
    let total_shift = report.notation_shift + declared_first;
    let shift_kind = if report.notation_source
        == yeban_engine::sfz_instrument::NotationShiftSource::AutoDetected
    {
        1
    } else if report.notation_source
        == yeban_engine::sfz_instrument::NotationShiftSource::ManualOverride
        && report.notation_shift != 0
    {
        2
    } else if !report.declared_shifts.is_empty() {
        3
    } else {
        0
    };
    let display = SamplerDisplay {
        key_range_text: report.key_range.map_or_else(String::new, |(low, high)| {
            format!("{}–{}", ipn_note_name(low), ipn_note_name(high))
        }),
        shift_kind,
        shift_amount: if shift_kind == 0 {
            String::new()
        } else {
            format!("{total_shift:+}")
        },
        report_lines,
        report_issue,
        has_missing_samples: !report.missing_samples.is_empty(),
        missing_sample_count: report.missing_samples.len(),
        first_missing_sample: report.missing_samples.first().cloned(),
    };
    if let Ok(mut cache) = SAMPLER_DISPLAY_CACHE.lock() {
        cache.insert(
            key,
            CachedSamplerDisplay {
                display: display.clone(),
                failed_at: None,
            },
        );
    }
    display
}

/// IPN 音名（C4 = 60；移位后的范围可越出 0..=127 ⇒ 用欧几里得除法兜底）。
fn ipn_note_name(note: i32) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let class = usize::try_from(note.rem_euclid(12)).unwrap_or(0);
    format!("{}{}", NAMES[class], note.div_euclid(12) - 1)
}

/// 用户可见音名（C4 = 60；黑键用降号：Eb / Ab / Bb，与钢琴卷帘的音域读数同一口径）。
#[must_use]
pub fn midi_pitch_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    let octave = i32::from(pitch / 12) - 1;
    format!("{}{}", NAMES[usize::from(pitch % 12)], octave)
}

/// 时值（tick）→ 音符值文本（全音符 = 4 × [`PPQ`]）。
#[must_use]
pub fn duration_note_value(duration_ticks: u64) -> String {
    if duration_ticks == 0 {
        return "0 tick".to_owned();
    }
    let whole = 4 * PPQ;
    let divisor = gcd(duration_ticks, whole);
    let numerator = duration_ticks / divisor;
    let denominator = whole / divisor;
    if denominator <= 64 {
        format!("{numerator}/{denominator}")
    } else {
        format!("{duration_ticks} tick")
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let rest = a % b;
        a = b;
        b = rest;
    }
    a.max(1)
}

/// 音符无障碍标签“音符”九语词（顺序 = [`crate::cli::Language::ALL`]；T-FIX-2016199 新撰）。
const NOTE_WORD_IN: [&str; 9] = [
    "音符", "Note", "Note", "Nota", "Nota", "音符", "음표", "Нота", "Note",
];
/// 见 [`NOTE_WORD_IN`]（`{1}` = 小节，`{2}` = 拍）。
const BAR_BEAT_IN: [&str; 9] = [
    "第{1}小节第{2}拍",
    "bar {1} beat {2}",
    "mesure {1} temps {2}",
    "compás {1} pulso {2}",
    "compasso {1} tempo {2}",
    "第{1}小節第{2}拍",
    "제{1}마디 제{2}박",
    "такт {1} доля {2}",
    "Takt {1} Schlag {2}",
];
/// 见 [`NOTE_WORD_IN`]（“时值”词；空格按语言进表，中文输出与现行逐字节一致）。
const DURATION_WORD_IN: [&str; 9] = [
    " 时值",
    " duration ",
    " durée ",
    " duración ",
    " duração ",
    " 長さ",
    " 길이 ",
    " длительность ",
    " Dauer ",
];

/// 音符无障碍标签：`音符 {音高} 第{小节}小节第{拍}拍 时值{音符值}`（中文形；余语见 [`note_accessible_label_in`]）。
#[must_use]
pub fn note_accessible_label(
    pitch: u8,
    start_tick: u64,
    duration_ticks: u64,
    grid: Option<TimecodeGrid>,
) -> String {
    note_accessible_label_in(
        pitch,
        start_tick,
        duration_ticks,
        grid,
        crate::host::current_language(),
    )
}

/// [`note_accessible_label`] 的语言化版本（T-FIX-2016199）。
#[must_use]
pub fn note_accessible_label_in(
    pitch: u8,
    start_tick: u64,
    duration_ticks: u64,
    grid: Option<TimecodeGrid>,
    lang: crate::cli::Language,
) -> String {
    use std::fmt::Write as _;
    let index = lang.index();
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    let name = NAMES[usize::from(pitch % 12)];
    let octave = i32::from(pitch / 12) - 1;
    let mut out = String::with_capacity(48);
    let _ = write!(out, "{} {name}{octave} ", NOTE_WORD_IN[index]);
    match grid {
        None => {
            let _ = write!(out, "tick {start_tick}{}", DURATION_WORD_IN[index]);
        }
        Some(grid) => {
            let bar = start_tick / grid.ticks_per_bar() + 1;
            let in_bar = start_tick % grid.ticks_per_bar();
            let beat = in_bar / grid.ticks_per_beat() + 1;
            let in_beat = in_bar % grid.ticks_per_beat();
            let bar_s = bar.to_string();
            let beat_s = beat.to_string();
            let _ = write!(
                out,
                "{}",
                crate::automation::fill(BAR_BEAT_IN[index], &[&bar_s, &beat_s])
            );
            if in_beat != 0 {
                let _ = write!(out, "+{in_beat}tick");
            }
            out.push_str(DURATION_WORD_IN[index]);
        }
    }
    if duration_ticks == 0 {
        out.push_str("0 tick");
    } else {
        let whole = 4 * PPQ;
        let divisor = gcd(duration_ticks, whole);
        let numerator = duration_ticks / divisor;
        let denominator = whole / divisor;
        if denominator <= 64 {
            let _ = write!(out, "{numerator}/{denominator}");
        } else {
            let _ = write!(out, "{duration_ticks} tick");
        }
    }
    out
}

/// ⭐ 任务单 `#211`：**唯一**的字节级探测实现 —— [`sfz_samples_present`] 与后台线程、
#[must_use]
pub fn probe_instrument_samples(path: &str) -> InstrumentSampleProbe {
    let resolved = ok_or_return!(
        crate::sfz_load::resolve_sampler_path(path, crate::sfz_load::SfzRoots::none()),
        InstrumentSampleProbe::UnreadableSfz
    );
    match crate::sfz_load::decode_sfz_plan_probing(&resolved, INSTRUMENT_PROBE_ENGINE_HZ) {
        Ok(report) => {
            if report.decoded_samples > 0 && report.missing_sample_paths.is_empty() {
                InstrumentSampleProbe::Installable {
                    decoded_samples: report.decoded_samples,
                }
            } else {
                InstrumentSampleProbe::MissingSamples {
                    missing_files: report.missing_sample_paths.len(),
                    missing_sample_paths: report
                        .missing_sample_paths
                        .iter()
                        .take(MISSING_SAMPLE_PREVIEW)
                        .cloned()
                        .collect(),
                    silent_regions: report.silent_region_count,
                    decoded_samples: report.decoded_samples,
                }
            }
        }
        Err(_) => InstrumentSampleProbe::UnreadableSfz,
    }
}

/// ⭐ 内置候选里**真的可装**的那些（按样本字节过滤；顺序与 [`BUILTIN_INSTRUMENTS`] 一致）。
#[must_use]
pub fn installable_builtin_instruments() -> Vec<BuiltinInstrument> {
    type CacheKey = (std::path::PathBuf, Option<(u64, u128)>);
    static CACHE: std::sync::Mutex<Option<(CacheKey, Vec<BuiltinInstrument>)>> =
        std::sync::Mutex::new(None);
    let key: CacheKey = (
        crate::samples::library_root(),
        crate::samples::stamp_signature(),
    );
    let mut guard = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((cached, instruments)) = guard.as_ref()
        && *cached == key
    {
        return instruments.clone();
    }
    let instruments: Vec<BuiltinInstrument> = BUILTIN_INSTRUMENTS
        .iter()
        .copied()
        .filter(|instrument| sfz_samples_present(instrument.path).is_ok())
        .collect();
    *guard = Some((key, instruments.clone()));
    instruments
}

/// 第 `index` 份**可装**的内置乐器（越界 ⇒ `None`，⛔ 不 panic、⛔ 不猜一份）。
#[must_use]
pub fn builtin_instrument(index: usize) -> Option<BuiltinInstrument> {
    installable_builtin_instruments().get(index).copied()
}

/// 内置乐器的**显示名**（与 [`installable_builtin_instruments`] 同序、同长度）。
#[must_use]
pub fn instrument_names() -> Vec<String> {
    installable_builtin_instruments()
        .iter()
        .map(|instrument| instrument.name.to_owned())
        .collect()
}

/// 采样库里**有一份 SFZ** 的一份乐器（显示名 ＋ 逐字进模型的路径）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryInstrument {
    /// 界面按钮上的短名（`manifest.json` 的 `name` 原文；⛔ 不是身份）。
    pub name: String,
    /// 逐字进模型的 SFZ 路径（相对仓库根，见类型文档）。
    pub path: String,
}

#[derive(serde::Deserialize)]
struct LibraryManifestDoc {
    #[serde(default)]
    instruments: Vec<LibraryManifestEntry>,
}

#[derive(serde::Deserialize)]
struct LibraryManifestEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    sfz: Option<String>,
    #[serde(default)]
    relative_root: Option<String>,
}

/// 精简类型解析 + 进程级缓存：跳过 8.5 MB manifest 中无用的 `items`/`excluded`，
/// 避免构造 `serde_json::Value` DOM 及在安装/删除音源包后重复读盘解析。
fn cached_library_manifest_entries() -> &'static [LibraryInstrument] {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Vec<LibraryInstrument>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let manifest = crate::sfz_load::repo_root().join(crate::samples::MANIFEST_RELATIVE);
        let text = ok_or_return!(std::fs::read_to_string(&manifest), Vec::new());
        let document = ok_or_return!(
            serde_json::from_str::<LibraryManifestDoc>(&text),
            Vec::new()
        );
        let mut out = Vec::with_capacity(document.instruments.len());
        for entry in document.instruments {
            let sfz = some_or_continue!(entry.sfz.as_deref());
            let root = some_or_continue!(entry.relative_root.as_deref());
            if sfz.is_empty() || root.is_empty() {
                continue;
            }
            let path = format!("{}/{}", root.trim_end_matches('/'), sfz);
            let name = entry
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .or(entry.id.as_deref())
                .unwrap_or("未命名乐器");
            out.push(LibraryInstrument {
                name: name.to_owned(),
                path,
            });
        }
        out
    })
}

/// 清单解析结果 → 库内**真的有一份 SFZ** 的乐器（`manifest.json` 的顺序）。
fn scan_library_instruments(library: &std::path::Path) -> Vec<LibraryInstrument> {
    let entries = cached_library_manifest_entries();
    let mut instruments = Vec::with_capacity(entries.len());
    for entry in entries {
        let resolved = ok_or_continue!(crate::sfz_load::resolve_sampler_path(
            &entry.path,
            crate::sfz_load::SfzRoots::none()
        ));
        if !resolved.starts_with(library) {
            continue;
        }
        instruments.push(entry.clone());
    }
    instruments
}

/// 库内**可装**乐器的完整清单（`manifest.json` 顺序；仓库 `assets/samples/**` 里的
struct LibraryCacheEntry {
    instruments: Vec<LibraryInstrument>,
    names: std::sync::Arc<[String]>,
    installed: bool,
    root_display: std::sync::Arc<str>,
}

fn with_library_cache<R>(f: impl FnOnce(&LibraryCacheEntry) -> R) -> R {
    use std::sync::atomic::{AtomicBool, Ordering};
    type CacheKey = (std::path::PathBuf, Option<(u64, u128)>);
    struct CachedLib {
        key: CacheKey,
        checked_at: std::time::Instant,
        entry: LibraryCacheEntry,
    }
    const STAT_TTL: std::time::Duration = std::time::Duration::from_secs(2);
    static CACHE: std::sync::Mutex<Option<CachedLib>> = std::sync::Mutex::new(None);
    static REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    let library = crate::samples::library_root();
    let now = std::time::Instant::now();
    let mut guard = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(cached) = guard.as_ref()
        && cached.key.0 == library
    {
        let expired = now.duration_since(cached.checked_at) >= STAT_TTL;
        let out = f(&cached.entry);
        drop(guard);
        if expired
            && REFRESH_IN_FLIGHT
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            let bg_library = library;
            let _ = std::thread::Builder::new()
                .name("yeban-lib-cache-refresh".to_owned())
                .spawn(move || {
                    let stamp = crate::samples::stamp_signature();
                    let checked_at = std::time::Instant::now();
                    let key: CacheKey = (bg_library.clone(), stamp);
                    let same_key = {
                        let mut g = CACHE
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(c) = g.as_mut()
                            && c.key == key
                        {
                            c.checked_at = checked_at;
                            true
                        } else {
                            false
                        }
                    };
                    if !same_key {
                        let instruments = scan_library_instruments(&bg_library);
                        let names: std::sync::Arc<[String]> = instruments
                            .iter()
                            .map(|i| i.name.clone())
                            .collect::<Vec<_>>()
                            .into();
                        let installed = stamp.is_some() || !names.is_empty();
                        let root_display: std::sync::Arc<str> =
                            bg_library.display().to_string().into();
                        let entry = LibraryCacheEntry {
                            instruments,
                            names,
                            installed,
                            root_display,
                        };
                        let mut g = CACHE
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        *g = Some(CachedLib {
                            key,
                            checked_at,
                            entry,
                        });
                    }
                    REFRESH_IN_FLIGHT.store(false, Ordering::Release);
                });
        }
        return out;
    }
    let stamp = crate::samples::stamp_signature();
    let key: CacheKey = (library.clone(), stamp);
    let instruments = scan_library_instruments(&library);
    let names: std::sync::Arc<[String]> = instruments
        .iter()
        .map(|i| i.name.clone())
        .collect::<Vec<_>>()
        .into();
    let installed = stamp.is_some() || !names.is_empty();
    let root_display: std::sync::Arc<str> = library.display().to_string().into();
    let entry = LibraryCacheEntry {
        instruments,
        names,
        installed,
        root_display,
    };
    let out = f(&entry);
    *guard = Some(CachedLib {
        key,
        checked_at: now,
        entry,
    });
    out
}

/// Spawn a one-shot background thread to warm the sample library cache without
/// blocking cold startup before first paint.
pub fn prewarm_library_cache_async() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static PREWARM_STARTED: AtomicBool = AtomicBool::new(false);
    if PREWARM_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("yeban-lib-cache-prewarm".to_owned())
        .spawn(|| {
            let _ = with_library_cache(|entry| entry.names.len());
        });
}

/// 当前采样库中可装乐器的有序清单（命中缓存时避免重复扫描目录与解析清单）。
#[must_use]
pub fn library_instruments() -> Vec<LibraryInstrument> {
    with_library_cache(|entry| entry.instruments.clone())
}

/// 第 `index` 份**库内可装**的乐器（越界 ⇒ `None`，⛔ 不 panic、⛔ 不猜一份）。
#[must_use]
pub fn library_instrument(index: usize) -> Option<LibraryInstrument> {
    with_library_cache(|entry| entry.instruments.get(index).cloned())
}

/// ⭐ 任务单 `#211`：一次“哪些能装”的**只读**读数 —— 库内 28 条逐条跑字节探针。
#[must_use]
pub fn probe_library_instruments() -> Vec<(LibraryInstrument, InstrumentSampleProbe)> {
    library_instruments()
        .into_iter()
        .map(|instrument| {
            let outcome = probe_instrument_samples(&instrument.path);
            (instrument, outcome)
        })
        .collect()
}

/// 库内可装乐器的**显示名**（与 [`library_instruments`] 同序、同长度）。
#[must_use]
pub fn library_instrument_names() -> Vec<String> {
    with_library_cache(|entry| entry.names.to_vec())
}

/// 乐器分类**空**时的理由 —— 逐字复用既有常量（[`INSTRUMENT_INSTALL_NO_BUILTIN_REASON`]），
pub const SIDEBAR_EMPTY_INSTRUMENTS_REASON: &str = INSTRUMENT_INSTALL_NO_BUILTIN_REASON;

/// 采样分类**空**时的理由：条目来自工程素材池的投影，空工程就是这一档。
pub const SIDEBAR_EMPTY_ASSETS_REASON: &str = "工程素材池为空；导入音频或采样之后这里才会有条目";

/// 预置分类**空**时的理由 —— 真相是**统一浏览器未投影原生预设库**（模型层已有原生预设载体；插件内置预设浏览本版亦未实现），不是渲染问题：
pub const SIDEBAR_EMPTY_PRESETS_REASON: &str =
    "统一浏览器未投影原生预设库（插件内置预设浏览本版未实现），此分类暂无条目";

/// 一个分类的侧栏内容：`items` = 条目显示名（可空），`empty_reason` = 空时**必须**
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarCategoryContent {
    /// 条目显示名，顺序即界面自上而下的顺序（`sidebar-item-{i}` 的 `i` 与此下标同源）。
    pub items: Vec<String>,
    /// 空分类要如实写出的理由；非空分类是**空串**（⛔ 不是 `None`，界面上没有第二种状态）。
    pub empty_reason: String,
}

impl SidebarCategoryContent {
    /// 条目数 —— `sidebar-item-{i}` 族与 `active-item` 钳位的**同一个**依据。
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 空分类（= 界面要画 `sidebar-empty`）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// 第 `category` 类的侧栏内容。**越界 ⇒ 按预置处理**（空 + 如实理由），
#[must_use]
pub fn sidebar_category_content(view: &ViewState, category: usize) -> SidebarCategoryContent {
    let (items, empty_reason): (Vec<String>, &str) = match category {
        0 => (library_instrument_names(), SIDEBAR_EMPTY_INSTRUMENTS_REASON),
        1 => (view.asset_pool_names(), SIDEBAR_EMPTY_ASSETS_REASON),
        _ => (Vec::new(), SIDEBAR_EMPTY_PRESETS_REASON),
    };
    let empty = items.is_empty();
    SidebarCategoryContent {
        items,
        empty_reason: if empty {
            empty_reason.to_string()
        } else {
            String::new()
        },
    }
}

/// 左栏统一浏览器的一条真实条目（`BrowserItemData` 的 Rust 侧来源）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserItemRow {
    /// 显示名（乐器 = 库内清单名；采样 = 素材池行名）。
    pub name: String,
    /// 一行说明（采样 = 素材池的 detail；乐器 = 库内 SFZ 的可安装说明）。
    pub desc: String,
    /// 过滤标签：`instrument` / `sample`（`effect` / `preset` 当前没有真实来源）。
    pub tag: String,
    /// 来源格式（乐器 = `SFZ`；采样 = 素材池行的音频/MIDI）。
    pub format: String,
}

/// 左栏统一浏览器的一次完整投影：行、按标签计数、以及每个标签的空态理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserProjection {
    /// 当前搜索串过滤后的全部真实条目（`all` 标签按“乐器 → 采样”顺序）。
    pub rows: Vec<BrowserItemRow>,
    /// 按标签的条数：[instrument, effect, sample, preset]（过滤后）。
    pub counts: [usize; 4],
    /// `all` 标签的空态理由（非空 ⇒ 0 行）。
    pub empty_all: String,
    /// `instrument` 标签的空态理由。
    pub empty_instrument: String,
    /// `effect` 标签的空态理由。
    pub empty_effect: String,
    /// `sample` 标签的空态理由。
    pub empty_sample: String,
    /// `preset` 标签的空态理由。
    pub empty_preset: String,
}

/// `effect` 分类当前没有真实来源时的理由（⛔ 不是“加载中”的假托词）。
pub const BROWSER_EMPTY_EFFECTS_REASON: &str =
    "尚无外部效果库的扫描投影；左栏不画演示效果器，接入真实扫描后再列条目";

/// `all` 标签在三个来源都为空时的理由。
pub const BROWSER_EMPTY_ALL_REASON: &str =
    "左栏浏览器没有真实条目：库内乐器为空、工程素材池为空，且统一浏览器未投影原生预设库";

/// T-FIX-2016616：过滤只算**下标**（唯一匹配口径，`filter_sidebar_content`
/// 与统一浏览器共用），行对象只为命中项构造——旧实现先全量建行再按
/// 名字二次线性搜索回配（O(n²) 且克隆全部行），筛选每敲一字全付一遍。
fn filter_sidebar_indices(content: &SidebarCategoryContent, query: &str) -> Vec<usize> {
    let query = query.trim();
    if query.is_empty() {
        return (0..content.items.len()).collect();
    }
    let needles: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    content
        .items
        .iter()
        .enumerate()
        .filter(|(_, name)| {
            needles
                .iter()
                .all(|needle| contains_case_insensitive(name, needle))
        })
        .map(|(index, _)| index)
        .collect()
}

fn browser_rows_for_category(
    view: &ViewState,
    category: usize,
    indices: &[usize],
) -> Vec<BrowserItemRow> {
    match category {
        0 => with_library_cache(|entry| {
            indices
                .iter()
                .filter_map(|&index| entry.instruments.get(index))
                .map(|instrument| BrowserItemRow {
                    name: instrument.name.clone(),
                    desc: "库内可安装的 SFZ 乐器".to_owned(),
                    tag: "instrument".to_owned(),
                    format: "SFZ".to_owned(),
                })
                .collect()
        }),
        1 => indices
            .iter()
            .filter_map(|&index| view.asset_pool.get(index))
            .map(|row| BrowserItemRow {
                name: row.name.clone(),
                desc: row.detail.clone(),
                tag: "sample".to_owned(),
                format: row.kind.clone(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// 返回 (命中行, 空态理由, 过滤前总数)——总数供 `all` 空态理由复用，
/// 不再为数总数把分类内容整份重算两遍。
fn browser_category_projection(
    view: &ViewState,
    category: usize,
    query: &str,
) -> (Vec<BrowserItemRow>, String, usize) {
    // Samples 是唯一可能到上千行的分类：跳过“全量名字克隆 + 下标数组”，
    // 直接按 asset_pool 命中项构造行，清空/输入时只付命中行的分配。
    if category == 1 {
        let total = view.asset_pool.len();
        let reason = if total == 0 {
            SIDEBAR_EMPTY_ASSETS_REASON.to_owned()
        } else {
            String::new()
        };
        let needles: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let rows: Vec<BrowserItemRow> = view
            .asset_pool
            .iter()
            .filter(|row| {
                needles.is_empty()
                    || needles
                        .iter()
                        .all(|needle| contains_case_insensitive(&row.name, needle))
            })
            .map(|row| BrowserItemRow {
                name: row.name.clone(),
                desc: row.detail.clone(),
                tag: "sample".to_owned(),
                format: row.kind.clone(),
            })
            .collect();
        let reason = if rows.is_empty() && total > 0 {
            sidebar_no_match_reason(query.trim(), total)
        } else {
            reason
        };
        return (rows, reason, total);
    }
    let content = sidebar_category_content(view, category);
    let total = content.items.len();
    let indices = filter_sidebar_indices(&content, query);
    let rows = browser_rows_for_category(view, category, &indices);
    let reason = if rows.is_empty() {
        if total == 0 {
            content.empty_reason.clone()
        } else {
            sidebar_no_match_reason(query.trim(), total)
        }
    } else {
        String::new()
    };
    (rows, reason, total)
}

fn browser_effect_rows(query: &str) -> (Vec<BrowserItemRow>, String, usize) {
    let total = BuiltinEffect::ALL.len();
    let needles: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let rows: Vec<BrowserItemRow> = BuiltinEffect::ALL
        .iter()
        .copied()
        .filter(|effect| {
            needles.is_empty()
                || needles.iter().all(|needle| {
                    contains_case_insensitive(effect.display_name(), needle)
                        || contains_case_insensitive(effect.browser_desc(), needle)
                        || contains_case_insensitive(
                            &crate::i18n::tr(effect.browser_desc()),
                            needle,
                        )
                        || contains_case_insensitive(effect.group_id(), needle)
                        || contains_case_insensitive(effect.fx_action_id(), needle)
                })
        })
        .map(|effect| BrowserItemRow {
            name: effect.display_name().to_owned(),
            desc: crate::i18n::tr(effect.browser_desc()),
            tag: "effect".to_owned(),
            format: crate::tr!("内置 FX"),
        })
        .collect();
    let reason = if rows.is_empty() {
        if !query.is_empty() {
            sidebar_no_match_reason(query, total)
        } else {
            BROWSER_EMPTY_EFFECTS_REASON.to_owned()
        }
    } else {
        String::new()
    };
    (rows, reason, total)
}

fn browser_physical_instrument_rows(query: &str) -> (Vec<BrowserItemRow>, usize) {
    let all = builtin_physical_instruments();
    let total = all.len();
    let needles: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let rows: Vec<BrowserItemRow> = all
        .into_iter()
        .filter(|item| {
            let format_label = if item.instrument == "yeban-folk" {
                "民乐建模"
            } else {
                "耦合建模"
            };
            let desc_label = if item.instrument == "yeban-folk" {
                "零下载物理建模民乐/唐乐"
            } else {
                "零下载物理建模模态/西方耦合乐器"
            };
            needles.is_empty()
                || needles.iter().all(|needle| {
                    contains_case_insensitive(&item.name, needle)
                        || contains_case_insensitive(&item.id, needle)
                        || contains_case_insensitive(&item.instrument, needle)
                        || contains_case_insensitive(format_label, needle)
                        || contains_case_insensitive(desc_label, needle)
                        || contains_case_insensitive("physical", needle)
                })
        })
        .map(|item| {
            let (desc, format) = if item.instrument == "yeban-folk" {
                (
                    "零下载物理建模民乐/唐乐 · 点选直出".to_owned(),
                    "民乐建模".to_owned(),
                )
            } else {
                (
                    "零下载物理建模模态/西方耦合 · 点选直出".to_owned(),
                    "耦合建模".to_owned(),
                )
            };
            BrowserItemRow {
                name: item.name,
                desc,
                tag: "instrument".to_owned(),
                format,
            }
        })
        .collect();
    (rows, total)
}

/// 左栏统一浏览器的投影（真实来源 ∪ 搜索串 ⇒ 行 + 标签计数 + 空态理由）。
#[must_use]
pub fn browser_projection(view: &ViewState, query: &str) -> BrowserProjection {
    // T-FIX-2016151：与 `filter_sidebar_content` 同口径去首尾空白，
    // 否则“全部”空态理由会写 raw 查询（带尾空格），与各分类理由不一致。
    let query = query.trim();
    let (mut sfz_rows, sfz_reason, sfz_total) = browser_category_projection(view, 0, query);
    let (physical_rows, physical_total) = browser_physical_instrument_rows(query);
    let instrument_total = physical_total + sfz_total;
    let mut instrument_rows = physical_rows;
    instrument_rows.append(&mut sfz_rows);
    let instrument_reason = if instrument_rows.is_empty() {
        if instrument_total == 0 {
            sfz_reason
        } else {
            sidebar_no_match_reason(query, instrument_total)
        }
    } else {
        String::new()
    };
    let (effect_rows, effect_reason, effect_total) = browser_effect_rows(query);
    let (sample_rows, sample_reason, sample_total) = browser_category_projection(view, 1, query);
    let (_preset_rows, preset_reason, _preset_total) = browser_category_projection(view, 2, query);
    let counts = [
        instrument_rows.len(),
        effect_rows.len(),
        sample_rows.len(),
        0,
    ];
    let base_total = instrument_total + effect_total + sample_total;
    let rows: Vec<BrowserItemRow> = instrument_rows
        .into_iter()
        .chain(effect_rows)
        .chain(sample_rows)
        .collect();
    let empty_all = if rows.is_empty() {
        if !query.is_empty() && base_total > 0 {
            sidebar_no_match_reason(query, base_total)
        } else {
            BROWSER_EMPTY_ALL_REASON.to_owned()
        }
    } else {
        String::new()
    };
    BrowserProjection {
        rows,
        counts,
        empty_all,
        empty_instrument: instrument_reason,
        empty_effect: effect_reason,
        empty_sample: sample_reason,
        empty_preset: preset_reason,
    }
}

/// ⭐ 左栏搜索框的**子串过滤**（大小写不敏感）—— 全仓唯一的一处匹配（任务单 `D-UI-14`）。
/// 零分配大小写不敏感子串匹配（ASCII 字节滑窗快路径 + 非 ASCII 回退）。
/// `needle_lower` 必须已转为小写。
#[must_use]
pub(crate) fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| {
            w.iter()
                .zip(n.iter())
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        });
    }
    haystack.to_lowercase().contains(needle_lower)
}

/// 按关键字过滤侧边栏分类内容（不区分大小写，空串原样返回）。
/// 首尾空白不参与匹配（T-FIX-2016151：搜索框里的空格是用户敲进去的
/// 文本，尾空格按原样进子串会把列表清空，用户看到的就是“空格被吞”；
/// 过滤按去首尾空白后的串算，文本本身不动；多词按空白切分逐词 AND 匹配，
/// 词不连续也能命中，T-FIX-2016196）。
#[must_use]
pub fn filter_sidebar_content(
    content: &SidebarCategoryContent,
    query: &str,
) -> SidebarCategoryContent {
    let query = query.trim();
    if query.is_empty() {
        return content.clone();
    }
    let items: Vec<String> = filter_sidebar_indices(content, query)
        .into_iter()
        .filter_map(|index| content.items.get(index).cloned())
        .collect();
    let empty_reason = if !items.is_empty() {
        String::new()
    } else if content.items.is_empty() {
        content.empty_reason.clone()
    } else {
        sidebar_no_match_reason(query, content.items.len())
    };
    SidebarCategoryContent {
        items,
        empty_reason,
    }
}

/// 「有 N 条、但都不匹配」那句理由的**唯一**构造点（宿主与判据都从这里取，
#[must_use]
pub fn sidebar_no_match_reason(query: &str, total: usize) -> String {
    format!("没有匹配「{query}」的条目（本类共 {total} 条；清空搜索框回到全部）")
}

/// "装乐器"的可用性 ＋ 不可用时的**逐字**原因（可用时是空串）。
#[must_use]
pub fn instrument_install_availability(project: &YebanProjectV1) -> (bool, String) {
    instrument_install_availability_on(device_rack_track(project))
}

/// ⭐ 任务单 `#192`：**主语显式**的"装乐器"可用性（选中轨 or 兜底）。
#[must_use]
pub fn instrument_install_availability_on(track: Option<&TrackV3>) -> (bool, String) {
    let reason = if track.is_none() {
        INSTRUMENT_INSTALL_NO_TRACK_REASON
    } else if library_instruments().is_empty() {
        INSTRUMENT_INSTALL_NO_BUILTIN_REASON
    } else {
        ""
    };
    (reason.is_empty(), reason.to_owned())
}

/// 展示轨当前乐器的**显示文本**：`"乐器：<sfz 路径>"` / `"未装乐器"`。
#[must_use]
pub fn instrument_label(track: Option<&TrackV3>) -> String {
    match track.and_then(|track| track.sampler.as_ref()) {
        Some(binding) => format!("乐器：{}", binding.path),
        None => "未装乐器".to_owned(),
    }
}

/// 给展示轨装一份 SFZ 乐器的**完整** `Op`（`Op::SetTrackSampler`）。
pub fn instrument_install_ops(
    project: &YebanProjectV1,
    path: &str,
) -> Result<Vec<Op>, &'static str> {
    instrument_install_ops_on(device_rack_track(project), path)
}

/// ⭐ 任务单 `#192`：同 [`instrument_install_ops`]，但**主语显式**（选中轨 or 兜底）。
pub fn instrument_install_ops_on(
    track: Option<&TrackV3>,
    path: &str,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(INSTRUMENT_INSTALL_NO_TRACK_REASON)?;
    sfz_samples_present(path)?;
    instrument_install_ops_on_probed(Some(track), path)
}

/// 把采样器路径换掉时，**保留**轨上已有的手动八度覆盖（阶段 2 的 (c) 层）。
#[must_use]
pub fn sampler_binding_for_new_path(old: Option<&SamplerBinding>, path: String) -> SamplerBinding {
    SamplerBinding {
        note_octave_override: old.and_then(|old| old.note_octave_override),
        path,
    }
}

/// ⭐ 任务单 `#211`：**探针已经在别处跑过**时的 `Op` 构造（⛔ 不再读盘、⛔ 不再解码）。
#[must_use = "调用者要么提交这些 Op，要么明确拒绝（⛔ 不要静默丢掉）"]
pub fn instrument_install_ops_on_probed(
    track: Option<&TrackV3>,
    path: &str,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(INSTRUMENT_INSTALL_NO_TRACK_REASON)?;
    let new_sampler = Some(sampler_binding_for_new_path(
        track.sampler.as_ref(),
        crate::samples::normalize_sampler_path_for_storage(path),
    ));
    if track.sampler == new_sampler {
        return Ok(Vec::new());
    }
    Ok(vec![Op::SetTrackSampler {
        track_id: track.id,
        old_sampler: track.sampler.clone(),
        new_sampler,
    }])
}

/// 视图里的一个场景（`SceneV3`，Session View 的行）。
#[derive(Debug, Clone, PartialEq)]
pub struct SceneView {
    /// 视图内序号。
    pub index: usize,
    /// 场景身份规范文本。
    pub id: String,
    /// 场景名。
    pub name: String,
    /// 速度覆盖（`None` = 跟随工程速度）。
    pub tempo: Option<f64>,
    /// 界面色标。
    pub color: Option<String>,
    /// 已解析（或已回退）的色标 RGB —— `.slint` 的 `[color]` 数组由它构造。
    pub color_rgb: RgbColor,
    /// 规范化的 `#RRGGBB` 文本（回退色也在这里），进控件树标签与判据。
    pub color_hex: String,
}

/// 一个 Session 插槽格子的**真实投影**（`SceneV3::slots` 的消费形态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSlotView {
    /// 轨在下标集里的序号（与 `ViewState::tracks` 同序）。
    pub track_index: usize,
    /// 场景序号（与 `ViewState::scenes` 同序）。
    pub scene_index: usize,
    /// 音轨身份（26 字符规范文本）。
    pub track_id: String,
    /// 场景身份（26 字符规范文本）。
    pub scene_id: String,
    /// 该格装载的摆放身份；空槽位为 `None`。
    pub placement_id: Option<String>,
    /// 摆放指向的片段池条目身份；空槽位为 `None`。
    pub clip_id: Option<String>,
    /// 片段显示名；空槽位为空串。
    pub label: String,
    /// 本格是否有真实片段（唯一占用判据）。
    pub occupied: bool,
}

/// ⭐ 任务单 `#283`：**最近一次已接受的场景启动**的读数（Session View 的"当前场景"）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentScene {
    /// 视图内序号（与 `scene_names()` 同索引集）。
    pub index: usize,
    /// 场景身份规范文本（`SceneView::id`）。
    pub id: String,
    /// 场景名（`SceneView::name`）。
    pub name: String,
}

impl CurrentScene {
    /// `.slint` 的 `current-scene-index` 读数（`usize` → `i32`，越界饱和）。
    #[must_use]
    pub fn ui_index(&self) -> i32 {
        i32::try_from(self.index).unwrap_or(i32::MAX)
    }
}

/// 状态栏「音频配置」那一格的**整串文本**（台账 R9）—— 唯一的格式化实现。
#[must_use]
pub fn audio_config_display(
    sample_rate: yeban_model::project::SampleRate,
    bit_depth: yeban_model::project::BitDepth,
) -> String {
    format!(
        "{} / {} · 目标 120 FPS",
        sample_rate_display(sample_rate),
        bit_depth_display(bit_depth)
    )
}

/// 采样率的显示形态（`44100` ⇒ `"44.1 kHz"`，`48000` ⇒ `"48 kHz"`）。
#[must_use]
fn sample_rate_display(sample_rate: yeban_model::project::SampleRate) -> String {
    let hz = sample_rate.hz();
    let tenths = (hz % 1_000) / 100;
    if tenths == 0 {
        format!("{} kHz", hz / 1_000)
    } else {
        format!("{}.{} kHz", hz / 1_000, tenths)
    }
}

/// 位深的显示形态（`[MODEL-AST-002]` 的三档）。
#[must_use]
fn bit_depth_display(bit_depth: yeban_model::project::BitDepth) -> String {
    use yeban_model::project::BitDepth;
    match bit_depth {
        BitDepth::Int16 => "16-bit int".to_owned(),
        BitDepth::Int24 => "24-bit int".to_owned(),
        BitDepth::Float32 => "32-bit float".to_owned(),
    }
}

/// `x` 排序下标的块跳扫块大小（64 个/块，兼顾缓存行密度与跳扫粒度）；
/// 音符与片段两个视口索引共用同一块大小。
const VIEW_X_BLOCK_SIZE: usize = 64;

/// 片段的横向跨度（左沿、右沿）：负 x 夹到 0、负宽夹到 0。
/// 窗口相交判据只有这一份定义（[`clip_in_horizontal_window`]），
/// 索引查询与暴力扫描共用它，结果必须逐字一致。
fn clip_span(clip: &ClipView) -> (f32, f32) {
    let left = clip.x.max(0.0);
    (left, left + clip.width.max(0.0))
}

/// 片段是否与横向窗口 `[left, right]` 相交（编曲窗口发布的唯一判据）。
#[must_use]
pub fn clip_in_horizontal_window(clip_x: f32, clip_width: f32, left: f32, right: f32) -> bool {
    let clip_left = clip_x.max(0.0);
    let clip_right = clip_left + clip_width.max(0.0);
    clip_right >= left && clip_left <= right
}

/// 建片段 `x` 序块索引：下标按左沿升序（同左沿按下标记序，保证确定性），
/// 每块右沿最大值 + 其单调前缀最大值，供视口查询二分定位首个可能相交的块。
fn build_clip_x_index(clips: &[ClipView]) -> (Vec<u32>, Vec<f32>, Vec<f32>) {
    // u64 键排序：高 32 位为左沿的有序 f32 位模式，低 32 位为下标
    // （同左沿按下标记序）；比逐比较重算跨度便宜数倍，投影期每份都付。
    let mut keys: Vec<u64> = clips
        .iter()
        .enumerate()
        .map(|(index, clip)| {
            let bits = clip_span(clip).0.to_bits();
            let ordered = if bits & 0x8000_0000 != 0 {
                !bits
            } else {
                bits | 0x8000_0000
            };
            ((u64::from(ordered)) << 32) | index as u64
        })
        .collect();
    keys.sort_unstable();
    let order: Vec<u32> = keys.iter().map(|key| *key as u32).collect();
    let block_count = order.len().div_ceil(VIEW_X_BLOCK_SIZE);
    let mut block_max_right = Vec::with_capacity(block_count);
    let mut block_prefix_max = Vec::with_capacity(block_count);
    let mut running_max = f32::NEG_INFINITY;
    for chunk in order.chunks(VIEW_X_BLOCK_SIZE) {
        let mut block_max = f32::NEG_INFINITY;
        for &idx in chunk {
            let right = clip_span(&clips[idx as usize]).1;
            if right > block_max {
                block_max = right;
            }
        }
        if block_max > running_max {
            running_max = block_max;
        }
        block_max_right.push(block_max);
        block_prefix_max.push(running_max);
    }
    (order, block_max_right, block_prefix_max)
}

/// Monotonic generation tag for view-projection caching; ignored by `PartialEq` so structural
/// `ViewState` equality checks remain unaffected.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ViewGeneration(pub(crate) u64);

impl PartialEq for ViewGeneration {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

fn next_view_generation() -> ViewGeneration {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    ViewGeneration(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// 一次投影的完整结果：界面侧**唯一**的数据来源。
#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    pub(crate) generation: ViewGeneration,
    /// 工程身份规范文本。
    pub project_id: String,
    /// 窗口标题（`YebanProjectV1::title`）。
    pub title: String,
    /// 工程速度（`YebanProjectV1::bpm`）。
    pub bpm: f64,
    /// 工程调式（`YebanProjectV1::key_signature`）：走带栏读数的唯一事实源。
    pub key_signature: Option<yeban_model::KeySignature>,
    /// Current detected or annotated chord symbol for the status bar (`""` = none).
    pub status_chord: String,
    /// 速度显示文本（`{:.2}`，与 `.slint` 的 `bpm-display` 对齐）。
    pub bpm_display: String,
    /// 速度的整数千分之一（给需要整数的判据 / 无障碍值用，避免界面层碰浮点）。
    pub bpm_millis: u32,
    /// ⭐ T-FIX-754：预备拍档位（`transport.count_in_bars`，单位：小节）。
    pub count_in_bars: u8,
    /// 拍号分子。
    pub time_signature_numerator: u8,
    /// 拍号分母。
    pub time_signature_denominator: u8,
    /// 拍号显示文本（`"4/4"`）。
    pub time_signature_display: String,
    /// 预建的小节网格，标尺与实时读数共享。
    pub bar_grid: Option<std::sync::Arc<yeban_model::BarGrid>>,
    /// 工程使用拍号变化图（图无效时仍需要区别于单拍号）。
    pub has_meter_changes: bool,
    /// 状态栏「音频配置」那一格的整串文本（台账 R9）。
    pub audio_config_display: String,
    /// 每四分音符 tick 数（恒为 [`PPQ`]）。
    pub ppq: u64,
    /// 缩放：每逻辑像素多少 tick。
    pub ticks_per_pixel: u64,
    /// 一小节的 tick 数（**顶层拍号**；逐小节网格见 [`Self::bar_grid`]）。
    pub bar_length_ticks: u64,
    /// 工程**内容末尾** tick（T-FIX-1122）：全部剪辑摆放 / 段落的 `end_tick` 最大值
    pub content_end_tick: u64,
    /// 非主总线轨道（`BTreeMap` 键序 ⇒ 身份升序）。
    pub tracks: Vec<TrackView>,
    /// T-FIX-2005608：每轨折叠态（**视图态**，不是工程内容；默认全 false）。
    pub collapsed: Vec<bool>,
    /// 主总线轨道（`master_bus_track_id`；工程无轨道时为 `None`）。
    pub master: Option<TrackView>,
    /// 全部剪辑摆放（轨道序 → 摆放身份序）。
    pub clips: Vec<ClipView>,
    /// 全部段落（身份升序）。
    pub sections: Vec<SectionView>,
    /// 时间线标尺与走带跳转列表共用的 marker / placement cue 行（含当前 cue 标签）。
    pub markers: Vec<crate::ui::MarkerListItem>,
    /// 全部场景（身份升序）。
    pub scenes: Vec<SceneView>,
    /// Session 插槽矩阵（**轨优先**：`track_index * scenes.len() + scene_index`）。
    pub session_slots: Vec<SessionSlotView>,
    /// ⭐ 任务单 `#283`：工程配置的**场景启动量化档**
    pub launch_quantization: yeban_model::LaunchQuantization,
    /// ⭐ 任务单 `#283`：**最近一次已接受的场景启动**（Session View 显示"当前场景"，
    pub current_scene: Option<CurrentScene>,
    /// 素材池（`clip_pool`）的行投影（身份升序 = `BTreeMap` 键序）。
    pub asset_pool: Vec<AssetPoolRowView>,
    /// ⭐ 任务单 `#192`：面板**实际服务**的那条轨的 26 字符身份（[`display_track`] 的解析
    pub selected_track: Option<String>,
    /// 设备机架展示的是**哪条轨**（`"轨 鼓 · 设备链"`；没有非主总线轨时是
    pub device_track_label: String,
    /// 当前展示轨的设备链（`TrackV3::devices` 的逐条投影）—— 设备机架的**唯一**事实源。
    pub devices: Vec<DeviceRowView>,
    /// ⭐ 任务单 `#173`：**主总线**（`master_bus_track_id`）上的设备链投影 —— 设备架
    pub master_devices: Vec<DeviceRowView>,
    /// ⭐ 任务单 `#180`：主总线设备链那一栏的标题（`"主总线 Master · 设备链"`；没有主总线时
    pub master_device_label: String,
    /// ⭐ 任务单 `#180`："给主总线装 EQ / 装混响"此刻能不能用（工程里得有一条主总线）。
    pub master_device_insert_available: bool,
    /// ⭐ 任务单 `#180`："给主总线装设备"不可用时**逐字**写出的原因（可用时是空串）。
    pub master_device_insert_reason: String,
    /// ⭐ 任务单 `#181`：**主总线**上第一格 `eq_low_gain`（值域来自契约）；没有 ⇒ `None`。
    pub master_eq_low_gain: Option<DeviceEqView>,
    /// ⭐ 任务单 `#181`：主总线 EQ 滑块不可用时的**逐字**原因（可用时是空串）。
    pub master_device_eq_reason: String,
    /// 当前展示轨上**第一格** `eq_low_gain`（值域来自契约）；没有 ⇒ `None`。
    pub eq_low_gain: Option<DeviceEqView>,
    /// 频响曲线的 SVG Path 指令（如 `"M 0 50 L 10 50 ... L 420 50"`）。
    pub eq_curve_svg: String,
    /// 频响曲线下方面积的 SVG Path 指令。
    pub eq_curve_fill_svg: String,
    /// 频响曲线各频段参数读数（投影期按当时语言生成；注入时用
    pub eq_curve_info: String,
    /// 展示轨 EQ 的原始参数；没有 EQ 设备时 `None`（读数走平坦响应）。
    pub eq_curve_params: Option<yeban_dsp::shaping::EqParams>,
    /// 展示轨 EQ 的低通截止频率（无设备时为 `None`）。
    pub eq_curve_cutoff: Option<f32>,
    /// ⭐ G-S1：展示轨侧链键源**状态**（标签按语言现算，见 [`SidechainKeyState::label`]）。
    pub sidechain_key_state: SidechainKeyState,
    /// ⭐ G-S1：侧链切换是否可用。
    pub sidechain_available: bool,
    /// ⭐ G-D6：压缩器参数与衰减读数（如 `"压缩器: 阈值 -12.0 dBFS · 比率 4:1 · GR 0.0 dB"`）。
    pub compressor_info: String,
    /// 总线压缩器**传递曲线**（`calculate_comp_curve_svg` 的产物；无压缩器时为空串）。
    pub compressor_curve_svg: String,
    /// ⭐ G-D6：压缩器是否可用。
    pub compressor_available: bool,
    /// ⭐ G-D5：限制器门限与 True-Peak 状态（如 `"限制器： 阈值 -0.1 dBTP · 状态 正常（无越峰）"`，经 i18n 词表）。
    pub limiter_info: String,
    /// ⭐ G-D5：限制器是否可用。
    pub limiter_available: bool,
    /// ⭐ G-D4：瞬态塑形器参数读数（如 `"瞬态塑形: 启动 +0.0 · 维持 +0.0 (未激活)"`）。
    pub shaper_info: String,
    /// ⭐ G-D4：瞬态塑形器是否可用。
    pub shaper_available: bool,
    /// "装 EQ / 装混响"此刻能不能用（工程里得有一条展示轨）。
    pub device_insert_available: bool,
    /// "装设备"不可用时**逐字**写出的原因（可用时是空串）。
    pub device_insert_reason: String,
    /// "建空的 MIDI 片段"此刻能不能用（工程里得有一条展示轨）。
    pub clip_create_available: bool,
    /// "建片段"不可用时**逐字**写出的原因（可用时是空串）。
    pub clip_create_reason: String,
    /// ⭐ 任务单 `#164`：展示轨当前乐器的显示文本 —— `"乐器：<sfz 路径>"` / `"未装乐器"`。
    pub instrument_label: String,
    /// 界面一键可装的 SFZ 乐器**显示名**（与 [`library_instruments`] 同序、同长度）。
    pub instrument_names: std::sync::Arc<[String]>,
    /// "装乐器"此刻能不能用（工程里得有展示轨 **且** 库内清单里有可装乐器）。
    pub instrument_install_available: bool,
    /// "装乐器"不可用时**逐字**写出的原因（可用时是空串）。
    pub instrument_install_reason: String,
    /// ⭐ 任务单 `#196`：采样库**是否已按清单校验安装**（安装戳存在，或可装清单非空）。
    pub sample_library_installed: bool,
    /// ⭐ 任务单 `#196`：未安装时**逐字**是
    pub sample_library_notice: String,
    /// ⭐ 任务单 `#196`：界面上要不要显示"下载采样库"按钮。
    pub sample_library_download_visible: bool,
    /// ⭐ 任务单 `#196`：预设库根的**展示路径**（[`crate::samples::library_root`] 的原文；
    pub sample_library_root: String,
    /// 当前展示轨（[`send_strip_track`]，与设备机架**同一条轨**）的 `SendToAux` 边逐条投影
    pub sends: Vec<SendRowView>,
    /// 当前展示轨（与设备机架 / 发送条**同一条轨**）的宏逐条投影 `TrackV3::macros`
    pub macros: Vec<MacroRowView>,
    /// 工程级实时调制路由投影（调制矩阵面板）。
    pub mod_routes: Vec<ModRouteRowView>,
    /// 工程级和弦标记投影（和弦轨道编辑器）。
    pub chord_rows: Vec<ChordRowView>,
    /// 全部 `AuxReturn` 轨的规范身份文本（T-FIX-2003388，`BTreeMap` 身份序）——
    pub send_aux_ids: Vec<String>,
    /// 全部 `AuxReturn` 轨的显示名（与 [`Self::send_aux_ids`] 同索引集，重名各占一条）。
    pub send_aux_names: Vec<String>,
    /// 所选轨的每个目的地对应的不可用原因，空串表示允许创建。
    pub send_aux_reasons: Vec<&'static str>,
    /// "新建发送"此刻能不能用：展示轨存在**且**工程里有一条 `TrackKind::AuxReturn` 轨
    pub send_create_available: bool,
    /// "新建发送"不可用时**逐字**写出的原因（可用时是空串）。
    pub send_create_reason: String,
    /// "新建发送"在**无辅助返回**时也能一步完成（同批建 AuxReturn 轨 + 连 `SendToAux` 边）。
    pub send_create_onestep: bool,
    /// 路由图节点逐条投影（T-FIX-2005296）—— 路由视图的**唯一**事实源；节点按
    pub routing_nodes: Vec<RoutingNodeView>,
    /// 路由图边逐条投影（同上；边键序 ⇒ 跨进程确定）。
    pub routing_edges: Vec<RoutingEdgeView>,
    /// 添加 / 改线时的目标清单身份：全部 `AuxReturn` 轨 ＋ 主总线（身份序）。
    pub routing_destination_ids: Vec<String>,
    /// 与 [`Self::routing_destination_ids`] 同索引集的显示名。
    pub routing_destination_names: Vec<String>,
    /// 与 [`Self::routing_destination_ids`] 同索引集的节点类型码（`"aux"` / `"master"`）。
    pub routing_destination_kinds: Vec<String>,
    /// 添加连接时的源：展示轨名；无展示轨时为空串（界面显示空态，禁止新建）。
    pub routing_source_label: String,
    /// 工程轨数（**含主总线**）的显示文本：`"共 {n} 条轨"`。
    pub track_count_label: String,
    /// 建轨此刻能不能用（工程里得有一条 `TrackKind::Master` 轨）。
    pub track_create_available: bool,
    /// 主总线说明（`"主总线：Master（不可删除）"`；没有主总线时是建轨的逐字原因）。
    pub master_bus_label: String,
    /// "删除展示轨"此刻能不能用（展示轨存在）。
    pub track_delete_available: bool,
    /// "删除展示轨"不可用时**逐字**写出的原因（可用时是空串）。
    pub track_delete_reason: String,
    /// 全部 MIDI 音符（片段池键序 → 音符键序，去重保序），**含**投影算出的 x / y / 宽 / 车道。
    pub notes: Vec<NoteView>,
    /// `[UI-NOTE-001]` 步骤 ②：按 `x` 升序排列的 `notes` 下标 —— 让视口查询走**二分**而不是全表扫描。
    pub note_x_order: Vec<u32>,
    /// 每 64 颗按 `x` 排序音符为一组的右沿最大值（`max(x + width)`），用于 O(log N + K) 跳过视口左侧块。
    note_block_max_right: Vec<f32>,
    /// `note_block_max_right` 的单调非减前缀最大值，供二分直接定位首个可能相交的块。
    note_block_prefix_max: Vec<f32>,
    /// T-FIX-2019718：按左沿升序排列的 `clips` 下标 —— 编曲窗口发布走二分
    /// 而不是每跳全表扫描（与音符索引同形）。与 `clips` 同长才有效；
    /// 长度不一致（外部改写 `clips` 后未重建）时查询回退全表扫描，不静默错窗。
    pub clip_x_order: Vec<u32>,
    /// 每块片段右沿最大值（`max(clip_span().1)`），用于跳过视口左侧块。
    clip_block_max_right: Vec<f32>,
    /// `clip_block_max_right` 的单调非减前缀最大值，供二分定位首个可能相交的块。
    clip_block_prefix_max: Vec<f32>,
    /// ⭐ T-FIX-1442：逐小节边界 tick 序列（含 0），模型层
    pub bar_ticks: Vec<u64>,
    /// 标尺的小节线 x 位置（逻辑像素），至少 [`MIN_BAR_COUNT`] 条。
    pub bar_positions: Vec<f32>,
    /// 全部自动化泳道（非主总线轨道 → `AutomationTarget::Ord` 序），**含**折线顶点与
    pub automation_lanes: Vec<crate::automation::AutomationLaneView>,
}

impl ViewState {
    /// 投影一个工程（默认缩放 [`DEFAULT_TICKS_PER_PIXEL`]、**默认**布局）。
    pub fn from_project(project: &YebanProjectV1) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom(project, DEFAULT_TICKS_PER_PIXEL)
    }

    /// 仅投影自动化泳道列表（不构造音符/片段/波形/EQ/路由/场景等整工程视图态）。
    pub fn project_automation_lanes_with_folded(
        project: &YebanProjectV1,
        folded: &HashSet<String>,
    ) -> Result<Vec<crate::automation::AutomationLaneView>, BridgeError> {
        let rows = track_rows_with_layout(project, &TrackHeightLayout::default());
        crate::automation::project_lanes_with_rows_folded(
            project,
            &rows,
            DEFAULT_TICKS_PER_PIXEL,
            crate::automation::AUTOMATION_CURSOR_TICK,
            folded,
        )
    }

    /// 投影一个工程并按 `folded`（元素 ID 集）折叠指定自动化泳道（T-FIX-2014247）。
    pub fn from_project_with_folded(
        project: &YebanProjectV1,
        folded: &HashSet<String>,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_cursor_layout_and_selection(
            project,
            DEFAULT_TICKS_PER_PIXEL,
            crate::automation::AUTOMATION_CURSOR_TICK,
            &TrackHeightLayout::default(),
            None,
            folded,
        )
    }

    /// 投影一个工程并指定缩放（`ticks_per_pixel`），布局取默认。
    pub fn from_project_with_zoom(
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_and_cursor(
            project,
            ticks_per_pixel,
            crate::automation::AUTOMATION_CURSOR_TICK,
        )
    }

    /// 投影一个工程、指定缩放，并指定自动化"当前值"的求值 tick（布局取默认）。
    pub fn from_project_with_zoom_and_cursor(
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
        cursor_tick: u64,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_cursor_and_layout(
            project,
            ticks_per_pixel,
            cursor_tick,
            &TrackHeightLayout::default(),
        )
    }

    /// 投影一个工程并给出**轨道高度布局**（每轨基准 + 全局乘子），缩放取默认
    pub fn from_project_with_layout(
        project: &YebanProjectV1,
        layout: &TrackHeightLayout,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_cursor_and_layout(
            project,
            DEFAULT_TICKS_PER_PIXEL,
            crate::automation::AUTOMATION_CURSOR_TICK,
            layout,
        )
    }

    /// 投影一个工程、给出**横向缩放**与**轨道高度布局**（光标 tick 取默认）。
    pub fn from_project_with_zoom_and_layout(
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
        layout: &TrackHeightLayout,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_layout_and_selection(project, ticks_per_pixel, layout, None)
    }

    /// ⭐ 任务单 `#192`：投影 ＋ **选中轨**（宽度缩放 ＋ 行高布局 ＋ 光标 tick 取默认）。
    pub fn from_project_with_zoom_layout_and_selection(
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
        layout: &TrackHeightLayout,
        selected: Option<&str>,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_cursor_layout_and_selection(
            project,
            ticks_per_pixel,
            crate::automation::AUTOMATION_CURSOR_TICK,
            layout,
            selected,
            &HashSet::new(),
        )
    }

    /// 投影的本体：缩放 + 光标 tick + 轨道高度布局**全部**显式给全（选中轨取 `None`）。
    pub fn from_project_with_zoom_cursor_and_layout(
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
        cursor_tick: u64,
        layout: &TrackHeightLayout,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_cursor_layout_and_selection(
            project,
            ticks_per_pixel,
            cursor_tick,
            layout,
            None,
            &HashSet::new(),
        )
    }

    /// ⭐ 任务单 `#192`：投影的**唯一**本体 —— 缩放 + 光标 tick + 行高布局 + 选中轨全给全。
    pub fn from_project_with_zoom_cursor_layout_and_selection(
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
        cursor_tick: u64,
        layout: &TrackHeightLayout,
        selected: Option<&str>,
        folded: &HashSet<String>,
    ) -> Result<Self, BridgeError> {
        if ticks_per_pixel == 0 {
            return Err(BridgeError::ZeroTicksPerPixel);
        }

        let bar_ticks = bar_length_ticks(project.time_signature)?;
        let bar_grid =
            yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map);

        let display = display_track(project, selected);

        let rows = track_rows_with_layout(project, layout);

        let mut tracks: Vec<TrackView> = Vec::with_capacity(project.tracks.len());
        let mut track_entities: Vec<EntityId> = Vec::with_capacity(project.tracks.len());
        let mut master: Option<TrackView> = None;
        let mut clips: Vec<ClipView> = Vec::new();
        let parent_has_children: HashSet<EntityId> = project
            .tracks
            .values()
            .filter_map(|track| track.folder_id)
            .collect();

        let bus_names = build_track_bus_name_index(project);
        if let Some(track) = project.tracks.get(&project.master_bus_track_id) {
            master = Some(track_view(
                project,
                track,
                0,
                true,
                None,
                "Master".to_owned(),
                cursor_tick,
                parent_has_children.contains(&track.id),
            ));
        }
        for id in project.display_track_ids() {
            let track = some_or_continue!(project.tracks.get(&id));
            let index = tracks.len();
            let row = rows.get(index).copied();
            for placement in track.clips.values() {
                clips.push(clip_view(
                    project,
                    id,
                    placement,
                    index,
                    &track.name,
                    ticks_per_pixel,
                    row,
                )?);
            }
            let bus_name = bus_names
                .get(&track.id)
                .cloned()
                .unwrap_or_else(|| "Unrouted".to_owned());
            track_entities.push(id);
            tracks.push(track_view(
                project,
                track,
                index,
                false,
                row,
                bus_name,
                cursor_tick,
                parent_has_children.contains(&track.id),
            ));
        }
        for (index, clip) in clips.iter_mut().enumerate() {
            clip.index = index;
        }

        let mut sections = Vec::with_capacity(project.sections.len());
        for (index, section) in project.sections.values().enumerate() {
            sections.push(section_view(section, index, ticks_per_pixel)?);
        }

        let mut scenes = Vec::with_capacity(project.scenes.len());
        let mut scene_refs = Vec::with_capacity(project.scenes.len());
        for (index, scene) in project.scenes.values().enumerate() {
            scene_refs.push(scene);
            scenes.push(scene_view(scene, index));
        }

        let scene_count = scenes.len();
        let track_count = tracks.len();
        let mut session_slots = Vec::with_capacity(track_count.saturating_mul(scene_count));
        for (track_index, (track, &track_entity)) in
            tracks.iter().zip(track_entities.iter()).enumerate()
        {
            let track_ref = project.tracks.get(&track_entity);
            for (scene_index, (scene, scene_ref)) in
                scenes.iter().zip(scene_refs.iter()).enumerate()
            {
                let placement_id = scene_ref.slots.get(&track_entity).copied();
                let placement =
                    placement_id.and_then(|id| track_ref.and_then(|track| track.clips.get(&id)));
                let label = placement
                    .and_then(|placement| project.clip_pool.get(&placement.clip_id))
                    .map_or_else(String::new, |entry| entry.name.clone());
                let occupied = placement.is_some();
                session_slots.push(SessionSlotView {
                    track_index,
                    scene_index,
                    track_id: track.id.clone(),
                    scene_id: scene.id.clone(),
                    placement_id: placement_id.map(|id| id.to_canonical_string()),
                    clip_id: placement.map(|placement| placement.clip_id.to_canonical_string()),
                    label,
                    occupied,
                });
            }
        }

        let asset_pool = asset_pool_rows(project);

        let (device_track_label, devices, eq_low_gain) = device_rack_projection(display);
        let eq_device = display.and_then(channel_eq_device);
        let (eq_params, eq_cutoff) = extract_eq_params_from_device(eq_device);
        let (eq_curve_svg, eq_curve_fill_svg, eq_curve_info) =
            eq_curve_projection_from_params(eq_device.is_some(), &eq_params, eq_cutoff);
        let (sidechain_key_state, sidechain_available) = project_sidechain_key(project, display);
        let (compressor_info, compressor_available) = project_compressor_info(project, display);
        let compressor_curve_svg = project_compressor_curve(project, display);
        let (limiter_info, limiter_available) = project_limiter_info(project, display);
        let (shaper_info, shaper_available) = project_shaper_info(project, display);
        let (master_devices, master_eq_low_gain) = master_device_projection(project);
        let master_device_label = master_device_track_label(project);
        let (master_device_insert_available, master_device_insert_reason) =
            master_device_insert_availability(project);
        let (_, master_device_eq_reason) = master_device_eq_availability(project);

        let (device_insert_available, device_insert_reason) =
            device_insert_availability_on(display);
        let (clip_create_available, clip_create_reason) = clip_create_availability_on(display);

        let (instrument_install_available, instrument_install_reason) =
            instrument_install_availability_on(display);
        let instrument_label = instrument_label(display);
        let (instrument_names, sample_library_installed, sample_library_root) =
            with_library_cache(|entry| {
                (
                    std::sync::Arc::clone(&entry.names),
                    entry.installed,
                    entry.root_display.to_string(),
                )
            });
        let sample_library_notice = if sample_library_installed {
            String::new()
        } else {
            crate::samples::SAMPLE_LIBRARY_NOT_INSTALLED_HINT.to_owned()
        };
        let sample_library_download_visible = instrument_names.is_empty();

        let (sends, send_create_available, send_create_reason) =
            send_strip_projection(project, display);
        let aux_candidates = send_aux_candidates(project);
        let sending_to: BTreeSet<_> = sends.iter().map(|send| send.destination_id).collect();
        let send_aux_reasons = aux_candidates
            .iter()
            .map(|(id, _)| {
                if display.is_none() {
                    SEND_CREATE_NO_TRACK_REASON
                } else if sending_to.contains(id) {
                    SEND_CREATE_DUPLICATE_REASON
                } else {
                    ""
                }
            })
            .collect();
        let (send_aux_ids, send_aux_names): (Vec<_>, Vec<_>) = aux_candidates
            .into_iter()
            .map(|(id, name)| (id.to_canonical_string(), name))
            .unzip();
        let send_create_onestep = display.is_some() && send_aux_ids.is_empty();

        let RoutingGraphProjection {
            nodes: routing_nodes,
            edges: routing_edges,
            destinations: routing_destinations,
            destination_kinds: routing_destination_kinds,
            source_label: routing_source_label,
        } = routing_graph_projection(project, display);
        let (routing_destination_ids, routing_destination_names): (Vec<_>, Vec<_>) =
            routing_destinations
                .into_iter()
                .map(|(id, name)| (id.to_canonical_string(), name))
                .unzip();

        let macros = macro_projection(display);

        let (track_delete_available, track_delete_reason) =
            track_delete_availability_on(project, display);
        let track_create_available = track_create_available(project);
        let master_bus_label = master_bus_label(project);

        let mut clip_start_ticks: BTreeMap<EntityId, u64> = BTreeMap::new();
        for track in project.tracks.values() {
            for placement in track.clips.values() {
                clip_start_ticks
                    .entry(placement.clip_id)
                    .and_modify(|earliest| *earliest = (*earliest).min(placement.start_tick))
                    .or_insert(placement.start_tick);
            }
        }
        let mut total_notes = 0usize;
        let mut midi_clip_count = 0usize;
        for entry in project.clip_pool.values() {
            if let Some(entry_notes) = entry.content.notes() {
                midi_clip_count += 1;
                total_notes += entry_notes.len();
            }
        }
        let mut notes: Vec<NoteView> = Vec::with_capacity(total_notes);
        let mut right_edges: Vec<f32> = Vec::with_capacity(total_notes);
        let mut x_keys: Vec<(u32, u32)> = Vec::with_capacity(total_notes);
        let mut seen: HashSet<EntityId, std::hash::BuildHasherDefault<FastEntityHasher>> =
            if midi_clip_count > 1 {
                HashSet::with_capacity_and_hasher(
                    total_notes,
                    std::hash::BuildHasherDefault::default(),
                )
            } else {
                HashSet::default()
            };
        let mut notes_already_sorted = true;
        let mut all_x_nonneg_finite = true;
        let mut prev_x_bits = 0u32;
        for entry in project.clip_pool.values() {
            let entry_notes = some_or_continue!(entry.content.notes());
            let placement_start_tick = clip_start_ticks.get(&entry.id).copied().unwrap_or(0);
            let clip_id = InlineUlid::from_entity_id(entry.id);
            for note in entry_notes.values() {
                if midi_clip_count > 1 && !seen.insert(note.id) {
                    continue;
                }
                let index = notes.len();
                let nv = note_view(clip_id, note, placement_start_tick, index, ticks_per_pixel)?;
                let x = nv.x;
                let x_bits = x.to_bits();
                if !(x.is_finite() && x.is_sign_positive()) {
                    all_x_nonneg_finite = false;
                } else if index > 0 && x_bits < prev_x_bits {
                    notes_already_sorted = false;
                }
                prev_x_bits = x_bits;
                x_keys.push((x_bits, index as u32));
                right_edges.push(x + nv.width);
                notes.push(nv);
            }
        }

        let mut end_tick = 0_u64;
        for clip in &clips {
            end_tick = end_tick.max(clip.end_tick);
        }
        for section in &sections {
            end_tick = end_tick.max(section.end_tick);
        }
        let bars_in_project = match &bar_grid {
            Some(grid) => grid.bar_count_through(end_tick),
            None => end_tick.div_ceil(bar_ticks.max(1)),
        };
        let bar_count =
            usize::try_from(bars_in_project.max(MIN_BAR_COUNT as u64)).unwrap_or(MIN_BAR_COUNT);
        let bar_tick_boundaries: Vec<u64> = bar_grid.as_ref().map_or_else(Vec::new, |grid| {
            (0..bar_count)
                .map_while(|bar| grid.bar_start_tick(bar as u64))
                .collect()
        });
        let mut bar_positions = Vec::with_capacity(bar_tick_boundaries.len());
        for &tick in &bar_tick_boundaries {
            bar_positions.push(as_px(tick_to_px(tick, ticks_per_pixel)?));
        }

        let note_x_order: Vec<u32> =
            if notes.len() <= 1 || (all_x_nonneg_finite && notes_already_sorted) {
                (0..notes.len() as u32).collect()
            } else {
                radix_sort_note_x_order(&notes, x_keys, all_x_nonneg_finite)
            };
        let block_count = note_x_order.len().div_ceil(VIEW_X_BLOCK_SIZE);
        let mut note_block_max_right = Vec::with_capacity(block_count);
        let mut note_block_prefix_max = Vec::with_capacity(block_count);
        let mut running_max = f32::NEG_INFINITY;
        for chunk in note_x_order.chunks(VIEW_X_BLOCK_SIZE) {
            let mut block_max = f32::NEG_INFINITY;
            for &idx in chunk {
                let r = right_edges[idx as usize];
                if r > block_max {
                    block_max = r;
                }
            }
            if block_max > running_max {
                running_max = block_max;
            }
            note_block_max_right.push(block_max);
            note_block_prefix_max.push(running_max);
        }
        let (clip_x_order, clip_block_max_right, clip_block_prefix_max) =
            build_clip_x_index(&clips);
        let status_chord = project_chord_label_at(
            project,
            project.transport.playhead_ticks.unwrap_or(cursor_tick),
        );
        let mod_routes = project_mod_route_rows(project);
        let chord_rows = project_chord_rows(project);
        let markers = crate::host::marker_list_items_for_project(project);

        Ok(Self {
            generation: next_view_generation(),
            project_id: project.id.to_canonical_string(),
            title: project.title.clone(),
            bpm: project.bpm,
            key_signature: project.key_signature,
            status_chord,
            bpm_display: format!("{:.2}", project.bpm),
            bpm_millis: bpm_millis(project.bpm),
            count_in_bars: project.transport.count_in_bars,
            time_signature_numerator: project.time_signature.numerator,
            time_signature_denominator: project.time_signature.denominator,
            time_signature_display: format!(
                "{}/{}",
                project.time_signature.numerator, project.time_signature.denominator
            ),
            bar_grid: bar_grid.map(std::sync::Arc::new),
            has_meter_changes: !project.time_signature_map.is_empty(),
            audio_config_display: self::audio_config_display(
                project.audio_config.sample_rate,
                project.audio_config.bit_depth,
            ),
            ppq: PPQ,
            ticks_per_pixel,
            bar_length_ticks: bar_ticks,
            content_end_tick: end_tick,
            collapsed: tracks.iter().map(|track| track.folder_collapsed).collect(),
            tracks,
            master,
            clips,
            sections,
            markers,
            scenes,
            session_slots,
            launch_quantization: project.transport.launch_quantization,
            current_scene: None,
            asset_pool,
            selected_track: display.map(|track| track.id.to_canonical_string()),
            device_track_label,
            devices,
            master_devices,
            master_device_label,
            master_device_insert_available,
            master_device_insert_reason,
            master_eq_low_gain,
            master_device_eq_reason,
            eq_low_gain,
            eq_curve_svg,
            eq_curve_fill_svg,
            eq_curve_info,
            eq_curve_params: eq_device.map(|_| eq_params),
            eq_curve_cutoff: eq_cutoff,
            sidechain_key_state,
            sidechain_available,
            compressor_info,
            compressor_curve_svg,
            compressor_available,
            limiter_info,
            limiter_available,
            shaper_info,
            shaper_available,
            device_insert_available,
            device_insert_reason,
            clip_create_available,
            clip_create_reason,
            instrument_label,
            instrument_names,
            instrument_install_available,
            instrument_install_reason,
            sample_library_installed,
            sample_library_notice,
            sample_library_download_visible,
            sample_library_root,
            sends,
            macros,
            mod_routes,
            chord_rows,
            send_aux_ids,
            send_aux_names,
            send_aux_reasons,
            send_create_available,
            send_create_reason,
            send_create_onestep,
            routing_nodes,
            routing_edges,
            routing_destination_ids,
            routing_destination_names,
            routing_destination_kinds,
            routing_source_label,
            track_count_label: format!("共 {} 条轨", project.tracks.len()),
            track_create_available,
            master_bus_label,
            track_delete_available,
            track_delete_reason,
            note_x_order,
            note_block_max_right,
            note_block_prefix_max,
            clip_x_order,
            clip_block_max_right,
            clip_block_prefix_max,
            notes,
            bar_ticks: bar_tick_boundaries,
            bar_positions,
            automation_lanes: crate::automation::project_lanes_with_rows_folded(
                project,
                &rows,
                ticks_per_pixel,
                cursor_tick,
                folded,
            )?,
        })
    }

    /// P3 按域增量刷新心跳投影副本：当轨道拓扑、剪辑/段落数量、缩放与拍号图未变时，
    /// 原地仅刷新走带标量、`content_end_tick`、轨道/主总线混音视图与自动化泳道，
    /// Fast selection-only refresh: updates all track-dependent `DEVICES_ROUTING`
    /// fields (rack, EQ curve, dynamics, sidechain, instrument, sends) without
    /// rebuilding clips, notes, session slots, or asset pool.
    pub fn refresh_selection_in_place(
        &mut self,
        project: &YebanProjectV1,
        selected: Option<&str>,
    ) -> bool {
        let display_ids = project.display_track_ids();
        let topology_ok = self.project_id.parse::<EntityId>().ok() == Some(project.id)
            && self.tracks.len() == display_ids.len()
            && self
                .tracks
                .iter()
                .zip(display_ids.iter())
                .all(|(tv, id)| tv.id.parse::<EntityId>().ok() == Some(*id));
        if !topology_ok {
            return false;
        }
        let display = selected
            .and_then(|s| s.parse::<EntityId>().ok())
            .and_then(|tid| project.track(&tid).ok());
        let (device_track_label, devices, eq_low_gain) = device_rack_projection(display);
        let eq_device = display.and_then(channel_eq_device);
        let (eq_params, eq_cutoff) = extract_eq_params_from_device(eq_device);
        let (eq_curve_svg, eq_curve_fill_svg, eq_curve_info) =
            eq_curve_projection_from_params(eq_device.is_some(), &eq_params, eq_cutoff);
        let (sidechain_key_state, sidechain_available) = project_sidechain_key(project, display);
        let (compressor_info, compressor_available) = project_compressor_info(project, display);
        let compressor_curve_svg = project_compressor_curve(project, display);
        let (limiter_info, limiter_available) = project_limiter_info(project, display);
        let (shaper_info, shaper_available) = project_shaper_info(project, display);
        let (device_insert_available, device_insert_reason) =
            device_insert_availability_on(display);
        let (clip_create_available, clip_create_reason) = clip_create_availability_on(display);
        let (instrument_install_available, instrument_install_reason) =
            instrument_install_availability_on(display);
        let instrument_label = instrument_label(display);
        let (sends, send_create_available, send_create_reason) =
            send_strip_projection(project, display);
        let aux_candidates = send_aux_candidates(project);
        let sending_to: BTreeSet<_> = sends.iter().map(|send| send.destination_id).collect();
        let send_aux_reasons = aux_candidates
            .iter()
            .map(|(id, _)| {
                if display.is_none() {
                    SEND_CREATE_NO_TRACK_REASON
                } else if sending_to.contains(id) {
                    SEND_CREATE_DUPLICATE_REASON
                } else {
                    ""
                }
            })
            .collect();
        let (send_aux_ids, send_aux_names): (Vec<_>, Vec<_>) = aux_candidates
            .into_iter()
            .map(|(id, name)| (id.to_canonical_string(), name))
            .unzip();

        self.selected_track = display.map(|t| t.id.to_canonical_string());
        self.device_track_label = device_track_label;
        self.devices = devices;
        self.eq_low_gain = eq_low_gain;
        self.eq_curve_svg = eq_curve_svg;
        self.eq_curve_fill_svg = eq_curve_fill_svg;
        self.eq_curve_info = eq_curve_info;
        self.eq_curve_params = eq_device.map(|_| eq_params);
        self.eq_curve_cutoff = eq_cutoff;
        self.sidechain_key_state = sidechain_key_state;
        self.sidechain_available = sidechain_available;
        self.compressor_info = compressor_info;
        self.compressor_curve_svg = compressor_curve_svg;
        self.compressor_available = compressor_available;
        self.limiter_info = limiter_info;
        self.limiter_available = limiter_available;
        self.shaper_info = shaper_info;
        self.shaper_available = shaper_available;
        self.device_insert_available = device_insert_available;
        self.device_insert_reason = device_insert_reason;
        self.clip_create_available = clip_create_available;
        self.clip_create_reason = clip_create_reason;
        self.instrument_label = instrument_label;
        self.instrument_install_available = instrument_install_available;
        self.instrument_install_reason = instrument_install_reason;
        self.sends = sends;
        self.send_aux_ids = send_aux_ids;
        self.send_aux_names = send_aux_names;
        self.send_aux_reasons = send_aux_reasons;
        self.send_create_available = send_create_available;
        self.send_create_reason = send_create_reason;
        true
    }

    /// 跳过全量重建 `notes` / `clips` / `session_slots` / `asset_pool` / SVG 曲线与音色库扫描；
    /// 拓扑或缩放变化时自动回退到全量重建，保持与全量投影完全等价。
    pub fn refresh_heartbeat_domains_in_place(
        &mut self,
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
        cursor_tick: u64,
        layout: &TrackHeightLayout,
        selected: Option<&str>,
        folded: &HashSet<String>,
    ) -> Result<bool, BridgeError> {
        if ticks_per_pixel == 0 {
            return Err(BridgeError::ZeroTicksPerPixel);
        }
        let bar_ticks = bar_length_ticks(project.time_signature)?;
        let display_ids = project.display_track_ids();
        let total_clips: usize = display_ids
            .iter()
            .filter_map(|id| project.tracks.get(id))
            .map(|t| t.clips.len())
            .sum();
        let topology_unchanged = self.project_id.parse::<EntityId>().ok() == Some(project.id)
            && self.ticks_per_pixel == ticks_per_pixel
            && self.bar_length_ticks == bar_ticks
            && project.time_signature_map.is_empty() == !self.has_meter_changes
            && self.tracks.len() == display_ids.len()
            && self.clips.len() == total_clips
            && self.sections.len() == project.sections.len()
            && self
                .tracks
                .iter()
                .zip(display_ids.iter())
                .all(|(tv, id)| tv.id.parse::<EntityId>().ok() == Some(*id));

        if !topology_unchanged {
            *self = Self::from_project_with_zoom_cursor_layout_and_selection(
                project,
                ticks_per_pixel,
                cursor_tick,
                layout,
                selected,
                folded,
            )?;
            return Ok(false);
        }

        // 1. 走带与内容终点标量（O(clips + sections)，零 ClipView/NoteView 分配）
        if (self.bpm - project.bpm).abs() > f64::EPSILON {
            self.bpm = project.bpm;
            self.bpm_millis = bpm_millis(project.bpm);
            self.bpm_display = format!("{:.2}", project.bpm);
        }
        self.key_signature = project.key_signature;
        self.count_in_bars = project.transport.count_in_bars;
        self.launch_quantization = project.transport.launch_quantization;
        let mut end_tick = 0_u64;
        for id in &display_ids {
            if let Some(track) = project.tracks.get(id) {
                for placement in track.clips.values() {
                    let clip_end = placement
                        .start_tick
                        .saturating_add(placement.duration_ticks);
                    if clip_end > end_tick {
                        end_tick = clip_end;
                    }
                }
            }
        }
        for section in project.sections.values() {
            let sec_end = section.end_tick;
            if sec_end > end_tick {
                end_tick = sec_end;
            }
        }
        self.content_end_tick = end_tick;

        // 2. 轨道与主总线混音视图原地更新
        let rows = track_rows_with_layout(project, layout);
        let parent_has_children: HashSet<EntityId> = project
            .tracks
            .values()
            .filter_map(|track| track.folder_id)
            .collect();
        let bus_names = build_track_bus_name_index(project);
        if let Some(track) = project.tracks.get(&project.master_bus_track_id) {
            self.master = Some(track_view(
                project,
                track,
                0,
                true,
                None,
                "Master".to_owned(),
                cursor_tick,
                parent_has_children.contains(&track.id),
            ));
        }
        for (index, id) in display_ids.iter().enumerate() {
            if let Some(track) = project.tracks.get(id) {
                let row = rows.get(index).copied();
                let bus_name = bus_names
                    .get(&track.id)
                    .cloned()
                    .unwrap_or_else(|| "Unrouted".to_owned());
                self.tracks[index] = track_view(
                    project,
                    track,
                    index,
                    false,
                    row,
                    bus_name,
                    cursor_tick,
                    parent_has_children.contains(&track.id),
                );
            }
        }
        self.collapsed = self.tracks.iter().map(|t| t.folder_collapsed).collect();
        self.markers = crate::host::marker_list_items_for_project(project);

        // 3. 自动化泳道（仅在工程或当前视图含泳道时刷新）
        if !self.automation_lanes.is_empty()
            || project
                .tracks
                .values()
                .any(|track| !track.automation_lanes.is_empty())
        {
            self.automation_lanes = crate::automation::project_lanes_with_rows_folded(
                project,
                &rows,
                ticks_per_pixel,
                cursor_tick,
                folded,
            )?;
        }
        self.generation = next_view_generation();
        Ok(true)
    }

    /// 演示工程（`src/scene.rs` 的夹具事实源）的投影。
    #[must_use]
    pub fn demo() -> Self {
        Self::from_project(&demo_project()).expect("演示夹具必须能投影")
    }

    /// 空工程的投影：零轨道、零剪辑、零段落、零场景。
    #[must_use]
    pub fn empty() -> Self {
        Self::from_project(&YebanProjectV1::default()).expect("空工程必须能投影")
    }

    /// 走带时间码的格式化网格（由**工程拍号**推出的 `[TimecodeGrid]`）。
    #[must_use]
    pub fn timecode_grid(&self) -> Option<TimecodeGrid> {
        TimecodeGrid::from_time_signature(
            self.time_signature_numerator,
            self.time_signature_denominator,
        )
    }

    /// 将绝对 tick 格式化为走带时间码；无效拍号如实显示绝对 tick。
    #[must_use]
    pub fn timecode_at(&self, ticks: u64) -> String {
        if self.has_meter_changes && self.bar_grid.is_none() {
            return format!("tick {ticks}");
        }
        timecode_for_ticks_with_grid(self.timecode_grid(), self.bar_grid.as_deref(), ticks)
    }

    view_col!("T-FIX-2005608：每轨在父子森林中的深度（与 `tracks` 同序同长）。"; track_folder_depths => i32; tracks | track | i32::try_from(track.folder_depth).unwrap_or(i32::MAX));
    /// T-FIX-2005608：每轨折叠态（与 `tracks` 同序同长）。
    #[must_use]
    pub fn track_collapsed(&self) -> Vec<bool> {
        self.collapsed.clone()
    }
    /// 切换一轨的折叠态（视图态写入口；越界下标忽略）。
    pub fn set_track_collapsed(&mut self, index: usize, collapsed: bool) {
        if let Some(flag) = self.collapsed.get_mut(index) {
            *flag = collapsed;
        }
    }
    view_col!("非主总线轨道的名称（`[UI-GRID-001]` 轨道包头列的文本源）。"; track_names => String; tracks | track | track.name.clone());

    view_col!("每条非主总线轨道的**身份**（[`TrackView::id`]，26 字符 `EntityId` 规范文本）——"; track_ids => String; tracks | track | track.id.clone());

    view_col!("每条非主总线轨道的**行顶沿 y**（逻辑像素，前缀和）—— `.slint` 直接画它。"; track_ys => f32; tracks | track | track.y);

    view_col!("每条非主总线轨道的**行矩形高**（逻辑像素）—— `.slint` 直接画它。"; track_heights => f32; tracks | track | track.height);

    /// 编排行区的**内容高度**（逻辑像素）：最后一行底沿减行区上沿
    #[must_use]
    pub fn track_sheet_height(&self) -> f32 {
        self.tracks
            .iter()
            .map(|track| track.y + track.height)
            .fold(0.0, f32::max)
            - crate::automation::TRACK_LANE_TOP_PX
    }

    view_col!("非主总线轨道的音量显示文本（`TrackV3::volume_db` 的 `{:.1}` 形态）。"; track_volumes => String; tracks | track | track.effective_volume_display.clone());

    /// 非主总线轨道的通道条链首 trim 显示文本（`input_gain_db`，`{:.1}` dB）。
    #[must_use]
    pub fn track_trim_db(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| {
                track
                    .channel_trim_db
                    .map_or_else(|| "—".to_owned(), |db| format!("{db:.1}"))
            })
            .collect()
    }

    view_col!("非主总线轨道的静音位（进 `accessible-checked`）。"; track_mutes => bool; tracks | track | track.mute);

    view_col!("非主总线轨道的独奏位（进 `accessible-checked`）。"; track_solos => bool; tracks | track | track.solo);

    view_col!("⭐ T-FIX-2005121：每条轨有没有通道 EQ 设备（`track-eq-present` 的注入源）。"; track_eq_present => bool; tracks | track | track.channel_eq.is_some());

    /// 每条轨的通道 EQ 设备身份文本（无 EQ ⇒ `""`）。
    #[must_use]
    pub fn track_eq_device_ids(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| {
                track
                    .channel_eq
                    .as_ref()
                    .map_or_else(String::new, |eq| eq.device_id.clone())
            })
            .collect()
    }

    view_col!("每条轨 EQ 级是否开启（无 EQ ⇒ `false`）。"; track_eq_enabled => bool; tracks | track | track.channel_eq.as_ref().is_some_and(|eq| eq.enabled));

    /// 六段是否都接在设备参数上（**轨优先、段次之**：`track * 6 + band`）。
    #[must_use]
    pub fn track_eq_connected(&self) -> Vec<bool> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track
                    .channel_eq
                    .as_ref()
                    .map_or([false; CHANNEL_EQ_BAND_COUNT], |eq| {
                        eq.bands.map(|band| band.connected)
                    })
            })
            .collect()
    }

    /// 六段增益文本（`track * 6 + band`；未接入 ⇒ `""`）。
    #[must_use]
    pub fn track_eq_gains(&self) -> Vec<String> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track.channel_eq.as_ref().map_or_else(
                    || vec![String::new(); CHANNEL_EQ_BAND_COUNT],
                    |eq| {
                        eq.bands
                            .iter()
                            .map(|band| {
                                if band.connected {
                                    format!("{:.1}", band.gain)
                                } else {
                                    String::new()
                                }
                            })
                            .collect()
                    },
                )
            })
            .collect()
    }

    /// 六段频率文本（Hz；未接入 ⇒ `""`）。
    #[must_use]
    pub fn track_eq_freqs(&self) -> Vec<String> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track.channel_eq.as_ref().map_or_else(
                    || vec![String::new(); CHANNEL_EQ_BAND_COUNT],
                    |eq| {
                        eq.bands
                            .iter()
                            .map(|band| {
                                if band.connected {
                                    format!("{:.0}", band.freq)
                                } else {
                                    String::new()
                                }
                            })
                            .collect()
                    },
                )
            })
            .collect()
    }

    /// 六段 Q 文本（低 / 高架没有 Q ⇒ `""`；未接入的段同样 `""`）。
    #[must_use]
    pub fn track_eq_qs(&self) -> Vec<String> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track.channel_eq.as_ref().map_or_else(
                    || vec![String::new(); CHANNEL_EQ_BAND_COUNT],
                    |eq| {
                        eq.bands
                            .iter()
                            .map(|band| {
                                if band.connected {
                                    band.q.map_or_else(String::new, |q| format!("{q:.2}"))
                                } else {
                                    String::new()
                                }
                            })
                            .collect()
                    },
                )
            })
            .collect()
    }

    view_col!("⭐ 非主总线轨道的 **SFZ 采样器路径文本**（`track-sampler-paths` 的注入源）。"; track_sampler_paths => String; tracks | track | track.sampler_path.clone().unwrap_or_default());

    view_col!("⭐ 阶段 2：每条轨的八度覆盖是不是**自动**（未设 ⇒ 装载跑 (b) 检测）。"; track_sampler_octave_auto => bool; tracks | track | track.sampler_octave_override.is_none());

    view_col!("⭐ 阶段 2：每条轨八度覆盖的**半音值**（未设 ⇒ 0，与"; track_sampler_octave_values => i32; tracks | track | track.sampler_octave_override.unwrap_or(0));

    view_col!("⭐ 阶段 2：每条轨采样器**移位后实际覆盖键位范围**文本（`\"C2–C6\"` 形态，"; track_sampler_key_ranges => String; tracks | track | sampler_display(track).key_range_text);

    view_col!("⭐ 阶段 2：每条轨的**移位徽标种类**：0 无徽标 / 1 自动检测 / 2 手动覆盖 /"; track_sampler_shift_kinds => i32; tracks | track | sampler_display(track).shift_kind);

    view_col!("⭐ 阶段 2：徽标上的**总移位量**文本（`\"+12\"` 形态 ＝ (a) ＋ 外部移位；"; track_sampler_shift_amounts => String; tracks | track | sampler_display(track).shift_amount);

    view_col!("⭐ T-FIX-999：每条轨是否**绑定了采样器**（面板据此区分「未绑定」与"; track_sfz_report_bound => bool; tracks | track | track.sampler_path.is_some());

    view_col!("⭐ T-FIX-999：每条轨的 SFZ 装载报告文本（同一份 [`SfzLoadReport`]；"; track_sfz_report_lines => String; tracks | track | sampler_display(track).report_lines.join("\n"));

    view_col!("⭐ T-FIX-999：每条轨装载报告是否含实际告警/缺口（面板警示色）。"; track_sfz_report_issues => bool; tracks | track | sampler_display(track).report_issue);

    view_col!("⭐ T-FIX-2016008：每条轨未绑定采样器时的原因文本（已绑定 ⇒ 空串，面板沿用装载报告行）。"; track_sfz_report_unbound_reasons => String; tracks | track | sfz_report_unbound_reason(track));

    view_col!("⭐ T-FIX-2016008：每条轨是否可在 SFZ 报告行上一键绑定采样器（MIDI 轨、无采样器、无乐器设备）。"; track_sfz_report_can_bind => bool; tracks | track | track.kind == "midi" && track.sampler_path.is_none() && !track.has_instrument_device);

    view_col!("⭐ T-FIX-2016008：每条轨是否可在 SFZ 报告行上试听（MIDI 轨，且已绑定采样器或有乐器设备）。"; track_sfz_report_can_audition => bool; tracks | track | track.kind == "midi" && (track.sampler_path.is_some() || track.has_instrument_device));

    view_col!("⭐ T-FIX-2016790：每条轨是否有缺失样本（面板显示重新指定/打开目录修复入口）。"; track_sfz_report_has_missing_samples => bool; tracks | track | sampler_display(track).has_missing_samples);

    /// 一次性提取全部 5 列采样器显示数据（每轨仅查表一次，避免 `apply_view` 重复 5 次加锁与深拷贝）。
    #[must_use]
    pub fn track_sampler_display_columns(&self) -> SamplerDisplayColumns {
        let len = self.tracks.len();
        let mut cols = SamplerDisplayColumns {
            key_ranges: Vec::with_capacity(len),
            shift_kinds: Vec::with_capacity(len),
            shift_amounts: Vec::with_capacity(len),
            report_lines: Vec::with_capacity(len),
            report_issues: Vec::with_capacity(len),
            report_has_missing_samples: Vec::with_capacity(len),
        };
        for track in &self.tracks {
            let display = sampler_display(track);
            cols.key_ranges.push(display.key_range_text);
            cols.shift_kinds.push(display.shift_kind);
            cols.shift_amounts.push(display.shift_amount);
            cols.report_lines.push(display.report_lines.join("\n"));
            cols.report_issues.push(display.report_issue);
            cols.report_has_missing_samples
                .push(display.has_missing_samples);
        }
        cols
    }

    view_col!("段落名（章节卡片文本源）。"; section_names => String; sections | section | section.name.clone());

    view_col!("场景名（Session 视图文本源）。"; scene_names => String; scenes | scene | scene.name.clone());

    view_col!("Session 插槽格的显示名（轨优先顺序，与 [`Self::session_slots`] 同序）。"; session_slot_labels => String; session_slots | slot | slot.label.clone());

    view_col!("每格是否真的装了片段（唯一占用判据；空槽位恒 `false`）。"; session_slot_occupied => bool; session_slots | slot | slot.occupied);

    /// 按 (轨序号, 场景序号) 读一格投影；任一下标越界返回 `None`。
    #[must_use]
    pub fn session_slot_at(
        &self,
        track_index: usize,
        scene_index: usize,
    ) -> Option<&SessionSlotView> {
        let scene_count = self.scenes.len();
        if scene_count == 0 {
            return None;
        }
        self.session_slots.get(
            track_index
                .checked_mul(scene_count)?
                .checked_add(scene_index)?,
        )
    }

    view_col!("场景色标 RGB（非法 / 缺失已回退到 [`DEFAULT_TRACK_COLOR`]）。"; scene_colors => RgbColor; scenes | scene | scene.color_rgb);

    view_col!("场景色标的规范化文本（`#RRGGBB`，回退色也在内）。"; scene_color_labels => String; scenes | scene | scene.color_hex.clone());

    /// ⭐ 任务单 `#283`："当前场景"的**视图内序号**；`None` ⇒ `-1`。
    #[must_use]
    pub fn current_scene_index(&self) -> i32 {
        self.current_scene
            .as_ref()
            .map_or(-1, CurrentScene::ui_index)
    }

    view_col!("素材池每一行的显示名（与下面两个数组**同索引集**）。"; asset_pool_names => String; asset_pool | row | row.name.clone());

    view_col!("素材池每一行的内容类型（`\"音频\"` / `\"MIDI\"`）。"; asset_pool_kinds => String; asset_pool | row | row.kind.clone());

    view_col!("素材池每一行**拿得到**的字段（音频：字节数／资产前缀／增益；MIDI：音符条数）。"; asset_pool_details => String; asset_pool | row | row.detail.clone());

    view_col!("素材池每一行的整串无障碍标签（注册表与运行时两侧共用）。"; asset_pool_labels => String; asset_pool | row | row.label.clone());

    view_col!("设备机架每一格的显示名（与下面三个数组**同索引集**）。"; device_names => String; devices | row | row.name.clone());

    view_col!("设备机架每一格的**设备身份**（26 字符 `EntityId` 文本，与上面数组**同索引集**）。"; device_ids => String; devices | row | row.device_id.clone());

    view_col!("设备机架每一格的旁通位（`DeviceDefinition::bypassed`，⛔ 不是界面状态）。"; device_bypassed => bool; devices | row | row.bypassed);

    view_col!("设备机架每一格的**已识别**参数读数（空串 = 这一台没有已识别参数）。"; device_recognised => String; devices | row | row.recognised.clone());

    view_col!("设备机架每一格的**未识别**参数读数（空串 = 全部参数都被引擎认）。"; device_unrecognised => String; devices | row | row.unrecognised.clone());

    view_col!("⭐ **实时执行口径**（ISS-MX4ODDR1-B73574）：每台外置插件卡的可见标记。"; device_live_notes => String; devices | row | row.live_note.clone());

    /// 设备卡旋钮：每台**第一 / 第二可写且已识别**参数（与 [`Self::device_names`]
    #[must_use]
    pub fn device_params(&self) -> Vec<crate::ui::DeviceParamView> {
        device_params_for_rows(&self.devices)
    }

    view_col!("⭐ T-FIX-2005134：每台外置插件的**延迟读数**（`\"延迟 0 采样\"`；内建设备空串）。"; device_latencies => String; devices | row | row.latency.clone());

    view_col!("⭐ **C2**：设备链每一格的**真实参数曲线**（420×100 SVG Path，与"; device_curve_svgs => String; devices | row | row.curve_svg.clone());

    view_col!("⭐ 任务单 `#180`：**主总线**设备链每一格的显示名（与下面三个数组**同索引集**）。"; master_device_names => String; master_devices | row | row.name.clone());

    view_col!("⭐ 任务单 `#180`：主总线每一格的**设备身份**（26 字符文本）—— 删除按钮只报它，"; master_device_ids => String; master_devices | row | row.device_id.clone());

    view_col!("⭐ 任务单 `#180`：主总线每一格的**已识别**参数读数（空串 = 这一台没有）。"; master_device_recognised => String; master_devices | row | row.recognised.clone());

    view_col!("⭐ 任务单 `#180`：主总线每一格的**未识别**参数读数（空串 = 全部参数都被引擎认）。"; master_device_unrecognised => String; master_devices | row | row.unrecognised.clone());

    view_col!("⭐ 任务单 `#181`：主总线每一格的**旁通位**（`DeviceDefinition::bypassed`，"; master_device_bypassed => bool; master_devices | row | row.bypassed);

    /// ⭐ 任务单 `#181`：主总线**有没有**可编辑的 `eq_low_gain`
    #[must_use]
    pub fn master_device_eq_available(&self) -> bool {
        self.master_eq_low_gain.is_some()
    }

    /// ⭐ 任务单 `#181`：主总线 EQ 滑块的当前值 (dB)；没有目标时给 `0.0`
    #[must_use]
    pub fn master_device_eq_gain_db(&self) -> f32 {
        self.master_eq_low_gain
            .as_ref()
            .map_or(0.0, |eq| eq.value_db)
    }

    /// ⭐ 任务单 `#181`：主总线 EQ 滑块值域下界 (dB)；没有目标时给 `0.0`。
    #[must_use]
    pub fn master_device_eq_min_db(&self) -> f32 {
        self.master_eq_low_gain.as_ref().map_or(0.0, |eq| eq.min_db)
    }

    /// ⭐ 任务单 `#181`：主总线 EQ 滑块值域上界 (dB)；没有目标时给 `0.0`。
    #[must_use]
    pub fn master_device_eq_max_db(&self) -> f32 {
        self.master_eq_low_gain.as_ref().map_or(0.0, |eq| eq.max_db)
    }

    /// ⭐ 任务单 `#182`：**主总线** EQ 那一格的**设备身份**（`""` = 没有目标）。
    #[must_use]
    pub fn master_device_eq_device_id(&self) -> String {
        self.master_eq_low_gain
            .as_ref()
            .map_or_else(String::new, |eq| eq.device_id.clone())
    }

    /// 本轨**有没有**可编辑的 `eq_low_gain`（`.slint` 的 `device-eq-available`）。
    #[must_use]
    pub fn device_eq_available(&self) -> bool {
        self.eq_low_gain.is_some()
    }

    /// 滑块当前值 (dB)；没有目标时给 `0.0`（配合 [`Self::device_eq_available`] 读）。
    #[must_use]
    pub fn device_eq_gain_db(&self) -> f32 {
        self.eq_low_gain.as_ref().map_or(0.0, |eq| eq.value_db)
    }

    /// 滑块值域下界 (dB)；没有目标时给 `0.0`。
    #[must_use]
    pub fn device_eq_min_db(&self) -> f32 {
        self.eq_low_gain.as_ref().map_or(0.0, |eq| eq.min_db)
    }

    /// 滑块值域上界 (dB)；没有目标时给 `0.0`。
    #[must_use]
    pub fn device_eq_max_db(&self) -> f32 {
        self.eq_low_gain.as_ref().map_or(0.0, |eq| eq.max_db)
    }

    /// ⭐ 任务单 `#182`：展示轨 EQ 那一格的**设备身份**（`""` = 没有目标）。
    #[must_use]
    pub fn device_eq_device_id(&self) -> String {
        self.eq_low_gain
            .as_ref()
            .map_or_else(String::new, |eq| eq.device_id.clone())
    }

    /// 频响曲线的 SVG Path 指令。
    #[must_use]
    pub fn eq_curve_svg(&self) -> &str {
        &self.eq_curve_svg
    }

    /// 频响曲线填充面积的 SVG Path 指令。
    #[must_use]
    pub fn eq_curve_fill_svg(&self) -> &str {
        &self.eq_curve_fill_svg
    }

    /// 频响曲线各频段参数读数。
    #[must_use]
    pub fn eq_curve_info(&self) -> &str {
        &self.eq_curve_info
    }

    /// 按当前语言重算 EQ 读数；注入路径用它，避免投影早于 `apply_language`
    #[must_use]
    pub fn eq_curve_info_in(&self, lang: crate::cli::Language) -> String {
        match self.eq_curve_params {
            Some(params) => format_eq_curve_info_in(lang, &params, self.eq_curve_cutoff),
            None => crate::i18n::tr_in(lang, EQ_FLAT_RESPONSE_MSGID).to_owned(),
        }
    }

    /// 按界面语言格式化展示轨侧链键源标签。
    #[must_use]
    pub fn sidechain_key_label_in(&self, lang: crate::cli::Language) -> String {
        self.sidechain_key_state.label(lang)
    }

    /// 侧链切换是否可用。
    #[must_use]
    pub fn sidechain_available(&self) -> bool {
        self.sidechain_available
    }

    /// 压缩器参数与衰减读数。
    #[must_use]
    pub fn compressor_info(&self) -> &str {
        &self.compressor_info
    }

    /// 压缩器是否可用。
    #[must_use]
    pub fn compressor_available(&self) -> bool {
        self.compressor_available
    }

    /// 总线压缩器传递曲线（无压缩器时为空串）。
    #[must_use]
    pub fn compressor_curve_svg(&self) -> &str {
        &self.compressor_curve_svg
    }

    /// 限制器门限与 True-Peak 状态。
    #[must_use]
    pub fn limiter_info(&self) -> &str {
        &self.limiter_info
    }

    /// 限制器是否可用。
    #[must_use]
    pub fn limiter_available(&self) -> bool {
        self.limiter_available
    }

    /// 瞬态塑形器参数读数。
    #[must_use]
    pub fn shaper_info(&self) -> &str {
        &self.shaper_info
    }

    /// 瞬态塑形器是否可用。
    #[must_use]
    pub fn shaper_available(&self) -> bool {
        self.shaper_available
    }

    view_col!("发送条每一行的**路由边身份**（与下面三个数组**同索引集**）。"; send_edge_ids => String; sends | row | row.edge_id.clone());

    view_col!("发送条每一行的目的地显示名。"; send_destination_names => String; sends | row | row.destination_name.clone());

    view_col!("发送条每一行的增益显示文本（`\"−12 dB\"` / `\"单位增益\"`）。"; send_gain_labels => String; sends | row | row.gain_display.clone());

    /// 路由图每一行的节点标签（`"{名} · {类型}"`）。
    #[must_use]
    pub fn routing_node_labels(&self) -> Vec<String> {
        self.routing_nodes
            .iter()
            .map(RoutingNodeView::label)
            .collect()
    }

    view_col!("路由图每一行的节点身份（与 [`Self::routing_node_labels`] 同索引集）。"; routing_node_ids => String; routing_nodes | node | node.id.clone());

    /// 路由图每一行的边标签（`"{源} → {目标} · {类型} · {增益}"`，不含身份文本）。
    #[must_use]
    pub fn routing_edge_labels(&self) -> Vec<String> {
        self.routing_edges
            .iter()
            .map(RoutingEdgeView::label)
            .collect()
    }

    view_col!("路由图每一行的边身份（与 [`Self::routing_edge_labels`] 同索引集）。"; routing_edge_ids => String; routing_edges | edge | edge.edge_id.clone());

    view_col!("路由图每一行的边类型短码（`\"output\"` / `\"bus-output\"` / `\"send\"` / `\"sidechain\"`）。"; routing_edge_kinds => String; routing_edges | edge | edge.kind_code().to_owned());

    view_col!("发送条每一行的滑块位置 (dB) —— `None`（单位增益）在这里落到 **0 dB**。"; send_gain_dbs => f32; sends | row | row.gain_db.unwrap_or(0.0));

    /// 发送增益的值域下界 (dB) —— **模型给的**（[`send_gain_range`]）。
    #[must_use]
    pub fn send_gain_min_db(&self) -> f32 {
        send_gain_range().0
    }

    /// 发送增益的值域上界 (dB) —— **模型给的**（[`send_gain_range`]）。
    #[must_use]
    pub fn send_gain_max_db(&self) -> f32 {
        send_gain_range().1
    }

    view_col!("宏面板每一行的宏名（与下面两个数组**同索引集**）。"; macro_names => String; macros | row | row.name.clone());

    view_col!("宏面板每一行的位置 0.0..=1.0（滑块位置就是它）。"; macro_values => f32; macros | row | row.value);

    view_col!("宏面板每一行的位置显示文本（`\"0%\"..\"100%\"`）。"; macro_value_labels => String; macros | row | row.value_display.clone());

    /// 宏面板每一行的**级联去向**摘要（`"音量 +6 · 声相 -0.5"`；没有映射 ⇒ 空串）。
    #[must_use]
    pub fn macro_mapping_summaries(&self) -> Vec<String> {
        self.macros
            .iter()
            .map(MacroRowView::mapping_summary)
            .collect()
    }

    view_col!("剪辑摆放身份（`clip-{ulid}-header` 的 `{ulid}` 段）。"; clip_ulids => String; clips | clip | clip.placement_id.clone());

    view_col!("剪辑标签（`\"{轨道} · {片段}\"`）。"; clip_labels => String; clips | clip | clip.label.clone());

    view_col!("剪辑内容类型（`\"midi\"` / `\"audio\"`）。"; clip_contents => &'static str; clips | clip | clip.content);

    view_col!("剪辑片段显示名（`ClipPoolEntry::name`）。"; clip_names => String; clips | clip | clip.clip_name.clone());

    view_col!("非主总线轨道的类型（`\"midi\"` / `\"audio\"` / `\"aux-return\"`）。"; track_kinds => &'static str; tracks | track | track.kind);

    view_col!("每条摆放的**静音态**（与 [`Self::clip_ulids`] **同序同长**，来源是"; clip_mutes => bool; clips | clip | clip.muted);

    /// 选中的**摆放身份** → 它引用的**片段池条目身份**（[`Self::visible_notes_scoped`] 的作用域）。
    #[must_use]
    pub fn clip_scope_for_placement(&self, placement_id: &str) -> Option<&str> {
        if placement_id.is_empty() {
            return None;
        }
        self.clips
            .iter()
            .find(|clip| clip.placement_id == placement_id)
            .map(|clip| clip.clip_id.as_str())
    }

    view_col!("剪辑相对 x（逻辑像素）。"; clip_positions => f32; clips | clip | clip.x);

    view_col!("剪辑宽度（逻辑像素）。"; clip_widths => f32; clips | clip | clip.width);

    view_col!("剪辑块顶沿的相对 y（逻辑像素）—— 由所在行的 [`RowGeometry::clip_y`] 给出。"; clip_ys => f32; clips | clip | clip.y);

    view_col!("剪辑块高（逻辑像素）—— 由所在行的 [`RowGeometry::clip_height`] 给出。"; clip_heights => f32; clips | clip | clip.height);

    view_col!("音符块左沿 x（逻辑像素，`tick_to_px(start_tick)`）。"; note_positions => f32; notes | note | note.x);

    /// `[ROAD-M3-002 / BASELINE-003 第一刀]` 只返回**可见水平窗口**内的音符下标（O(log N + K) 块跳扫）。
    #[must_use]
    pub fn notes_visible_in(&self, scroll_x: f32, viewport_width: f32) -> Vec<usize> {
        let left = scroll_x.max(0.0);
        let right = left + viewport_width.max(0.0);
        let end = self
            .note_x_order
            .partition_point(|index| self.notes[*index as usize].x <= right);
        if end == 0 {
            return Vec::new();
        }
        let end_blocks = end.div_ceil(VIEW_X_BLOCK_SIZE);
        let start_block = self.note_block_prefix_max[..end_blocks].partition_point(|&m| m < left);
        if start_block == end_blocks {
            return Vec::new();
        }
        let mut hits: Vec<usize> =
            Vec::with_capacity((end - start_block * VIEW_X_BLOCK_SIZE).min(1024));
        for block in start_block..end_blocks {
            if self.note_block_max_right[block] < left {
                continue;
            }
            let lo = block * VIEW_X_BLOCK_SIZE;
            let hi = (lo + VIEW_X_BLOCK_SIZE).min(end);
            for &index in &self.note_x_order[lo..hi] {
                let note = &self.notes[index as usize];
                if note.x + note.width >= left {
                    hits.push(index as usize);
                }
            }
        }
        hits.sort_unstable();
        hits
    }

    /// 全表扫描版窗口查询（索引陈旧/候选密集时的回退；结果与索引路逐字一致）。
    fn scan_clips_visible_in(&self, left: f32, right: f32) -> Vec<usize> {
        self.clips
            .iter()
            .enumerate()
            .filter(|(_, clip)| clip_in_horizontal_window(clip.x, clip.width, left, right))
            .map(|(index, _)| index)
            .collect()
    }

    /// T-FIX-2019718：只返回横向窗口 `[left, right]` 内相交的片段下标
    /// （O(log N + K) 块跳扫，下标升序 = 全表扫描的发布序）。
    ///
    /// 相交口径与 [`clip_in_horizontal_window`] 逐字一致。
    /// 索引与 `clips` 长度不一致（外部改写后未 [`Self::rebuild_clip_x_index`]）
    /// 时回退全表扫描：结果仍正确，不静默错窗。
    #[must_use]
    pub fn clips_visible_in(&self, left: f32, right: f32) -> Vec<usize> {
        if self.clip_x_order.len() != self.clips.len() {
            return self.scan_clips_visible_in(left, right);
        }
        let end = self
            .clip_x_order
            .partition_point(|index| clip_span(&self.clips[*index as usize]).0 <= right);
        if end == 0 {
            return Vec::new();
        }
        let end_blocks = end.div_ceil(VIEW_X_BLOCK_SIZE);
        let start_block = self.clip_block_prefix_max[..end_blocks].partition_point(|&m| m < left);
        if start_block == end_blocks {
            return Vec::new();
        }
        // 混合策略（T-FIX-2019718 实测）：候选密集时（各轨同 x 段）索引的
        // 命中排序比全表扫描还慢；候选超过总数 1/8 时回退扫描，稀疏长
        // 时间轴才走索引。两条路结果逐字一致。
        if end.saturating_sub(start_block * VIEW_X_BLOCK_SIZE) * 8 > self.clips.len() {
            return self.scan_clips_visible_in(left, right);
        }
        let mut hits: Vec<usize> =
            Vec::with_capacity((end - start_block * VIEW_X_BLOCK_SIZE).min(1024));
        for block in start_block..end_blocks {
            if self.clip_block_max_right[block] < left {
                continue;
            }
            let lo = block * VIEW_X_BLOCK_SIZE;
            let hi = (lo + VIEW_X_BLOCK_SIZE).min(end);
            for &index in &self.clip_x_order[lo..hi] {
                if clip_span(&self.clips[index as usize]).1 >= left {
                    hits.push(index as usize);
                }
            }
        }
        hits.sort_unstable();
        hits
    }

    /// 外部改写 `clips`（合成判据夹具）后重建片段 `x` 序索引。
    pub fn rebuild_clip_x_index(&mut self) {
        let (order, block_max_right, block_prefix_max) = build_clip_x_index(&self.clips);
        self.clip_x_order = order;
        self.clip_block_max_right = block_max_right;
        self.clip_block_prefix_max = block_prefix_max;
    }

    /// `[UI-NOTE-001]` 步骤 ①（纵向）：**当前基音下**的可见音高窗口。
    #[must_use]
    pub fn visible_pitch_range(&self, base_pitch: u8, lane_count: i32) -> (u8, u8) {
        visible_pitch_range_for(base_pitch, lane_count)
    }

    /// `[UI-NOTE-003]` **命中测试**：可见窗口内某个逻辑像素点落在哪个音符上。
    #[must_use]
    pub fn hit_test_visible(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        x: f32,
        y: f32,
        note_height: f32,
    ) -> Option<usize> {
        self.hit_test_visible_scoped(scroll_x, viewport_width, x, y, note_height, None)
    }

    /// 与 [`Self::hit_test_visible`] 同一条命中路径，外加**作用域**（片段池条目身份）。
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn hit_test_visible_scoped_with_base(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        x: f32,
        y: f32,
        note_height: f32,
        clip_scope: Option<&str>,
        base_pitch: u8,
    ) -> Option<usize> {
        let left_edge = scroll_x.max(0.0);
        let max_pitch = base_pitch
            .saturating_add((PITCH_LANE_COUNT - 1) as u8)
            .min(127);
        let candidates = self
            .notes_visible_in(scroll_x, viewport_width)
            .into_iter()
            .filter_map(|index| {
                let note = &self.notes[index];
                if note.pitch > max_pitch {
                    return None;
                }
                if clip_scope.is_some_and(|scope| note.clip_id.as_ref() != scope) {
                    return None;
                }
                let note_y = if base_pitch == PITCH_LANE_BASE {
                    note.y
                } else {
                    pitch_lane_y_with_base(note.pitch, base_pitch)
                };
                Some((index, note.x - left_edge, note.width, note_y, note_height))
            });
        pick_note_hit(candidates, x, y)
    }

    /// Clip-scoped visible note hit test using [`PITCH_LANE_BASE`].
    #[must_use]
    pub fn hit_test_visible_scoped(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        x: f32,
        y: f32,
        note_height: f32,
        clip_scope: Option<&str>,
    ) -> Option<usize> {
        self.hit_test_visible_scoped_with_base(
            scroll_x,
            viewport_width,
            x,
            y,
            note_height,
            clip_scope,
            PITCH_LANE_BASE,
        )
    }

    /// `[UI-NOTE-001]` 步骤 ①：当前视口的 **tick 范围**（`[min_tick, max_tick]`）。
    #[must_use]
    pub fn visible_tick_range(&self, scroll_x: f32, viewport_width: f32) -> (u64, u64) {
        let left = scroll_x.max(0.0);
        let right = left + viewport_width.max(0.0);
        let to_u32 = |px: f32| -> Option<u32> {
            if px.is_finite() && px >= 0.0 && px <= u32::MAX as f32 {
                Some(px as u32)
            } else {
                None
            }
        };
        let (Some(left_px), Some(right_px)) = (to_u32(left), to_u32(right)) else {
            return (0, 0);
        };
        let min_tick = px_to_tick(left_px, self.ticks_per_pixel).unwrap_or(0);
        let max_tick = px_to_tick(right_px, self.ticks_per_pixel).unwrap_or(0);
        (min_tick, max_tick)
    }

    /// 取可见窗口内的音符（**六个**平行数组共用**同一**索引集）。
    #[must_use]
    pub fn visible_notes(&self, scroll_x: f32, viewport_width: f32) -> VisibleNotes {
        self.visible_notes_scoped(scroll_x, viewport_width, None, None)
    }

    /// 与 [`Self::visible_notes`] 同一条路径，外加**作用域**（片段池条目身份）。
    #[must_use]
    pub fn visible_notes_scoped(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        clip_scope: Option<&str>,
        pitch_range: Option<(u8, u8)>,
    ) -> VisibleNotes {
        self.visible_notes_scoped_with_base(
            scroll_x,
            viewport_width,
            clip_scope,
            pitch_range,
            PITCH_LANE_BASE,
        )
    }

    /// 与 [`Self::visible_notes_scoped`] 相同，但直接按给定 `base_pitch` 计算可见音符的 `y`（避免构建全工程 BTreeMap 重投影）。
    #[must_use]
    pub fn visible_notes_scoped_with_base(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        clip_scope: Option<&str>,
        pitch_range: Option<(u8, u8)>,
        base_pitch: u8,
    ) -> VisibleNotes {
        self.visible_notes_scoped_with_base_and_clips(
            scroll_x,
            viewport_width,
            clip_scope,
            None,
            pitch_range,
            base_pitch,
        )
    }

    /// 与 [`Self::visible_notes_scoped_with_base`] 相同，并允许在分配字符串之前按轨剪辑集合过滤（免去为其它 31 条轨构造再丢弃字符串）。
    /// 按视口、片段、音高与网格高度返回可见音符下标（零字符串分配，供滚动快路径直读）。
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn visible_note_indices_scoped_with_base_and_clips_boxed(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        clip_scope: Option<&str>,
        allowed_clips: Option<&BTreeSet<&str>>,
        pitch_range: Option<(u8, u8)>,
        base_pitch: u8,
        grid_height: f32,
        note_height: f32,
    ) -> Vec<usize> {
        let mut indices = self.notes_visible_in(scroll_x, viewport_width);
        let check_box = grid_height.is_finite() && grid_height > 0.0 && note_height > 0.0;
        let custom_base = base_pitch != PITCH_LANE_BASE;
        if clip_scope.is_some() || allowed_clips.is_some() || pitch_range.is_some() || check_box {
            indices.retain(|&index| {
                let note = &self.notes[index];
                if let Some((min_pitch, max_pitch)) = pitch_range
                    && (note.pitch < min_pitch || note.pitch > max_pitch)
                {
                    return false;
                }
                if let Some(scope) = clip_scope {
                    if note.clip_id.as_ref() != scope {
                        return false;
                    }
                } else if let Some(allowed) = allowed_clips
                    && !allowed.contains(note.clip_id.as_ref())
                {
                    return false;
                }
                if check_box {
                    let y = if custom_base {
                        pitch_lane_y_with_base(note.pitch, base_pitch)
                    } else {
                        note.y
                    };
                    if !y.is_finite() || y < 0.0 || y + note_height > grid_height {
                        return false;
                    }
                }
                true
            });
        }
        indices
    }

    /// 计算单个音符在指定基准音高下的纵坐标。
    #[inline]
    #[must_use]
    pub fn note_y_with_base(&self, note_index: usize, base_pitch: u8) -> f32 {
        let note = &self.notes[note_index];
        if base_pitch != PITCH_LANE_BASE {
            pitch_lane_y_with_base(note.pitch, base_pitch)
        } else {
            note.y
        }
    }

    /// 按视口、片段范围与基准音高返回可见音符集合。
    #[must_use]
    pub fn visible_notes_scoped_with_base_and_clips(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        clip_scope: Option<&str>,
        allowed_clips: Option<&BTreeSet<&str>>,
        pitch_range: Option<(u8, u8)>,
        base_pitch: u8,
    ) -> VisibleNotes {
        let left = scroll_x.max(0.0);
        let mut indices = self.notes_visible_in(scroll_x, viewport_width);
        if clip_scope.is_some() || allowed_clips.is_some() || pitch_range.is_some() {
            indices.retain(|&index| {
                let note = &self.notes[index];
                if let Some((min_pitch, max_pitch)) = pitch_range
                    && (note.pitch < min_pitch || note.pitch > max_pitch)
                {
                    return false;
                }
                if let Some(scope) = clip_scope {
                    note.clip_id.as_ref() == scope
                } else if let Some(allowed) = allowed_clips {
                    allowed.contains(note.clip_id.as_ref())
                } else {
                    true
                }
            });
        }
        let mut out = VisibleNotes {
            clip_ids: Vec::with_capacity(indices.len()),
            positions: Vec::with_capacity(indices.len()),
            widths: Vec::with_capacity(indices.len()),
            ys: Vec::with_capacity(indices.len()),
            rows: Vec::with_capacity(indices.len()),
            ulids: Vec::with_capacity(indices.len()),
            velocities: Vec::with_capacity(indices.len()),
            has_micro_timing: Vec::with_capacity(indices.len()),
            labels: Vec::with_capacity(indices.len()),
        };
        let grid = self.timecode_grid();
        let custom_base = base_pitch != PITCH_LANE_BASE;
        for index in indices {
            let note = &self.notes[index];
            out.positions.push(note.x - left);
            out.widths.push(note.width);
            out.ys.push(if custom_base {
                pitch_lane_y_with_base(note.pitch, base_pitch)
            } else {
                note.y
            });
            out.rows.push(note.row);
            out.clip_ids.push(note.clip_id.to_string());
            out.ulids.push(note.id.as_str().to_owned());
            out.velocities.push(note.velocity_normalized);
            out.has_micro_timing.push(note.has_micro_timing);
            out.labels.push(note_accessible_label(
                note.pitch,
                note.start_tick,
                note.duration_ticks,
                grid,
            ));
        }
        out
    }

    /// Re-project a list of already-filtered visible note Y coordinates using an arbitrary
    pub fn reproject_note_ys_with_base(&self, ulids: &[String], ys: &mut [f32], base_pitch: u8) {
        if ulids.is_empty() || ys.is_empty() {
            return;
        }
        let mut pitch_by_id: std::collections::HashMap<&str, u8> =
            std::collections::HashMap::with_capacity(self.notes.len());
        for note in &self.notes {
            pitch_by_id.insert(note.id.as_str(), note.pitch);
        }
        for (id, y) in ulids.iter().zip(ys.iter_mut()) {
            if let Some(&pitch) = pitch_by_id.get(id.as_str()) {
                *y = pitch_lane_y_with_base(pitch, base_pitch);
            }
        }
    }

    view_col!("音符块宽（逻辑像素，下限 [`MIN_BLOCK_WIDTH_PX`]）。"; note_widths => f32; notes | note | note.width);

    /// 卷帘选区的完整摘要：颗数 / 音高范围 / 所在轨名 / tick 并集。
    #[must_use]
    pub fn selection_summary(&self, selected_ulids: &[String]) -> Option<SelectionSummary> {
        if selected_ulids.is_empty() {
            return None;
        }
        let mut count: usize = 0;
        let mut min_pitch: u8 = u8::MAX;
        let mut max_pitch: u8 = 0;
        let mut span: Option<(u64, u64)> = None;
        let mut clip_ids: BTreeSet<&str> = BTreeSet::new();

        if selected_ulids.len() > 4 {
            let mut wanted: std::collections::HashMap<&str, usize> =
                std::collections::HashMap::with_capacity(selected_ulids.len());
            for id in selected_ulids {
                *wanted.entry(id.as_str()).or_insert(0) += 1;
            }
            for note in &self.notes {
                let Some(&freq) = wanted.get(note.id.as_str()) else {
                    continue;
                };
                count += freq;
                min_pitch = min_pitch.min(note.pitch);
                max_pitch = max_pitch.max(note.pitch);
                span = Some(match span {
                    None => (note.start_tick, note.end_tick),
                    Some((start, end)) => (start.min(note.start_tick), end.max(note.end_tick)),
                });
                clip_ids.insert(note.clip_id.as_ref());
            }
        } else {
            for note in &self.notes {
                let freq = selected_ulids
                    .iter()
                    .filter(|id| id.as_str() == note.id.as_str())
                    .count();
                if freq == 0 {
                    continue;
                }
                count += freq;
                min_pitch = min_pitch.min(note.pitch);
                max_pitch = max_pitch.max(note.pitch);
                span = Some(match span {
                    None => (note.start_tick, note.end_tick),
                    Some((start, end)) => (start.min(note.start_tick), end.max(note.end_tick)),
                });
                clip_ids.insert(note.clip_id.as_ref());
                if count == selected_ulids.len() {
                    break;
                }
            }
        }

        let (start_tick, end_tick) = span?;
        let mut track_names: Vec<String> = self
            .clips
            .iter()
            .filter(|clip| clip_ids.contains(clip.clip_id.as_str()))
            .map(|clip| clip.track_name.clone())
            .collect();
        track_names.sort();
        track_names.dedup();

        Some(SelectionSummary {
            count: count as u32,
            min_pitch,
            max_pitch,
            track_names,
            start_tick,
            end_tick,
        })
    }

    /// 选区（`MainWindow` 的 `selected-ulids`）在**这份投影里**解析出的 tick 跨度。
    #[must_use]
    pub fn selection_tick_span(&self, selected_ulids: &[String]) -> Option<(u64, u64)> {
        if selected_ulids.is_empty() {
            return None;
        }
        let mut span: Option<(u64, u64)> = None;
        if selected_ulids.len() > 4 {
            let wanted: HashSet<&str> = selected_ulids.iter().map(String::as_str).collect();
            for note in &self.notes {
                if !wanted.contains(note.id.as_str()) {
                    continue;
                }
                span = Some(match span {
                    None => (note.start_tick, note.end_tick),
                    Some((start, end)) => (start.min(note.start_tick), end.max(note.end_tick)),
                });
            }
        } else {
            let mut matched = 0usize;
            for note in &self.notes {
                let freq = selected_ulids
                    .iter()
                    .filter(|id| id.as_str() == note.id.as_str())
                    .count();
                if freq == 0 {
                    continue;
                }
                span = Some(match span {
                    None => (note.start_tick, note.end_tick),
                    Some((start, end)) => (start.min(note.start_tick), end.max(note.end_tick)),
                });
                matched += freq;
                if matched == selected_ulids.len() {
                    break;
                }
            }
        }
        span
    }

    /// 选中剪辑（`MainWindow` 的 `selected-clip-ulids`）在**这份投影里**解析出的
    #[must_use]
    pub fn clip_selection_tick_span(
        &self,
        selected_placement_ids: &[String],
    ) -> Option<(u64, u64)> {
        if selected_placement_ids.is_empty() {
            return None;
        }
        let mut span: Option<(u64, u64)> = None;
        if selected_placement_ids.len() > 4 {
            let wanted: HashSet<&str> = selected_placement_ids.iter().map(String::as_str).collect();
            for clip in &self.clips {
                if !wanted.contains(clip.placement_id.as_str()) {
                    continue;
                }
                span = Some(match span {
                    None => (clip.start_tick, clip.end_tick),
                    Some((start, end)) => (start.min(clip.start_tick), end.max(clip.end_tick)),
                });
            }
        } else {
            let mut matched = 0usize;
            for clip in &self.clips {
                let freq = selected_placement_ids
                    .iter()
                    .filter(|id| id.as_str() == clip.placement_id.as_str())
                    .count();
                if freq == 0 {
                    continue;
                }
                span = Some(match span {
                    None => (clip.start_tick, clip.end_tick),
                    Some((start, end)) => (start.min(clip.start_tick), end.max(clip.end_tick)),
                });
                matched += freq;
                if matched == selected_placement_ids.len() {
                    break;
                }
            }
        }
        span
    }

    /// 工程的**内容末端 tick**：全部剪辑摆放与全部段落的 `end_tick` 的最大值。
    #[must_use]
    pub const fn content_end_tick(&self) -> u64 {
        self.content_end_tick
    }

    /// 工程的**可闻末端 tick**：未静音剪辑摆放的 `end_tick` 最大值。
    #[must_use]
    pub fn audible_end_tick(&self) -> u64 {
        self.clips
            .iter()
            .filter(|clip| clip.audible)
            .map(|clip| clip.end_tick)
            .max()
            .unwrap_or(0)
    }

    view_col!("音符块顶沿 y（逻辑像素，由 [`pitch_lane`] 的车道索引一次乘法得到）。"; note_ys => f32; notes | note | note.y);

    view_col!("音符的音高车道索引（0 = 最上面一条）。"; note_rows => i32; notes | note | note.row);

    view_col!("与 [`Self::notes`] 对齐的微时值标记（T-FIX-675：卷帘标记面）。"; note_has_micro_timing => bool; notes | note | note.has_micro_timing);

    view_col!("非主总线轨道的色标 RGB（非法 / 缺失已回退到 [`DEFAULT_TRACK_COLOR`]）。"; track_colors => RgbColor; tracks | track | track.color_rgb);

    view_col!("非主总线轨道的声相显示文本（`\"C\"` / `\"L50\"` / `\"R30\"`）。"; track_pans => String; tracks | track | track.effective_pan_display.clone());

    view_col!("非主总线轨道的归一化声相数值（`-1.0..=1.0`，由 `TrackView::pan_millis` 派生）。"; track_pan_values => f32; tracks | track | (track.effective_pan_millis as f32 / 1000.0).clamp(-1.0, 1.0));

    view_col!("通道条上的自动化角标（`\"READ\"` / `\"AUTO\"` / `\"\"`），与 `track-names` 同索引集。"; track_automation_badges => String; tracks | track | track.automation_badge.clone());

    view_col!("非主总线轨道的推子位置（0.0–1.0，由 `TrackV3::volume_db` 派生）。"; track_volume_fractions => f32; tracks | track | track.effective_volume_fraction);

    /// 非主总线轨道**推子应当显示的 dB**：播放期跟随 `TrackVolume` 自动化当前值，
    #[must_use]
    pub fn track_volume_mirror_at(
        &self,
        project: &YebanProjectV1,
        cursor_tick: u64,
        playing: bool,
    ) -> Vec<f32> {
        self.tracks
            .iter()
            .map(|track| {
                if !playing {
                    return track.volume_db;
                }
                let track_id = ok_or_return!(track.id.parse::<EntityId>(), track.volume_db);
                project
                    .automation_value_at(&AutomationTarget::TrackVolume { track_id }, cursor_tick)
                    .ok()
                    .flatten()
                    .unwrap_or(track.volume_db)
            })
            .collect()
    }

    view_col!("非主总线轨道的规范化色标文本（`#RRGGBB`，回退色也在内）。"; track_color_labels => String; tracks | track | track.color_hex.clone());

    view_col!("段落相对 x（逻辑像素）。"; section_positions => f32; sections | section | section.x);

    view_col!("段落卡片宽（逻辑像素）。"; section_widths => f32; sections | section | section.width);

    view_col!("段落色标 RGB（非法 / 缺失已回退到 [`DEFAULT_TRACK_COLOR`]）。"; section_colors => RgbColor; sections | section | section.color_rgb);

    view_col!("段落色标的规范化文本（`#RRGGBB`，回退色也在内）。"; section_color_labels => String; sections | section | section.color_hex.clone());

    view_col!("自动化泳道的目标键（`volume` / `pan` / `send-{edge}` / `device-{slot}-{param}` /"; automation_lane_target_keys => String; automation_lanes | lane | lane.target_key.clone());

    /// 自动化泳道所属的音轨序号（进 `track-{i}-automation-{key}-lane` 的 `{i}` 段）。
    #[must_use]
    pub fn automation_lane_track_indexes(&self) -> Vec<i32> {
        self.automation_lanes
            .iter()
            .map(|lane| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                let index = lane.track_index as i32;
                index
            })
            .collect()
    }

    view_col!("泳道的语义元素 ID（`track-{i}-automation-{key}-lane`）。"; automation_lane_element_ids => String; automation_lanes | lane | lane.element_id.clone());

    view_col!("泳道的无障碍标签（携带单位与当前值，例如 `Lead · 音量 自动化 -6.0 dB`）。"; automation_lane_labels => String; automation_lanes | lane | lane.label.clone());

    view_col!("泳道的轴文本（单位 + 量程，例如 `dB [-60.0, 12.0]`；自适应时带 ` 自适应`）。"; automation_lane_axis_labels => String; automation_lanes | lane | lane.axis_label.clone());

    view_col!("泳道带的顶沿 y（逻辑像素，画布相对）。"; automation_lane_band_ys => f32; automation_lanes | lane | lane.band_y);

    view_col!("泳道带的高度（逻辑像素）。"; automation_lane_band_heights => f32; automation_lanes | lane | lane.band_height);

    view_col!("泳道的折叠态（T-FIX-2014247）—— 界面据此隐藏曲线、画折叠开关。"; automation_lane_folded => bool; automation_lanes | lane | lane.folded);

    view_col!("泳道的读开关（`AutomationLane::read_enabled`）—— 界面据此换描边颜色。"; automation_lane_read_enabled => bool; automation_lanes | lane | lane.read_enabled);

    view_col!("泳道的角标文本（`读关` / `● 触碰` / 组合 / 空串）。"; automation_lane_badges => String; automation_lanes | lane | lane.badge.clone());

    view_col!("泳道的写模式短名（`关` / `触碰`）—— 与角标同源，供写模式按钮直接显示。"; automation_lane_write_labels => String; automation_lanes | lane | lane.write_label.to_owned());

    /// [`ViewState::automation_lane_write_labels`] 的语言化版本（T-FIX-2005668）：
    #[must_use]
    pub fn automation_lane_write_labels_in(&self, lang: crate::cli::Language) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.write_short_in(lang).to_owned())
            .collect()
    }

    view_col!("泳道的读开关短名（`读开` / `读关`）—— 与角标同源，供读开关按钮直接显示（T-FIX-2015934）。"; automation_lane_read_labels => String; automation_lanes | lane | lane.read_label.to_owned());

    /// `[ViewState::automation_lane_read_labels]` 的语言化版本（T-FIX-2015934；与 `[ViewState::automation_lane_write_labels_in]` 同序）：
    #[must_use]
    pub fn automation_lane_read_labels_in(&self, lang: crate::cli::Language) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.read_short_in(lang).to_owned())
            .collect()
    }

    /// 泳道角标的语言化版本（T-FIX-2005668；与 [`ViewState::automation_lane_badges`] 同序）。
    #[must_use]
    pub fn automation_lane_badges_in(&self, lang: crate::cli::Language) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.badge_text_in(lang))
            .collect()
    }

    /// 泳道无障碍标签的语言化版本（T-FIX-2005668；与
    #[must_use]
    pub fn automation_lane_labels_in(&self, lang: crate::cli::Language) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.label_in(lang))
            .collect()
    }

    view_col!("泳道是否未落地（T-FIX-529：实时侧没有落点 ⇒ 角标含「未落地（仅导出）」标记）。"; automation_lane_unapplied => bool; automation_lanes | lane | lane.unapplied);

    view_col!("折线的 Slint `Path` 指令（局部坐标，`M x y L x y …`；空泳道是空串）。"; automation_path_commands => String; automation_lanes | lane | lane.path_commands.clone());

    /// 规范行协议：逐字节稳定的投影快照（`BTreeMap` 顺序 + 定点浮点格式化）。
    #[must_use]
    pub fn canonical_lines(&self) -> Vec<String> {
        let mut lines = Vec::with_capacity(
            6 + self.tracks.len()
                + self.clips.len()
                + self.sections.len()
                + self.scenes.len()
                + self.notes.len()
                + self.bar_positions.len(),
        );
        lines.push(format!(
            "project id={} title={} bpm={:.6} ts={}/{} ppq={} tpp={} bar_ticks={}",
            self.project_id,
            self.title,
            self.bpm,
            self.time_signature_numerator,
            self.time_signature_denominator,
            self.ppq,
            self.ticks_per_pixel,
            self.bar_length_ticks,
        ));
        if let Some(master) = &self.master {
            lines.push(format!(
                "master id={} name={} kind={} mute={} solo={} volume_db={:.6} pan_millis={} clips={}",
                master.id,
                master.name,
                master.kind,
                master.mute,
                master.solo,
                master.volume_db,
                master.pan_millis,
                master.clip_count,
            ));
        }
        for track in &self.tracks {
            lines.push(format!(
                "track index={} id={} name={} kind={} color={} color_rgb={} mute={} solo={} solo_safe={} volume_db={:.6} pan_millis={} pan={} clips={} sampler={}",
                track.index,
                track.id,
                track.name,
                track.kind,
                track.color.as_deref().unwrap_or("-"),
                track.color_hex,
                track.mute,
                track.solo,
                track.solo_safe,
                track.volume_db,
                track.pan_millis,
                track.pan_display,
                track.clip_count,
                track.sampler_path.as_deref().unwrap_or("-"),
            ));
        }
        for clip in &self.clips {
            lines.push(format!(
                "clip index={} placement={} clip={} track={} name={} start={} end={} dur={} x={:.6} width={:.6} lane={} muted={}",
                clip.index,
                clip.placement_id,
                clip.clip_id,
                clip.track_index,
                clip.clip_name,
                clip.start_tick,
                clip.end_tick,
                clip.duration_ticks,
                clip.x,
                clip.width,
                clip.lane,
                clip.muted,
            ));
        }
        for section in &self.sections {
            lines.push(format!(
                "section index={} id={} name={} start={} end={} x={:.6} width={:.6} color={}",
                section.index,
                section.id,
                section.name,
                section.start_tick,
                section.end_tick,
                section.x,
                section.width,
                section.color.as_deref().unwrap_or("-"),
            ));
        }
        for scene in &self.scenes {
            lines.push(format!(
                "scene index={} id={} name={} tempo={} color={}",
                scene.index,
                scene.id,
                scene.name,
                scene
                    .tempo
                    .map_or_else(|| "-".to_owned(), |tempo| format!("{tempo:.6}")),
                scene.color.as_deref().unwrap_or("-"),
            ));
        }
        for note in &self.notes {
            lines.push(format!(
                "note index={} id={} clip={} start={} end={} dur={} pitch={} velocity={} norm={:.6} x={:.6} y={:.6} width={:.6} row={}",
                note.index,
                note.id,
                note.clip_id,
                note.start_tick,
                note.end_tick,
                note.duration_ticks,
                note.pitch,
                note.velocity,
                note.velocity_normalized,
                note.x,
                note.y,
                note.width,
                note.row,
            ));
        }
        for (index, x) in self.bar_positions.iter().enumerate() {
            lines.push(format!("bar index={index} x={x:.6}"));
        }
        for lane in &self.automation_lanes {
            lines.push(format!(
                "automation-lane index={} id={} target={} track={} unit={:?} domain={:.6}..{:.6} adaptive={} state={:?} read={} write={:?} cursor={} value={} static={} points={} samples={} band={:.6}+{:.6} path={}",
                lane.index,
                lane.element_id,
                lane.target_key,
                lane.track_index,
                lane.unit,
                lane.domain_min,
                lane.domain_max,
                lane.domain_adaptive,
                lane.domain_state,
                lane.read_enabled,
                lane.write_mode,
                lane.cursor_tick,
                lane.value_at_cursor
                    .map_or_else(|| "-".to_owned(), |value| format!("{value:.6}")),
                lane.static_value
                    .map_or_else(|| "-".to_owned(), |value| format!("{value:.6}")),
                lane.point_count(),
                lane.sample_count(),
                lane.band_y,
                lane.band_height,
                lane.path_commands,
            ));
            for vertex in &lane.samples {
                lines.push(format!(
                    "automation-vertex lane={} tick={} value={:.6} x={:.6} y={:.6}",
                    lane.element_id, vertex.tick, vertex.value, vertex.x, vertex.y
                ));
            }
        }
        lines
    }

    /// [`Self::canonical_lines`] 的字节形态（以 `\n` 结尾，便于 diff 与哈希）。
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut text = self.canonical_lines().join("\n");
        text.push('\n');
        text.into_bytes()
    }
}

/// `u32` 像素 → `f32`（显式转换点，集中在这里便于审查）。
fn as_px(value: u32) -> f32 {
    value as f32
}

/// `MidiNote::velocity`（0–127）→ 力度泳道用的 0.0–1.0。
fn velocity_normalized(velocity: u8) -> f32 {
    let clamped = velocity.min(yeban_model::music::MIDI_VELOCITY_MAX);
    f32::from(clamped) / f32::from(yeban_model::music::MIDI_VELOCITY_MAX)
}

/// BPM → 整数千分之一（`120.005` → `120005`）；非有限值或负值归 0。
fn bpm_millis(bpm: f64) -> u32 {
    if !bpm.is_finite() || bpm < 0.0 {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let millis = (bpm * 1000.0).round() as u64;
    u32::try_from(millis).unwrap_or(u32::MAX)
}

/// 轨道类型 → `.slint` 用的短名。
fn kind_name(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Midi => "midi",
        TrackKind::Audio => "audio",
        TrackKind::AuxReturn => "aux-return",
        TrackKind::Master => "master",
    }
}

/// 单趟预索引每条轨主输出目标总线名，消除 `ViewState` 投影时的 $O(T \times E)$ 边扫描。
fn build_track_bus_name_index(project: &YebanProjectV1) -> BTreeMap<EntityId, String> {
    let mut named: BTreeMap<EntityId, String> = BTreeMap::new();
    let mut to_master: BTreeSet<EntityId> = BTreeSet::new();
    for edge in project.routing_graph.edges.values() {
        if !matches!(
            edge.kind,
            yeban_model::project::RoutingKind::TrackToBus
                | yeban_model::project::RoutingKind::BusToMaster
        ) {
            continue;
        }
        if edge.destination_node == project.master_bus_track_id {
            to_master.insert(edge.source_node);
        } else if !named.contains_key(&edge.source_node)
            && let Some(dest) = project.tracks.get(&edge.destination_node)
        {
            named.insert(edge.source_node, dest.name.clone());
        }
    }
    for id in to_master {
        named.entry(id).or_insert_with(|| "Master".to_owned());
    }
    named
}

/// T-FIX-2006437：这条轨是否被某个祖先文件夹的折叠态隐藏。
#[must_use]
pub fn track_hidden_by_folder(project: &YebanProjectV1, track: &TrackV3) -> bool {
    let mut cursor = track.folder_id;
    for _ in 0..project.tracks.len() {
        let Some(parent_id) = cursor else { break };
        let Some(parent) = project.tracks.get(&parent_id) else {
            break;
        };
        if parent.folder_collapsed.unwrap_or(false) {
            return true;
        }
        cursor = parent.folder_id;
    }
    false
}

/// 投影一条轨道。
#[allow(clippy::too_many_arguments)]
fn track_view(
    project: &YebanProjectV1,
    track: &TrackV3,
    index: usize,
    is_master: bool,
    row: Option<RowGeometry>,
    bus_name: String,
    cursor_tick: u64,
    has_children: bool,
) -> TrackView {
    #[allow(clippy::cast_possible_truncation)]
    let pan_millis = (f64::from(track.pan) * 1000.0).round() as i32;
    let volume_target = AutomationTarget::TrackVolume { track_id: track.id };
    let pan_target = AutomationTarget::TrackPan { track_id: track.id };
    let volume_automation = project
        .automation_value_at(&volume_target, cursor_tick)
        .ok()
        .flatten();
    let pan_automation = project
        .automation_value_at(&pan_target, cursor_tick)
        .ok()
        .flatten();
    let automation_read = track
        .automation_lanes
        .values()
        .any(|lane| lane.read_enabled);
    let automation_badge = if automation_read {
        "READ".to_owned()
    } else if track.automation_lanes.is_empty() {
        String::new()
    } else {
        "AUTO".to_owned()
    };
    let effective_volume_db = volume_automation.unwrap_or(track.volume_db);
    #[allow(clippy::cast_possible_truncation)]
    let effective_pan_millis =
        pan_automation.map_or(pan_millis, |pan| (f64::from(pan) * 1000.0).round() as i32);
    let color_rgb = track_color_or_default(track.color.as_deref());
    let (y, height, row_height_px) = row.map_or((0.0, 0.0, 0), |row| {
        (row.y, row.drawn_height(), row.height_px)
    });
    let volume_display = format!("{:.1}", track.volume_db);
    let effective_volume_display = if effective_volume_db.to_bits() == track.volume_db.to_bits() {
        volume_display.clone()
    } else {
        format!("{effective_volume_db:.1}")
    };
    let pan_disp = pan_display(pan_millis);
    let effective_pan_display = if effective_pan_millis == pan_millis {
        pan_disp.clone()
    } else {
        pan_display(effective_pan_millis)
    };
    TrackView {
        index,
        id: track.id.to_canonical_string(),
        name: track.name.clone(),
        kind: kind_name(track.kind),
        color: track.color.clone(),
        color_rgb,
        color_hex: color_rgb.to_hex(),
        mute: track.mute,
        solo: track.solo,
        solo_safe: track.solo_safe,
        invert_polarity: track.invert_polarity.unwrap_or(false),
        folder_id: track.folder_id.map(|id| id.to_canonical_string()),
        folder_depth: {
            let mut depth = 0_usize;
            let mut cursor = track.folder_id;
            for _ in 0..project.tracks.len() {
                let Some(parent) = cursor else { break };
                if parent == track.id {
                    break;
                }
                depth += 1;
                cursor = project.tracks.get(&parent).and_then(|item| item.folder_id);
            }
            depth
        },
        has_children,
        folder_collapsed: track.folder_collapsed.unwrap_or(false),
        visible: !track_hidden_by_folder(project, track),
        armed: track.is_armed(),
        frozen: track.is_frozen(),
        input_routing_label: format_track_input_routing(track.input_channels),
        sampler_path: track.sampler.as_ref().map(|binding| binding.path.clone()),
        sampler_octave_override: track
            .sampler
            .as_ref()
            .and_then(|binding| binding.effective_octave_override()),
        volume_db: track.volume_db,
        volume_display,
        volume_fraction: volume_fraction(track.volume_db),
        pan_millis,
        pan_display: pan_disp,
        automation_read,
        automation_badge,
        effective_volume_db,
        effective_volume_display,
        effective_volume_fraction: volume_fraction(effective_volume_db),
        effective_pan_millis,
        effective_pan_display,
        clip_count: track.clips.len(),
        devices: track
            .devices
            .iter()
            .map(|device| device.name.clone())
            .collect(),
        has_instrument_device: track.devices.iter().any(|device| {
            matches!(
                device.kind,
                DeviceKind::InternalInstrument | DeviceKind::ExternalInstrument
            )
        }),
        channel_eq: channel_eq_view(track),
        channel_strip_params: channel_strip_extra_rows(Some(track)),
        channel_trim_db: channel_trim_db(track),
        bus_name,
        is_master,
        y,
        height,
        row_height_px,
    }
}

/// 推子的 dB 量程下界（与 `ui/console/mixer_console.slint` 的 `accessible-value-minimum` 一致）。
pub const FADER_MIN_DB: f32 = -60.0;

/// 推子的 dB 量程上界（与 `.slint` 的 `accessible-value-maximum` 一致）。
pub const FADER_MAX_DB: f32 = 6.0;

/// 音量 dB → 推子位置（0.0–1.0）。
#[must_use]
pub fn volume_fraction(volume_db: f32) -> f32 {
    if !volume_db.is_finite() {
        return 0.0;
    }
    ((volume_db - FADER_MIN_DB) / (FADER_MAX_DB - FADER_MIN_DB)).clamp(0.0, 1.0)
}

/// 声相千分之一 → 显示文本（**唯一**的声相文本实现）。///
#[must_use]
pub fn pan_display(pan_millis: i32) -> String {
    let clamped = pan_millis.clamp(-1000, 1000);
    if clamped == 0 {
        return "C".to_owned();
    }
    let percent = (clamped.abs() / 10) as u32;
    let side = if clamped < 0 { 'L' } else { 'R' };
    format!("{side}{percent}")
}

/// 仅用于临时 `EntityId` 去重集合的轻量确定性哈希（避免 SipHash 在 10 万音符投影上占 2–3ms）。
#[derive(Default)]
struct FastEntityHasher(u64);

impl std::hash::Hasher for FastEntityHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        let (chunks, remainder) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            let w = u64::from_le_bytes(chunk);
            h = (h.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in remainder {
            h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u128(&mut self, i: u128) {
        let lo = i as u64;
        let hi = (i >> 64) as u64;
        self.0 = ((self.0 ^ lo).wrapping_mul(0x517c_c1b7_2722_0a95) ^ hi)
            .wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// 投影一个 MIDI 音符：身份 / 力度来自模型，**位置**由 tick / 音高整数派生。
/// 对非负有限 `NoteView::x` 按 `(x, index)` 做 O(N) 稳定 8-bit LSD 基数排序。
/// 非负 IEEE-754 `f32` 的 `to_bits()` 与 `f32::total_cmp` 严格保序，稳定基数排序天然保持
/// 相等 `x` 的 `index` 升序；对小数组或异常浮点退回 `sort_unstable_by`。
fn radix_sort_note_x_order(
    notes: &[NoteView],
    mut src: Vec<(u32, u32)>,
    all_nonneg_finite: bool,
) -> Vec<u32> {
    let n = notes.len();
    if n < 256 || !all_nonneg_finite {
        let mut keyed: Vec<(f32, u32)> = notes
            .iter()
            .enumerate()
            .map(|(i, note)| (note.x, i as u32))
            .collect();
        keyed.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        return keyed.into_iter().map(|(_, idx)| idx).collect();
    }
    let mut counts = [[0u32; 256]; 4];
    for &(bits, _) in &src {
        counts[0][(bits & 0xFF) as usize] += 1;
        counts[1][((bits >> 8) & 0xFF) as usize] += 1;
        counts[2][((bits >> 16) & 0xFF) as usize] += 1;
        counts[3][((bits >> 24) & 0xFF) as usize] += 1;
    }
    let mut dst: Vec<(u32, u32)> = vec![(0, 0); n];
    let n_u32 = n as u32;
    for (pass, hist) in counts.iter().enumerate() {
        let shift = pass * 8;
        if hist.contains(&n_u32) {
            continue;
        }
        let mut offsets = [0usize; 256];
        let mut sum = 0usize;
        for b in 0..256 {
            offsets[b] = sum;
            sum += hist[b] as usize;
        }
        for &item in &src {
            let bucket = ((item.0 >> shift) & 0xFF) as usize;
            let pos = offsets[bucket];
            dst[pos] = item;
            offsets[bucket] = pos + 1;
        }
        std::mem::swap(&mut src, &mut dst);
    }
    src.into_iter().map(|(_, idx)| idx).collect()
}

fn note_view(
    clip_id: InlineUlid,
    note: &MidiNote,
    placement_start_tick: u64,
    index: usize,
    ticks_per_pixel: u64,
) -> Result<NoteView, BridgeError> {
    let start_tick =
        placement_start_tick
            .checked_add(note.start_tick)
            .ok_or(BridgeError::TickOverflow {
                start_tick: note.start_tick,
            })?;
    let end_tick = start_tick
        .checked_add(note.duration_ticks)
        .ok_or(BridgeError::TickOverflow { start_tick })?;
    let x = as_px(tick_to_px(start_tick, ticks_per_pixel)?);
    let x_end = as_px(tick_to_px(end_tick, ticks_per_pixel)?);
    Ok(NoteView {
        index,
        id: InlineUlid::from_entity_id(note.id),
        clip_id,
        start_tick,
        end_tick,
        duration_ticks: note.duration_ticks,
        pitch: note.pitch,
        velocity: note.velocity,
        velocity_normalized: velocity_normalized(note.velocity),
        has_micro_timing: note.micro_timing_ticks.is_some_and(|micro| micro != 0),
        x,
        width: (x_end - x).max(MIN_BLOCK_WIDTH_PX),
        row: pitch_lane(note.pitch),
        y: pitch_lane_y(note.pitch),
    })
}

/// 投影一个剪辑摆放（`index` 由调用方在收集完成后统一编号）。
fn clip_view(
    project: &YebanProjectV1,
    track_id: EntityId,
    placement: &ClipPlacement,
    track_index: usize,
    track_name: &str,
    ticks_per_pixel: u64,
    row: Option<RowGeometry>,
) -> Result<ClipView, BridgeError> {
    let start_tick = placement.start_tick;
    let end_tick = start_tick
        .checked_add(placement.duration_ticks)
        .ok_or(BridgeError::TickOverflow { start_tick })?;
    let x = as_px(tick_to_px(start_tick, ticks_per_pixel)?);
    let x_end = as_px(tick_to_px(end_tick, ticks_per_pixel)?);
    let offset = placement.offset_samples.unwrap_or(0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let dx = if offset == 0 {
        0.0
    } else {
        f64::from(offset)
            / yeban_model::time_math::samples_per_tick(
                project.bpm,
                PPQ,
                project.audio_config.sample_rate.hz(),
            )
            / ticks_per_pixel as f64
    } as f32;
    let x = (x + dx).max(0.0);
    let x_end = x_end + dx;
    let entry = project.clip_pool.get(&placement.clip_id);
    let clip_name = entry.map_or_else(String::new, |entry| entry.name.clone());
    let (content, asset_hash, gain_db, note_count, audio_stretch, audio_pitch, audio_reverse) =
        match entry.map(|entry| &entry.content) {
            Some(ClipContent::Midi { notes }) => ("midi", None, None, notes.len(), 1.0, 0.0, false),
            Some(ClipContent::Audio {
                asset,
                gain_db,
                stretch_ratio,
                pitch_shift_cents,
                reverse,
                ..
            }) => (
                "audio",
                Some(asset.to_string()),
                Some(*gain_db),
                0,
                *stretch_ratio,
                *pitch_shift_cents,
                *reverse,
            ),
            None => ("unknown", None, None, 0, 1.0, 0.0, false),
        };
    let label = if clip_name.is_empty() {
        "未命名片段".to_owned()
    } else {
        clip_name.clone()
    };
    #[allow(clippy::cast_possible_truncation)]
    let lane = track_index as i32;
    let (y, height) = row.map_or((0.0, 0.0), |row| (row.clip_y(), row.clip_height()));
    let (source_start_samples, source_frames, loop_enabled, loop_start_tick, loop_end_tick) =
        if content == "audio" {
            let frames = yeban_model::time_math::ticks_to_frames(
                placement.duration_ticks,
                project.bpm,
                PPQ,
                project.audio_config.sample_rate.hz(),
            )
            .unwrap_or(0);
            (
                placement.source_start_samples.unwrap_or(0),
                frames,
                placement.loop_config.enabled,
                placement.loop_config.start_tick,
                placement.loop_config.end_tick,
            )
        } else {
            (0, 0, false, 0, 0)
        };
    Ok(ClipView {
        index: 0,
        placement_id: placement.id.to_canonical_string(),
        clip_id: placement.clip_id.to_canonical_string(),
        track_index,
        track_name: track_name.to_owned(),
        clip_name,
        content,
        asset_hash,
        label,
        start_tick,
        end_tick,
        duration_ticks: placement.duration_ticks,
        fade_in_ticks: placement.fade_in_ticks.unwrap_or(0),
        fade_out_ticks: placement.fade_out_ticks.unwrap_or(0),
        x,
        width: (x_end - x).max(MIN_BLOCK_WIDTH_PX),
        y,
        height,
        lane,
        muted: placement.muted,
        audible: project.track_is_audible(track_id) && project.placement_is_audible(placement),
        gain_db,
        source_start_samples,
        source_frames,
        audio_stretch_ratio: audio_stretch,
        audio_pitch_shift_cents: audio_pitch,
        audio_reverse,
        loop_enabled,
        loop_start_tick,
        loop_end_tick,
        note_count,
    })
}

/// 片段增益标签文本（T-FIX-2005573：此前 `host::view_to_timeline_blocks`
pub fn clip_gain_label_text(muted: bool, gain_db: Option<f32>) -> String {
    if muted {
        return "Muted".to_owned();
    }
    let db = some_or_return!(gain_db, String::new());
    let db = if db.is_finite() { db } else { 0.0 };
    let db = if db == 0.0 { 0.0 } else { db };
    format!("{db}dB")
}

/// 投影一个段落。
fn section_view(
    section: &SectionV3,
    index: usize,
    ticks_per_pixel: u64,
) -> Result<SectionView, BridgeError> {
    let x = as_px(tick_to_px(section.start_tick, ticks_per_pixel)?);
    let x_end = as_px(tick_to_px(section.end_tick, ticks_per_pixel)?);
    let color_rgb = track_color_or_default(section.color.as_deref());
    Ok(SectionView {
        index,
        id: section.id.to_canonical_string(),
        name: section.name.clone(),
        start_tick: section.start_tick,
        end_tick: section.end_tick,
        x,
        width: (x_end - x).max(MIN_BLOCK_WIDTH_PX),
        color: section.color.clone(),
        color_rgb,
        color_hex: color_rgb.to_hex(),
    })
}

/// 投影一个场景。
fn scene_view(scene: &SceneV3, index: usize) -> SceneView {
    let color_rgb = track_color_or_default(scene.color.as_deref());
    SceneView {
        index,
        id: scene.id.to_canonical_string(),
        name: scene.name.clone(),
        tempo: scene.tempo,
        color: scene.color.clone(),
        color_rgb,
        color_hex: color_rgb.to_hex(),
    }
}

/// 音频片段在素材池里的**内容身份**：名 + 资产 + 增益 + 拉伸 + 移调。
///
/// 粘贴产生的副本与原件在这些字段上逐字节相同（[`crate::host::clipboard_paste_ops_for_entry`]
/// 只换新身份、照抄内容），折叠后摆放行为不变；任一字段不同（如改过增益）
/// 即为另一行，不会被吞掉。浮点字段按位比较——副本是逐位拷贝，同一副本
/// 必然同位；不同位模式（如 `NaN` 的两种写法）分行是安全的保守侧。
#[derive(PartialEq, Eq, Hash)]
struct AssetPoolAudioKeyRef<'a> {
    /// 显示名。
    name: &'a str,
    /// 资产哈希（CAS 键）。
    asset: &'a AssetHash,
    /// 增益的位模式。
    gain_db_bits: u32,
    /// 拉伸比的位模式。
    stretch_ratio_bits: u32,
    /// 移调的位模式。
    pitch_shift_cents_bits: u32,
}

/// 素材池的行源：把 `clip_pool` 折叠成去重后的（代表条目，折叠进该行的片段数）序列。
///
/// 音频片段按 [`AssetPoolAudioKeyRef`] 折叠——粘贴副本与原件同行，行内记数（借用键零堆分配）；
/// MIDI 片段没有资产可认，每条各占一行。顺序 = 代表条目的 `BTreeMap` 键序
/// （首次出现序），是 [`asset_pool_rows`] 与 [`asset_pool_clip_id_at`] 的
/// **唯一**键序来源（T-FIX-2015986：此前两处各自遍历 `clip_pool`，一行一
/// 副本，素材计数随粘贴次数膨胀）。
fn asset_pool_entries(project: &YebanProjectV1) -> Vec<(&ClipPoolEntry, usize)> {
    let mut rows: Vec<(&ClipPoolEntry, usize)> = Vec::with_capacity(project.clip_pool.len());
    let mut audio_seen: HashMap<AssetPoolAudioKeyRef<'_>, usize> =
        HashMap::with_capacity(project.clip_pool.len());
    for entry in project.clip_pool.values() {
        if let ClipContent::Audio {
            asset,
            gain_db,
            stretch_ratio,
            pitch_shift_cents,
            ..
        } = &entry.content
        {
            let key = AssetPoolAudioKeyRef {
                name: entry.name.as_str(),
                asset,
                gain_db_bits: gain_db.to_bits(),
                stretch_ratio_bits: stretch_ratio.to_bits(),
                pitch_shift_cents_bits: pitch_shift_cents.to_bits(),
            };
            if let Some(&index) = audio_seen.get(&key) {
                rows[index].1 += 1;
                continue;
            }
            audio_seen.insert(key, rows.len());
        }
        rows.push((entry, 1));
    }
    rows
}

/// 把 `clip_pool` 投影成素材池面板的行（代表条目的 `BTreeMap` 键序 = 身份升序）。
///
/// 同一音频资产的粘贴副本只占一行（T-FIX-2015986：此前一行一副本，1 导入 +
/// 4 粘贴显示 6 条、5 条同名）；折叠数大于 1 时行内注明引用数。
fn asset_pool_rows(project: &YebanProjectV1) -> Vec<AssetPoolRowView> {
    asset_pool_rows_in(project, crate::host::current_language())
}

/// [`asset_pool_rows`] 的指定语言版本（T-FIX-2020587）：类型标签 / 字节数 / 音符条数 /
/// 引用数都按 `lang` 查表，不再把中文写死在行元数据里。
#[must_use]
pub fn asset_pool_rows_in(
    project: &YebanProjectV1,
    lang: crate::cli::Language,
) -> Vec<AssetPoolRowView> {
    let mut rows = Vec::with_capacity(project.clip_pool.len());
    for (entry, copies) in asset_pool_entries(project) {
        let (kind, mut detail) = match &entry.content {
            ClipContent::Audio { asset, gain_db, .. } => {
                let prefix: String = asset.to_string().chars().take(ASSET_PREFIX_CHARS).collect();
                let gain = format!("{gain_db:.1}");
                let detail = match project.assets.get(asset) {
                    Some(meta) => crate::i18n::trf_in(
                        lang,
                        "{} 字节 · {}… · {} dB",
                        &[meta.byte_len.to_string(), prefix, gain],
                    ),
                    None => crate::i18n::trf_in(lang, "字节数未知 · {}… · {} dB", &[prefix, gain]),
                };
                (crate::i18n::tr_in(lang, "音频"), detail)
            }
            ClipContent::Midi { notes } => (
                crate::i18n::tr_in(lang, "MIDI"),
                crate::i18n::trf_in(lang, "音符 {} 条", &[notes.len().to_string()]),
            ),
        };
        if copies > 1 {
            detail.push_str(&crate::i18n::trf_in(
                lang,
                " · 引用 {} 个片段",
                &[copies.to_string()],
            ));
        }
        let label = format!("{} · {} · {}", entry.name, kind, detail);
        rows.push(AssetPoolRowView {
            clip_id: entry.id.to_canonical_string(),
            name: entry.name.clone(),
            kind,
            detail,
            label,
        });
    }
    rows
}

/// 素材池面板第 `index` 行对应的片段身份（与 [`asset_pool_rows`] **同一键序**，
/// 即 [`asset_pool_entries`] 的折叠序列；折叠行的代表是该组键序最小的条目，
/// 也就是最早创建的那份——粘贴副本的身份更新，不会抢走代表位）。
#[must_use]
pub fn asset_pool_clip_id_at(project: &YebanProjectV1, index: usize) -> Option<String> {
    asset_pool_entries(project)
        .into_iter()
        .nth(index)
        .map(|(entry, _)| entry.id.to_canonical_string())
}

/// **兜底**展示轨 —— 身份序（`BTreeMap` 键序）第一条**非主总线**轨。
#[must_use]
pub fn device_rack_track(project: &YebanProjectV1) -> Option<&TrackV3> {
    project
        .tracks
        .values()
        .find(|track| track.id != project.master_bus_track_id)
}

/// ⭐ 任务单 `#192`：面板服务的那条轨 —— **唯一**的"选中轨 or 兜底"解析实现。
#[must_use]
pub fn display_track<'a>(
    project: &'a YebanProjectV1,
    selected: Option<&str>,
) -> Option<&'a TrackV3> {
    selected
        .and_then(|text| text.parse::<EntityId>().ok())
        .and_then(|id| project.tracks.get(&id))
        .filter(|track| track.id != project.master_bus_track_id)
        .or_else(|| device_rack_track(project))
}

/// ⭐ 任务单 `#180`：**主总线**那条轨 —— 设备增删的第二个（也是最后一个）目标。
#[must_use]
pub fn master_device_track(project: &YebanProjectV1) -> Option<&TrackV3> {
    project
        .tracks
        .get(&project.master_bus_track_id)
        .filter(|track| track.kind == TrackKind::Master)
}

/// 取契约里某个**规范参数名**的 spec；契约缺失时响亮 panic（⛔ 不静默默认）。
fn effect_param_spec(canonical_name: &str) -> &'static crate::effect_params::EffectParam {
    crate::effect_params::recognise(canonical_name)
        .map(|(_, spec)| spec)
        .unwrap_or_else(|| panic!("effect_params 契约缺少规范参数 {canonical_name}"))
}

/// 从设备参数里按**契约**取规范名的值（同时认规范名与 alias，大小写不敏感）。
fn effect_param_value(device: &DeviceDefinition, canonical_name: &str) -> Option<f32> {
    device.params.iter().find_map(|param| {
        let (_, spec) = crate::effect_params::recognise(&param.name)?;
        (spec.name == canonical_name).then_some(param.value)
    })
}

/// 契约数值的 `f32` 投影；缺省/端点不在这里另写一份。
#[allow(clippy::cast_possible_truncation)] // 契约值都是小范围 dB / 比值字面量
fn contract_f32(value: f64, what: &str) -> f32 {
    assert!(
        value >= f64::from(f32::MIN) && value <= f64::from(f32::MAX),
        "effect_params 的 {what} 必须能投影到 f32"
    );
    value as f32
}

/// 契约缺省值的 `f32` 投影；缺省值不在这里另写一份。
fn effect_param_default(canonical_name: &str) -> f32 {
    contract_f32(effect_param_spec(canonical_name).default, "缺省值")
}

/// 单台设备的真实参数曲线（C2）：
fn device_curve_svg(device: &DeviceDefinition) -> String {
    if device.kind == DeviceKind::InternalInstrument {
        let mut probe = device.clone();
        probe.bypassed = false;
        let tone = yeban_engine::synth::ToneParams::from_devices(std::slice::from_ref(&probe));
        if !tone.is_bypass() {
            return calculate_poly_synth_curve_svg(tone.cutoff_hz(), tone.resonance());
        }
    }
    let mut is_eq = false;
    let mut is_dynamics = false;
    for param in &device.params {
        if let Some((group, _)) = crate::effect_params::recognise(&param.name) {
            match group.id {
                "eq" => is_eq = true,
                "dynamics" => is_dynamics = true,
                _ => {}
            }
        }
    }
    if is_eq {
        let (params, cutoff) = extract_eq_params_from_device(Some(device));
        return calculate_eq_curve_svg(&params, cutoff);
    }
    if is_dynamics {
        let ratio =
            effect_param_value(device, "ratio").unwrap_or_else(|| effect_param_default("ratio"));
        let threshold = effect_param_value(device, "threshold_db")
            .unwrap_or_else(|| effect_param_default("threshold_db"));
        return calculate_comp_curve_svg(threshold, ratio);
    }
    String::new()
}

/// 一台设备在**实时播放**里的执行口径（设备卡可见标记的唯一来源）。
fn live_execution_note(
    track: &TrackV3,
    index: usize,
    device: &yeban_model::DeviceDefinition,
) -> String {
    if !matches!(
        device.kind,
        yeban_model::DeviceKind::ExternalInstrument | yeban_model::DeviceKind::ExternalEffect
    ) {
        return String::new();
    }
    if device.bypassed {
        return "不执行（已旁通）".to_owned();
    }
    let hosted = match device.kind {
        yeban_model::DeviceKind::ExternalInstrument => {
            yeban_render::plugin_hosting::hosted_instrument_index(track)
        }
        yeban_model::DeviceKind::ExternalEffect => {
            yeban_render::plugin_hosting::hosted_effect_indices(track)
                .contains(&index)
                .then_some(index)
        }
        _ => None,
    };
    if hosted == Some(index) {
        let is_clap = device
            .plugin
            .as_ref()
            .is_some_and(|binding| binding.path.to_ascii_lowercase().ends_with(".clap"));
        if is_clap && device.kind == yeban_model::DeviceKind::ExternalEffect {
            return "实时执行（CLAP）".to_owned();
        }
        return "仅离线渲染".to_owned();
    }
    if device.plugin.is_none() {
        "不执行（未绑定）".to_owned()
    } else {
        "不执行（首台胜出）".to_owned()
    }
}

/// 设备卡延迟读数的源串（九语词表 key）。
const DEVICE_LATENCY_MSGID: &str = "延迟 {} 采样";

/// ⭐ T-FIX-2005134：一台外置插件设备的**延迟读数**（设备卡可见文案的唯一来源）。
///
/// T-FIX-2016543：按界面语言查词表，不再把中文拼进设备行。
fn device_latency_label(
    device: &yeban_model::DeviceDefinition,
    lang: crate::cli::Language,
) -> String {
    if !matches!(
        device.kind,
        yeban_model::DeviceKind::ExternalInstrument | yeban_model::DeviceKind::ExternalEffect
    ) {
        return String::new();
    }
    crate::i18n::trf_in(
        lang,
        DEVICE_LATENCY_MSGID,
        &[device.latency_samples.to_string()],
    )
}

/// 设备卡上一个已识别参数的**显示名**：取契约 `doc` 的第一分句
fn param_display_label(spec: &crate::effect_params::EffectParam) -> &str {
    let first = spec
        .doc
        .split(['（', '；', '。', '：'])
        .next()
        .unwrap_or(spec.doc);
    let first = first.trim();
    if first.is_empty() { spec.doc } else { first }
}

/// 耦合物理建模民乐/唐乐参数词表（供设备机架直接渲染可调旋钮/滑块）。
const FOLK_INSTRUMENT_GROUP: crate::effect_params::EffectGroup =
    crate::effect_params::EffectGroup {
        id: "yebanFolk",
        title: "物理建模民乐",
        summary: "yeban-folk 39 件民族/礼乐/唐乐耦合物理建模参数",
        params: &[
            crate::effect_params::EffectParam {
                name: "folk_preset",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 38.0,
                default: 0.0,
                doc: "民乐编号（0–38）",
            },
            crate::effect_params::EffectParam {
                name: "folk_morph_target",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 38.0,
                default: 0.0,
                doc: "变形目标乐器（0–38）",
            },
            crate::effect_params::EffectParam {
                name: "folk_morph",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.0,
                doc: "音色变形混合",
            },
            crate::effect_params::EffectParam {
                name: "folk_brightness",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "音色明亮度",
            },
            crate::effect_params::EffectParam {
                name: "folk_warmth",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "箱体温暖度",
            },
            crate::effect_params::EffectParam {
                name: "folk_expressiveness",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "演奏表现力",
            },
            crate::effect_params::EffectParam {
                name: "folk_air_rosin",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "气声 / 松香",
            },
        ],
    };

/// 耦合物理建模西方/模态乐器参数词表（供设备机架直接渲染可调旋钮/滑块）。
const MODAL_INSTRUMENT_GROUP: crate::effect_params::EffectGroup =
    crate::effect_params::EffectGroup {
        id: "yebanModal",
        title: "物理建模模态",
        summary: "yeban-modal 西方耦合引擎与模态物理建模参数",
        params: &[
            crate::effect_params::EffectParam {
                name: "modal_preset",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 7.0,
                default: 0.0,
                doc: "模态乐器编号（0–7）",
            },
            crate::effect_params::EffectParam {
                name: "modal_morph_target",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 7.0,
                default: 0.0,
                doc: "变形目标模态（0–7）",
            },
            crate::effect_params::EffectParam {
                name: "modal_morph",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.0,
                doc: "音色变形混合",
            },
            crate::effect_params::EffectParam {
                name: "timbre_brightness",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "音色明亮度",
            },
            crate::effect_params::EffectParam {
                name: "timbre_warmth",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "共鸣温暖度",
            },
            crate::effect_params::EffectParam {
                name: "timbre_hardness",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "击槌 / 拨片硬度",
            },
            crate::effect_params::EffectParam {
                name: "timbre_decay",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "余韵衰减",
            },
            crate::effect_params::EffectParam {
                name: "timbre_punch",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "起音冲击感",
            },
            crate::effect_params::EffectParam {
                name: "timbre_motion",
                aliases: &[],
                unit: "",
                min: -1.0,
                max: 1.0,
                default: 0.0,
                doc: "动态律动",
            },
            crate::effect_params::EffectParam {
                name: "modal_model",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 3.0,
                default: 0.0,
                doc: "共振体形态（0弦/1梁/2膜/3板）",
            },
            crate::effect_params::EffectParam {
                name: "modal_excitation",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 2.0,
                default: 0.0,
                doc: "激振方式",
            },
            crate::effect_params::EffectParam {
                name: "modal_damping",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.35,
                doc: "基础阻尼",
            },
            crate::effect_params::EffectParam {
                name: "modal_damping_slope",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.4,
                doc: "高频阻尼斜率",
            },
            crate::effect_params::EffectParam {
                name: "modal_stiffness",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.0,
                doc: "刚度非谐性",
            },
            crate::effect_params::EffectParam {
                name: "modal_mix",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 1.0,
                doc: "模态湿声比例",
            },
            crate::effect_params::EffectParam {
                name: "modal_aspect",
                aliases: &[],
                unit: "",
                min: 0.25,
                max: 4.0,
                default: 1.0,
                doc: "板/膜长宽比",
            },
            crate::effect_params::EffectParam {
                name: "modal_excitation_x",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.25,
                doc: "击打位置 X",
            },
            crate::effect_params::EffectParam {
                name: "modal_excitation_y",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.25,
                doc: "击打位置 Y",
            },
            crate::effect_params::EffectParam {
                name: "modal_pickup_x",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.72,
                doc: "拾音位置 X",
            },
            crate::effect_params::EffectParam {
                name: "modal_pickup_y",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.65,
                doc: "拾音位置 Y",
            },
            crate::effect_params::EffectParam {
                name: "modal_coupling",
                aliases: &[],
                unit: "",
                min: 0.0,
                max: 1.0,
                default: 0.0,
                doc: "腔体耦合深度",
            },
            crate::effect_params::EffectParam {
                name: "modal_coupling_ratio",
                aliases: &[],
                unit: "",
                min: 0.25,
                max: 4.0,
                default: 1.0,
                doc: "耦合频率比",
            },
        ],
    };

/// T-FIX-2005327：内置乐器自己的参数词表（PolySynth + yeban-folk + yeban-modal）。
fn synth_param_spec(
    name: &str,
) -> Option<(
    &'static crate::effect_params::EffectGroup,
    &'static crate::effect_params::EffectParam,
)> {
    let lower = name.to_ascii_lowercase();
    if let Some(param) = FOLK_INSTRUMENT_GROUP
        .params
        .iter()
        .find(|p| p.name == lower)
    {
        return Some((&FOLK_INSTRUMENT_GROUP, param));
    }
    if let Some(param) = MODAL_INSTRUMENT_GROUP
        .params
        .iter()
        .find(|p| p.name == lower)
    {
        return Some((&MODAL_INSTRUMENT_GROUP, param));
    }
    match lower.as_str() {
        "cutoff" | "cutoff_hz" => crate::effect_params::recognise("cutoff_hz"),
        "res" | "resonance" => crate::effect_params::recognise("resonance"),
        "drive" => crate::effect_params::recognise("drive"),
        _ => None,
    }
}

/// 设备链标题九语模板（顺序 = [`crate::cli::Language::ALL`]；T-FIX-2016199 新撰；
/// `{1}` = 轨名，用户数据不译）。
const TRACK_LABEL_IN: [&str; 9] = [
    "轨 {1} · 设备链",
    "Track {1} · Device chain",
    "Piste {1} · Chaîne d'appareils",
    "Pista {1} · Cadena de dispositivos",
    "Faixa {1} · Cadeia de dispositivos",
    "トラック {1} · デバイスチェーン",
    "트랙 {1} · 장치 체인",
    "Дорожка {1} · Цепочка устройств",
    "Spur {1} · Gerätekette",
];
/// 见 [`TRACK_LABEL_IN`]（无轨 fallback）。
const NO_TRACK_IN: [&str; 9] = [
    "没有可显示的音轨",
    "No track to display",
    "Aucune piste à afficher",
    "No hay pista para mostrar",
    "Nenhuma faixa para exibir",
    "表示できるトラックがありません",
    "표시할 트랙이 없습니다",
    "Нет дорожки для отображения",
    "Keine Spur zum Anzeigen",
];

/// 设备链 + EQ 旋钮的投影本体（[`ViewState`] 与宿主提交路径**共用**这一份口径）。
#[must_use]
pub fn device_rack_projection(
    track: Option<&TrackV3>,
) -> (String, Vec<DeviceRowView>, Option<DeviceEqView>) {
    device_rack_projection_in(track, crate::host::current_language())
}

/// [`device_rack_projection`] 的语言化版本（T-FIX-2016199）。
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn device_rack_projection_in(
    track: Option<&TrackV3>,
    lang: crate::cli::Language,
) -> (String, Vec<DeviceRowView>, Option<DeviceEqView>) {
    let track = some_or_return!(
        track,
        (NO_TRACK_IN[lang.index()].to_owned(), Vec::new(), None)
    );
    let mut devices = Vec::with_capacity(track.devices.len());
    let mut eq_low_gain: Option<DeviceEqView> = None;
    for (slot_index, device) in track.devices.iter().enumerate() {
        let mut recognised_parts: Vec<String> = Vec::new();
        let mut recognised_groups: Vec<&'static str> = Vec::new();
        let mut unrecognised_parts: Vec<String> = Vec::new();
        let mut first_writable: Option<DeviceWritableParamView> = None;
        let mut second_writable: Option<DeviceWritableParamView> = None;
        let mut extra_writable: Vec<DeviceWritableParamView> = Vec::new();
        for (param_index, param) in device.params.iter().enumerate() {
            let synth_spec = if device.kind == DeviceKind::InternalInstrument {
                synth_param_spec(&param.name)
            } else {
                None
            };
            match synth_spec.or_else(|| crate::effect_params::recognise(&param.name)) {
                Some((group, spec)) => {
                    let writable = DeviceWritableParamView {
                        name: param.name.to_ascii_lowercase(),
                        label: param_display_label(spec).to_owned(),
                        value: param.value,
                        min: spec.min as f32,
                        max: spec.max as f32,
                        unit: spec.unit.to_owned(),
                        param_index,
                    };
                    if first_writable.is_none() {
                        first_writable = Some(writable.clone());
                    } else if second_writable.is_none() {
                        second_writable = Some(writable.clone());
                    } else {
                        extra_writable.push(writable.clone());
                    }
                    if !recognised_groups.contains(&group.title) {
                        recognised_groups.push(group.title);
                    }
                    recognised_parts.push(format!(
                        "{} {}",
                        param_display_label(spec),
                        device_param_value_text(&writable),
                    ));
                    if spec.name == "eq_low_gain" && eq_low_gain.is_none() {
                        #[allow(clippy::cast_possible_truncation)]
                        let (min_db, max_db) = (spec.min as f32, spec.max as f32);
                        eq_low_gain = Some(DeviceEqView {
                            device_id: device.id.to_canonical_string(),
                            slot_index,
                            param_index,
                            device_name: device.name.clone(),
                            value_db: param.value,
                            min_db,
                            max_db,
                        });
                    }
                }
                None if matches!(
                    device.kind,
                    DeviceKind::ExternalEffect | DeviceKind::ExternalInstrument
                ) =>
                {
                    let writable = DeviceWritableParamView {
                        name: param.name.clone(),
                        label: param.name.clone(),
                        value: param.value.clamp(0.0, 1.0),
                        min: 0.0,
                        max: 1.0,
                        unit: param.unit.clone().unwrap_or_default(),
                        param_index,
                    };
                    if first_writable.is_none() {
                        first_writable = Some(writable.clone());
                    } else if second_writable.is_none() {
                        second_writable = Some(writable.clone());
                    } else {
                        extra_writable.push(writable.clone());
                    }
                    recognised_parts.push(format!(
                        "{} {}",
                        writable.label,
                        device_param_value_text(&writable),
                    ));
                }
                None => {
                    unrecognised_parts.push(param.name.clone());
                }
            }
        }
        let recognised = if recognised_parts.is_empty() {
            String::new()
        } else {
            format!(
                "{}：{}",
                recognised_groups.join("/"),
                recognised_parts.join("、")
            )
        };
        let unrecognised = if unrecognised_parts.is_empty() {
            String::new()
        } else {
            format!(
                "{} 个参数未生效：{}",
                unrecognised_parts.len(),
                unrecognised_parts.join("、")
            )
        };
        devices.push(DeviceRowView {
            slot_index,
            device_id: device.id.to_canonical_string(),
            name: device.name.clone(),
            is_instrument: matches!(
                device.kind,
                yeban_model::project::DeviceKind::InternalInstrument
                    | yeban_model::project::DeviceKind::ExternalInstrument
            ),
            bypassed: device.bypassed,
            live_note: live_execution_note(track, slot_index, device),
            latency: device_latency_label(device, lang),
            recognised,
            unrecognised,
            curve_svg: device_curve_svg(device),
            first_writable,
            second_writable,
            extra_writable,
        });
    }
    (
        crate::automation::fill(TRACK_LABEL_IN[lang.index()], &[&track.name]),
        devices,
        eq_low_gain,
    )
}

/// ⭐ 任务单 `#173`：**主总线**上的设备链投影（设备架面板的第二段事实源）。
#[must_use]
pub fn master_device_rows(project: &YebanProjectV1) -> Vec<DeviceRowView> {
    master_device_projection(project).0
}

/// ⭐ 任务单 `#181`：主总线设备链的投影本体 —— `(行, 第一格 eq_low_gain)`。
#[must_use]
pub fn master_device_projection(
    project: &YebanProjectV1,
) -> (Vec<DeviceRowView>, Option<DeviceEqView>) {
    let (_, devices, eq_low_gain) = device_rack_projection(master_device_track(project));
    (devices, eq_low_gain)
}

/// 参数值的显示文本（#21：统一保留最多 2 位小数并去掉冗余尾零和 `-0`，消除 IEEE-754 尾数如 `-14.639999`）。
fn format_param_number_with_unit(value: f32, unit: &str) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    let clean = if value.abs() < 1e-4 { 0.0 } else { value };
    if unit.eq_ignore_ascii_case("hz") {
        let rounded = clean.round();
        return if (clean - rounded).abs() < 0.05 || clean.abs() >= 100.0 {
            format!("{rounded:.0}")
        } else {
            trim_trailing_zeros(format!("{clean:.1}"))
        };
    }
    let rounded_2 = (clean * 100.0).round() / 100.0;
    if rounded_2.abs() < 1e-4 {
        // T-FIX-2020949：非零小值（如 Delay 下限 0.001 s）不得被两位小数
        // 合并成 0 s/0.0 s 而误导为零；保留足够小数直到非零，再裁冗余零。
        if clean != 0.0 {
            let rounded_3 = (clean * 1000.0).round() / 1000.0;
            if rounded_3.abs() >= 1e-4 {
                return trim_trailing_zeros(format!("{rounded_3:.3}"));
            }
            let rounded_4 = (clean * 10000.0).round() / 10_000.0;
            return trim_trailing_zeros(format!("{rounded_4:.4}"));
        }
        return "0".to_owned();
    }
    trim_trailing_zeros(format!("{rounded_2:.2}"))
}

fn trim_trailing_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" { "0".to_owned() } else { s }
}

/// 设备卡参数读数（值 + 契约单位；`""` 单位不拼空格；`reverb_decay_s == 0` 显示「自动 (按 Size)」消除 0 s 误读）。
fn device_param_value_text(param: &DeviceWritableParamView) -> String {
    if matches!(param.name.as_str(), "reverb_decay_s" | "reverb_decay") && param.value <= 0.0 {
        return "自动 (按 Size)".to_owned();
    }
    let num = format_param_number_with_unit(param.value, &param.unit);
    if param.unit.is_empty() {
        num
    } else {
        format!("{num} {}", param.unit)
    }
}

/// 旋钮拖动预览读数（T-FIX-2020683）：与投影 `value_text` 同一格式化，
/// 拖动中回读不出现单位/精度跳变。
#[must_use]
pub fn device_param_preview_text(name: &str, value: f32, unit: &str) -> String {
    device_param_value_text(&DeviceWritableParamView {
        name: name.to_owned(),
        label: String::new(),
        value,
        min: 0.0,
        max: 0.0,
        unit: unit.to_owned(),
        param_index: 0,
    })
}

/// 设备机架上 `eq_low_gain` 那一格的**权威寻址**（宿主提交路径用它）。
#[must_use]
pub fn device_eq_low_gain_target(
    project: &YebanProjectV1,
) -> Option<(yeban_model::ids::EntityId, usize, usize, f32, f32, f32)> {
    device_eq_low_gain_target_on(device_rack_track(project)?)
}

/// ⭐ 任务单 `#181`：**主总线**上 `eq_low_gain` 那一格的权威寻址。
#[must_use]
pub fn master_device_eq_low_gain_target(
    project: &YebanProjectV1,
) -> Option<(yeban_model::ids::EntityId, usize, usize, f32, f32, f32)> {
    device_eq_low_gain_target_on(master_device_track(project)?)
}

/// `eq_low_gain` 目标的**唯一**查找实现（展示轨与主总线共用；`track` 是唯一自变量）。
fn device_eq_low_gain_target_on(
    track: &TrackV3,
) -> Option<(yeban_model::ids::EntityId, usize, usize, f32, f32, f32)> {
    let (slot_index, param_index, value, min_db, max_db) = device_eq_low_gain_slot_on(track)?;
    Some((track.id, slot_index, param_index, value, min_db, max_db))
}

/// 第一台带 `eq_low_gain` 的设备在**这条轨**上的 `(slot_index, param_index, 值, 下界, 上界)`。
fn device_eq_low_gain_slot_on(track: &TrackV3) -> Option<(usize, usize, f32, f32, f32)> {
    for (slot_index, device) in track.devices.iter().enumerate() {
        for (param_index, param) in device.params.iter().enumerate() {
            let Some((_, spec)) = crate::effect_params::recognise(&param.name) else {
                continue;
            };
            if spec.name != "eq_low_gain" {
                continue;
            }
            #[allow(clippy::cast_possible_truncation)]
            let (min_db, max_db) = (spec.min as f32, spec.max as f32);
            return Some((slot_index, param_index, param.value, min_db, max_db));
        }
    }
    None
}

/// ⭐ 任务单 `#182`：EQ 手势**按身份**寻址 —— 在 `track` 的设备链里找
#[must_use]
pub fn device_eq_low_gain_address_on_device(
    track: &TrackV3,
    device_id: yeban_model::ids::EntityId,
) -> Option<(usize, usize, f32, f32, f32)> {
    let (slot_index, device) = track
        .devices
        .iter()
        .enumerate()
        .find(|(_, device)| device.id == device_id)?;
    for (param_index, param) in device.params.iter().enumerate() {
        let Some((_, spec)) = crate::effect_params::recognise(&param.name) else {
            continue;
        };
        if spec.name != "eq_low_gain" {
            continue;
        }
        #[allow(clippy::cast_possible_truncation)]
        let (min_db, max_db) = (spec.min as f32, spec.max as f32);
        return Some((slot_index, param_index, param.value, min_db, max_db));
    }
    None
}

/// 通道 EQ 的六段规范参数名（T-FIX-2005121 四段 → T-FIX-2019752 六段，与 DSP 六段对齐）。
pub const CHANNEL_EQ_BAND_PARAMS: [(&str, &str, Option<&str>); 6] = [
    ("eq_low_gain", "eq_low_freq", None),
    ("eq_mid_gain", "eq_mid_freq", Some("eq_mid_q")),
    ("eq_mid2_gain", "eq_mid2_freq", Some("eq_mid2_q")),
    ("eq_mid3_gain", "eq_mid3_freq", Some("eq_mid3_q")),
    ("eq_mid4_gain", "eq_mid4_freq", Some("eq_mid4_q")),
    ("eq_high_gain", "eq_high_freq", None),
];

/// 通道 EQ 段数（DSP `channel_strip` 六段同构；界面、视图、曲线缓存共用这一个数）。
pub const CHANNEL_EQ_BAND_COUNT: usize = CHANNEL_EQ_BAND_PARAMS.len();

/// 一条轨上**第一台**通道 EQ 设备（判据与 `eq_curve_projection` 同一条：
#[must_use]
pub fn channel_eq_device(track: &TrackV3) -> Option<&DeviceDefinition> {
    track.devices.iter().find(|device| {
        device.params.iter().any(|param| {
            crate::effect_params::recognise(&param.name).is_some_and(|(group, _)| group.id == "eq")
        })
    })
}

/// 在设备的参数表里按**规范名**取值（别名也算；同 `recognise` 的唯一词表）。
#[must_use]
pub fn channel_eq_param_value(device: &DeviceDefinition, canonical: &str) -> Option<f32> {
    device.params.iter().find_map(|param| {
        crate::effect_params::recognise(&param.name)
            .filter(|(_, spec)| spec.name == canonical)
            .map(|_| param.value)
    })
}

/// 一条轨上**第一台**带 `input_gain_db` 的设备（通道条 trim，链首第一级）。
#[must_use]
pub fn channel_trim_device(track: &TrackV3) -> Option<&DeviceDefinition> {
    track.devices.iter().find(|device| {
        device
            .params
            .iter()
            .any(|param| param.name.eq_ignore_ascii_case("input_gain_db"))
    })
}

/// 通道条链首 trim 的当前值（dB），无该参数时 `None`（⛔ 不静默回退 0 dB）。
#[must_use]
pub fn channel_trim_db(track: &TrackV3) -> Option<f32> {
    channel_trim_device(track).and_then(|device| {
        device
            .params
            .iter()
            .find(|param| param.name.eq_ignore_ascii_case("input_gain_db"))
            .map(|param| param.value)
    })
}

/// 把一台设备投影成 [`ChannelEqView`]（`None` = 设备上没有任何 EQ 参数）。
#[must_use]
pub fn channel_eq_view(track: &TrackV3) -> Option<ChannelEqView> {
    let device = channel_eq_device(track)?;
    let enabled = channel_eq_param_value(device, "eq_enabled") != Some(0.0);
    let bands = CHANNEL_EQ_BAND_PARAMS.map(|(gain_name, freq_name, q_name)| {
        let gain = channel_eq_param_value(device, gain_name);
        let freq = channel_eq_param_value(device, freq_name);
        let q = q_name.and_then(|name| channel_eq_param_value(device, name));
        let connected = gain.is_some()
            && freq.is_some()
            && q_name.is_none_or(|name| channel_eq_param_value(device, name).is_some());
        ChannelEqBandView {
            connected,
            gain: gain.unwrap_or(0.0),
            freq: freq.unwrap_or(0.0),
            q,
        }
    });
    Some(ChannelEqView {
        device_id: device.id.to_canonical_string(),
        enabled,
        bands,
    })
}

/// 把界面的一段读数变成**可提交的** `Op::SetParam` 集合（T-FIX-2005121）。
pub fn channel_eq_band_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    band: usize,
    gain: f32,
    freq: f32,
    q: Option<f32>,
) -> Result<Vec<Op>, String> {
    let Some((gain_name, freq_name, q_name)) = CHANNEL_EQ_BAND_PARAMS.get(band).copied() else {
        return Err(crate::trf!("通道 EQ 段下标 {} 越界（只有 6 段）", band));
    };
    let track = project
        .tracks
        .get(&track_id)
        .ok_or_else(|| crate::trf!("通道 EQ 写入找不到轨道 {}", track_id))?;
    let device = channel_eq_device(track)
        .ok_or_else(|| crate::tr!("这条轨没有通道 EQ 设备（DSP 不会处理）"))?;
    let slot_index = track
        .devices
        .iter()
        .position(|candidate| candidate.id == device.id)
        .ok_or_else(|| crate::tr!("通道 EQ 设备在权威链里重解析失败"))?;
    let mut ops = Vec::new();
    let mut push = |canonical: &str, value: f32| -> Result<(), String> {
        if !value.is_finite() {
            return Err(crate::trf!("通道 EQ 参数 {} 不是有限数", canonical));
        }
        let Some((_, spec)) = crate::effect_params::recognise(canonical) else {
            return Err(crate::trf!("通道 EQ 参数 {} 不在效果器契约里", canonical));
        };
        #[allow(clippy::cast_possible_truncation)]
        let (min, max) = (spec.min as f32, spec.max as f32);
        if value < min || value > max {
            return Err(format!(
                "通道 EQ 参数 {canonical} = {value} 越界（契约值域 {min}..={max}）"
            ));
        }
        let param_index = device
            .params
            .iter()
            .position(|param| {
                crate::effect_params::recognise(&param.name)
                    .is_some_and(|(_, spec)| spec.name == canonical)
            })
            .ok_or_else(|| crate::trf!("通道 EQ 参数 {} 不在设备参数表里（未接入）", canonical))?;
        let old_val = device.params[param_index].value;
        if old_val.to_bits() != value.to_bits() {
            ops.push(Op::SetParam {
                target: AutomationTarget::DeviceParam {
                    track_id,
                    slot_index,
                    param_index,
                },
                old_val,
                new_val: value,
            });
        }
        Ok(())
    };
    push(gain_name, gain)?;
    push(freq_name, freq)?;
    if let Some(name) = q_name {
        let q = q.ok_or_else(|| crate::trf!("通道 EQ 参数 {} 缺失", name))?;
        push(name, q)?;
    }
    Ok(ops)
}

/// 通道条上**除 EQ 六段之外**、DSP 可写但界面此前无控件的参数（规范名，与
/// `effect_params` 登记同源）。顺序即界面顺序：滤波 → 压缩 → 动态 EQ → 宽度 / M-S。
pub const CHANNEL_STRIP_EXTRA_PARAMS: &[&str] = &[
    "filter_enabled",
    "hpf_hz",
    "compressor_enabled",
    "threshold_db",
    "ratio",
    "knee_db",
    "detector_s",
    "attack_s",
    "release_s",
    "makeup_db",
    "comp_mix",
    "sidechain_hpf_hz",
    "comp_hold_s",
    "comp_auto_makeup",
    "comp_lookahead_ms",
    "deq_freq",
    "deq_threshold_db",
    "deq_cut_db",
    "deq_q",
    "deq_ratio",
    "deq_upward",
    "strip_width",
    "mono_below_hz",
    "strip_width_bass_mono",
    "ms_side_gain_db",
    "ms_mid_gain_db",
    "ms_mid_freq_hz",
];

/// 通道条上一个**非 EQ** 参数的界面行（值为空 ⇒ 设备上没这个参数）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelStripParamRow {
    /// 规范参数名（`effect_params` 的词表拼写，写入面按它定位）。
    pub name: String,
    /// 当前值文本（按单位定小数位；无该参数 ⇒ 空串）。
    pub value: String,
    /// 范围文本（`min–max unit`，取自登记表的 `min`/`max`/`unit`）。
    pub range: String,
}

/// 通道条设备（链首带 `input_gain_db` 的那台，与 [`channel_trim_db`] 同一判据）。
#[must_use]
pub fn channel_strip_device(track: &TrackV3) -> Option<&DeviceDefinition> {
    channel_trim_device(track)
}

/// 把一台通道条设备投影成 [`ChannelStripParamRow`] 列表（问题 1 的答案：UI 侧此前
/// 没有任何按名字写参数的通用入口，这里补的是唯一一个）。
#[must_use]
pub fn channel_strip_extra_rows(track: Option<&TrackV3>) -> Vec<ChannelStripParamRow> {
    let device = track.and_then(channel_strip_device);
    CHANNEL_STRIP_EXTRA_PARAMS
        .iter()
        .map(|name| {
            let spec = crate::effect_params::recognise(name).map(|(_, spec)| spec);
            let value = device.and_then(|device| {
                device.params.iter().find_map(|param| {
                    crate::effect_params::recognise(&param.name)
                        .filter(|(_, spec)| spec.name == *name)
                        .map(|_| format_strip_value(param.value, spec.map(|s| s.unit)))
                })
            });
            let range = spec.map_or_else(String::new, |spec| {
                format!("{}-{} {}", spec.min, spec.max, spec.unit)
            });
            ChannelStripParamRow {
                name: (*name).to_string(),
                value: value.unwrap_or_default(),
                range,
            }
        })
        .collect()
}

/// 参数值 → 界面文本（Hz 不带小数，其余两位；整数型开关按原值）。
fn format_strip_value(value: f32, unit: Option<&str>) -> String {
    match unit {
        Some("Hz") => format!("{value:.0}"),
        Some("dB" | "Q" | "ratio") => format!("{value:.2}"),
        _ => {
            if value.fract() == 0.0 {
                format!("{value:.0}")
            } else {
                format!("{value:.2}")
            }
        }
    }
}

/// 把一次界面输入变成通道条参数的 `Op::SetParam` 集合（按规范名定位，越界即夹紧，
/// 非有限数响亮报错，**不静默写 0**）。
#[allow(clippy::cast_possible_truncation)]
pub fn channel_strip_param_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    canonical: &str,
    text: &str,
) -> Result<Vec<Op>, String> {
    let value = crate::i18n::parse_number(text.trim())
        .map(|value| value as f32)
        .map_err(|_| crate::trf!("通道条参数 {} 的输入不是数字：{}", canonical, text))?;
    if !value.is_finite() {
        return Err(crate::trf!("通道条参数 {} 不是有限数", canonical));
    }
    let spec = crate::effect_params::recognise(canonical)
        .map(|(_, spec)| spec)
        .ok_or_else(|| crate::trf!("通道条参数 {} 不在 effect_params 登记里", canonical))?;
    let value = value.clamp(spec.min as f32, spec.max as f32);
    let track = project
        .tracks
        .get(&track_id)
        .ok_or_else(|| crate::trf!("通道条写入找不到轨道 {}", track_id))?;
    let device = channel_strip_device(track)
        .ok_or_else(|| crate::tr!("这条轨没有通道条设备（DSP 不会处理）"))?;
    let slot_index = track
        .devices
        .iter()
        .position(|candidate| candidate.id == device.id)
        .ok_or_else(|| crate::tr!("通道条设备在权威链里重解析失败"))?;
    let param_index = device
        .params
        .iter()
        .position(|param| {
            crate::effect_params::recognise(&param.name)
                .is_some_and(|(_, candidate)| candidate.name == canonical)
        })
        .ok_or_else(|| crate::trf!("这台通道条设备没有参数 {}", canonical))?;
    let old_val = device.params[param_index].value;
    if old_val.to_bits() == value.to_bits() {
        return Ok(Vec::new());
    }
    Ok(vec![Op::SetParam {
        target: AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        },
        old_val,
        new_val: value,
    }])
}

/// 计算展示轨上的 EQ 频响曲线投影（SVG Path 描边指令、填充指令、各频段读数文本）。
#[must_use]
pub fn eq_curve_projection(track: Option<&TrackV3>) -> (String, String, String) {
    let eq_device = track.and_then(channel_eq_device);
    let (params, cutoff) = extract_eq_params_from_device(eq_device);
    eq_curve_projection_from_params(eq_device.is_some(), &params, cutoff)
}

fn eq_curve_projection_from_params(
    has_eq_device: bool,
    params: &yeban_dsp::shaping::EqParams,
    cutoff: Option<f32>,
) -> (String, String, String) {
    let curve_svg = calculate_eq_curve_svg(params, cutoff);
    let fill_svg = calculate_eq_curve_fill_svg(&curve_svg);
    let info = if has_eq_device {
        format_eq_curve_info(params, cutoff)
    } else {
        crate::tr!("平坦响应 (0 dB · 20 Hz – 20 kHz)")
    };
    (curve_svg, fill_svg, info)
}

/// 从设备定义中提取六段 EQ 参数与低通截止频率。
#[must_use]
pub fn extract_eq_params_from_device(
    device: Option<&DeviceDefinition>,
) -> (yeban_dsp::shaping::EqParams, Option<f32>) {
    let mut params = yeban_dsp::shaping::EqParams::default();
    let mut cutoff: Option<f32> = None;
    let device = some_or_return!(device, (params, cutoff));
    for param in &device.params {
        match param.name.as_str() {
            "eq_low_gain" | "low_gain" => params.low_gain = param.value,
            "eq_low_freq" | "low_freq" => params.low_freq = param.value,
            "eq_mid_gain" | "mid_gain" => params.mid_gain = param.value,
            "eq_mid_freq" | "mid_freq" => params.mid_freq = param.value,
            "eq_mid_q" | "mid_q" => params.mid_q = param.value,
            "eq_mid2_gain" | "mid2_gain" => params.mid2_gain = param.value,
            "eq_mid2_freq" | "mid2_freq" => params.mid2_freq = param.value,
            "eq_mid2_q" | "mid2_q" => params.mid2_q = param.value,
            "eq_mid3_gain" | "mid3_gain" => params.mid3_gain = param.value,
            "eq_mid3_freq" | "mid3_freq" => params.mid3_freq = param.value,
            "eq_mid3_q" | "mid3_q" => params.mid3_q = param.value,
            "eq_mid4_gain" | "mid4_gain" => params.mid4_gain = param.value,
            "eq_mid4_freq" | "mid4_freq" => params.mid4_freq = param.value,
            "eq_mid4_q" | "mid4_q" => params.mid4_q = param.value,
            "eq_high_gain" | "high_gain" => params.high_gain = param.value,
            "eq_high_freq" | "high_freq" => params.high_freq = param.value,
            "cutoff_hz" => cutoff = Some(param.value),
            _ => {}
        }
    }
    (params, cutoff)
}

fn svg_log_freqs() -> &'static [f32; 43] {
    static FREQS: std::sync::OnceLock<[f32; 43]> = std::sync::OnceLock::new();
    FREQS.get_or_init(|| {
        core::array::from_fn(|step| {
            let x = step as f32 * 10.0;
            20.0 * 10.0_f32.powf(3.0 * (x / 420.0))
        })
    })
}

/// 将六段 EQ 与滤波参数计算为 420x100 视口上的 SVG Path 指令（采样 43 个点，对数频率轴 20Hz~20kHz）。
#[must_use]
pub fn calculate_eq_curve_svg(
    params: &yeban_dsp::shaping::EqParams,
    cutoff: Option<f32>,
) -> String {
    use std::fmt::Write as _;
    type EqCacheKey = ([u32; 16], Option<u32>);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<BTreeMap<EqCacheKey, String>>> =
        std::sync::OnceLock::new();
    let key: EqCacheKey = (
        [
            params.low_freq.to_bits(),
            params.low_gain.to_bits(),
            params.mid_freq.to_bits(),
            params.mid_gain.to_bits(),
            params.mid_q.to_bits(),
            params.mid2_freq.to_bits(),
            params.mid2_gain.to_bits(),
            params.mid2_q.to_bits(),
            params.mid3_freq.to_bits(),
            params.mid3_gain.to_bits(),
            params.mid3_q.to_bits(),
            params.mid4_freq.to_bits(),
            params.mid4_gain.to_bits(),
            params.mid4_q.to_bits(),
            params.high_freq.to_bits(),
            params.high_gain.to_bits(),
        ],
        cutoff.map(f32::to_bits),
    );
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    let freqs = svg_log_freqs();
    let mut svg = String::with_capacity(43 * 16);
    for (step, &freq) in freqs.iter().enumerate() {
        let x = step as f32 * 10.0;
        let mut gain_db = params.response_db(freq, 48_000.0);
        if let Some(co) = cutoff
            && co < 20_000.0
            && freq > co
        {
            let ratio = freq / co;
            let lp_cut = 10.0 * (1.0 + ratio.powi(4)).log10();
            gain_db -= lp_cut;
        }
        let y = (50.0 - gain_db * (50.0 / 18.0)).clamp(0.0, 100.0);
        let cmd = if step == 0 { 'M' } else { 'L' };
        let _ = write!(svg, "{cmd} {:.1} {:.1} ", x, y);
    }
    while svg.ends_with(' ') {
        svg.pop();
    }
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 64 {
            guard.clear();
        }
        guard.insert(key, svg.clone());
    }
    svg
}

/// **内置乐器（Yeban PolySynth）的滤波频响**（420×100 SVG Path，解析式双线性 TPT 四极传递函数）。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn calculate_poly_synth_curve_svg(cutoff_hz: f32, resonance: f32) -> String {
    use std::f64::consts::PI;
    use std::fmt::Write as _;

    const SAMPLE_RATE: f64 = 48_000.0;

    static CACHE: std::sync::OnceLock<std::sync::Mutex<BTreeMap<(u32, u32), String>>> =
        std::sync::OnceLock::new();
    let key = (cutoff_hz.to_bits(), resonance.to_bits());
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }

    // Match LadderFilter::configure exactly: w = tan(pi * fc / fs), k = res.clamp(0,1) * 3.9.
    let fc = if cutoff_hz.is_finite() {
        f64::from(cutoff_hz.clamp(20.0, (SAMPLE_RATE as f32) * 0.45))
    } else {
        20.0
    };
    let k = if resonance.is_finite() {
        f64::from(resonance.clamp(0.0, 1.0)) * 3.9
    } else {
        0.0
    };
    let w = libm::tan(PI * fc / SAMPLE_RATE).max(1e-9);

    // Closed-form TPT 4-pole ladder transfer function H(e^{jw}) = 1 / ((1 + j*u)^4 + k)
    // where u = tan(pi * f / fs) / w. (43 complex evals vs 43 * 2048 DFT ~ 2,000x faster.)
    let freqs = svg_log_freqs();
    let mut svg = String::with_capacity(43 * 16);
    for (step, &freq) in freqs.iter().enumerate() {
        let x = step as f32 * 10.0;
        let f = f64::from(freq).clamp(1.0, SAMPLE_RATE * 0.499);
        let u = libm::tan(PI * f / SAMPLE_RATE) / w;
        // (1 + j u)^2 = (1 - u^2) + j (2 u)
        let u2 = u * u;
        let r2 = 1.0 - u2;
        let i2 = 2.0 * u;
        // (1 + j u)^4 + k
        let r4 = r2 * r2 - i2 * i2 + k;
        let i4 = 2.0 * r2 * i2;
        let denom_sq = r4 * r4 + i4 * i4;
        let magnitude = (1.0 / denom_sq.max(1e-18)).sqrt();
        let gain_db = (20.0 * libm::log10(magnitude.max(1e-9))) as f32;
        let y = (50.0 - gain_db * (50.0 / 18.0)).clamp(0.0, 100.0);
        let cmd = if step == 0 { 'M' } else { 'L' };
        let _ = write!(svg, "{cmd} {x:.1} {y:.1} ");
    }
    while svg.ends_with(' ') {
        svg.pop();
    }
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 64 {
            guard.clear();
        }
        guard.insert(key, svg.clone());
    }
    svg
}

/// **总线压缩器传递曲线**（性能无关，纯几何）：输入电平 → 输出电平。
#[must_use]
pub fn calculate_comp_curve_svg(threshold_db: f32, ratio: f32) -> String {
    use std::fmt::Write as _;
    static CACHE: std::sync::OnceLock<std::sync::Mutex<BTreeMap<(u32, u32), String>>> =
        std::sync::OnceLock::new();
    let key = (threshold_db.to_bits(), ratio.to_bits());
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    let threshold_spec = effect_param_spec("threshold_db");
    let ratio_spec = effect_param_spec("ratio");
    let plot_min = contract_f32(threshold_spec.min, "阈值下界");
    let plot_max = contract_f32(threshold_spec.max, "阈值上界");
    let threshold = threshold_db.clamp(plot_min, plot_max);
    let ratio_min = contract_f32(ratio_spec.min, "压缩比下界");
    let ratio_max = contract_f32(ratio_spec.max, "压缩比上界");
    let ratio = ratio.clamp(ratio_min, ratio_max);
    let mut svg = String::with_capacity(43 * 10);
    for step in 0..=42 {
        let x = step as f32 * 10.0;
        let input_db = plot_min + (x / 420.0) * (plot_max - plot_min);
        let output_db = if input_db <= threshold {
            input_db
        } else {
            threshold + (input_db - threshold) / ratio
        };
        let y =
            (100.0 - ((output_db - plot_min) / (plot_max - plot_min)) * 100.0).clamp(0.0, 100.0);
        let cmd = if step == 0 { 'M' } else { 'L' };
        let _ = write!(svg, "{cmd} {x:.1} {y:.1} ");
    }
    while svg.ends_with(' ') {
        svg.pop();
    }
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 64 {
            guard.clear();
        }
        guard.insert(key, svg.clone());
    }
    svg
}

/// 从解码后的 PCM 算 `bins` 个 **波形峰值**（每 bin 取 |sample| 最大值，夹到 1.0）。
#[must_use]
pub fn compute_waveform_peaks(pcm: &[f32], bins: usize) -> Vec<f32> {
    if bins == 0 || pcm.is_empty() {
        return Vec::new();
    }
    let len = pcm.len();
    let mut out = Vec::with_capacity(bins);
    for bin in 0..bins {
        let start = bin * len / bins;
        let end = ((bin + 1) * len / bins).max(start + 1).min(len);
        let slice = &pcm[start..end];
        let (chunks, rem) = slice.as_chunks::<4>();
        let mut p0 = 0.0_f32;
        let mut p1 = 0.0_f32;
        let mut p2 = 0.0_f32;
        let mut p3 = 0.0_f32;
        for c in chunks {
            p0 = p0.max(c[0].abs());
            p1 = p1.max(c[1].abs());
            p2 = p2.max(c[2].abs());
            p3 = p3.max(c[3].abs());
        }
        let mut peak = p0.max(p1).max(p2.max(p3));
        for &s in rem {
            peak = peak.max(s.abs());
        }
        out.push(peak.clamp(0.0, 1.0));
    }
    out
}

/// 封闭频响曲线至基准线（y=50.0），用于透明面积填充。
#[must_use]
pub fn calculate_eq_curve_fill_svg(curve_svg: &str) -> String {
    if curve_svg.is_empty() {
        return String::new();
    }
    format!("{curve_svg} L 420.0 50.0 L 0.0 50.0 Z")
}

/// 无 EQ 设备时的平坦响应读数 msgid。
pub const EQ_FLAT_RESPONSE_MSGID: &str = "平坦响应 (0 dB · 20 Hz – 20 kHz)";

/// 格式化 EQ 频响曲线各频段参数读数文本（当前界面语言）。
#[must_use]
pub fn format_eq_curve_info(params: &yeban_dsp::shaping::EqParams, cutoff: Option<f32>) -> String {
    let mut s = format!(
        "{}: {:.0} Hz, {:.1} dB · {}: {:.0} Hz, {:.1} dB (Q {:.2}) · {}: {:.0} Hz, {:.1} dB",
        crate::tr!("低架"),
        params.low_freq,
        params.low_gain,
        crate::tr!("中频"),
        params.mid_freq,
        params.mid_gain,
        params.mid_q,
        crate::tr!("高架"),
        params.high_freq,
        params.high_gain,
    );
    if let Some(co) = cutoff
        && co < 20_000.0
    {
        s.push_str(&format!(" · {}: {:.0} Hz", crate::tr!("低通"), co));
    }
    s
}

/// 指定语言的同一读数（界面注入与判据用；运行路径走 [`format_eq_curve_info`]）。
#[must_use]
pub fn format_eq_curve_info_in(
    lang: crate::cli::Language,
    params: &yeban_dsp::shaping::EqParams,
    cutoff: Option<f32>,
) -> String {
    let mut s = format!(
        "{}: {:.0} Hz, {:.1} dB · {}: {:.0} Hz, {:.1} dB (Q {:.2}) · {}: {:.0} Hz, {:.1} dB",
        crate::i18n::tr_in(lang, "低架"),
        params.low_freq,
        params.low_gain,
        crate::i18n::tr_in(lang, "中频"),
        params.mid_freq,
        params.mid_gain,
        params.mid_q,
        crate::i18n::tr_in(lang, "高架"),
        params.high_freq,
        params.high_gain,
    );
    if let Some(co) = cutoff
        && co < 20_000.0
    {
        s.push_str(&format!(
            " · {}: {:.0} Hz",
            crate::i18n::tr_in(lang, "低通"),
            co
        ));
    }
    s
}

/// 根据 EQ 频响曲线（420x100）上的归一化手势坐标，确定要修改的参数及其目标值。
#[must_use]
pub fn resolve_eq_curve_drag_params(
    norm_x: f32,
    norm_y: f32,
) -> (&'static str, f32, Option<(&'static str, f32)>) {
    let norm_x = norm_x.clamp(0.0, 1.0);
    let norm_y = norm_y.clamp(0.0, 1.0);
    let gain_db = (((0.5 - norm_y) * 36.0).clamp(-18.0, 18.0) * 10.0).round() / 10.0;
    let freq = 20.0 * 10.0_f32.powf(3.0 * norm_x);

    if norm_x < 0.333 {
        let low_f = freq.clamp(20.0, 1000.0).round();
        ("eq_low_gain", gain_db, Some(("eq_low_freq", low_f)))
    } else if norm_x < 0.667 {
        let mid_f = freq.clamp(200.0, 8000.0).round();
        ("eq_mid_gain", gain_db, Some(("eq_mid_freq", mid_f)))
    } else {
        let high_f = freq.clamp(1000.0, 16000.0).round();
        ("eq_high_gain", gain_db, Some(("eq_high_freq", high_f)))
    }
}

/// 在 `track` 的设备链里查找带 EQ 参数的设备，并按参数名返回 `(slot_index, param_index, 当前值, 下界, 上界)`。
#[must_use]
pub fn find_device_param_address(
    track: &TrackV3,
    device_id: yeban_model::ids::EntityId,
    param_name: &str,
) -> Option<(usize, usize, f32, f32, f32)> {
    let (slot_index, device) = track
        .devices
        .iter()
        .enumerate()
        .find(|(_, device)| device.id == device_id)?;
    for (param_index, param) in device.params.iter().enumerate() {
        let Some((_, spec)) = crate::effect_params::recognise(&param.name) else {
            continue;
        };
        if spec.name == param_name || spec.aliases.contains(&param_name) {
            #[allow(clippy::cast_possible_truncation)]
            let (min_val, max_val) = (spec.min as f32, spec.max as f32);
            return Some((slot_index, param_index, param.value, min_val, max_val));
        }
    }
    None
}

/// 在 `track` 的设备链里查找第一台带 EQ 分组参数的设备。
#[must_use]
pub fn find_eq_device(track: &TrackV3) -> Option<&DeviceDefinition> {
    track.devices.iter().find(|device| {
        device.params.iter().any(|param| {
            crate::effect_params::recognise(&param.name).is_some_and(|(group, _)| group.id == "eq")
        })
    })
}

/// 展示轨侧链键源的**状态**（T-FIX-2017160）：只存状态、不存已格式化的中文串，
/// 标签在注入时按当前界面语言现算，语言一切换就跟着换。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidechainKeyState {
    /// 没有可显示的展示轨。
    NoTrack,
    /// 展示轨就是主总线，不能当键源。
    MasterBus,
    /// 已接侧链：键源轨名（工程里找不到那条轨时 `None`，按「未知轨」渲染）。
    Source(Option<String>),
    /// 可切但没有键源。
    None,
}

impl SidechainKeyState {
    /// 按界面语言格式化侧链键源标签。
    #[must_use]
    pub fn label(&self, lang: crate::cli::Language) -> String {
        match self {
            Self::NoTrack => crate::i18n::tr_in(lang, "侧链键源： 无可显示的音轨").to_owned(),
            Self::MasterBus => crate::i18n::tr_in(lang, "侧链键源： 主总线不可侧链").to_owned(),
            Self::Source(name) => {
                let name = name
                    .clone()
                    .unwrap_or_else(|| crate::i18n::tr_in(lang, "未知轨"));
                crate::i18n::trf_in(lang, "侧链键源： 轨 {} (点击切换)", &[name])
            }
            Self::None => crate::i18n::tr_in(lang, "侧链键源： 无 (点击切换)").to_owned(),
        }
    }
}

/// 计算展示轨的侧链键源状态与可用性 (G-S1)。
#[must_use]
pub fn project_sidechain_key(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (SidechainKeyState, bool) {
    let track = some_or_return!(track, (SidechainKeyState::NoTrack, false));
    if track.id == project.master_bus_track_id {
        return (SidechainKeyState::MasterBus, false);
    }
    // 只显示节点级边（T-FIX-2020119）：lane 组边是独立目的组，循环不清理
    // 也不以它为当前选择；显示若取 lane 边会与循环口径不一致。
    let sidechain_edge = project.routing_graph.edges.values().find(|edge| {
        edge.kind == RoutingKind::Sidechain
            && edge.destination_node == track.id
            && edge.dest_lane.is_none()
    });
    if let Some(edge) = sidechain_edge {
        let src_name = project
            .tracks
            .get(&edge.source_node)
            .map(|t| t.name.clone());
        (SidechainKeyState::Source(src_name), true)
    } else {
        (SidechainKeyState::None, true)
    }
}

/// 当前界面语言下的侧链键源读数 (G-S1)。
pub fn project_sidechain_info(project: &YebanProjectV1, track: Option<&TrackV3>) -> (String, bool) {
    project_sidechain_info_in(crate::host::current_language(), project, track)
}

/// 指定界面语言下的侧链键源读数 (G-S1)：四条变体一律走词表，
/// 判据可直接喂语言而不碰全局态（T-FIX-2016589）。
#[must_use]
pub fn project_sidechain_info_in(
    lang: crate::cli::Language,
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (String, bool) {
    let (state, available) = project_sidechain_key(project, track);
    (state.label(lang), available)
}

/// 循环切换展示轨的侧链键源 (G-S1)。
#[must_use]
pub fn sidechain_cycle_ops(project: &YebanProjectV1, track_id: EntityId) -> Vec<Op> {
    let candidates: Vec<EntityId> = project
        .tracks
        .keys()
        .copied()
        .filter(|&id| {
            id != track_id
                && id != project.master_bus_track_id
                && project.tracks.get(&id).is_none_or(|candidate| {
                    !matches!(candidate.kind, TrackKind::AuxReturn | TrackKind::Master)
                })
        })
        .collect();

    let mut choices: Vec<Option<EntityId>> = Vec::with_capacity(candidates.len() + 1);
    choices.push(None);
    for cand in candidates {
        choices.push(Some(cand));
    }

    // 该目的全部节点级 Sidechain 边（T-FIX-2017669 A8）：旧工程可有多条，
    // 换边前一并断开，不得残留。lane 组边（dest_lane 有值）是独立目的组
    // （T-FIX-2017251），不在节点级换边的清理范围。
    let current_edges: Vec<(&EntityId, &RoutingEdge)> = project
        .routing_graph
        .edges
        .iter()
        .filter(|(_, edge)| {
            edge.kind == RoutingKind::Sidechain
                && edge.destination_node == track_id
                && edge.dest_lane.is_none()
        })
        .collect();

    let current_choice = current_edges.first().map(|(_, edge)| edge.source_node);
    let current_idx = choices
        .iter()
        .position(|&c| c == current_choice)
        .unwrap_or(0);
    let next_idx = (current_idx + 1) % choices.len();
    let next_choice = choices[next_idx];

    let mut ops = Vec::new();
    for (edge_id, edge) in current_edges {
        ops.push(Op::DisconnectRouting {
            edge_id: *edge_id,
            previous_edge: *edge,
        });
    }

    if let Some(src_id) = next_choice {
        if !project.routing_graph.nodes.contains(&src_id) {
            ops.push(Op::AddRoutingNode { node: src_id });
        }
        if !project.routing_graph.nodes.contains(&track_id) {
            ops.push(Op::AddRoutingNode { node: track_id });
        }
        let edge = RoutingEdge {
            id: EntityId::new(),
            source_node: src_id,
            destination_node: track_id,
            kind: RoutingKind::Sidechain,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        };
        ops.push(Op::ConnectRouting { edge });
    }

    ops
}

/// 总线压缩器**传递曲线**（供 left_panel 的 BUS COMP 卡片画真实响应）。
#[must_use]
pub fn project_compressor_curve(project: &YebanProjectV1, track: Option<&TrackV3>) -> String {
    let _ = project;
    let track = some_or_return!(track, String::new());
    let comp_device = some_or_return!(
        track
            .devices
            .iter()
            .find(|d| d.params.iter().any(|p| p.name == "ratio") || d.name.contains("压缩")),
        String::new()
    );
    let ratio =
        effect_param_value(comp_device, "ratio").unwrap_or_else(|| effect_param_default("ratio"));
    let threshold = effect_param_value(comp_device, "threshold_db")
        .unwrap_or_else(|| effect_param_default("threshold_db"));
    calculate_comp_curve_svg(threshold, ratio)
}

/// 计算展示轨的压缩器参数与衰减读数 (G-D6)。
#[must_use]
pub fn project_compressor_info(
    _project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (String, bool) {
    let track = some_or_return!(track, ("压缩器: 无可显示的音轨".to_owned(), false));
    let comp_device = track
        .devices
        .iter()
        .find(|d| d.params.iter().any(|p| p.name == "ratio") || d.name.contains("压缩"));
    let ratio = comp_device
        .and_then(|d| effect_param_value(d, "ratio"))
        .unwrap_or_else(|| effect_param_default("ratio"));
    let threshold = comp_device
        .and_then(|d| effect_param_value(d, "threshold_db"))
        .unwrap_or_else(|| effect_param_default("threshold_db"));
    let threshold_unit = effect_param_spec("threshold_db").unit;
    let ratio_unit = effect_param_spec("ratio").unit;

    (
        format!(
            "压缩器: 阈值 {threshold:.1} {threshold_unit} · 比率 {ratio:.0}{ratio_unit} · GR 0.0 dB"
        ),
        true,
    )
}

/// 循环切换展示轨压缩器的比率 (2:1 -> 4:1 -> 8:1 -> 20:1) (G-D6)。
#[must_use]
pub fn compressor_cycle_ratio_ops(project: &YebanProjectV1, track_id: EntityId) -> Vec<Op> {
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let ratio_target = track
        .devices
        .iter()
        .enumerate()
        .find_map(|(slot_idx, dev)| {
            dev.params
                .iter()
                .enumerate()
                .find_map(|(param_idx, param)| {
                    if param.name == "ratio" {
                        Some((slot_idx, param_idx, param.value))
                    } else {
                        None
                    }
                })
        });

    if let Some((slot_idx, param_idx, cur_ratio)) = ratio_target {
        let ratios = [2.0f32, 4.0, 8.0, 20.0];
        let mut next_ratio = ratios[0];
        for (i, &r) in ratios.iter().enumerate() {
            if (cur_ratio - r).abs() < 0.1 {
                next_ratio = ratios[(i + 1) % ratios.len()];
                break;
            }
        }
        vec![Op::SetParam {
            target: yeban_model::AutomationTarget::DeviceParam {
                track_id,
                slot_index: slot_idx,
                param_index: param_idx,
            },
            old_val: cur_ratio,
            new_val: next_ratio,
        }]
    } else if let Some(comp) = builtin_effect_device(BuiltinEffect::Compressor) {
        vec![Op::InsertDevice {
            track_id,
            slot_index: track.devices.len(),
            device: comp,
        }]
    } else {
        Vec::new()
    }
}

/// 计算展示轨的限制器门限与状态读数 (G-D5)。
#[must_use]
pub fn project_limiter_info(_project: &YebanProjectV1, track: Option<&TrackV3>) -> (String, bool) {
    if track.is_none() {
        return (crate::tr!("限制器： 无可显示的音轨"), false);
    }
    (
        crate::tr!("限制器： 阈值 -0.1 dBTP · 状态 正常（无越峰）"),
        true,
    )
}

/// 计算展示轨的瞬态塑形器参数读数 (G-D4)。
#[must_use]
pub fn project_shaper_info(_project: &YebanProjectV1, track: Option<&TrackV3>) -> (String, bool) {
    if track.is_none() {
        return ("瞬态塑形: 无可显示的音轨".to_owned(), false);
    }
    ("瞬态塑形: 启动 +0.0 · 维持 +0.0 (未激活)".to_owned(), true)
}

/// 循环切换指定目标的自动化泳道写模式 (G-A2)。
#[must_use]
pub fn cycle_automation_write_mode_ops(
    project: &YebanProjectV1,
    target: &AutomationTarget,
) -> Vec<Op> {
    let track_id = target.track_id();
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());

    if let Some(lane) = track.automation_lanes.get(target) {
        let next_mode = match lane.write_mode {
            AutomationWriteMode::Off => AutomationWriteMode::Touch,
            AutomationWriteMode::Touch
            | AutomationWriteMode::Latch
            | AutomationWriteMode::Write => AutomationWriteMode::Off,
        };
        let mut new_lane = lane.clone();
        new_lane.write_mode = next_mode;
        if new_lane.is_implicit() {
            vec![Op::RemoveAutomationLane {
                target: *target,
                previous_lane: lane.clone(),
            }]
        } else {
            vec![Op::SetAutomationLane {
                target: *target,
                old_lane: Some(lane.clone()),
                new_lane,
            }]
        }
    } else {
        let mut new_lane = AutomationLane::implicit(*target);
        new_lane.write_mode = AutomationWriteMode::Touch;
        vec![Op::SetAutomationLane {
            target: *target,
            old_lane: None,
            new_lane,
        }]
    }
}

/// 反转指定目标的自动化泳道读开关（T-FIX-2015934；G-A2 的读通对应项：读关时引擎不应用本泳道）。
#[must_use]
pub fn toggle_automation_read_ops(project: &YebanProjectV1, target: &AutomationTarget) -> Vec<Op> {
    let track_id = target.track_id();
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());

    if let Some(lane) = track.automation_lanes.get(target) {
        let mut new_lane = lane.clone();
        new_lane.read_enabled = !lane.read_enabled;
        if new_lane.is_implicit() {
            vec![Op::RemoveAutomationLane {
                target: *target,
                previous_lane: lane.clone(),
            }]
        } else {
            vec![Op::SetAutomationLane {
                target: *target,
                old_lane: Some(lane.clone()),
                new_lane,
            }]
        }
    } else {
        let mut new_lane = AutomationLane::implicit(*target);
        new_lane.read_enabled = false;
        vec![Op::SetAutomationLane {
            target: *target,
            old_lane: None,
            new_lane,
        }]
    }
}

/// 容差内选点：取 **tick 距离最近** 的既有点；平局按 `EntityId` 决胜（确定性）。
fn nearest_point_in_tolerance(
    points: &BTreeMap<EntityId, AutomationPoint>,
    tick: u64,
    tolerance_ticks: u64,
) -> Option<&AutomationPoint> {
    points
        .values()
        .filter(|pt| pt.tick.abs_diff(tick) <= tolerance_ticks)
        .min_by(|a, b| {
            a.tick
                .abs_diff(tick)
                .cmp(&b.tick.abs_diff(tick))
                .then_with(|| a.id.cmp(&b.id))
        })
}

/// 命中自动化泳道上的一个**既有点**（T-FIX-1437）：tick 与 value 双容差，
/// 横向 8 px、纵向 8 px。命中判定用**未吸附**的抓取位置（T-FIX-2017080
/// I2）：吸附只作用于拖动落点（[`automation_lane_drag_ops`]），先吸附再判
/// 容差会让粗网格下抓在点上判不中、抓在空处被吸到点上误判命中。
#[must_use]
#[allow(clippy::too_many_arguments)] // 泳道几何是同一组纯参数，逐项散开比匿名 struct 更易核
pub fn automation_lane_drag_hit(
    project: &YebanProjectV1,
    lane_index: usize,
    x_px: f32,
    y_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
    height_px: f32,
) -> Option<(AutomationTarget, AutomationPoint)> {
    let (target, domain_min, domain_max) = crate::automation::nth_lane_domain(project, lane_index)?;
    let track = project.tracks.get(&target.track_id())?;
    let lane = track.automation_lanes.get(&target)?;
    let abs_x = (x_px + scroll_x_px).max(0.0);
    let tick = px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0);
    let tolerance_ticks = 8u64.saturating_mul(ticks_per_pixel.max(1));
    let existing = nearest_point_in_tolerance(&lane.points, tick, tolerance_ticks)?;
    let axis = crate::automation::AutomationAxis::new(domain_min, domain_max, height_px.max(1.0));
    if (axis.y_offset(existing.value) - y_px).abs() > 8.0 {
        return None;
    }
    Some((target, *existing))
}

/// 拖动落点是否仍在源泳道带内（T-FIX-2016163）：越界必须拒绝，不得钳到值域端点。
#[must_use]
pub fn automation_lane_drop_in_band(drop_local_y: f32, height_px: f32) -> bool {
    drop_local_y.is_finite()
        && height_px.is_finite()
        && height_px > 0.0
        && drop_local_y >= 0.0
        && drop_local_y <= height_px
}

/// 一次自动化点拖动的判定结果（T-FIX-2020998）：落到已被另一点占用的
/// tick 时响亮拒绝，不生成任何删除/移动 op，保留双方原值。
#[derive(Debug, Clone, PartialEq)]
pub enum AutomationDragOutcome {
    /// 可提交的 op（空 = 无位移/越界/未命中，沿用现有手势判定）。
    Ops(Vec<Op>),
    /// 目标 tick 已有另一个点；UI 必须提示拒绝且不提交。
    TickOccupied {
        /// 冲突的 tick。
        tick: u64,
        /// 原先占用该 tick 的点（原样保留）。
        occupant: AutomationPoint,
    },
}

/// 把一次既有点拖动折成**一条** `SetAutomationPoint`（T-FIX-1437）。
/// `grid_ticks` 只吸附**落点**；抓取命中走 [`automation_lane_drag_hit`]
/// 的未吸附判定（T-FIX-2017080 I2）。T-FIX-2020998：落到同 tick 已有
/// 另一点时返回 [`AutomationDragOutcome::TickOccupied`]，绝不静默删除原点。
#[must_use]
#[allow(clippy::too_many_arguments)] // 泳道几何+网格是同一组纯参数，逐项散开比匿名 struct 更易核
pub fn automation_lane_drag_outcome(
    project: &YebanProjectV1,
    lane_index: usize,
    grab: (f32, f32),
    drop: (f32, f32),
    scroll_x_px: f32,
    ticks_per_pixel: u64,
    height_px: f32,
    grid_ticks: u64,
) -> AutomationDragOutcome {
    let Some((target, old)) = automation_lane_drag_hit(
        project,
        lane_index,
        grab.0,
        grab.1,
        scroll_x_px,
        ticks_per_pixel,
        height_px,
    ) else {
        return AutomationDragOutcome::Ops(Vec::new());
    };
    let (_, domain_min, domain_max) = some_or_return!(
        crate::automation::nth_lane_domain(project, lane_index),
        AutomationDragOutcome::Ops(Vec::new())
    );
    if !automation_lane_drop_in_band(drop.1, height_px) {
        return AutomationDragOutcome::Ops(Vec::new());
    }
    let abs_x = (drop.0 + scroll_x_px).max(0.0);
    // Pure vertical drag should not snap an existing off-grid tick; require >= 4px
    // horizontal motion before repositioning the point on the time axis (P3-3).
    let tick = if (drop.0 - grab.0).abs() < 4.0 {
        old.tick
    } else {
        snap_tick(
            px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0),
            grid_ticks,
        )
    };
    let axis = crate::automation::AutomationAxis::new(domain_min, domain_max, height_px.max(1.0));
    let value = axis.value_at_y(drop.1);
    if tick == old.tick && (value - old.value).abs() < f32::EPSILON {
        return AutomationDragOutcome::Ops(Vec::new());
    }
    // T-FIX-2020998：同 tick 冲突在提交前拒绝，保留被占点与拖来点双方原值；
    // 不再生成 RemoveAutomationPoint 静默覆盖。
    if let Some(track) = project.tracks.get(&target.track_id())
        && let Some(lane) = track.automation_lanes.get(&target)
        && let Some(occupant) = lane
            .points
            .values()
            .find(|existing| existing.id != old.id && existing.tick == tick)
    {
        return AutomationDragOutcome::TickOccupied {
            tick,
            occupant: *occupant,
        };
    }
    AutomationDragOutcome::Ops(vec![Op::SetAutomationPoint {
        target,
        point_id: old.id,
        old_point: Some(old),
        new_point: AutomationPoint {
            id: old.id,
            tick,
            value,
            curve: old.curve,
        },
    }])
}

/// [`automation_lane_drag_outcome`] 的兼容投影：冲突拒绝返回空 op 集。
#[must_use]
#[allow(clippy::too_many_arguments)] // 泳道几何+网格是同一组纯参数，逐项散开比匿名 struct 更易核
pub fn automation_lane_drag_ops(
    project: &YebanProjectV1,
    lane_index: usize,
    grab: (f32, f32),
    drop: (f32, f32),
    scroll_x_px: f32,
    ticks_per_pixel: u64,
    height_px: f32,
    grid_ticks: u64,
) -> Vec<Op> {
    match automation_lane_drag_outcome(
        project,
        lane_index,
        grab,
        drop,
        scroll_x_px,
        ticks_per_pixel,
        height_px,
        grid_ticks,
    ) {
        AutomationDragOutcome::Ops(ops) => ops,
        AutomationDragOutcome::TickOccupied { .. } => Vec::new(),
    }
}

/// 删除自动化泳道上**一个**既有点（T-FIX-1436 / ISS-MX0GK0ON-A65904）。
#[must_use]
pub fn delete_automation_point_ops(
    project: &YebanProjectV1,
    lane_index: usize,
    click_x_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
) -> Vec<Op> {
    let (target, _, _) = some_or_return!(
        crate::automation::nth_lane_domain(project, lane_index),
        Vec::new()
    );
    let track_id = target.track_id();
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let lane = some_or_return!(track.automation_lanes.get(&target), Vec::new());

    let abs_x = (click_x_px + scroll_x_px).max(0.0);
    let tick = px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0);
    let tolerance_ticks = 8u64.saturating_mul(ticks_per_pixel.max(1));
    let existing = some_or_return!(
        nearest_point_in_tolerance(&lane.points, tick, tolerance_ticks),
        Vec::new()
    );

    vec![Op::RemoveAutomationPoint {
        target,
        point_id: existing.id,
        previous_point: *existing,
    }]
}

/// 点击自动化车道添加或编辑自动化点 (G-A1)。
#[must_use]
#[allow(clippy::too_many_arguments)] // 泳道几何+网格是同一组纯参数，逐项散开比匿名 struct 更易核
pub fn automation_lane_click_ops(
    project: &YebanProjectV1,
    lane_index: usize,
    click_x_px: f32,
    click_y_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
    height_px: f32,
    grid_ticks: u64,
) -> Vec<Op> {
    let (target, domain_min, domain_max) = some_or_return!(
        crate::automation::nth_lane_domain(project, lane_index),
        Vec::new()
    );
    let track_id = target.track_id();
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());

    let abs_x = (click_x_px + scroll_x_px).max(0.0);
    let tick = snap_tick(
        px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0),
        grid_ticks,
    );

    let axis = crate::automation::AutomationAxis::new(domain_min, domain_max, height_px.max(1.0));
    let value = axis.value_at_y(click_y_px);

    let tolerance_ticks = 8u64.saturating_mul(ticks_per_pixel.max(1));

    if let Some(lane) = track.automation_lanes.get(&target) {
        let nearest = nearest_point_in_tolerance(&lane.points, tick, tolerance_ticks);
        if let Some(existing) = nearest {
            let new_point = AutomationPoint {
                id: existing.id,
                tick: existing.tick,
                value,
                curve: existing.curve,
            };
            return vec![Op::SetAutomationPoint {
                target,
                point_id: existing.id,
                old_point: Some(*existing),
                new_point,
            }];
        }
    }

    let point_id = EntityId::new();
    let new_point = AutomationPoint {
        id: point_id,
        tick,
        value,
        curve: yeban_model::CurveType::Linear,
    };
    vec![Op::SetAutomationPoint {
        target,
        point_id,
        old_point: None,
        new_point,
    }]
}

/// 只新增自动化点（T-FIX-1438 / ISS-MX0GK216-F9EEDA）。
#[allow(clippy::too_many_arguments)] // 泳道几何+网格是同一组纯参数，逐项散开比匿名 struct 更易核
pub fn automation_lane_add_point_ops(
    project: &YebanProjectV1,
    lane_index: usize,
    click_x_px: f32,
    click_y_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
    height_px: f32,
    grid_ticks: u64,
) -> Vec<Op> {
    let (target, domain_min, domain_max) = some_or_return!(
        crate::automation::nth_lane_domain(project, lane_index),
        Vec::new()
    );

    let abs_x = (click_x_px + scroll_x_px).max(0.0);
    let tick = snap_tick(
        px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0),
        grid_ticks,
    );

    let axis = crate::automation::AutomationAxis::new(domain_min, domain_max, height_px.max(1.0));
    let value = axis.value_at_y(click_y_px);

    let point_id = EntityId::new();
    let new_point = AutomationPoint {
        id: point_id,
        tick,
        value,
        curve: yeban_model::CurveType::Linear,
    };
    vec![Op::SetAutomationPoint {
        target,
        point_id,
        old_point: None,
        new_point,
    }]
}

/// 切换既有点曲线形状（T-FIX-715 / ISS-MWXHO6JS-4406D6）。
#[must_use]
pub fn cycle_automation_curve_ops(
    project: &YebanProjectV1,
    lane_index: usize,
    click_x_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
) -> Vec<Op> {
    let (target, _, _) = some_or_return!(
        crate::automation::nth_lane_domain(project, lane_index),
        Vec::new()
    );
    let track_id = target.track_id();
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let abs_x = (click_x_px + scroll_x_px).max(0.0);
    let tick = px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0);
    let tolerance_ticks = 8u64.saturating_mul(ticks_per_pixel.max(1));
    let nearest = track.automation_lanes.get(&target).and_then(|lane| {
        lane.points
            .values()
            .filter(|pt| pt.tick.abs_diff(tick) <= tolerance_ticks)
            .min_by(|a, b| {
                a.tick
                    .abs_diff(tick)
                    .cmp(&b.tick.abs_diff(tick))
                    .then_with(|| a.id.cmp(&b.id))
            })
    });
    let existing = some_or_return!(nearest, Vec::new());
    let next_curve = match existing.curve {
        yeban_model::CurveType::Linear => yeban_model::CurveType::Exponential,
        yeban_model::CurveType::Exponential => yeban_model::CurveType::Logarithmic,
        yeban_model::CurveType::Logarithmic => yeban_model::CurveType::SCurve,
        yeban_model::CurveType::SCurve => yeban_model::CurveType::Linear,
        yeban_model::CurveType::Hold | yeban_model::CurveType::Step => {
            yeban_model::CurveType::Linear
        }
    };
    let new_point = AutomationPoint {
        id: existing.id,
        tick: existing.tick,
        value: existing.value,
        curve: next_curve,
    };
    vec![Op::SetAutomationPoint {
        target,
        point_id: existing.id,
        old_point: Some(*existing),
        new_point,
    }]
}

/// 将录制的一批 (tick, value) 点转换为 `Op::SetAutomationPoint` 操作集 (G-A2)。
#[must_use]
pub fn record_automation_points_ops(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    points: &[(u64, f32)],
) -> Vec<Op> {
    if points.is_empty() {
        return Vec::new();
    }
    let track_id = target.track_id();
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let lane = track.automation_lanes.get(target);

    let mut ops = Vec::with_capacity(points.len());
    for &(tick, value) in points {
        let existing = lane.and_then(|l| l.points.values().find(|p| p.tick == tick));
        if let Some(old) = existing {
            let new_point = AutomationPoint {
                id: old.id,
                tick,
                value,
                curve: old.curve,
            };
            ops.push(Op::SetAutomationPoint {
                target: *target,
                point_id: old.id,
                old_point: Some(*old),
                new_point,
            });
        } else {
            let point_id = EntityId::new();
            let new_point = AutomationPoint {
                id: point_id,
                tick,
                value,
                curve: yeban_model::CurveType::Linear,
            };
            ops.push(Op::SetAutomationPoint {
                target: *target,
                point_id,
                old_point: None,
                new_point,
            });
        }
    }
    ops
}

/// 推子改动时，把该轨**已读启用**的 `TrackVolume` 自动化泳道整体平移同一个 dB 增量。
#[must_use]
pub fn fader_shift_volume_lane_op(
    project: &YebanProjectV1,
    target: AutomationTarget,
    old_db: f32,
    new_db: f32,
) -> Option<Op> {
    if old_db.to_bits() == new_db.to_bits() || !old_db.is_finite() || !new_db.is_finite() {
        return None;
    }
    let AutomationTarget::TrackVolume { track_id } = target else {
        return None;
    };
    let lane = project
        .tracks
        .get(&track_id)?
        .automation_lanes
        .get(&target)?;
    if !lane.read_enabled || lane.points.is_empty() {
        return None;
    }
    let delta = new_db - old_db;
    let mut shifted = lane.clone();
    for point in shifted.points.values_mut() {
        point.value = (point.value + delta).clamp(
            yeban_model::NOMINAL_GAIN_MIN_DB,
            yeban_model::NOMINAL_GAIN_MAX_DB,
        );
    }
    if shifted == *lane {
        return None;
    }
    Some(Op::SetAutomationLane {
        target,
        old_lane: Some(lane.clone()),
        new_lane: shifted,
    })
}

/// 检查给定目标是否处于自动化录制激活态 (G-A2)，并在有效模式下生成单点写入操作。
#[must_use]
pub fn record_automation_touch_ops(
    project: &YebanProjectV1,
    target: &AutomationTarget,
    tick: u64,
    value: f32,
) -> Vec<Op> {
    let track_id = target.track_id();
    let track = some_or_return!(project.tracks.get(&track_id), Vec::new());
    let lane = some_or_return!(track.automation_lanes.get(target), Vec::new());
    if lane.write_mode.is_off() {
        return Vec::new();
    }
    record_automation_points_ops(project, target, &[(tick, value)])
}

/// 矩形框选命中的**片段摆放**身份（共享核心，TUI / GUI 同口径的纯几何）。
#[must_use]
pub fn clip_rect_hits(
    project: &YebanProjectV1,
    display_ids: &[EntityId],
    track_range: (usize, usize),
    tick_range: (u64, u64),
) -> Vec<String> {
    let (row_a, row_b) = track_range;
    let (tick_a, tick_b) = tick_range;
    if tick_b <= tick_a || display_ids.is_empty() {
        return Vec::new();
    }
    let last = display_ids.len().saturating_sub(1);
    let lo = row_a.min(row_b).min(last);
    let hi = row_a.max(row_b).min(last);
    let mut hits = Vec::new();
    for index in lo..=hi {
        let track = some_or_continue!(display_ids.get(index).and_then(|id| project.tracks.get(id)));
        for placement in track.clips.values() {
            let start = placement.start_tick;
            let end = start.saturating_add(placement.duration_ticks);
            if start < tick_b && tick_a < end {
                hits.push(placement.id.to_string());
            }
        }
    }
    hits
}

/// 矩形框选命中的**音符**身份（共享核心；输入是一组已排序音符）。
#[must_use]
pub fn note_rect_hits(
    notes: &[MidiNote],
    tick_range: (u64, u64),
    pitch_range: (u8, u8),
) -> Vec<EntityId> {
    let (tick_a, tick_b) = tick_range;
    let (pitch_a, pitch_b) = pitch_range;
    if tick_b <= tick_a {
        return Vec::new();
    }
    let pitch_lo = pitch_a.min(pitch_b);
    let pitch_hi = pitch_a.max(pitch_b);
    notes
        .iter()
        .filter(|note| {
            let end = note.start_tick.saturating_add(note.duration_ticks);
            note.start_tick < tick_b
                && tick_a < end
                && note.pitch >= pitch_lo
                && note.pitch <= pitch_hi
        })
        .map(|note| note.id)
        .collect()
}

/// 选择集组合模式（共享核心，T-FIX-1538）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionCombineMode {
    /// 覆盖：只保留本次命中（旧选清空）。裸 `v`。
    Replace,
    /// 加选：旧选 ∪ 本次命中。`Shift+V`。
    Union,
    /// 减选：旧选 − 本次命中。`Ctrl+Shift+V`。
    Subtract,
}

/// 把一批新命中并入旧选集（共享纯函数，T-FIX-1538）。
#[must_use]
pub fn selection_combine<T: Ord + Clone>(
    old: &BTreeSet<T>,
    hits: impl IntoIterator<Item = T>,
    mode: SelectionCombineMode,
) -> BTreeSet<T> {
    let hits: BTreeSet<T> = hits.into_iter().collect();
    match mode {
        SelectionCombineMode::Replace => hits,
        SelectionCombineMode::Union => old.iter().cloned().chain(hits).collect(),
        SelectionCombineMode::Subtract => old.difference(&hits).cloned().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 六段 EQ 的规范名必须都能被 DSP 的拼写表认出来（界面写下去才有落点），
    /// 段数也必须等于 DSP 的六段，不允许界面比 DSP 少或多。
    #[test]
    fn channel_eq_bands_match_dsp_six_band_vocabulary() {
        assert_eq!(CHANNEL_EQ_BAND_COUNT, 6);
        for (gain, freq, q) in CHANNEL_EQ_BAND_PARAMS {
            for name in [Some(gain), Some(freq), q].into_iter().flatten() {
                assert!(
                    yeban_dsp::device_param::StripField::from_name(name).is_some(),
                    "DSP 拼写表没有 {name}"
                );
                assert!(
                    crate::effect_params::recognise(name).is_some(),
                    "effect_params 登记表没有 {name}"
                );
            }
        }
    }

    /// 通道条非 EQ 的每个参数都必须同时出现在 DSP 拼写表与 `effect_params` 登记里，
    /// 且登记表给出的范围是可写入的有限区间。
    #[test]
    fn channel_strip_extra_params_are_registered_everywhere() {
        assert!(!CHANNEL_STRIP_EXTRA_PARAMS.is_empty());
        for name in CHANNEL_STRIP_EXTRA_PARAMS {
            assert!(
                yeban_dsp::device_param::StripField::from_name(name).is_some(),
                "DSP 拼写表没有 {name}"
            );
            let (_, spec) = crate::effect_params::recognise(name)
                .unwrap_or_else(|| panic!("effect_params 登记表没有 {name}"));
            assert!(spec.min < spec.max, "{name} 的范围退化");
            assert!(
                spec.min.is_finite() && spec.max.is_finite(),
                "{name} 范围非有限"
            );
        }
    }

    /// 未装入通道条时，行投影仍给出全部参数行（值空、范围来自登记表），
    /// 界面因此不会出现“少一行”的假空态。
    #[test]
    fn channel_strip_rows_keep_registry_order_without_device() {
        let rows = channel_strip_extra_rows(None);
        assert_eq!(rows.len(), CHANNEL_STRIP_EXTRA_PARAMS.len());
        for (row, name) in rows.iter().zip(CHANNEL_STRIP_EXTRA_PARAMS) {
            assert_eq!(row.name, *name);
            assert!(row.value.is_empty());
            assert!(!row.range.is_empty());
        }
    }

    /// T-FIX-2016616：筛选按下标命中（重名各归其位、多词 AND、空串全量），
    /// 与 `filter_sidebar_content` 的名字面同序同集。
    #[test]
    fn filter_sidebar_indices_keeps_duplicate_names_apart() {
        let content = SidebarCategoryContent {
            items: vec![
                "Warm Organ".to_owned(),
                "Glass Bell".to_owned(),
                "Warm Organ".to_owned(),
                "warm pad".to_owned(),
            ],
            empty_reason: String::new(),
        };
        assert_eq!(filter_sidebar_indices(&content, "warm organ"), vec![0, 2]);
        assert_eq!(filter_sidebar_indices(&content, "  "), vec![0, 1, 2, 3]);
        assert_eq!(filter_sidebar_indices(&content, "zzz"), Vec::<usize>::new());
        let shown = filter_sidebar_content(&content, "warm organ");
        assert_eq!(shown.items, vec!["Warm Organ", "Warm Organ"]);
    }

    /// T-FIX-2017160：侧链键源标签在**九个语言**下都要真的走词表 —— 非中文语言的标签
    /// 不得等于中文源串（缺登/漏翻时 `tr_in` 会静默回退中文，本判据就是那条防线）。
    #[test]
    fn sidechain_key_labels_are_translated_in_every_language() {
        let states = [
            SidechainKeyState::NoTrack,
            SidechainKeyState::MasterBus,
            SidechainKeyState::Source(Some("Drums".to_owned())),
            SidechainKeyState::Source(None),
            SidechainKeyState::None,
        ];
        for state in &states {
            let zh = state.label(crate::cli::Language::ZhCn);
            assert!(
                zh.contains("侧链键源："),
                "{state:?} 的中文标签丢了前缀: {zh}"
            );
            for lang in crate::cli::Language::ALL {
                if lang == crate::cli::Language::ZhCn {
                    continue;
                }
                let translated = state.label(lang);
                assert_ne!(
                    translated, zh,
                    "{lang:?} 下 {state:?} 仍是中文源串（词表缺这条 msgid）"
                );
                assert!(
                    translated.contains("Drums") == zh.contains("Drums"),
                    "{lang:?} 下 {state:?} 丢了轨名占位: {translated}"
                );
            }
        }
    }

    /// T-FIX-2017160：一键插入的门设备按**插入种子**播种 —— 那组值等于改动前的契约缺省，
    /// 所以「插上一个门」的第一声与历来一致（去掉插入点的覆写，本判据立刻红）。
    #[test]
    fn builtin_gate_device_inserts_with_the_audible_seed() {
        let device = builtin_effect_device(BuiltinEffect::NoiseGate).expect("gate 必须可一键插入");
        let seed = yeban_dsp::gate::NoiseGateParams::INSERT_SEED;
        for (name, want) in [
            ("gate_threshold_db", seed.threshold_db),
            ("gate_range_db", seed.range_db),
            ("gate_ratio", seed.ratio),
            ("gate_attack_s", seed.attack_s),
            ("gate_hold_s", seed.hold_s),
            ("gate_release_s", seed.release_s),
            ("gate_hysteresis_db", seed.hysteresis_db),
            ("gate_hpf_hz", seed.hpf_hz),
            ("gate_lpf_hz", seed.lpf_hz),
        ] {
            let param = device
                .params
                .iter()
                .find(|param| param.name == name)
                .unwrap_or_else(|| panic!("插入的门设备缺参数 {name}"));
            assert!(
                (param.value - want).abs() < 1e-6,
                "{name}: 插入值 {} != 插入种子 {want}",
                param.value
            );
        }
    }

    /// T-FIX-2019995：多段压缩/齿音消除一键插入按 `INSERT_SEED` 播种，
    /// 第一声与契约缺省统一到透明/旁通之前逐值一致。
    #[test]
    fn builtin_multiband_and_deesser_insert_with_audible_seed() {
        let device =
            builtin_effect_device(BuiltinEffect::MultibandComp).expect("多段压缩必须可一键插入");
        let seed = yeban_dsp::multiband_comp::MultibandCompParams::INSERT_SEED;
        for (name, want) in [
            ("mb_low_xover_hz", seed.low_crossover_hz),
            ("mb_high_xover_hz", seed.high_crossover_hz),
            ("mb_low_ratio", seed.low_ratio),
            ("mb_mid_ratio", seed.mid_ratio),
            ("mb_high_ratio", seed.high_ratio),
        ] {
            let param = device
                .params
                .iter()
                .find(|param| param.name == name)
                .unwrap_or_else(|| panic!("插入的多段压缩缺参数 {name}"));
            assert!(
                (param.value - want).abs() < 1e-6,
                "{name}: 插入值 {} != 插入种子 {want}",
                param.value
            );
        }
        let device = builtin_effect_device(BuiltinEffect::DeEsser).expect("齿音消除必须可一键插入");
        let seed = yeban_dsp::deesser::DeEsserParams::INSERT_SEED;
        for (name, want) in [
            ("deesser_threshold_db", seed.threshold_db),
            ("deesser_range_db", seed.range_db),
            ("deesser_ratio", seed.ratio),
            ("deesser_q", seed.q),
        ] {
            let param = device
                .params
                .iter()
                .find(|param| param.name == name)
                .unwrap_or_else(|| panic!("插入的齿音消除缺参数 {name}"));
            assert!(
                (param.value - want).abs() < 1e-6,
                "{name}: 插入值 {} != 插入种子 {want}",
                param.value
            );
        }
    }

    #[test]
    fn studio_builtin_effects_build_from_contract_with_params() {
        for effect in [
            BuiltinEffect::AmpCab,
            BuiltinEffect::MultibandComp,
            BuiltinEffect::DeEsser,
            BuiltinEffect::MicroPitch,
            BuiltinEffect::VocalRider,
            BuiltinEffect::VocalShifter,
        ] {
            let device = builtin_effect_device(effect)
                .unwrap_or_else(|| panic!("{effect:?} 必须从 EFFECT_GROUPS 契约构造成功"));
            assert_eq!(device.name, effect.display_name());
            assert!(
                !device.params.is_empty(),
                "{effect:?} 构造出的设备参数表不能为空"
            );
        }
    }

    /// T-FIX-2019988：一键装 EQ 含六段全部 22 条 `eq_*`（后两段与声场路由
    /// 此前分裂在通道条组，一键设备缺段）；只含后两段/路由参数的设备也必须
    /// 被 `channel_eq_device` 识别为通道 EQ 设备。
    #[test]
    fn builtin_eq_device_carries_all_six_bands_and_routing() {
        let device = builtin_effect_device(BuiltinEffect::Eq).expect("EQ 必须可一键插入");
        assert_eq!(device.params.len(), 22, "一键 EQ 应含 22 条 eq_* 参数");
        assert!(
            device
                .params
                .iter()
                .all(|param| param.name.starts_with("eq_"))
        );
        for name in ["eq_mid3_gain", "eq_mid4_freq", "eq_low_ms"] {
            assert!(
                device.params.iter().any(|param| param.name == name),
                "一键 EQ 设备缺 {name}"
            );
        }
        let late_only = DeviceDefinition {
            params: ["eq_mid3_gain", "eq_mid4_freq", "eq_low_ms"]
                .into_iter()
                .map(|name| ParameterValue {
                    name: name.to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                })
                .collect(),
            ..device
        };
        let track = TrackV3 {
            devices: vec![late_only],
            ..TrackV3::default()
        };
        assert!(
            channel_eq_device(&track).is_some(),
            "只含后两段/声场路由的设备应被识别为通道 EQ 设备"
        );
    }

    /// T-FIX-2019759：契约每组要么有一键插入变体、要么在豁免表登记原因；
    /// 新增组未登记即红，豁免表也不得留过期或与变体重叠的条目。
    #[test]
    fn every_effect_group_has_rack_insert_or_exemption() {
        for group in crate::effect_params::EFFECT_GROUPS {
            let insertable = BuiltinEffect::ALL
                .iter()
                .any(|effect| effect.group_id() == group.id);
            let exempt = RACK_INSERT_EXEMPT_GROUPS
                .iter()
                .any(|(id, reason)| *id == group.id && !reason.is_empty());
            assert!(
                insertable ^ exempt,
                "契约分组 {} 必须恰有一键插入变体或豁免登记（insertable={insertable} exempt={exempt}）",
                group.id
            );
        }
        for (id, _) in RACK_INSERT_EXEMPT_GROUPS {
            assert!(
                crate::effect_params::EFFECT_GROUPS
                    .iter()
                    .any(|group| group.id == id),
                "豁免表条目 {id} 不是现存契约分组"
            );
        }
        for effect in BuiltinEffect::ALL {
            let device = builtin_effect_device(effect)
                .unwrap_or_else(|| panic!("{effect:?} 必须从 EFFECT_GROUPS 契约构造成功"));
            assert_eq!(device.name, effect.display_name());
            assert!(!device.params.is_empty(), "{effect:?} 参数表不能为空");
        }
    }

    #[test]
    fn notes_visible_in_window_past_last_note_is_empty_and_does_not_panic() {
        let view = ViewState::demo();
        assert!(!view.notes.is_empty(), "demo 夹具必须含音符");
        assert!(view.notes_visible_in(1.0e9, 0.0).is_empty());
    }

    #[test]
    fn notes_visible_in_whole_timeline_returns_all_notes() {
        let view = ViewState::demo();
        assert_eq!(view.notes_visible_in(0.0, f32::MAX).len(), view.notes.len());
    }

    /// T-FIX-2019718：片段窗口索引查询与全表扫描逐字等价（含跨窗长片段、
    /// 同左沿、窗外两侧、空窗），且陈旧索引（改写 clips 未重建）回退扫描仍正确。
    #[test]
    fn clips_visible_in_matches_brute_force_scan() {
        let mut view = ViewState::demo();
        let template = view.clips[0].clone();
        // 200 个片段跨多个索引块：常规片段 + 一条跨全程的长片段 + 同左沿一组。
        view.clips = (0..200)
            .map(|i| {
                let mut clip = template.clone();
                clip.index = i;
                clip.x = (i % 50) as f32 * 128.0;
                clip.width = 128.0;
                clip
            })
            .collect();
        view.clips[7].x = 0.0;
        view.clips[7].width = 100_000.0;
        view.rebuild_clip_x_index();
        let brute = |view: &ViewState, left: f32, right: f32| -> Vec<usize> {
            view.clips
                .iter()
                .enumerate()
                .filter(|(_, clip)| clip_in_horizontal_window(clip.x, clip.width, left, right))
                .map(|(index, _)| index)
                .collect()
        };
        for (left, right) in [
            (0.0, 1400.0),
            (3200.0, 4600.0),
            (6399.0, 6400.0),
            (6400.0, 6400.0),
            (1.0e9, 1.0e9 + 1400.0),
            (-500.0, -1.0),
            (0.0, f32::MAX),
        ] {
            assert_eq!(
                view.clips_visible_in(left, right),
                brute(&view, left, right),
                "window [{left}, {right}]"
            );
        }
        // 长片段在任何窗内都必须命中（块右沿最大值跳扫不得漏）。
        assert!(view.clips_visible_in(5000.0, 5100.0).contains(&7));
        // 陈旧索引：改写 clips 长度后未重建 ⇒ 回退扫描，结果仍与暴力一致。
        view.clips.truncate(37);
        assert_eq!(
            view.clips_visible_in(3200.0, 4600.0),
            brute(&view, 3200.0, 4600.0)
        );
        view.clips.clear();
        view.rebuild_clip_x_index();
        assert!(view.clips_visible_in(0.0, 1400.0).is_empty());
    }

    /// T-FIX-2016007：标准八分音符（16px 宽 × 10px 高）的命中矩形为 24×16。
    #[test]
    fn note_hit_rect_eighth_note_is_24_by_16() {
        // 视觉 100..116 × 2..12；横向容差 4px 已够 24px 宽，纵向容差 3px 得 16px 高。
        assert_eq!(
            note_hit_rect(100.0, 16.0, 2.0, 10.0),
            (96.0, -1.0, 120.0, 15.0)
        );
    }

    /// T-FIX-2016007：短音符（十六分音符，8px 宽）按中心补足到 24px 宽。
    #[test]
    fn note_hit_rect_short_note_grows_to_min_width_around_center() {
        // 视觉 160..168 × 30..40，中心 164；命中 152..176 × 27..43。
        assert_eq!(
            note_hit_rect(160.0, 8.0, 30.0, 10.0),
            (152.0, 27.0, 176.0, 43.0)
        );
    }

    /// T-FIX-2016007：宽音符只按容差扩张，不另放大。
    #[test]
    fn note_hit_rect_wide_note_only_expands_by_tolerance() {
        assert_eq!(
            note_hit_rect(0.0, 48.0, 2.0, 10.0),
            (-4.0, -1.0, 52.0, 15.0)
        );
    }

    /// T-FIX-2016007：命中矩形外的点不命中；非有限坐标不命中。
    #[test]
    fn pick_note_hit_outside_hit_rect_is_none() {
        let candidates = [(0, 100.0, 16.0, 2.0, 10.0)];
        assert_eq!(pick_note_hit(candidates, 95.0, 7.0), None);
        assert_eq!(pick_note_hit(candidates, 121.0, 7.0), None);
        assert_eq!(pick_note_hit(candidates, 108.0, 16.0), None);
        assert_eq!(pick_note_hit(candidates, f32::NAN, 7.0), None);
        assert_eq!(pick_note_hit(candidates, 108.0, f32::INFINITY), None);
    }

    /// T-FIX-2016007：视觉矩形内的点优先于只落在对方扩张区的点；
    /// 两扩张区重叠处归属最近的视觉矩形（不误触相邻音高）。
    #[test]
    fn pick_note_hit_nearest_visual_rect_wins_in_overlap() {
        // A：视觉 32..48 × 2..12（音高 60）；B：视觉 32..48 × 16..26（音高 61）。
        // 两命中矩形在 y 13..15 重叠（A：-1..15；B：13..29）。
        let candidates = [(0, 32.0, 16.0, 2.0, 10.0), (1, 32.0, 16.0, 16.0, 10.0)];
        assert_eq!(pick_note_hit(candidates, 40.0, 7.0), Some(0));
        assert_eq!(pick_note_hit(candidates, 40.0, 21.0), Some(1));
        assert_eq!(pick_note_hit(candidates, 40.0, 13.0), Some(0));
        assert_eq!(pick_note_hit(candidates, 40.0, 15.0), Some(1));
        // 视觉矩形内的点胜过扩张区：y=13 在 A 视觉外（A 视觉止于 12）但仍属 A；
        // y=16 在 B 视觉内，即使 A 的命中矩形已不含该点。
        assert_eq!(pick_note_hit(candidates, 40.0, 16.0), Some(1));
    }

    /// T-FIX-2016007：候选顺序不影响最近裁决（旧“最后命中胜出”已被取代）。
    #[test]
    fn pick_note_hit_order_does_not_change_nearest_winner() {
        let forward = [(0, 32.0, 16.0, 2.0, 10.0), (1, 32.0, 16.0, 16.0, 10.0)];
        let reversed = [(1, 32.0, 16.0, 16.0, 10.0), (0, 32.0, 16.0, 2.0, 10.0)];
        assert_eq!(pick_note_hit(forward, 40.0, 13.0), Some(0));
        assert_eq!(pick_note_hit(reversed, 40.0, 13.0), Some(0));
        assert_eq!(pick_note_hit(forward, 40.0, 15.0), Some(1));
        assert_eq!(pick_note_hit(reversed, 40.0, 15.0), Some(1));
    }

    /// T-FIX-2016008：演示工程 6 轨的“未绑定原因”必须按轨道类型 / 乐器设备 /
    /// 片段分层，不能全写同一句；绑定入口只给无发声设备的 MIDI 轨，试听
    /// 入口只给能发声的 MIDI 轨。按轨名取列，不依赖投影顺序。
    #[test]
    fn demo_sfz_report_unbound_reasons_distinguish_track_kinds() {
        let view = ViewState::demo();
        let names = view.track_names();
        let reasons = view.track_sfz_report_unbound_reasons();
        let can_bind = view.track_sfz_report_can_bind();
        let can_audition = view.track_sfz_report_can_audition();
        assert_eq!(names.len(), 6, "演示工程应有 6 条非主总线轨道");
        let by_name = |index: usize| -> (&str, &str, bool, bool) {
            (
                names[index].as_str(),
                reasons[index].as_str(),
                can_bind[index],
                can_audition[index],
            )
        };
        let mut rows: Vec<(&str, &str, bool, bool)> = (0..names.len()).map(by_name).collect();
        rows.sort_by_key(|row| row.0);
        assert_eq!(
            rows,
            vec![
                ("主音", "未绑定采样器 · 本轨暂无片段", true, false),
                ("弦乐", "未绑定采样器 · 本轨暂无片段", true, false),
                ("打击", "音频轨：直接播放音频片段，无需采样器", false, false),
                ("贝斯", "音频轨：直接播放音频片段，无需采样器", false, false),
                (
                    "铺底",
                    "未绑定采样器 · 本轨有 MIDI 片段但无发声设备，播放静音",
                    true,
                    false
                ),
                ("鼓", "内置乐器发声，无需 SFZ 采样器", false, true),
            ]
        );
    }

    /// T-FIX-2016151：侧栏过滤夹具（4 条；第 4 条无空格，用于区分
    /// “全空格查询”去空白后应回全部、而非仅回含空格的 3 条）。
    fn sidebar_filter_fixture() -> SidebarCategoryContent {
        SidebarCategoryContent {
            items: vec![
                "Salamander Grand Piano".to_string(),
                "Virtuoso Drums — Basic Kit".to_string(),
                "909 鼓组".to_string(),
                "Flute".to_string(),
            ],
            empty_reason: String::new(),
        }
    }

    /// T-FIX-2016151：尾空格不参与匹配——“a ”与“a”同结果。
    /// （根因：此前原样进子串，“a ”无一匹配，列表清空，用户看到的就是“空格被吞”。）
    #[test]
    fn filter_sidebar_trailing_space_matches_like_trimmed() {
        let content = sidebar_filter_fixture();
        let plain = filter_sidebar_content(&content, "a");
        let spaced = filter_sidebar_content(&content, "a ");
        assert_eq!(
            plain.items,
            vec![
                "Salamander Grand Piano".to_string(),
                "Virtuoso Drums — Basic Kit".to_string(),
            ]
        );
        assert_eq!(spaced.items, plain.items);
        assert_eq!(spaced.empty_reason, "");
    }

    /// T-FIX-2016151：首空格不参与匹配——“ a”与“a”同结果。
    #[test]
    fn filter_sidebar_leading_space_matches_like_trimmed() {
        let content = sidebar_filter_fixture();
        assert_eq!(
            filter_sidebar_content(&content, " a").items,
            filter_sidebar_content(&content, "a").items
        );
    }

    /// T-FIX-2016151：全是空格的查询等同空串——回全部 4 条（含无空格的 Flute）。
    /// （此前“ ”只回含空格的 3 条，尾空格查询直接清空是同一根因。）
    #[test]
    fn filter_sidebar_all_spaces_returns_everything() {
        let content = sidebar_filter_fixture();
        let shown = filter_sidebar_content(&content, " ");
        assert_eq!(shown.items.len(), 4);
        assert_eq!(shown.empty_reason, "");
    }

    /// T-FIX-2016151：首尾都有空格——“  a  ”与“a”同结果。
    #[test]
    fn filter_sidebar_surrounding_spaces_matches_like_trimmed() {
        let content = sidebar_filter_fixture();
        assert_eq!(
            filter_sidebar_content(&content, "  a  ").items,
            filter_sidebar_content(&content, "a").items
        );
    }

    /// T-FIX-2016196：多词逐词 AND 匹配——“grand piano”两词齐备，只命中 Salamander。
    #[test]
    fn filter_sidebar_multi_word_all_words_present_matches() {
        let content = sidebar_filter_fixture();
        assert_eq!(
            filter_sidebar_content(&content, "grand piano").items,
            vec!["Salamander Grand Piano".to_string()]
        );
    }

    /// T-FIX-2016151：无匹配时理由写去空白后的查询——“Z ”的理由是「Z」不是「Z 」。
    #[test]
    fn filter_sidebar_no_match_reason_shows_trimmed_query() {
        let content = sidebar_filter_fixture();
        let shown = filter_sidebar_content(&content, "Z ");
        assert!(shown.items.is_empty());
        assert_eq!(shown.empty_reason, sidebar_no_match_reason("Z", 4));
        assert!(!shown.empty_reason.contains("Z 」"));
    }

    /// T-FIX-2016196：多词按空白切分后 AND 匹配，词不连续也能命中。
    #[test]
    fn filter_sidebar_multi_word_non_contiguous_still_matches() {
        let content = sidebar_filter_fixture();
        let shown = filter_sidebar_content(&content, "a basic");
        assert_eq!(shown.items, vec!["Virtuoso Drums — Basic Kit".to_string()]);
        assert_eq!(shown.empty_reason, "");
    }

    /// T-FIX-2016196：缺任一词不命中，且仍按整串去空白后写空态理由。
    #[test]
    fn filter_sidebar_missing_one_word_stays_empty() {
        let content = sidebar_filter_fixture();
        let shown = filter_sidebar_content(&content, "basic flute");
        assert!(shown.items.is_empty());
        assert_eq!(
            shown.empty_reason,
            sidebar_no_match_reason("basic flute", 4)
        );
    }

    /// T-FIX-2016151：全角空格同样去空白——“a　”（U+3000）与“a”同结果。
    #[test]
    fn filter_sidebar_full_width_space_trims_like_ascii() {
        let content = sidebar_filter_fixture();
        assert_eq!(
            filter_sidebar_content(&content, "a\u{3000}").items,
            filter_sidebar_content(&content, "a").items
        );
    }

    /// T-FIX-2016151：空串原样返回全部（既有行为守卫）。
    #[test]
    fn filter_sidebar_empty_query_returns_everything() {
        let content = sidebar_filter_fixture();
        let shown = filter_sidebar_content(&content, "");
        assert_eq!(shown.items.len(), 4);
        assert_eq!(shown.empty_reason, "");
    }

    #[test]
    fn automation_vertical_drag_preserves_unsnapped_tick() {
        let mut project = demo_project();
        let mut selected = None;
        for idx in 0..32 {
            let Some((target, min, max)) = crate::automation::nth_lane_domain(&project, idx) else {
                break;
            };
            if matches!(target, AutomationTarget::TrackVolume { .. }) && min < -8.0 && max > -8.0 {
                selected = Some((idx, target, min, max));
                break;
            }
        }
        let (lane_idx, target, min, max) = selected.expect("demo 工程必须含音量泳道");
        let track_id = target.track_id();
        let track = project.tracks.get_mut(&track_id).expect("track");
        let lane = track.automation_lanes.get_mut(&target).expect("lane");
        let point_id = EntityId::new();
        lane.points.clear();
        lane.points.insert(
            point_id,
            yeban_model::AutomationPoint {
                id: point_id,
                tick: 2926,
                value: -8.0,
                curve: yeban_model::CurveType::Linear,
            },
        );
        let height = 40.0;
        let axis = crate::automation::AutomationAxis::new(min, max, height);
        let x = 2926.0 / (DEFAULT_TICKS_PER_PIXEL as f32);
        let grab = (x, axis.y_offset(-8.0));
        let ops = automation_lane_drag_ops(
            &project,
            lane_idx,
            grab,
            (x, axis.y_offset(-12.0)),
            0.0,
            DEFAULT_TICKS_PER_PIXEL,
            height,
            240,
        );
        let Some(Op::SetAutomationPoint { new_point, .. }) = ops.first() else {
            panic!("垂直拖动应产生一条改值 op: {ops:?}");
        };
        assert_eq!(new_point.tick, 2926, "纯垂直拖动不得改写既有 tick");
        assert!(new_point.value < -8.0, "纵向值必须更新");
    }

    #[test]
    fn automation_drag_rejects_out_of_band_drop_and_keeps_in_band_drop() {
        let project = demo_project();
        let mut volume_lane = None;
        for idx in 0..32 {
            let Some((target, min, max)) = crate::automation::nth_lane_domain(&project, idx) else {
                break;
            };
            if matches!(target, AutomationTarget::TrackVolume { .. }) && min < -8.0 && max > -8.0 {
                volume_lane = Some((idx, min, max));
                break;
            }
        }
        let (lane_idx, min, max) = volume_lane.expect("demo 工程必须含 -60..12 dB 音量泳道");
        let height = 40.0;
        let axis = crate::automation::AutomationAxis::new(min, max, height);
        let x = 64.0f32; // tick 1920 / DEFAULT_TICKS_PER_PIXEL(30) = 64 px
        let grab = (x, axis.y_offset(-8.0));

        let in_band = automation_lane_drag_ops(
            &project,
            lane_idx,
            grab,
            (x, axis.y_offset(-9.0)),
            0.0,
            DEFAULT_TICKS_PER_PIXEL,
            height,
            0,
        );
        assert_eq!(in_band.len(), 1, "带内拖动必须产生一条 SetAutomationPoint");

        let out_of_band = automation_lane_drag_ops(
            &project,
            lane_idx,
            grab,
            (x, height + 0.1),
            0.0,
            DEFAULT_TICKS_PER_PIXEL,
            height,
            0,
        );
        assert!(
            out_of_band.is_empty(),
            "越过泳道带下沿必须拒绝，不能钳到 -60 dB 后提交"
        );

        assert!(automation_lane_drop_in_band(0.0, height));
        assert!(automation_lane_drop_in_band(height, height));
        assert!(!automation_lane_drop_in_band(height + 0.1, height));
        assert!(!automation_lane_drop_in_band(-0.1, height));
    }

    /// T-FIX-2020998（ISS-MYBLON5T-27D6B8）：拖到已有同 tick 点必须响亮拒绝，
    /// 不生成 RemoveAutomationPoint，原点 id/curve/value 与拖来点原值全部保留；
    /// 拖到空 tick 仍正常生成单条移动 op。
    #[test]
    fn automation_lane_drag_onto_existing_tick_is_rejected_and_keeps_both_points() {
        let mut project = demo_project();
        let (target, min, max) = (0..64)
            .find_map(|idx| {
                let (t, lo, hi) = crate::automation::nth_lane_domain(&project, idx)?;
                ((hi - lo) > 10.0).then_some((t, lo, hi))
            })
            .expect("demo project must have a volume automation lane");
        let lane_idx = (0..64)
            .find(|&idx| {
                crate::automation::nth_lane_domain(&project, idx)
                    .is_some_and(|(t, _, _)| t == target)
            })
            .expect("lane index");
        let track = project
            .tracks
            .get_mut(&target.track_id())
            .expect("track exists");
        let lane = track
            .automation_lanes
            .get_mut(&target)
            .expect("lane exists");
        let p_a = AutomationPoint {
            id: EntityId::new(),
            tick: 0,
            value: (min + max) * 0.5,
            curve: yeban_model::CurveType::Linear,
        };
        let p_b = AutomationPoint {
            id: EntityId::new(),
            tick: 960,
            value: max - 1.0,
            curve: yeban_model::CurveType::SCurve,
        };
        let mut points = std::collections::BTreeMap::new();
        points.insert(p_a.id, p_a);
        points.insert(p_b.id, p_b);
        lane.points = points;
        let height = 40.0;
        let axis = crate::automation::AutomationAxis::new(min, max, height);
        let tpp = DEFAULT_TICKS_PER_PIXEL as f32;
        let grab = (0.0, axis.y_offset(p_a.value));
        let conflict_drop = (960.0 / tpp, axis.y_offset(max));
        let outcome = automation_lane_drag_outcome(
            &project,
            lane_idx,
            grab,
            conflict_drop,
            0.0,
            DEFAULT_TICKS_PER_PIXEL,
            height,
            960,
        );
        match outcome {
            AutomationDragOutcome::TickOccupied { tick, occupant } => {
                assert_eq!(tick, 960, "冲突 tick 必须是落点吸附后的 960");
                assert_eq!(occupant.id, p_b.id, "被占用点身份必须原样上报");
                assert_eq!(occupant.curve, yeban_model::CurveType::SCurve);
                assert!((occupant.value - p_b.value).abs() < f32::EPSILON);
            }
            other => panic!("dragging onto an occupied tick must be rejected: {other:?}"),
        }
        let ops = automation_lane_drag_ops(
            &project,
            lane_idx,
            grab,
            conflict_drop,
            0.0,
            DEFAULT_TICKS_PER_PIXEL,
            height,
            960,
        );
        assert!(
            ops.is_empty(),
            "同 tick 冲突不得生成任何删除/移动 op: {ops:?}"
        );
        let lane_after = &project.tracks[&target.track_id()].automation_lanes[&target];
        assert_eq!(lane_after.points.get(&p_a.id), Some(&p_a));
        assert_eq!(lane_after.points.get(&p_b.id), Some(&p_b));

        let empty_outcome = automation_lane_drag_outcome(
            &project,
            lane_idx,
            grab,
            (1920.0 / tpp, axis.y_offset(max)),
            0.0,
            DEFAULT_TICKS_PER_PIXEL,
            height,
            960,
        );
        match empty_outcome {
            AutomationDragOutcome::Ops(ops) => {
                assert_eq!(ops.len(), 1, "空 tick 拖动只应有一条移动 op: {ops:?}");
                assert!(
                    !ops.iter()
                        .any(|op| matches!(op, Op::RemoveAutomationPoint { .. })),
                    "空 tick 拖动不得删除任何点: {ops:?}"
                );
                assert!(
                    matches!(
                        &ops[0],
                        Op::SetAutomationPoint { point_id, new_point, .. }
                            if *point_id == p_a.id && new_point.tick == 1920
                    ),
                    "拖动必须移动被抓取的点到空 tick: {ops:?}"
                );
            }
            other => panic!("dragging to an empty tick must produce ops: {other:?}"),
        }
    }

    /// T-FIX-2016188 判据 1：生成轨名含角色（MainA 不加后缀，与片段名约定一致）。
    #[test]
    fn drum_gen_track_name_includes_role_except_main_a() {
        let styles = yeban_theory::factory_drum_styles().expect("出厂风格预置必须可读");
        let preset = &styles[0];
        let main_a = drum_gen_track_name(preset, yeban_theory::DrumLoopRole::MainA);
        assert_eq!(main_a, format!("{} Drums", preset.name));
        let mut names = vec![main_a];
        for role in yeban_theory::DrumLoopRole::ALL {
            if role == yeban_theory::DrumLoopRole::MainA {
                continue;
            }
            let name = drum_gen_track_name(preset, role);
            assert!(
                name.contains(preset.drum_loop(role).name.as_str()),
                "轨名 {name} 必须含角色英文名 {}",
                preset.drum_loop(role).name
            );
            assert_ne!(name, format!("{} Drums", preset.name));
            names.push(name);
        }
        let mut unique = names.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 8, "八角色轨名必须互不相同");
    }

    /// T-FIX-2016188 判据 1b：ops 批次里的新建轨名与片段名均含角色。
    #[test]
    fn drum_gen_ops_for_role_track_and_clip_names_include_role() {
        let styles = yeban_theory::factory_drum_styles().expect("出厂风格预置必须可读");
        let preset = &styles[0];
        let project = demo_project();
        let params = yeban_theory::DrumGenParams::default();
        let role = yeban_theory::DrumLoopRole::FillPhrase;
        let ops = drum_gen_ops_for_role(&project, preset, &params, None, role)
            .expect("默认参数在 demo 工程上必须可生成");
        let track_name = ops
            .iter()
            .find_map(|op| match op {
                Op::AddTrack { track, .. } if track.kind == TrackKind::Midi => {
                    Some(track.name.clone())
                }
                _ => None,
            })
            .expect("生成批次必须含新建 MIDI 轨");
        assert!(
            track_name.contains(preset.drum_loop(role).name.as_str()),
            "轨名 {track_name} 必须含角色英文名 {}",
            preset.drum_loop(role).name
        );
        let (clip_name, _) = drum_gen_clip_summary(&ops).expect("生成批次必须含新片段");
        assert!(
            clip_name.contains(preset.drum_loop(role).name.as_str()),
            "片段名 {clip_name} 必须含角色英文名 {}",
            preset.drum_loop(role).name
        );
    }

    /// T-FIX-2016188 判据 2：换风格保留角色序号，越界序号回 MainA。
    #[test]
    fn drum_gen_preserved_loop_index_keeps_valid_role() {
        let main_a = yeban_theory::DrumLoopRole::MainA as i32;
        assert_eq!(drum_gen_preserved_loop_index(0), 0);
        assert_eq!(drum_gen_preserved_loop_index(3), 3);
        assert_eq!(drum_gen_preserved_loop_index(7), 7);
        assert_eq!(drum_gen_preserved_loop_index(-1), main_a);
        assert_eq!(drum_gen_preserved_loop_index(8), main_a);
        assert_eq!(drum_gen_preserved_loop_index(100), main_a);
    }

    /// T-FIX-2016188 判据 3：显式生成替换上一条草稿——清理批次移除旧轨与旧片段，不累积。
    #[test]
    fn drum_gen_draft_cleanup_removes_previous_draft_track_and_clip() {
        let styles = yeban_theory::factory_drum_styles().expect("出厂风格预置必须可读");
        let preset = &styles[0];
        let params = yeban_theory::DrumGenParams::default();
        let project = demo_project();
        let ops = drum_gen_ops_for_role(
            &project,
            preset,
            &params,
            None,
            yeban_theory::DrumLoopRole::MainA,
        )
        .expect("默认参数在 demo 工程上必须可生成");
        let draft = drum_gen_draft_from_ops(&ops).expect("生成批次必须能提取预听草稿");
        // 把批次落到工程复本上：复用模型 Op::apply，不手工折叠。
        // （apply_ops.rs 的 apply_ops 是 CLI 文件/NoteOp 入口，不适用于模型 Op 批次。）
        let mut after = project.clone();
        for op in &ops {
            op.apply(&mut after).expect("生成批次必须能落到工程复本");
        }
        let cleanup =
            drum_gen_draft_cleanup_ops(&after, &draft).expect("草稿未被改动时清理必须成功");
        assert!(
            cleanup.iter().any(|op| matches!(
                op,
                Op::RemoveTrack { track_id, .. } if draft.track_ids.contains(track_id)
            )),
            "清理批次必须移除上一条草稿的轨"
        );
        assert!(
            cleanup.iter().any(|op| matches!(
                op,
                Op::RemoveClip { clip_id, .. } if *clip_id == draft.clip_id
            )),
            "清理批次必须移除上一条草稿的片段"
        );
    }

    /// Batch 15 #27：选中既有 MIDI 轨生成鼓机片段时复用该轨，重复生成清理只删草稿片段不删轨。
    #[test]
    fn drum_gen_draft_cleanup_reuses_selected_midi_track_without_deleting_it() {
        let styles = yeban_theory::factory_drum_styles().expect("出厂风格预置必须可读");
        let preset = &styles[0];
        let params = yeban_theory::DrumGenParams::default();
        let project = demo_project();
        let midi_track = project
            .tracks
            .values()
            .find(|t| t.kind == TrackKind::Midi && t.id != project.master_bus_track_id)
            .cloned()
            .expect("demo 工程必须有非主总线 MIDI 轨");
        let ops = drum_gen_ops_for_role(
            &project,
            preset,
            &params,
            Some(&midi_track),
            yeban_theory::DrumLoopRole::MainA,
        )
        .expect("复用既有 MIDI 轨生成必须成功");
        let draft = drum_gen_draft_from_ops(&ops).expect("复用轨生成批次必须能提取草稿");
        assert!(draft.track_ids.is_empty(), "复用既有轨不应记录新建轨");
        assert_eq!(draft.target_track_id, Some(midi_track.id));
        let mut after = project.clone();
        for op in &ops {
            op.apply(&mut after).expect("复用轨生成批次必须能落到工程");
        }
        let cleanup = drum_gen_draft_cleanup_ops(&after, &draft)
            .expect("复用轨草稿清理必须成功（即使轨上有用户其他片段）");
        assert!(
            !cleanup
                .iter()
                .any(|op| matches!(op, Op::RemoveTrack { .. })),
            "复用既有轨清理绝不能删除用户轨道"
        );
        assert!(
            cleanup.iter().any(|op| matches!(
                op,
                Op::RemoveClipPlacement { track_id, .. } if *track_id == midi_track.id
            )),
            "清理必须移除草稿摆放"
        );
        assert!(
            cleanup.iter().any(|op| matches!(
                op,
                Op::RemoveClip { clip_id, .. } if *clip_id == draft.clip_id
            )),
            "清理必须移除草稿片段"
        );
        for op in &cleanup {
            op.apply(&mut after).expect("清理批次必须能安全应用");
        }
        assert!(
            after.tracks.contains_key(&midi_track.id),
            "清理后既有 MIDI 轨必须完好保留"
        );
    }

    /// 建一个只含主总线 + 给定名字的 MIDI 轨的工程（默认名判据的夹具）。
    fn project_with_named_midi(names: &[&str]) -> YebanProjectV1 {
        let mut project = demo_project();
        let template = project
            .tracks
            .values()
            .find(|track| track.kind == TrackKind::Midi)
            .cloned()
            .expect("演示夹具必须有 MIDI 轨");
        project
            .tracks
            .retain(|_, track| track.kind == TrackKind::Master);
        for name in names {
            let mut track = template.clone();
            track.id = EntityId::new();
            track.name = (*name).to_owned();
            project.tracks.insert(track.id, track);
        }
        project
    }

    /// 审计 2017773 镜像面：默认名 Folder 轨不占 MIDI 序号。
    #[test]
    fn folder_track_does_not_take_a_midi_number() {
        let project = project_with_named_midi(&["Folder 1", "MIDI 1"]);
        assert_eq!(new_track_name(&project, NewTrackKind::Midi), "MIDI 2");
        assert_eq!(new_track_name(&project, NewTrackKind::Folder), "Folder 2");
    }

    /// Folder 侧口径不回退：只数默认名的文件夹轨，普通 MIDI 轨不占 Folder 号。
    #[test]
    fn folder_counting_still_ignores_plain_midi_tracks() {
        let project = project_with_named_midi(&["Folder 1", "Lead"]);
        assert_eq!(new_track_name(&project, NewTrackKind::Folder), "Folder 2");
        // 普通 MIDI 轨照旧占 MIDI 号，但 Folder 1 不再顶一个号。
        assert_eq!(new_track_name(&project, NewTrackKind::Midi), "MIDI 2");
    }

    /// 改过名的文件夹轨不再占号（默认名判据按名字，不按身份猜）。
    #[test]
    fn renamed_folder_track_stops_counting() {
        let project = project_with_named_midi(&["Pad"]);
        assert_eq!(new_track_name(&project, NewTrackKind::Folder), "Folder 1");
        assert_eq!(new_track_name(&project, NewTrackKind::Midi), "MIDI 2");
    }

    /// 其它轨种不受影响：没有音频轨时仍是 Audio 1。
    #[test]
    fn audio_numbering_is_unchanged() {
        let project = project_with_named_midi(&["Folder 1", "MIDI 1"]);
        assert_eq!(new_track_name(&project, NewTrackKind::Audio), "Audio 1");
        assert_eq!(new_track_name(&project, NewTrackKind::AuxReturn), "Aux 1");
    }
}

#[cfg(test)]
mod sidechain_key_i18n_tests {
    use crate::bridge::{demo_project, project_sidechain_info_in};
    use crate::cli::Language;
    use crate::i18n::{render, tr_in};
    use yeban_model::EntityId;
    use yeban_model::project::{RoutingEdge, RoutingKind};

    /// T-FIX-2017669 A6/A8：侧链行 TouchArea 必须绑 enabled；
    /// 换边必须断开该目的全部节点级 Sidechain 边（lane 组边保留）。
    #[test]
    fn sidechain_cycle_clears_all_node_level_edges_and_row_is_gated() {
        let slint = include_str!("../ui/console/device_rack.slint");
        assert!(
            slint.contains("enabled: root.sidechain-available;"),
            "侧链行 TouchArea 必须以 sidechain-available 为 enabled 绑定"
        );

        let mut project = demo_project();
        let master = project.master_bus_track_id;
        let dest = *project
            .tracks
            .keys()
            .find(|id| **id != master)
            .expect("演示工程必须有一条非主轨");
        let src = *project
            .tracks
            .keys()
            .find(|id| **id != master && **id != dest)
            .expect("演示工程必须有第二条非主轨");
        project.routing_graph.edges.retain(|_, edge| {
            !(edge.kind == RoutingKind::Sidechain && edge.destination_node == dest)
        });
        let mut node_edge_ids = Vec::new();
        for _ in 0..3 {
            let id = EntityId::new();
            node_edge_ids.push(id);
            project.routing_graph.edges.insert(
                id,
                RoutingEdge {
                    id,
                    source_node: src,
                    destination_node: dest,
                    kind: RoutingKind::Sidechain,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            );
        }
        let lane_edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            lane_edge_id,
            RoutingEdge {
                id: lane_edge_id,
                source_node: src,
                destination_node: dest,
                kind: RoutingKind::Sidechain,
                gain_db: None,
                source_lane: Some(0),
                dest_lane: Some(0),
            },
        );

        let ops = crate::bridge::sidechain_cycle_ops(&project, dest);
        let disconnected: Vec<EntityId> = ops
            .iter()
            .filter_map(|op| match op {
                yeban_model::Op::DisconnectRouting { edge_id, .. } => Some(*edge_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            disconnected.len(),
            3,
            "换边必须断开全部 3 条节点级边，实得 {disconnected:?}"
        );
        for id in &node_edge_ids {
            assert!(disconnected.contains(id), "节点级边 {id} 必须被断开");
        }
        assert!(
            !disconnected.contains(&lane_edge_id),
            "lane 组边是独立目的组，不得被节点级换边清掉"
        );
        let connects = ops
            .iter()
            .filter(|op| matches!(op, yeban_model::Op::ConnectRouting { .. }))
            .count();
        assert!(connects <= 1, "换边至多新建一条边，实得 {connects}");
    }

    /// T-FIX-2020119：只有 lane 组边时键源行显示「无」，与循环口径一致
    /// （lane 边是独立目的组，不算节点级当前键源）。
    #[test]
    fn sidechain_row_ignores_lane_group_edges() {
        let mut project = demo_project();
        let master = project.master_bus_track_id;
        let dest = *project
            .tracks
            .keys()
            .find(|id| **id != master)
            .expect("演示工程必须有一条非主轨");
        let src = *project
            .tracks
            .keys()
            .find(|id| **id != master && **id != dest)
            .expect("演示工程必须有第二条非主轨");
        project.routing_graph.edges.retain(|_, edge| {
            !(edge.kind == RoutingKind::Sidechain && edge.destination_node == dest)
        });
        let lane_edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            lane_edge_id,
            RoutingEdge {
                id: lane_edge_id,
                source_node: src,
                destination_node: dest,
                kind: RoutingKind::Sidechain,
                gain_db: None,
                source_lane: Some(0),
                dest_lane: Some(0),
            },
        );
        let track = project.tracks.get(&dest).expect("目的轨必须存在").clone();
        let (label, available) = project_sidechain_info_in(Language::ZhCn, &project, Some(&track));
        assert!(available, "非主轨键源行必须可用");
        assert_eq!(label, "侧链键源： 无 (点击切换)");
    }

    fn has_cjk(text: &str) -> bool {
        text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    }

    /// T-FIX-2016589：四条侧链键源变体在八语下均取词表译文，中文原样返回；
    /// 可用性标志位不变（无权/主总线 false，有轨 true）。
    #[test]
    fn sidechain_key_label_is_localized_in_every_language() {
        let project = demo_project();
        let master = project.master_bus_track_id;
        let (track_id, track) = project
            .tracks
            .iter()
            .find(|(id, _)| **id != master)
            .map(|(id, track)| (*id, track.clone()))
            .expect("演示工程必须有一条非主轨");
        let master_track = project
            .tracks
            .get(&master)
            .expect("演示工程必须有主总线轨")
            .clone();

        // 变体 C：有侧链边（源用主总线，名字已知）。
        let mut keyed = project.clone();
        keyed.routing_graph.edges.insert(
            EntityId::new(),
            RoutingEdge {
                id: EntityId::new(),
                source_node: master,
                destination_node: track_id,
                kind: RoutingKind::Sidechain,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        // 变体 D：无侧链边（清掉指向该轨的侧链边）。
        let mut plain = project.clone();
        plain.routing_graph.edges.retain(|_, edge| {
            !(edge.kind == RoutingKind::Sidechain && edge.destination_node == track_id)
        });

        let master_name = master_track.name.clone();
        for lang in Language::ALL {
            let (lost, lost_ok) = project_sidechain_info_in(lang, &project, None);
            assert!(!lost_ok, "{lang:?}: 无展示轨必须不可用");
            assert_eq!(lost, tr_in(lang, "侧链键源： 无可显示的音轨"), "{lang:?}");

            let (bus, bus_ok) = project_sidechain_info_in(lang, &project, Some(&master_track));
            assert!(!bus_ok, "{lang:?}: 主总线必须不可侧链");
            assert_eq!(bus, tr_in(lang, "侧链键源： 主总线不可侧链"), "{lang:?}");

            let (none, none_ok) = project_sidechain_info_in(lang, &plain, Some(&track));
            assert!(none_ok, "{lang:?}: 普通轨必须可用");
            assert_eq!(none, tr_in(lang, "侧链键源： 无 (点击切换)"), "{lang:?}");

            let (src, src_ok) = project_sidechain_info_in(lang, &keyed, Some(&track));
            assert!(src_ok, "{lang:?}: 有键源的轨必须可用");
            assert_eq!(
                src,
                render(
                    &tr_in(lang, "侧链键源： 轨 {} (点击切换)"),
                    std::slice::from_ref(&master_name)
                ),
                "{lang:?}"
            );

            if lang == Language::ZhCn {
                assert!(has_cjk(&none), "中文界面必须显示中文原文");
                assert_eq!(none, "侧链键源： 无 (点击切换)");
            } else {
                for (label, msgid) in [
                    (&lost, "侧链键源： 无可显示的音轨"),
                    (&bus, "侧链键源： 主总线不可侧链"),
                    (&none, "侧链键源： 无 (点击切换)"),
                    (&src, "侧链键源： 轨 {} (点击切换)"),
                ] {
                    assert_ne!(label.as_str(), "", "{lang:?}: 译文不得为空");
                    // 日语正字含汉字，不能按 CJK 判；其余七语出现汉字即漏译回落。
                    if lang != Language::JaJp {
                        assert!(!has_cjk(label), "{lang:?}: 本地化串不得含中文：{label}");
                    }
                    assert_ne!(label, msgid, "{lang:?}: 未命中词表（回落成中文 msgid）");
                }
            }
        }
    }
}

#[cfg(test)]
mod device_latency_label_tests {
    use super::device_latency_label;
    use crate::cli::Language;

    fn external(latency_samples: u32) -> yeban_model::DeviceDefinition {
        yeban_model::DeviceDefinition {
            kind: yeban_model::DeviceKind::ExternalEffect,
            latency_samples,
            ..Default::default()
        }
    }

    /// T-FIX-2016543：设备行延迟读数必须按界面语言出词表译文，不能把中文拼进去。
    #[test]
    fn latency_label_is_localised_in_all_eight_targets() {
        let device = external(128);
        assert_eq!(
            device_latency_label(&device, Language::ZhCn),
            "延迟 128 采样"
        );
        for lang in Language::ALL {
            if lang == Language::ZhCn {
                continue;
            }
            let label = device_latency_label(&device, lang);
            assert!(
                label.contains("128"),
                "{lang:?} lost the sample count: {label}"
            );
            assert!(
                !label.contains('延') && !label.contains('迟') && !label.contains("采样"),
                "{lang:?} still renders Chinese: {label}"
            );
        }
    }

    /// 非外置插件设备不出延迟行。
    #[test]
    fn latency_label_is_empty_for_builtin_devices() {
        let device = yeban_model::DeviceDefinition {
            kind: yeban_model::DeviceKind::InternalEffect,
            latency_samples: 128,
            ..Default::default()
        };
        assert!(device_latency_label(&device, Language::EnUs).is_empty());
    }
}

#[cfg(test)]
mod limiter_status_line_i18n_tests {
    use crate::cli::Language;
    use crate::i18n::tr_in;

    /// T-FIX-2019803（审计 R1754-2 F1）：限制器状态行三处字面统一 ——
    /// bridge 运行时、两处 Slint 缺省值、九语 ch07 引文必须逐字一致，
    /// 且运行时走 i18n（八语不得回落中文源串）。
    #[test]
    fn limiter_status_line_literal_matches_manual_quotes_in_every_language() {
        const OK: &str = "限制器： 阈值 -0.1 dBTP · 状态 正常（无越峰）";
        const NONE: &str = "限制器： 无可显示的音轨";
        for slint in [
            include_str!("../ui/console/device_rack.slint"),
            include_str!("../ui/app.slint"),
        ] {
            assert!(
                slint.contains(&format!("@tr(\"{OK}\")")),
                "Slint 缺省值必须与运行时字面逐字一致: {OK}"
            );
        }
        let manual = |lang: &str| {
            let path = format!(
                "{}/../../docs/manual-latex/user-guide/{lang}/chapters/ch07-mixer-overview.tex",
                env!("CARGO_MANIFEST_DIR")
            );
            std::fs::read_to_string(&path).expect("read ch07")
        };
        let zh = manual("zh");
        for msgid in [OK, NONE] {
            assert!(zh.contains(msgid), "zh ch07 引文必须逐字含 {msgid}");
        }
        for (lang, dir) in [
            (Language::EnUs, "en"),
            (Language::DeDe, "de"),
            (Language::EsEs, "es"),
            (Language::FrFr, "fr"),
            (Language::JaJp, "ja"),
            (Language::KoKr, "ko"),
            (Language::PtBr, "pt-BR"),
            (Language::RuRu, "ru"),
        ] {
            let text = manual(dir);
            for msgid in [OK, NONE] {
                let translated = tr_in(lang, msgid);
                assert_ne!(translated, msgid, "{lang:?} 不得回落中文源串: {msgid}");
                assert!(
                    text.contains(&translated),
                    "{dir} ch07 引文必须与运行时译文逐字一致: {translated}"
                );
            }
        }
    }

    #[test]
    fn browser_projection_exposes_all_builtin_effects_including_compressor() {
        use super::{BuiltinEffect, ViewState, browser_projection};
        let project = yeban_model::samples::filled_project();
        let view = ViewState::from_project(&project).expect("view");
        let all = browser_projection(&view, "");
        assert_eq!(all.counts[1], BuiltinEffect::ALL.len());
        assert!(all.empty_effect.is_empty());
        assert!(
            all.rows
                .iter()
                .any(|row| row.tag == "effect" && row.name == "Compressor")
        );

        let zh_search = browser_projection(&view, "压缩");
        assert!(
            zh_search
                .rows
                .iter()
                .any(|row| row.tag == "effect" && row.name == "Compressor")
        );

        let en_search = browser_projection(&view, "compressor");
        assert!(
            en_search
                .rows
                .iter()
                .any(|row| row.tag == "effect" && row.name == "Compressor")
        );
    }

    #[cfg(feature = "in-process-mcp")]
    #[test]
    fn browser_projection_and_device_rack_wire_all_physical_modeling_instruments() {
        use super::{
            ViewState, browser_projection, builtin_physical_instruments, device_rack_projection,
            find_physical_instrument_preset_id, instrument_preset_ops,
        };
        let mut project = yeban_model::samples::filled_project();
        let view = ViewState::from_project(&project).expect("view");

        let physical = builtin_physical_instruments();
        let folk_count = physical
            .iter()
            .filter(|i| i.instrument == "yeban-folk")
            .count();
        let modal_count = physical
            .iter()
            .filter(|i| i.instrument == "yeban-modal")
            .count();
        assert_eq!(folk_count, 39, "39 件 yeban-folk 民乐/唐乐必须全部接入 GUI");
        assert!(
            modal_count >= 7,
            "至少 7 件西方耦合 yeban-modal 乐器接入 GUI"
        );

        let all = browser_projection(&view, "");
        assert!(all.counts[0] >= physical.len());
        assert!(all.empty_instrument.is_empty());

        let erhu = browser_projection(&view, "二胡");
        assert!(
            erhu.rows
                .iter()
                .any(|r| r.tag == "instrument" && r.name.contains("二胡"))
        );
        let bili = browser_projection(&view, "tang-bili");
        assert!(
            bili.rows
                .iter()
                .any(|r| r.tag == "instrument" && r.name.contains("筚篥"))
        );
        let piano = browser_projection(&view, "三角钢琴");
        assert!(
            piano
                .rows
                .iter()
                .any(|r| r.tag == "instrument" && r.name.contains("三角钢琴"))
        );

        let erhu_row = erhu
            .rows
            .iter()
            .find(|r| r.tag == "instrument" && r.name.contains("二胡"))
            .expect("erhu row");
        assert_eq!(
            find_physical_instrument_preset_id(&erhu_row.name).as_deref(),
            Some("sys:yeban-folk:erhu-concert")
        );

        let track_id = project
            .tracks
            .values()
            .find(|t| t.kind == yeban_model::TrackKind::Midi)
            .expect("midi track")
            .id;

        for preset_id in [
            "sys:yeban-folk:tang-bili",
            "sys:yeban-modal:coupled-concert-grand",
        ] {
            let (name, ops) =
                instrument_preset_ops(&project, track_id, preset_id).expect("preset ops");
            assert!(!name.is_empty());
            assert!(!ops.is_empty());
            for op in &ops {
                op.apply(&mut project).expect("apply op");
            }
            let track = project.tracks.get(&track_id).expect("track");
            let (_, devices, _) = device_rack_projection(Some(track));
            let inst_dev = devices
                .iter()
                .find(|d| d.name == name)
                .expect("instrument device in rack");
            assert!(
                inst_dev.first_writable.is_some() && inst_dev.second_writable.is_some(),
                "设备机架必须识别物理建模参数为可调旋钮: {preset_id}"
            );
            assert!(
                !inst_dev.extra_writable.is_empty(),
                "物理建模乐器应暴露全部可调参数: {preset_id}"
            );
        }
    }

    #[test]
    fn piano_roll_low_keys_c2_to_b3_map_and_place_consistently() {
        use super::{
            DEFAULT_TICKS_PER_PIXEL, pencil_plan_for_zoom, pitch_lane_with_base,
            pitch_lane_y_with_base, visible_pitch_range_for_rows,
        };
        // base_pitch = 60 (C4): top row 0 = D#5 (75), row 15 = C4 (60), row 16 = B3 (59), row 39 = C2 (36)
        assert_eq!(pitch_lane_with_base(75, 60), 0);
        assert_eq!(pitch_lane_with_base(60, 60), 15);
        assert_eq!(pitch_lane_with_base(59, 60), 16);
        assert_eq!(pitch_lane_with_base(36, 60), 39);

        let y_c2 = pitch_lane_y_with_base(36, 60);
        let plan =
            pencil_plan_for_zoom(DEFAULT_TICKS_PER_PIXEL, 960, 0.0, 20.0, y_c2 + 1.0, 240, 60)
                .expect("C2 click must produce a valid note plan");
        assert_eq!(plan.pitch, 36);

        let y_b3 = pitch_lane_y_with_base(59, 60);
        let plan_b3 =
            pencil_plan_for_zoom(DEFAULT_TICKS_PER_PIXEL, 960, 0.0, 20.0, y_b3 + 1.0, 240, 60)
                .expect("B3 click must produce a valid note plan");
        assert_eq!(plan_b3.pitch, 59);

        assert_eq!(visible_pitch_range_for_rows(60, 16), (60, 75));
        assert_eq!(visible_pitch_range_for_rows(60, 40), (36, 75));
    }

    #[test]
    fn device_param_formatting_trims_float_tails_and_formats_zero_reverb_t60() {
        use super::{DeviceWritableParamView, device_param_value_text};
        let db = DeviceWritableParamView {
            name: "comp_threshold".to_owned(),
            label: "阈值".to_owned(),
            value: -14.639_999,
            min: -60.0,
            max: 0.0,
            unit: "dB".to_owned(),
            param_index: 0,
        };
        assert_eq!(device_param_value_text(&db), "-14.64 dB");

        let t60_zero = DeviceWritableParamView {
            name: "reverb_decay_s".to_owned(),
            label: "衰减".to_owned(),
            value: 0.0,
            min: 0.0,
            max: 12.0,
            unit: "s".to_owned(),
            param_index: 1,
        };
        assert_eq!(device_param_value_text(&t60_zero), "自动 (按 Size)");

        let freq = DeviceWritableParamView {
            name: "eq_low_freq".to_owned(),
            label: "低频".to_owned(),
            value: 1200.0001,
            min: 20.0,
            max: 20000.0,
            unit: "Hz".to_owned(),
            param_index: 2,
        };
        assert_eq!(device_param_value_text(&freq), "1200 Hz");

        // T-FIX-2020949：Delay 下界 0.001 s 必须显示非零刻字，不得显示 0/0.0 s；
        // 上界 2.0 s 与 Reverb size 两端 0/1 保持原有紧凑口径。
        for (name, value, unit, expected) in [
            ("delay_time_s", 0.001_f32, "s", "0.001 s"),
            ("delay_time_s", 2.0_f32, "s", "2 s"),
            ("reverb_size", 0.0_f32, "", "0"),
            ("reverb_size", 1.0_f32, "", "1"),
        ] {
            let param = DeviceWritableParamView {
                name: name.to_owned(),
                label: name.to_owned(),
                value,
                min: 0.0,
                max: 1.0,
                unit: unit.to_owned(),
                param_index: 0,
            };
            assert_eq!(
                device_param_value_text(&param),
                expected,
                "{name} @ {value}"
            );
        }
        assert_eq!(
            super::device_param_preview_text("delay_time_s", 0.001, "s"),
            "0.001 s",
            "拖动预览与投影读数同口径"
        );
    }
}

#[cfg(test)]
mod audible_end_solo_tests {
    use super::project_audible_end_tick;
    use yeban_model::project::{ClipPlacement, TrackKind, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    fn placement(start: u64, duration: u64, solo: bool) -> ClipPlacement {
        ClipPlacement {
            id: EntityId::new(),
            clip_id: EntityId::new(),
            start_tick: start,
            duration_ticks: duration,
            solo,
            ..ClipPlacement::default()
        }
    }

    #[test]
    fn audible_end_ignores_solo_excluded_and_muted_tracks() {
        let mut project = YebanProjectV1::default();
        let solo_track = EntityId::new();
        let mut track = TrackV3 {
            id: solo_track,
            name: "Solo".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track
            .clips
            .insert(EntityId::new(), placement(0, 1_000, true));
        track
            .clips
            .insert(EntityId::new(), placement(0, 2_000, false));
        project.tracks.insert(solo_track, track);

        let muted_track = EntityId::new();
        let mut muted = TrackV3 {
            id: muted_track,
            name: "Muted".to_owned(),
            kind: TrackKind::Midi,
            mute: true,
            ..TrackV3::default()
        };
        muted
            .clips
            .insert(EntityId::new(), placement(5_000, 3_000, false));
        project.tracks.insert(muted_track, muted);

        assert_eq!(
            project_audible_end_tick(&project),
            1_000,
            "被独奏排除的摆放与静音轨不得算入可闻末端"
        );
    }

    /// T-FIX-2020937：嵌套文件夹子轨 Narration 的 M+S 与三对照（常态/仅静音/
    /// 仅独奏）必须共用同一可闻范围与参与渲染轨道集合；M+S 时静音优先且
    /// 独奏过滤排除根轨，可闻末端为 0 且参与渲染集合为空。
    #[test]
    fn mute_solo_matrix_range_and_disclosure_match() {
        use super::project_render_track_disclosure;
        use yeban_model::project::{ClipPlacement, TrackV3};
        use yeban_model::{EntityId, TrackKind, YebanProjectV1};

        let mut project = YebanProjectV1::default();
        let folder_outer = EntityId::new();
        let folder_inner = EntityId::new();
        let root_id = EntityId::new();
        let child_id = EntityId::new();
        let mut folder_outer_track = TrackV3 {
            id: folder_outer,
            name: "Folder2".to_owned(),
            ..TrackV3::default()
        };
        folder_outer_track.folder_collapsed = Some(false);
        project.tracks.insert(folder_outer, folder_outer_track);
        let folder_inner_track = TrackV3 {
            id: folder_inner,
            name: "Folder1".to_owned(),
            folder_id: Some(folder_outer),
            ..TrackV3::default()
        };
        project.tracks.insert(folder_inner, folder_inner_track);
        let root_clip = EntityId::new();
        let child_clip = EntityId::new();
        let mut root = TrackV3 {
            id: root_id,
            name: "OriginalOnly".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        root.clips.insert(
            EntityId::new(),
            ClipPlacement {
                id: EntityId::new(),
                clip_id: root_clip,
                start_tick: 0,
                duration_ticks: 1_920,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(root_id, root);
        let mut narration = TrackV3 {
            id: child_id,
            name: "Narration".to_owned(),
            kind: TrackKind::Midi,
            folder_id: Some(folder_inner),
            ..TrackV3::default()
        };
        narration.clips.insert(
            EntityId::new(),
            ClipPlacement {
                id: EntityId::new(),
                clip_id: child_clip,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(child_id, narration);
        project.track_order = vec![folder_outer, folder_inner, root_id, child_id];

        // 常态：两轨均参与，末端取最长根轨 1920。
        assert_eq!(project_audible_end_tick(&project), 1_920);
        let normal = project_render_track_disclosure(&project);
        assert_eq!(normal.participating, vec!["OriginalOnly", "Narration"]);
        assert!(normal.excluded.is_empty());

        // 仅 Narration 静音：根轨仍是 OriginalOnly，末端 1920。
        project.tracks.get_mut(&child_id).unwrap().mute = true;
        assert_eq!(project_audible_end_tick(&project), 1_920);
        let mute_only = project_render_track_disclosure(&project);
        assert_eq!(mute_only.participating, vec!["OriginalOnly"]);
        assert_eq!(mute_only.excluded, vec!["Narration"]);

        // 仅 Narration 独奏：根轨被独奏排除，只剩子轨 960。
        project.tracks.get_mut(&child_id).unwrap().mute = false;
        project.tracks.get_mut(&child_id).unwrap().solo = true;
        assert_eq!(project_audible_end_tick(&project), 960);
        let solo_only = project_render_track_disclosure(&project);
        assert_eq!(solo_only.participating, vec!["Narration"]);
        assert_eq!(solo_only.excluded, vec!["OriginalOnly"]);

        // Narration 同时 mute+solo：静音优先，独奏仍排除根轨 -> 无参与渲染轨道。
        project.tracks.get_mut(&child_id).unwrap().mute = true;
        project.tracks.get_mut(&child_id).unwrap().solo = true;
        assert_eq!(project_audible_end_tick(&project), 0);
        let mute_solo = project_render_track_disclosure(&project);
        assert!(mute_solo.participating.is_empty());
        assert_eq!(mute_solo.excluded, vec!["OriginalOnly", "Narration"]);
    }
}

#[cfg(test)]
mod send_aux_auto_selection_tests {
    use super::{SEND_CREATE_DUPLICATE_REASON, preferred_send_aux_destination};

    #[test]
    fn auto_select_skips_already_connected_aux_and_never_reports_false_duplicate() {
        let ids = vec!["aux-1".to_owned(), "aux-2".to_owned()];
        let reasons = ["", SEND_CREATE_DUPLICATE_REASON];
        assert_eq!(
            preferred_send_aux_destination(&ids, &reasons, ""),
            "aux-1",
            "首次成功新建发送后，自动选择必须跳过已连接返回并落到未连接返回"
        );
        let all_used = [SEND_CREATE_DUPLICATE_REASON, SEND_CREATE_DUPLICATE_REASON];
        assert_eq!(
            preferred_send_aux_destination(&ids, &all_used, ""),
            "",
            "全部返回都已连接时不得自动选中已连接项，否则会立刻显示重复误报"
        );
        assert_eq!(
            preferred_send_aux_destination(&ids, &reasons, "aux-2"),
            "aux-2",
            "用户手选必须保留"
        );
    }
}

/// 调制矩阵面板行视图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModRouteRowView {
    /// 调制路由规范 ID。
    pub id: String,
    /// 调制源显示文本。
    pub source_label: String,
    /// 调制目标显示文本。
    pub target_label: String,
    /// 调制深度显示文本。
    pub depth_label: String,
    /// 是否启用。
    pub enabled: bool,
}

/// 和弦轨道面板行视图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChordRowView {
    /// 和弦标记规范 ID。
    pub id: String,
    /// 和弦记号（如 `Cmaj7`）。
    pub symbol: String,
    /// 位置文本（`小节:拍`）。
    pub position_label: String,
    /// 时值文本（拍数）。
    pub duration_label: String,
}

/// 从工程 `mod_routes` 投影调制矩阵面板行。
#[must_use]
pub fn project_mod_route_rows(project: &YebanProjectV1) -> Vec<ModRouteRowView> {
    project
        .mod_routes
        .iter()
        .map(|route| {
            let source_label = match &route.source {
                yeban_model::ModSource::Lfo {
                    waveform, rate_hz, ..
                } => {
                    let wf = match waveform {
                        yeban_model::ModWaveform::Sine => crate::tr!("正弦"),
                        yeban_model::ModWaveform::Triangle => crate::tr!("三角"),
                        yeban_model::ModWaveform::Saw => crate::tr!("锯齿"),
                        yeban_model::ModWaveform::Square => crate::tr!("方波"),
                    };
                    crate::trf!("LFO {} {} Hz", wf, format!("{rate_hz:.1}"))
                }
                yeban_model::ModSource::RandomSnh { rate_hz, .. } => {
                    crate::trf!("随机保持 {} Hz", format!("{rate_hz:.1}"))
                }
                yeban_model::ModSource::EnvFollower {
                    source_track_id, ..
                } => {
                    let tname = project
                        .tracks
                        .get(source_track_id)
                        .map_or("?", |t| t.name.as_str());
                    crate::trf!("包络 ({})", tname)
                }
            };
            let (target_label, unit) = match route.target {
                yeban_model::AutomationTarget::TrackVolume { track_id } => {
                    let tname = project
                        .tracks
                        .get(&track_id)
                        .map_or("?", |t| t.name.as_str());
                    (crate::trf!("{} · 音量", tname), "dB")
                }
                yeban_model::AutomationTarget::TrackPan { track_id } => {
                    let tname = project
                        .tracks
                        .get(&track_id)
                        .map_or("?", |t| t.name.as_str());
                    (crate::trf!("{} · 声像", tname), "")
                }
                _ => (crate::tr!("其他目标"), ""),
            };
            let depth_label = if unit.is_empty() {
                format!("{:+.2}", route.depth)
            } else {
                format!("{:+.1} {unit}", route.depth)
            };
            ModRouteRowView {
                id: route.id.to_canonical_string(),
                source_label,
                target_label,
                depth_label,
                enabled: route.enabled,
            }
        })
        .collect()
}

/// 从工程 `chords` 投影和弦轨道编辑器行。
#[must_use]
pub fn project_chord_rows(project: &YebanProjectV1) -> Vec<ChordRowView> {
    let ppq = yeban_model::PPQ.max(1);
    let beats_per_bar = u64::from(project.time_signature.numerator.max(1));
    let ticks_per_bar = ppq.saturating_mul(beats_per_bar).max(1);
    project
        .chords
        .iter()
        .map(|chord| {
            let bar = chord.tick / ticks_per_bar + 1;
            let beat = (chord.tick % ticks_per_bar) / ppq + 1;
            let beats = chord.duration_ticks as f64 / ppq as f64;
            ChordRowView {
                id: chord.id.to_canonical_string(),
                symbol: chord.symbol.clone(),
                position_label: format!("{bar}:{beat}"),
                duration_label: crate::trf!("{} 拍", format!("{beats:.1}")),
            }
        })
        .collect()
}

/// 按小节扫描工程内所有未静音 MIDI 音符，使用 `yeban_theory::Chord::from_voicing`
/// 自动识别和弦进行并合并相邻相同和弦。
#[must_use]
pub fn detect_chords_from_midi_project(project: &YebanProjectV1) -> Vec<yeban_model::ChordMarker> {
    let ppq = yeban_model::PPQ.max(1);
    let beats_per_bar = u64::from(project.time_signature.numerator.max(1));
    let bar_ticks = ppq.saturating_mul(beats_per_bar).max(1);

    let mut max_end = 0u64;
    for track in project.tracks.values() {
        if track.mute {
            continue;
        }
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            if project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|e| matches!(e.content, ClipContent::Midi { .. }))
            {
                max_end = max_end.max(
                    placement
                        .start_tick
                        .saturating_add(placement.duration_ticks),
                );
            }
        }
    }
    if max_end == 0 {
        return Vec::new();
    }

    let num_bars = max_end.div_ceil(bar_ticks).min(512);
    let mut out: Vec<yeban_model::ChordMarker> = Vec::new();
    for bar_idx in 0..num_bars {
        let bar_start = bar_idx * bar_ticks;
        let bar_end = bar_start + bar_ticks;
        let mut pitches: Vec<u8> = Vec::new();
        for track in project.tracks.values() {
            if track.mute {
                continue;
            }
            for placement in track.clips.values() {
                if placement.muted {
                    continue;
                }
                let p_end = placement
                    .start_tick
                    .saturating_add(placement.duration_ticks);
                if p_end <= bar_start || placement.start_tick >= bar_end {
                    continue;
                }
                let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                    continue;
                };
                if let ClipContent::Midi { notes } = &entry.content {
                    for note in notes.values() {
                        let n_start = placement.start_tick.saturating_add(note.start_tick);
                        let n_end = n_start.saturating_add(note.duration_ticks);
                        if n_end > bar_start && n_start < bar_end {
                            pitches.push(note.pitch);
                        }
                    }
                }
            }
        }
        let symbol = detect_chord_label_from_pitches(&pitches);
        if symbol.is_empty() {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.symbol == symbol
            && last.tick.saturating_add(last.duration_ticks) == bar_start
        {
            last.duration_ticks = last.duration_ticks.saturating_add(bar_ticks);
        } else {
            out.push(yeban_model::ChordMarker {
                id: EntityId::new(),
                tick: bar_start,
                duration_ticks: bar_ticks,
                symbol,
            });
        }
    }
    out
}

/// 将轨道的硬件输入通道路由格式化为紧凑 UI 标签。
#[must_use]
pub fn format_track_input_routing(
    routing: Option<yeban_model::project::TrackInputRouting>,
) -> String {
    match routing {
        None => crate::tr!("默认"),
        Some(yeban_model::project::TrackInputRouting::Mono { channel }) => {
            crate::trf!("单 {}", channel.saturating_add(1))
        }
        Some(yeban_model::project::TrackInputRouting::StereoPair { start_channel }) => {
            crate::trf!(
                "双 {}-{}",
                start_channel.saturating_add(1),
                start_channel.saturating_add(2)
            )
        }
    }
}

/// Detect a chord symbol from MIDI pitches using `yeban_theory::Chord::from_voicing`.
#[must_use]
pub fn detect_chord_label_from_pitches(pitches: &[u8]) -> String {
    let mut voicing: Vec<yeban_theory::Pitch> = pitches
        .iter()
        .filter_map(|&p| yeban_theory::Pitch::new(i32::from(p)).ok())
        .collect();
    if voicing.len() < 2 {
        return String::new();
    }
    voicing.sort_by_key(|p| p.value());
    voicing.dedup();
    if voicing.len() < 2 {
        return String::new();
    }
    yeban_theory::Chord::from_voicing(&voicing)
        .map(|c| c.symbol())
        .unwrap_or_default()
}

/// Resolve the status-bar chord symbol at `tick` (annotated marker first, then live MIDI).
#[must_use]
pub fn project_chord_label_at(project: &YebanProjectV1, tick: u64) -> String {
    if let Some(marker) = project
        .chords
        .iter()
        .find(|m| m.tick <= tick && tick < m.tick.saturating_add(m.duration_ticks))
    {
        return marker.symbol.clone();
    }
    let mut active_pitches: Vec<u8> = Vec::new();
    for track in project.tracks.values() {
        if track.mute {
            continue;
        }
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            if tick < placement.start_tick
                || tick
                    >= placement
                        .start_tick
                        .saturating_add(placement.duration_ticks)
            {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let yeban_model::ClipContent::Midi { notes, .. } = &entry.content else {
                continue;
            };
            let local_tick = tick.saturating_sub(placement.start_tick);
            for note in notes.values() {
                if note.start_tick <= local_tick
                    && local_tick < note.start_tick.saturating_add(note.duration_ticks)
                {
                    active_pitches.push(note.pitch);
                }
            }
        }
    }
    detect_chord_label_from_pitches(&active_pitches)
}

#[cfg(test)]
mod chord_detection_tests {
    use super::*;

    #[test]
    fn detects_c_major_and_returns_empty_for_sparse_input() {
        assert_eq!(detect_chord_label_from_pitches(&[]), "");
        assert_eq!(detect_chord_label_from_pitches(&[60]), "");
        assert_eq!(detect_chord_label_from_pitches(&[60, 64, 67]), "C");
    }

    #[test]
    fn marker_takes_precedence_over_empty_notes() {
        let mut project = yeban_model::YebanProjectV1::default();
        assert_eq!(project_chord_label_at(&project, 0), "");
        project.chords.push(yeban_model::ChordMarker {
            id: yeban_model::EntityId::new(),
            tick: 0,
            duration_ticks: 960,
            symbol: "Cmaj7".to_owned(),
        });
        assert_eq!(project_chord_label_at(&project, 480), "Cmaj7");
        assert_eq!(project_chord_label_at(&project, 960), "");
    }
}
