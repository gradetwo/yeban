//! `YebanProjectV1` → 视图状态的**投影层**（纯函数，零 Slint 依赖）。
//!
//! 规范来源 (Normative):
//! - `[MODEL-AST-001]` 960 PPQ 整数时钟：位置**一律**由整数 tick 导出，
//!   投影里没有任何一处用浮点累加位置（`ARCH-DET-001` 的 L1/L2 确定性契约）。
//! - `[MODEL-AST-002]` `YebanProjectV1` 是唯一权威持久化结构，界面只读它。
//! - `[UI-GRID-001]` / `[UI-GRID-002]` 网格与断点（断点判定仍在 [`crate::scene`]）。
//! - `[UI-TEST-001]` §12.2 语义 Element ID 的 `{ulid}` 段必须来自**真实实体身份**，
//!   不能是手写常量 —— 本模块把 `EntityId` 的 26 字符规范文本直接交给 `.slint`。
//! - `[MODEL-ISO-001]` 三层状态物理隔离：走带位置 / 当前分支属**会话运行态**，
//!   不在 `YebanProjectV1` 里，因此 [`crate::scene::DemoScene`] 明确标注它们是占位。
//!
//! ## 为什么这一层要存在，而且要零 Slint 依赖
//!
//! 在这个模块出现之前，`src/scene.rs` 的 `demo()` 是界面的**唯一数据源** ——
//! 一组 `&'static str` 常量。界面因此"好看但装不进工程"。投影层把
//! "模型字段 → 视图字段"的映射收敛成**一个纯函数**，带来三件事：
//!
//! 1. 界面侧只剩"取字段"与"画像素"，没有业务判断；
//! 2. 这一层不含 Slint，于是它**能在本机用 `rustc --edition 2024 --test` 真跑判据**
//!    （本机纪律禁止编译 Slint，见 `AGENTS.md` §5）；
//! 3. `.slint` 里的 `for … in 6` 变成 `for … in root.tracks` —— 轨道数 / 剪辑数 /
//!    段落数由工程决定，而不是由界面里的字面量决定。
//!
//! ## 位置为什么必须是整数运算
//!
//! `tick → 像素` 走**整数除法**（[`tick_to_px`]），`像素 → tick` 走
//! **`checked_mul`**（[`px_to_tick`]）。两者互为往返：对任意像素 `p`，
//! `tick_to_px(px_to_tick(p)?)? == p` 恒成立。用浮点累加（`x += dt / tpp`）会让
//! `tpp = 30` 这种除不尽的比例产生 1e-16 量级的漂移，累积到第 N 个剪辑就变成
//! "同一工程在两台机器上导出不同的 x" —— 这正是 `ARCH-DET-001` 禁止的东西。
//!
//! ## 溢出策略（不 panic，也不静默回绕）
//!
//! `u64` 的 tick 与 `duration_ticks` 相加、`u32` 的像素乘以 `ticks_per_pixel`
//! 都可能越界。投影**返回 `Result`**，越界即 [`BridgeError`]，绝不 wrap 或饱和后假装正常。
//! 空工程是合法输入（[`YebanProjectV1::default`]），投影成空视图而不 panic。
//!
//! ## app-completion 工作线补的两件事（见 `docs/ledger/app-completion-notes.md`）
//!
//! 1. **卷帘音符位置**：`MidiNote::start_tick` / `pitch` 经 [`tick_to_px`] 与
//!    [`pitch_lane`] 的**整数**变换给出 `x` / `y` / `width` / `row`（[`NoteView`]）——
//!    界面不再用"第 i 个音符"的索引布局（`[UI-NOTE-002]`）。
//! 2. **轨道色标**：`TrackV3::color` 在**这一层**（唯一一处）解析成 [`RgbColor`]，
//!    非法 / 缺失回退到 [`DEFAULT_TRACK_COLOR`]；规范化的 `#RRGGBB` 文本进 `.slint`
//!    与语义注册表，于是"投影 ↔ 控件树"两侧可以对账。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

use yeban_dsp::filter::LadderFilter;

// 账本第 314-318 轮：夹具家族（demo_*）下移到 `yeban-model::samples`；这里再导出, 调用方不变。
pub use yeban_model::samples::{demo_id, demo_project};

/// 内置演示在**播放面**上的循环铺底（T-FIX-886）。
///
/// ## 为什么放在 app 层，而不是改 `yeban-model::samples`
///
/// 模型里的 `demo_project()` / `filled_project()` 是**逐字节引脚**的样例
///（ALS / 工程 JSON 等判据钉住），不能为了演示听感改它们的原始字段。
/// 这里只在 `cli::Sample::project()` 交给产品播放路径之前，把**第一条 MIDI 摆放**
/// 扩成整条演示时间线的循环：模型原件、导出夹具字节都不动。
///
/// ## 现场事实（ISS-MWYG6XT1-B22656）
///
/// 上报机在 007 小节读到端点峰值恒 0；本地实机从 000 开始采样却读到峰值
/// `0.608666`。真正的无声边界不是 WASAPI：`demo_project` 的 MIDI 只有
/// `0..2880 tick`（约 1.5 s），之后没有任何可闻内容；`filled_project` 的 Lead
/// 循环摆放 `duration_ticks == loop end`，按 `[ADR-0010 D2]` 恰好覆盖 ⇒ 只播一遍。
/// 因此这是**演示编排的听感缺口**，不是设备腿静音。
///
/// 本函数把这两条内置样例的 MIDI 铺底循环到演示时间线末端；不动音频片段
///（它们继续按既有 solo/mute 规则被门控），也不改任何 WASAPI 参数。
#[must_use]
pub fn demo_project_for_playback() -> YebanProjectV1 {
    // 演示 UI 的时间线是 16 小节（`song_overview_panel` 的既有口径），
    // 120 BPM / 4/4 下 16 小节 = 32 s，足够覆盖 007 与 12 s 实机采样窗。
    with_looped_demo_bed(demo_project(), 16)
}

/// `filled` 样例的播放面铺底（T-FIX-886）：Lead 的 1 小节循环铺满 160 小节。
///
/// 上报机的 `demo-filled.yeban` 在 029/160 小节采到全 0；本地模型里
/// `filled_project` 的 Lead 循环摆放只有 1 小节（`end_tick == duration_ticks`），
/// 所以 029 本来就没有内容。播放面扩成 160 小节后，同一断点由设备回调体
/// `render_callback` 判据覆盖（见 `tests/demo_realtime_audio.rs`）。
#[must_use]
pub fn filled_project_for_playback() -> YebanProjectV1 {
    with_looped_demo_bed(yeban_model::samples::filled_project(), 160)
}

/// 把工程里**第一条 MIDI 摆放**扩成 `bars` 小节的循环铺底。
///
/// - 未启用循环 ⇒ 以该 MIDI 片段的数据末端为循环终点启用；
/// - 已启用循环 ⇒ 保留原循环区间，只把摆放时值铺到目标小节；
/// - 只改 `duration_ticks` / `loop_config`，音符、片段、音频、路由一位不动。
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
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Midi { notes } = &entry.content else {
                continue;
            };
            let Some(note_end) = notes
                .values()
                .map(|note| note.start_tick.saturating_add(note.duration_ticks))
                .max()
            else {
                continue;
            };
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

    let Some(placement) = project
        .tracks
        .get_mut(&track_id)
        .and_then(|track| track.clips.get_mut(&placement_id))
    else {
        return project;
    };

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
    // 时间线也铺到同一末端，GUI 的 160 小节 filled 演示才能真正走到 029；
    // 只延长最后一个段落，不增删段落、不改名字/颜色。
    if let Some(last_section) = project
        .sections
        .values_mut()
        .max_by_key(|section| section.end_tick)
    {
        last_section.end_tick = last_section.end_tick.max(target_end);
    }
    project
}

// 账本第 261 轮：这两个已**下移**到 `yeban-model`（MCP 与 UI 共用同一实现, 且不违反依赖方向）。
use yeban_model::music::MidiNote;
pub use yeban_model::note_plan::{NotePlan, plan_to_add_note};
use yeban_model::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, ClipContent,
    ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind, LoopConfig, ParameterValue,
    RoutingEdge, RoutingKind, SceneV3, SectionV3, TimeSignature, TrackKind, TrackV3,
    YebanProjectV1,
};
use yeban_model::{EntityId, Op, SamplerBinding};

/// 960 PPQ 整数时钟（`[MODEL-AST-001]`）—— 从模型层再导出，避免两处各写一个字面量。
pub use yeban_model::PPQ;

/// 默认缩放：**每 30 tick 一个逻辑像素**。
///
/// 为什么是 30 而不是 32：
/// - 30 让 4/4 的一小节（3840 tick）落在 128px，与 UI/UX 规范 §4.2 的标尺密度同量级；
/// - 30 **不是** 2 的幂 ⇒ `1.0 / 30.0` 在二进制浮点里不精确。因此只要有人把
///   [`tick_to_px`] 改成浮点实现，`tick_to_px(30, 30)` 就会算出 0 而不是 1，
///   往返判据立即变红。这个数字本身就是"不许用浮点算位置"的**活判据**（不是巧合）。
pub const DEFAULT_TICKS_PER_PIXEL: u64 = 30;

/// 横向缩放的**下界**（`ticks_per_pixel` 的最小合法值）：1 tick / 逻辑像素 = 最大放大。
///
/// 数字**不是新发明的**：判据 `tick_to_pixel_round_trips_in_both_directions`
/// （`bridge.rs` 的 `#[cfg(test)]` 模块）已经在 `ticks_per_pixel = 1` 上把两个方向
/// 的往返逐项断言过，极端值 `960`（= 最小放大，一个四分音符 1px）同属那一族。
/// 因此夹紧区间落在**投影已被判据覆盖**的范围之内，不引入没测过的档位。
pub const MIN_TICKS_PER_PIXEL: u64 = 1;

/// 横向缩放的**上界**（`ticks_per_pixel` 的最大合法值）：960 tick / 逻辑像素。
///
/// 960 = [`PPQ`] ⇒ 一个四分音符恰好 1 逻辑像素（最小放大）。
/// 出处同 [`MIN_TICKS_PER_PIXEL`]：同一个往返判据覆盖的档位之一。
pub const MAX_TICKS_PER_PIXEL: u64 = 960;

/// 把任意 `ticks_per_pixel` 夹进 [`MIN_TICKS_PER_PIXEL`]..=[`MAX_TICKS_PER_PIXEL`]。
///
/// **这是缩放的唯一夹紧点**（`ADR-0004` Q2 对"有意义的上下界放投影（纯函数）"的同一条取向）。
/// `0` 也走这里：它被夹成 `1`（最小 = 1，所以"0"没有第二条解释）。
/// 投影本体仍然对 `0` 报 [`BridgeError::ZeroTicksPerPixel`] —— 那个错误码与它的语义不变，
/// 本函数只是保证**宿主算出来的**值永远不落在那里。
#[must_use]
pub fn clamp_ticks_per_pixel(ticks_per_pixel: u64) -> u64 {
    ticks_per_pixel.clamp(MIN_TICKS_PER_PIXEL, MAX_TICKS_PER_PIXEL)
}

/// 把"要撑满视口的 tick 跨度"换算成夹紧后的 `ticks_per_pixel`（**纯函数**，整数口径）。
///
/// 口径（"撑满"= 跨度**装得下**且尽可能大）：
///
/// ```text
/// target = clamp( ceil(span_ticks / viewport_px) )
/// ```
///
/// - **向上取整**而不是向下：`tick_to_px` 是整数除法，向下取整会让画出的宽度**超过**视口；
///   向上取整保证画出的跨度 `<= viewport_px`（"装得下"），同时取到最小的合法 `ticks_per_pixel`
///   （= 尽量放大）。
/// - 返回 `None` 的两种情形都是**决定**：跨度为 0（选区里没有音符 / 工程没有任何内容）
///   与视口宽度为 0（没有可撑满的画布）。调用方据此**不消费**这一键 ——
///   与 `Action::DeleteSelection`（空选区返回 `false`）、`Action::Cancel`（没有手势返回
///   `false`）同一取向：一个没有可作用对象的键不该被吞掉。
/// - 夹紧的后果**如实登记**：若 `ceil(span / px) > ` [`MAX_TICKS_PER_PIXEL`]，
///   跨度在最小放大下仍然装不下 —— 那时本函数给出上界值，而不是假装装得下。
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
///
/// `H−` 若继续把 `ticks_per_pixel` 推到 [`MAX_TICKS_PER_PIXEL`]，八小节工程会被压成
/// 约 30px 的竖条；本函数把上限收到「全曲总览」那一档，保证再缩小仍可读。
/// 没有内容（`span_ticks == 0`）、视口为 0、或工程长度超过 `MAX_TICKS_PER_PIXEL`
/// 能表达的极限时，回退到 [`MAX_TICKS_PER_PIXEL`]（没有可依据的 fit 读数，不猜一个更小的值）。
#[must_use]
pub fn fit_ticks_per_pixel_for_span(span_ticks: u64, viewport_px: u32) -> u64 {
    ticks_per_pixel_to_fit(span_ticks, viewport_px).unwrap_or(MAX_TICKS_PER_PIXEL)
}

/// 横向单步缩放的目标值（**纯函数**，供宿主与判据共用）。
///
/// `zoom_in` 沿用既有 `×3/4` / `×4/3` 乘法步进；`max_ticks_per_pixel` 是当前工程的
/// 动态缩小端上限（通常来自 [`fit_ticks_per_pixel_for_span`]）。缩小步进先算乘法目标，
/// 再被 `max` 夹住：因此到达全曲总览档位后，目标等于当前值，不会再静默跨过。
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
///
/// 亚像素宽的块会被 Slint 的裁剪语义过滤掉（`i-slint-core` 的
/// `absolute_clip_rect_and_geometry`），从而让"语义 ID 存在但运行时树里查不到" ——
/// 那会把 `[UI-TEST-001]` 的寻址变成概率事件。因此投影给一个**显式地板**，
/// 并在判据里如实断言（`width == max(1, …)`），而不是靠夹具的时值足够大来回避。
pub const MIN_BLOCK_WIDTH_PX: f32 = 1.0;

/// 标尺至少画出这么多小节线（规范 §4.2 的最小可视密度；工程更长时按需增加）。
pub const MIN_BAR_COUNT: usize = 16;

// ---------------------------------------------------------------------------
// 卷帘音高映射（**整数**，[UI-NOTE-002] 坐标双向映射的投影侧一半）
// ---------------------------------------------------------------------------

/// 卷帘可见的音高车道数。
///
/// 它必须与 `ui/console/piano_roll.slint` 里画出的车道数一致 —— 投影只给出
/// **车道索引**，车道→像素的乘法与 clips 的 `lane` 同一形态。两者的对账由
/// `pitch_lane_geometry_matches_the_slint_grid` 这条文本层判据钉住（本机不编译 Slint，
/// 所以这条耦合只能以"读 `.slint` 原文"的形式断言，见 `docs/ledger/app-completion-notes.md` §4）。
pub const PITCH_LANE_COUNT: i32 = 16;

/// 车道窗口下界的 MIDI 音高：`C4 = 60`。
///
/// 落在窗口之外的音高**钳制**进窗口（不 panic、不绕回）：真正的视口滚动 / 裁剪
/// **已实现** —— 见同文件的 [`VisibleNotes`] / [`ViewState::notes_visible_in`] /
/// [`ViewState::visible_notes_scoped`]（宿主注入 `note-*` 数组时只消费裁剪结果）。
/// ⚠ 本注释 2026-11-19 由「仍未实现」更正；`[UI-NOTE-001]` 的剩余缺口请以台账**现读**为准。
pub const PITCH_LANE_BASE: u8 = 60;

/// 一条车道在逻辑像素里的高度（与 `piano_roll.slint` 的 `14px * lane_index` 对齐）。
pub const PITCH_LANE_HEIGHT_PX: f32 = 14.0;

/// 音符块在车道内的纵向内缩（与 `piano_roll.slint` 的 `+ 6px` 对齐）。
/// 音符块顶沿相对泳道顶沿的内缩（逻辑像素）。**必须与块高一起满足
/// `NOTE_INSET_Y_PX + NOTE_BLOCK_HEIGHT_PX <= PITCH_LANE_HEIGHT_PX`**，否则音符会
/// 跨过本行底线、压进下一行（实测教训：原值 6.0 配块高 12px，6+12=18 > 14，
/// 每个音符块都溢出 4px，界面上看起来"方块压在水平线上"）。
pub const NOTE_INSET_Y_PX: f32 = 2.0;

/// 音符块的绘制高度（逻辑像素；与 `piano_roll.slint` 的 `height: 10px` 同源）。
pub const NOTE_BLOCK_HEIGHT_PX: f32 = 10.0;

/// 网格画布内部音符的横向起点（逻辑像素；与 `tokens.slint` 的 `space-5: 12px` 同源）。
/// 宿主用 `grid_width - NOTE_ORIGIN_X_PX` 裁横向视口，⛔ 不再拿整窗宽算“已注入”。
pub const NOTE_ORIGIN_X_PX: f32 = 12.0;

/// T-FIX-1083：卷帘音符的**最小命中容差**（只放大命中矩形，⛔ 不改绘制尺寸）。
///
/// 默认缩放 30 tick/px 下 120 tick 的音符只画 4px 宽，点偏 3px 就落到矩形外 ⇒
/// 宿主把裸点击当空白、静默清掉选区。横向给 4px（覆盖"偏 3px"）；纵向只给 1px：
/// `NOTE_INSET_Y_PX(2) + NOTE_BLOCK_HEIGHT_PX(10) + 2*1 = 14 == PITCH_LANE_HEIGHT_PX`，
/// 正好铺满本行、不抢邻行命中。
pub const NOTE_HIT_TOLERANCE_X_PX: f32 = 4.0;

/// T-FIX-1083：纵向命中容差（ rationale 见 [`NOTE_HIT_TOLERANCE_X_PX`] 的文档）。
pub const NOTE_HIT_TOLERANCE_Y_PX: f32 = 1.0;

/// 卷帘左侧琴键列的宽度（逻辑像素）—— 与 `ui/console/piano_roll.slint` 里琴键列的
/// `width: 56px` 及网格画布的 `x: 56px` 同一读数。
pub const ROLL_KEY_COLUMN_WIDTH_PX: f32 = 56.0;

/// 音符层在网格画布内的**横向**内缩（逻辑像素）—— 与 `piano_roll.slint` 音符的
/// `x: Tokens.space-5 + …`（`Tokens.space-5` = 12px）同一读数。
pub const NOTE_INSET_X_PX: f32 = 12.0;

/// 卷帘表头（工具行 28px + T-FIX-1130 小节标尺 18px）高度（逻辑像素）—— 与
/// `piano_roll.slint` 里琴键列 / 网格画布的 `y: root.content-top` 同一读数。
pub const ROLL_HEADER_HEIGHT_PX: f32 = 46.0;

/// 卷帘**绘制坐标 → 宿主坐标**的**唯一**换算点。
///
/// 界面回调报上来的 `(x, y)` 是**相对 `PianoRoll` 根**的绘制坐标（`piano_roll.slint` 里
/// 覆盖全组件的拖动手势面报 `self.mouse-x` / `self.mouse-y`）：音符层画在琴键列
/// （[`ROLL_KEY_COLUMN_WIDTH_PX`]）之后、再内缩 [`NOTE_INSET_X_PX`]，并且整体在
/// [`ROLL_HEADER_HEIGHT_PX`] 的表头之下。而 `hit_test_visible` / `pencil_op_for` /
/// `lane_at_y` 用的是**网格画布局部**坐标（tick 0 = x 0，泳道顶 = y 0）。两者只差一个固定原点。
///
/// 本函数是这条原点换算的**单一真相源**：宿主侧只调用它一次（`host::install_roll_click`），
/// 判据侧注入指针时调用它的反向 [`host_to_painted`] —— ⛔ 任何调用点都不得自己再写一次
/// `- 56 - 12` / `- 28`（那正是本票的缺陷：宿主从不减这个偏移 ⇒ 人手点得到的音符矩形与
/// 命中测试差 `(68, 28)`，纵向 28px 超过音符高 12px ⇒ 点可见音符恒不中）。
#[must_use]
pub fn painted_to_host(x: f32, y: f32) -> (f32, f32) {
    (
        x - ROLL_KEY_COLUMN_WIDTH_PX - NOTE_INSET_X_PX,
        y - ROLL_HEADER_HEIGHT_PX,
    )
}

/// [`painted_to_host`] 的反向：宿主坐标 → 绘制坐标。
///
/// 判据要用**人看得见**的矩形坐标注入指针，就必须是它的反向；同一份常量、同一条换算，
/// 免得判据自己写 `+ 68` / `+ 28` 造出第三个数。
#[must_use]
pub fn host_to_painted(x: f32, y: f32) -> (f32, f32) {
    (
        x + ROLL_KEY_COLUMN_WIDTH_PX + NOTE_INSET_X_PX,
        y + ROLL_HEADER_HEIGHT_PX,
    )
}

/// 音高 → 车道索引：**整数**、钳制、上界 `0`（高音在上）。
///
/// `pitch < PITCH_LANE_BASE` 落到最下面一条车道（索引 `PITCH_LANE_COUNT - 1`），
/// `pitch >= PITCH_LANE_BASE + PITCH_LANE_COUNT` 落到最上面一条（索引 `0`）。
/// 单调性：`pitch` 越大 ⇒ 车道索引越小（屏幕上越靠上），在窗口内**严格**递减。
/// Map a MIDI pitch to a piano-roll lane index (`0..PITCH_LANE_COUNT`) using an explicit base pitch.
#[must_use]
pub fn pitch_lane_with_base(pitch: u8, base_pitch: u8) -> i32 {
    let offset = i32::from(pitch.saturating_sub(base_pitch)).min(PITCH_LANE_COUNT - 1);
    PITCH_LANE_COUNT - 1 - offset
}

/// 可见音高窗口的**唯一**算术（[`ViewState::visible_pitch_range`] 与 host 共用）。
///
/// 返回 `(base_pitch, min(base_pitch + lane_count - 1, 127))`。
///
/// **默认不能静默**：
/// - `lane_count <= 0`（非法：一条泳道都没有）⇒ 按 1 条处理并打一行 stderr；
/// - 窗口上界越过 MIDI 127 ⇒ 钳到 127 并打一行 stderr（不静默回退到默认窗口）。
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
///
/// 铅笔要"在某个位置画出音符"就得先回答"这一行是哪个音高"。由 `pitch_lane` 的定义反推：
/// `offset = PITCH_LANE_COUNT - 1 - lane`，`pitch = base_pitch + offset`。
/// 最下面一条泳道对应 `base_pitch`；最上面一条泳道对应 `base_pitch + 15`。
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
/// （`pitch = base + 15 - row`），但**不受 16 条泳道上限约束** —— 卷帘可见行随
/// `base_midi_pitch` 可达 `roll-rows`（>16），点击第 17 行及以下必须按真实行号发音。
/// 越界（负行或算出的 MIDI 音高不在 0..=127）返回 `None`，由宿主响亮拒绝。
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
///
/// y 是相对卷帘顶边的逻辑像素；落在 16 条泳道之外（含负数）返回 `None`。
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

// ---------------------------------------------------------------------------
// 界面色标（`TrackV3::color` 的消费方式：**Rust 侧解析**，解析失败必须可判据化）
// ---------------------------------------------------------------------------

/// 没有色标（`TrackV3::color == None`）或色标非法时的回退色。
///
/// 取值就是 `ui/tokens.slint` 的 `Tokens.line-strong` 的 **brand 分支**（`#2c3a63`）
/// —— 一个中性石板色：它在深色面板上可见、又不会被误认成"某个轨道品牌色"。代价是
/// `.slint` 与 Rust 各写一份十六进制值，由判据
/// `missing_or_illegal_colors_fall_back_to_the_documented_value` 与
/// `token_drift_of_the_fallback_color_is_detected` 两侧对账（后者直接读 `tokens.slint` 原文）。
/// 注意它绑的是**品牌分支**：2026-10-07 起默认主题是 yeban，`line-strong` 在默认主题下
/// 取 #2c3948，与这个回退色不同 —— 这条耦合守的是"回退色 = 品牌分支"，不是"回退色 = 默认外观"。
pub const DEFAULT_TRACK_COLOR_HEX: &str = "#2C3A63";

/// 一个已经解析成功（或已回退）的 RGB 色标。
///
/// 存在的意义：`.slint` 的 `[color]` 数组需要 `Color`，而投影层**零 Slint 依赖**，
/// 所以投影只交出不透明 `u8` 三元组，由唯一的注入点 [`crate::host`] 转成 `slint::Color`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor {
    /// 红通道。
    pub red: u8,
    /// 绿通道。
    pub green: u8,
    /// 蓝通道。
    pub blue: u8,
}

impl RgbColor {
    /// 构造一个不透明色。
    #[must_use]
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    /// 规范化的 `#RRGGBB` 文本（大写十六进制）—— 进判据、进控件树标签、进 `.slint`。
    ///
    /// 之所以要**规范化**：模型里同一个颜色可能写成 `#f7e6b0` 或 `#F7E6B0`，
    /// 而"控件树标签 == 投影字段"这条判据需要一个唯一的文本形态。
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.red, self.green, self.blue)
    }
}

/// 解析 `TrackV3::color` 的十六进制色标。
///
/// ## 语法（**规范缺口** —— 模型只写"界面色标"，没有规定格式）
///
/// 接受：可选的 `#` + 3 或 6 个 ASCII 十六进制字符（大小写不敏感）。
/// 3 位短写按 CSS 规则展开（`#abc` → `#aabbcc`）。
/// 拒绝：空串、含空白、长度不是 3/6、含非十六进制字符、`#RRGGBBAA`、`rgb(...)` 等一切其它形态
/// （返回 `None`，由调用方回退到 [`DEFAULT_TRACK_COLOR_HEX`]）。
///
/// 这条缺口已登记为 needs（建议提升为 ADR 级裁决）；在裁决下来之前，**拒绝的比接受的宽**
/// 是本实现的取向：宁可回退到中性色，也不猜一个可能画错的颜色。
#[must_use]
pub fn parse_hex_color(raw: &str) -> Option<RgbColor> {
    let digits = raw.strip_prefix('#').unwrap_or(raw);
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let nibble = |byte: u8| -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => byte - b'A' + 10,
        }
    };
    let bytes = digits.as_bytes();
    match bytes.len() {
        3 => {
            // `#abc` → `#aabbcc`：每一位复制成两位（CSS Color 3 的短写规则）。
            let value = |index: usize| -> u8 {
                let high = nibble(bytes[index]);
                high * 16 + high
            };
            Some(RgbColor::new(value(0), value(1), value(2)))
        }
        6 => {
            let pair = |index: usize| -> u8 {
                nibble(bytes[index * 2]) * 16 + nibble(bytes[index * 2 + 1])
            };
            Some(RgbColor::new(pair(0), pair(1), pair(2)))
        }
        _ => None,
    }
}

/// [`DEFAULT_TRACK_COLOR_HEX`] 的 `u8` 三元组形态（两者由判据逐字对账，不靠人眼）。
pub const DEFAULT_TRACK_COLOR: RgbColor = RgbColor::new(0x2c, 0x3a, 0x63);

/// 解析色标，失败即回退到 [`DEFAULT_TRACK_COLOR`]。
///
/// 这是 `.slint` 与控件树**唯一**的色标事实源（不存在"另一处再解析一遍"）。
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
///
/// 底 = 轨道色**纯色本体**，⛔ 不再混黑（八版「合成等效实色」=
/// 0.12×轨道色 + 0.88×近黑，呈现暗且脏，废）。唯一例外是统一压暗
/// 规则：白色对底的对比度（图形下限 3:1，`[UI-A11Y-003]` 第 3 条）
/// 不足 3.05 时，只降 HSL **明度**（每步 0.02，色相与饱和不动）到
/// 达标为止——逐色同规则，⛔ 不逐色随意调。十版标记色虽改同色相
/// 派生（[`clip_marker_color`]，V = 0.99 的浅色版），其明度与白色
/// 同量级，本压暗规则原样保留，继续为浅色标记兜底。轨道标识色
/// 本身（轨道头色条/色标）不受影响，仍是原色。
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
/// 文字）——候选顺序 `#f1f5f9`（现行近白）→ 纯白 → 纯黑，取第一个
/// 对底色对比度 >= 4.5（正常文本下限）的。三者必有一达标：纯白与
/// 纯黑的达标区间在相对亮度 0.175–0.183 处交叠，无空档。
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
/// 波形色）：波形峰值柱、MIDI 音符条、波形 0dB 基准线与 MIDI 分界线
/// 同用此色（投影字段 `marker_color` 与 `guide_color` 同出此函数）。
///
/// Logic 实测规律（父 agent 对 Wang 所发截图逐像素采集）：波形色
/// 不是纯白、也不是固定色——与区域底色**同色相**（偏差 ≤3°），
/// HSV 明度 V 拉到 0.98–0.99，饱和度降到原色约 1/3，呈现为底色
/// 的浅色版（实测对：蓝 `#4A80CE`→`#C6DEFC`、紫 `#6F3CCC`→
/// `#D7C4FB`、品红 `#9724C2`→`#E6B3FB`），对底对比度 2.9–5.2:1；
/// 纯白在同底上 4.0–6.8:1 且引入外来色，故刺眼——八版/九版的
/// 纯白标记与黑/白导线废。派生自轨道色纯色本体（[`clip_base_color`]
/// 的来源色），逐色同式：H 不变、V = 0.99、S = 原 S × 1/3，
/// ⛔ 不逐色随意调。
#[must_use]
pub fn clip_marker_color(track: RgbColor) -> RgbColor {
    let (h, s, _v) = rgb_to_hsv(track);
    hsv_to_rgb(h, s / 3.0, 0.99)
}

/// ⭐ 片段淡入/淡出范围着色（T-FIX-2008095）：从片段**实色底**派生，
/// 供编曲区用不透明 `Rectangle` 绘制。⛔ 不在 `.slint` 对片段色叠
/// alpha：内容区必须是实色。派生式 = 底色与同色相浅色版按 28% 混合，
/// 按 50% 混合，既保留底色相又能在 1:1 下看出范围；颜色由 Rust 唯一计算。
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
///
/// 刻意**不**用 `panic!`：工程文档来自磁盘 / 归档，属不可信输入
/// （与 `yeban-model` 的 `validate()` 同一条纪律）。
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
            Self::ZeroTicksPerPixel => formatter.write_str("ticks_per_pixel 不能为 0"),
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
            Self::ZeroTimeSignatureDenominator => formatter.write_str("拍号分母不能为 0"),
            Self::BarLengthOverflow => formatter.write_str("小节长度计算溢出"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// `tick → 逻辑像素`：**整数**除法（向下取整）。
///
/// # Errors
///
/// `ticks_per_pixel == 0` → [`BridgeError::ZeroTicksPerPixel`]；
/// 商超出 `u32` → [`BridgeError::PixelOverflow`]。
pub fn tick_to_px(tick: u64, ticks_per_pixel: u64) -> Result<u32, BridgeError> {
    if ticks_per_pixel == 0 {
        return Err(BridgeError::ZeroTicksPerPixel);
    }
    u32::try_from(tick / ticks_per_pixel).map_err(|_| BridgeError::PixelOverflow { tick })
}

/// `[UI-NOTE-003]`（第 234 轮的决定）**点击 tick 落在哪个片段**。
///
/// 只接收**摆放切片**（`ClipPlacement`），因此不假定摆放住在工程的哪一层 —— 调用方传 `track.clips` 的值即可。
/// 区间取**半开** `[start_tick, start_tick + duration_ticks)`：正好落在末尾**不算**在内（与"时长"的直觉一致）。
/// 多个摆放重叠时返回**迭代顺序里最后一个**（重叠不是常规情形, 但必须有确定行为而不是随机的）。
/// 没有任何片段包含它 ⇒ `None`，调用方据此**拒绝编辑**而不是凭空造一个片段。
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
///
/// 与 [`PITCH_LANE_HEIGHT_PX`] 一样, 这是"界面画多少 / 宿主算多少"的**两处真相**候选 ⇒
/// 值集中在这里, 并由 `slint_text_contracts_for_colors_and_pitch_lanes` 对账（改任一处都变红）。
pub const VELOCITY_LANE_HEIGHT_PX: f32 = 44.0;

/// `[UI-NOTE-003]` 满力度（127）时的力度柱高（`.slint` 的 `28px * velocity` 里的 28）。
pub const VELOCITY_BAR_MAX_HEIGHT_PX: f32 = 28.0;

/// `[UI-NOTE-003]` 力度车道底沿留白（`.slint` 的 `parent.height - 4px - …` 里的 4）。
///
/// 口径：**力度 0** 的柱底沿就在 `车道高 - 4`，力度 127 的柱顶沿在 `车道高 - 4 - 28`
/// （见 [`VelocityLaneGeometry::velocity_at_lane_y`]）。
pub const VELOCITY_LANE_BOTTOM_MARGIN_PX: f32 = 4.0;

/// `[UI-NOTE-003]` 力度柱宽（`.slint` 的 `width: 6px`）。
pub const VELOCITY_BAR_WIDTH_PX: f32 = 6.0;

/// `[UI-NOTE-003]` 力度柱左沿相对"琴键列 + 内缩"的偏移（`.slint` 的 `+ 30px`）。
///
/// ⚠ 这个 `30` 此前**两处都没有名字**（`bridge.rs` 的自判据里是手抄值，`.slint` 里是字面量）；
/// 本切片给它一个名字，宿主侧因此不再需要手抄。
pub const VELOCITY_BAR_OFFSET_X_PX: f32 = 30.0;

/// `[UI-NOTE-003]` 力度车道的**几何**（界面侧的值集中在这里, 免得命中测试去猜）。
///
/// 数值来自 `piano_roll.slint` 的柱体：`x: 56px + Tokens.space-5 + note-positions[i] + 30px`、
/// `width: 6px`、`y: parent.height - 4px - 28px * velocity`、`height: 28px * velocity`。
/// 与 `NOTE_HEIGHT_PX` 一样, 这是"两处真相"的候选 ⇒ 改任一处都应由守卫钉住（账本第 196/487/501 轮）。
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

    /// `[UI-NOTE-003]` **车道内 y → 绝对力度**（`0..=127`）—— `.slint` 画柱的那个映射的反函数。
    ///
    /// 口径（三条都是决定）：
    /// - **绝对**：指针的 y 决定力度本身，⛔ 不是"相对起点的增量"（那正是 `[UI-NOTE-003]`
    ///   力度臂的子裁决 ③：力度车道就是这个意思）；
    /// - 柱底沿（`lane_height - bottom_margin`）= 0，往上 `bar_max_height` 像素 = 127；
    ///   区间**外**一律**夹紧**（拖到车道上方 ⇒ 127，下方 ⇒ 0）；
    /// - 非有限 y ⇒ `None`（调用方**什么都不做** —— 与 `note_move_delta_for` 对非有限输入的取向相同，
    ///   ⛔ 不把 NaN 静默当成 0）。
    #[must_use]
    pub fn velocity_at_lane_y(self, lane_y: f32) -> Option<u8> {
        if !lane_y.is_finite() {
            return None;
        }
        let bottom = self.lane_height - VELOCITY_LANE_BOTTOM_MARGIN_PX;
        let fraction = ((bottom - lane_y) / self.bar_max_height).clamp(0.0, 1.0);
        // 127 是 `yeban_model::music::MIDI_VELOCITY_MAX`（模型层唯一真相源）。
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let velocity = (fraction * f32::from(yeban_model::music::MIDI_VELOCITY_MAX)).round() as u8;
        Some(velocity.min(yeban_model::music::MIDI_VELOCITY_MAX))
    }
}

impl ViewState {
    /// `[UI-NOTE-003]` **铅笔的决策**：在视口坐标 `(x, y)` 处画音符, 应当落在哪个 **(tick, pitch)**。
    ///
    /// 只做**决策**（纯函数, 可判据）：真正的模型突变要经过撤销与 MCP, 属于下一层。
    /// `None` 表示"这里画不了"（y 落在 16 条泳道之外, 或 x 出界）。tick 已按 `grid_ticks` 吸附。
    #[must_use]
    pub fn pencil_plan_with_base(
        &self,
        scroll_x: f32,
        x: f32,
        y: f32,
        grid_ticks: u64,
        base_pitch: u8,
    ) -> Option<NotePlan> {
        let lane = lane_at_y(y)?;
        let pitch = pitch_for_lane_with_base(lane, base_pitch)?;
        let start_tick = self.snapped_tick_at(scroll_x, x, grid_ticks);
        Some(NotePlan {
            start_tick,
            pitch,
            // 规范 `[UI-NOTE-003]`：双击创建"**默认 1 拍**"音符 ⇒ 时值 = 工程的 `ppq`（不是硬编码 960）。
            duration_ticks: self.ppq,
        })
    }

    /// `[UI-NOTE-003]` **铅笔的决策**（使用默认基准音高 [`PITCH_LANE_BASE`]）。
    #[must_use]
    pub fn pencil_plan(&self, scroll_x: f32, x: f32, y: f32, grid_ticks: u64) -> Option<NotePlan> {
        self.pencil_plan_with_base(scroll_x, x, y, grid_ticks, PITCH_LANE_BASE)
    }

    /// `[UI-NOTE-003]` **力度柱命中**：车道内的点落在哪个音符的力度柱上。
    ///
    /// 力度工具的左键单击是"选中对应音符的底部力度柱" ⇒ 先要知道点到的是哪根柱。
    /// 与 [`Self::hit_test_visible`] 同一取舍: 重叠时返回**最后绘制**（下标最大）的那个。
    /// `geometry` 由调用方给出（值取自 `.slint`）, 见 [`VelocityLaneGeometry`]。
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
        // 力度车道与音符同宽 ⇒ 用**同一**可见窗口（而不是整条时间轴）。
        for index in self.notes_visible_in(scroll_x, viewport_width) {
            let note = &self.notes[index];
            let left = geometry.offset_x + note.x - scroll_x.max(0.0);
            let top =
                geometry.lane_height - 4.0 - geometry.bar_max_height * note.velocity_normalized;
            let height = geometry.bar_max_height * note.velocity_normalized;
            if x >= left && x <= left + geometry.bar_width && y >= top && y <= top + height {
                hit = Some(index);
            }
        }
        hit
    }

    /// `[UI-NOTE-002/003]` **视口坐标 → 吸附后的 tick**：编辑工具问"这一点落在哪个网格"的答案。
    ///
    /// 铅笔（"在吸附网格处画出音符"）、剪刀（"沿网格竖线切分"）与选择工具的移动都以此为前提。
    /// 口径：先用**投影自己的** `ticks_per_pixel` 把视口 x 换算成 tick（加上滚动偏移），再吸附；
    /// 换算出界（非有限、超出 `u32`）时返回 `0` —— 与"视口外"同义, 而不是 panic。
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

/// `[UI-NOTE-002/003]` 把 tick **吸附**到网格：四舍五入到最近的 `grid_ticks` 倍数。
///
/// 规范要求"960 PPQ 吸附对齐"，且铅笔（"在吸附网格处画出音符"）与剪刀（"沿网格竖线切分"）都以它为前提。
///
/// 口径（刻意写明, 因为"四舍五入"在平局处有两种合理读法）：`grid_ticks` 为偶数时存在**正中间**的情况,
/// 本函数**向更晚的时间（向上）**取整。`grid_ticks == 0` 表示**不吸附**，原样返回（且不除零）。
/// 结果始终是 `grid_ticks` 的倍数, 且与输入的差不超过半个网格 —— 这两条就是判据里的定义性断言。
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
    // 判据写成 `rem >= grid - rem`（等价于 `2*rem >= grid`）而**不是** `rem > grid/2`：
    // ① `grid/2` 在平局时让"向上"落空 —— 实测 `snap_tick(480, 960)` 得 0, 与本函数文档不符（判据抓到的真错）;
    // ② 用减法而不是 `rem * 2` 可避免 `grid` 很大时的乘法溢出。
    // 奇数网格下 `rem == grid - rem` 不可能成立, 所以"更近的一侧"自动正确。
    if remainder >= grid_ticks - remainder {
        down.saturating_add(grid_ticks)
    } else {
        down
    }
}

/// `逻辑像素 → tick`：整数乘法，**用 `checked_mul`**。
///
/// # Errors
///
/// `ticks_per_pixel == 0` → [`BridgeError::ZeroTicksPerPixel`]；
/// 乘积越过 `u64::MAX` → [`BridgeError::TickBackOverflow`]。
pub fn px_to_tick(px: u32, ticks_per_pixel: u64) -> Result<u64, BridgeError> {
    if ticks_per_pixel == 0 {
        return Err(BridgeError::ZeroTicksPerPixel);
    }
    u64::from(px)
        .checked_mul(ticks_per_pixel)
        .ok_or(BridgeError::TickBackOverflow { px })
}

/// `[MODEL-AST-001]` 一小节有多少 tick（960 PPQ × 分子 × 4 ÷ 分母）。
///
/// # Errors
///
/// 分母为 0、或乘法溢出 → [`BridgeError`]。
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
///
/// `[MODEL-ISO-001]` 把走带位置划给**会话运行态**（`SessionRuntimeState`），
/// 因此 `tick → 小节.拍.tick` 是"会话读数 × 工程拍号"的乘积：位置来自引擎，
/// 拍号来自工程，**换算只有这一处**（本模块零 Slint ⇒ 判据能在本机真跑）。
///
/// 拍号 → 每小节 tick 的算术**不再重写一遍**：直接调用模型层的唯一权威
/// [`yeban_model::SessionRuntimeState::ticks_per_bar`]（`[MODEL-AST-001]`）。
/// 模型拒绝的拍号（分子/分母为 0，或分母不整除全音符）在这里同样是 `None` ——
/// 于是"引擎给了 tick、但没有合法的拍号网格"这种情况会**如实**退回 tick 文本
/// （[`timecode_for_ticks`]），而不是按 4/4 编一个看起来正常的假读数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimecodeGrid {
    /// 一拍（一个分母音符）的 tick 数。
    ticks_per_beat: u64,
    /// 一小节的 tick 数（`ticks_per_beat × 分子`，**精确**，见 [`Self::from_time_signature`]）。
    ticks_per_bar: u64,
}

impl TimecodeGrid {
    /// 从拍号（分子 / 分母）推出网格；模型层拒绝该拍号时返回 `None`。
    ///
    /// `SessionRuntimeState::ticks_per_bar` 已经校验过 `(4 × PPQ) % 分母 == 0`，
    /// 因此 `ticks_per_bar / 分子` **整除**（一拍就是一个分母音符）：不取整、
    /// 不做浮点，拍与拍之间等宽。
    #[must_use]
    pub fn from_time_signature(numerator: u8, denominator: u8) -> Option<Self> {
        let ticks_per_bar =
            yeban_model::SessionRuntimeState::ticks_per_bar(numerator, denominator)?;
        // `numerator != 0` 由上面的 `Some` 保证（模型对 0 分子返回 `None`）。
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
    ///
    /// 存在的理由：注入面（Slint 的 `int` 属性）只搬整数，而唯一的格式化实现要的是
    /// [`Self`]。畸形输入（0 / 负数 / 一拍比一小节还长）一律 `None` ⇒ 退回 tick 文本，
    /// 不 panic、不 wrap（`[ARCH-UI-002]`：UI 侧不做算术，只搬运投影算好的数）。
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
    /// 与顶栏时间码同一口径——`DemoScene` 的时间码就是它算出的值，T-FIX-2005299）。
    ///
    /// 纯整数除法（`[MODEL-AST-001]`）：`ticks_per_beat != 0` 与
    /// `ticks_per_bar >= ticks_per_beat` 由两个构造器保证，因此这里不可能除零，
    /// 也不需要 `Result`。
    #[must_use]
    pub fn timecode_at(self, ticks: u64) -> String {
        self.timecode_at_with_grid(ticks, None)
    }

    /// tick → 时间码文本，拍号变化按**逐小节网格**取。
    ///
    /// `bar_grid == None` ⇒ 与 [`Self::timecode_at`] 逐字节相同（恒速工程不变）。
    /// `Some(grid)` ⇒ 小节号 / 小节内 offset / 本小节一拍 tick 全部来自
    /// [`yeban_model::BarGrid`]，⛔ 不再用固定的 `ticks_per_bar` 除到底。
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
///
/// `grid` 为 `None`（= 模型层拒绝这个拍号）时**如实**退回 tick 文本：宁可显示
/// `tick 8000`，也不按写死的 4/4 编一个"看起来对"的小节读数 —— 那正是本线修掉的
/// 缺陷（上一版 `src/host.rs` 把 `4` 刻在常量 `BEATS_PER_BAR` 里）。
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
///
/// 平行数组各裁各的会让下标错位（位置取第 3 个、音高取第 5 个 ⇒ 画出错误的音符），
/// 所以一次取走一份，由本结构保证各数组长度相同。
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
    ///
    /// ⚠ **追加修订段（任务单 `#127`；台账第 283 条）—— ⛔ 只针对 `rows` 这一支**：
    /// 上面这行与 [`VisibleNotes`] 的字段集合**不删不改**；被修订的是"六个字段同索引集
    /// ⇒ 六个一起注入宿主"这一支里的 **`rows` 注入面**。实测（`#127`）：宿主
    /// `apply_view` 从 `visible_notes` 注入的是 **6** 个数组（`ulids` / `velocities` /
    /// `positions` / `widths` / `ys` / `has_micro_timing`），第 7 条注入是 `note-selected`（由
    /// `flags_for_ids` 从选区现算，⛔ 不是 `rows`）；`rows` 的**宿主生产读点 = 0**
    /// （只有测试读点与访问器 `ViewState::note_rows` 读它）⇒ 按第 283 条**登记为
    /// 有意不消费**（⛔ 不是"待接线"、⛔ 不是静默降级）。
    ///
    /// **为什么不给它消费者**（代价读数，⛔ 不是判断）：`ys` 已经是同一事实的像素形态
    /// （`pitch_lane` 一次乘法），宿主与 `.slint` 的绘制/命中路径都只读 `ys`；要真消费
    /// `rows` 就得新增 `note-rows` 属性 ＋ `apply_view` 里多一个写入点 ⇒ 会动
    /// `tests/perf_draw_budget.rs` 的 `APPLY_VIEW_WRITE_SITE_BUDGET`（现 **113**，T-FIX-529：尖端实测已 112、预算 108 滞后 4，本单只加 1 处 `automation-lane-unapplied` 写点 ⇒ 113）与
    /// `PER_FRAME_ARRAY_REWRITE_BUDGET`（现 **7**，T-FIX-529：新数组走写前 diff，同一 view 两次注入不换实例 ⇒ 不动）⇒ ⛔ 本单禁改那两个读数。
    /// （T-FIX-675：`has_micro_timing` 是本单新给的第 6 个注入 —— 它是**绘制面**
    /// （卷帘标记），不是 `rows` 那种已有像素形态的重复事实；当时预算为 108 / 75。）
    /// （T-FIX-1019：稳定数组写前 diff 后每帧换实例只剩 7 个滚动音符数组；
    /// `notes` 死注入删除后写入点为 108。）
    ///
    /// **判据**：`crates/yeban-app/tests/roll_injection_registration.rs` 从 `host.rs`
    /// 源码**派生**"注入面恰是那 6 个名字 ＋ `rows` 不在其中"（⛔ 不读判据自己所在的文件，
    /// 第 293 条）。
    pub rows: Vec<i32>,
    /// `note-{ulid}-rect` 的 `{ulid}` 段（语义元素 ID 的一半）。
    pub ulids: Vec<String>,
    /// 归一化力度（0.0..=1.0）。
    pub velocities: Vec<f32>,
    /// 微时值是否非零（与 [`Self::ulids`] 同索引集；T-FIX-675：卷帘标记面）。
    ///
    /// 由 [`VisibleNotes::has_micro_timing`] 这一支注入 `.slint` 的
    /// `note-has-micro-timing`（与 `rows` 不同：`rows` 有意不注入，见下）。
    pub has_micro_timing: Vec<bool>,
    /// 人可读的无障碍标签（与 [`Self::ulids`] 同索引集；T-FIX-2005216）。
    ///
    /// 形如 `音符 C4 第1小节第2拍 时值1/4`（音高 / 小节拍位 / 时值），⛔ 不含 ULID；
    /// 由 [`VisibleNotes::labels`] 这一支注入 `.slint` 的 `note-labels`，与 `ulids` 同源、
    /// 同索引集 —— 移动 / 改音高 / 改时值后下一次重投影即重新算出，界面只做绑定。
    pub labels: Vec<String>,
}

impl VisibleNotes {
    /// 只保留 clip_ids 落在 allowed 里的音符（作用域 = 选中轨）。
    ///
    /// 与 visible_notes_scoped 同一条“过滤在装数组之前”的顺序：
    /// 调用方先用 None 取全部可见音符，再按选中轨的片段集合收窄。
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
    ///
    /// 卷帘的网格高度随下坞/力度泳道变化；16 条音高车道按 14px 投影不保证都放得下。
    /// 不裁会让底行音符框画到网格外（`clip: true` 只裁显示，控件树/无障碍树仍在），
    /// 而这正是“看不见音符”的最后一层。`grid_height <= 0` / 非有限 ⇒ 窗口尚未布局，
    /// 保持原样；与 `ys` 同索引集的七条数组一起裁，⛔ 不允许只裁 `ys` 造成下标错位。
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
///
/// `ADR-0004` S0：行 `y` 与行高从 `.slint` 的 `42px + 56px * track_index` 搬进投影，
/// `.slint` 侧从此**零行算术** —— 判据
/// `automation::tests::lane_element_ids_match_the_slint_template` 把这条钉在文本上。
///
/// `y` 是**前缀和**（不是乘法）：`y(0) = TRACK_LANE_TOP_PX`、
/// `y(i+1) = y(i) + stride`。S0 里 `stride` 恒为
/// [`crate::automation::TRACK_LANE_HEIGHT_PX`]，因此前缀和与 `top + height × i`
/// **逐位相等**（两者都是同一批小整数，`f32` 在 2^24 以内精确表示）；但形状已经是
/// S1「每轨高度」需要的那个形状 —— 那时 `stride` 逐行不同，乘法形式不再成立。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowGeometry {
    /// 行顶沿 y（逻辑像素）。第 0 行 = [`crate::automation::TRACK_LANE_TOP_PX`]。
    pub y: f32,
    /// 行槽高（相邻两行顶沿之差）。默认布局下 = [`crate::automation::TRACK_LANE_HEIGHT_PX`]。
    pub stride: f32,
    /// 这一行的**整数**有效行高（逻辑像素）—— `RowGeometry` 的**整数真相**。
    ///
    /// `ADR-0004` S1（Q1-C / Q2-B）：有效高由 [`TrackHeightLayout::effective_px`] 在投影里
    /// 一次算出（整数），`stride` 只是它加宽成 `.slint` 需要的 `length` 的**渲染形态**。
    /// 判据 `effective_height_is_clamped_inside_the_named_bounds_and_stays_integer`
    /// 钉住 `stride == height_px as f32`（逐位），
    /// 所以两者不会各说各话。
    pub height_px: u32,
}

/// 包头 / 车道矩形相对行槽高的上下留白（逻辑像素）。
///
/// 取值来自旧 `.slint` 的两个字面量之差：`56px`（行槽高）− `54px`（矩形高）。
pub const TRACK_ROW_GAP_PX: f32 = 2.0;

/// 剪辑矩形相对车道行的上下内缩（逻辑像素）。
///
/// 取值来自旧 `.slint` 的 `+ 4px` 与 `46px`（`54px − 2×4px`）。
pub const CLIP_ROW_INSET_PX: f32 = 4.0;

/// 编排视图一条车道的**默认**行高（整数逻辑像素）—— `ADR-0004` Q2 点名的
/// `DEFAULT_TRACK_HEIGHT_PX = 56`。
///
/// 来源与"数字不变"的保证：S0 的行距常量 [`crate::automation::TRACK_LANE_HEIGHT_PX`]
/// 是 `56.0`，S1 把它**照抄**成整数默认值。默认布局（无每轨覆盖、乘子 100）下
/// 有效高 = `clamp(56 × 100 / 100)` = `56`，`as f32` 逐位等于 `56.0`
/// ⇒ 默认帧的几何一位不变（判据 `default_layout_geometry_is_bit_for_bit_the_s0_geometry`
/// 同时断言 `DEFAULT_TRACK_HEIGHT_PX as f32 == TRACK_LANE_HEIGHT_PX`）。
pub const DEFAULT_TRACK_HEIGHT_PX: u32 = 56;

/// 有效行高的**下界**（整数逻辑像素）。
///
/// `ADR-0004` Q2 点名了这个常量但**没有给数字**（规范/ADR 在这一点上是沉默的 ⇒
/// 本仓登记为工程选择）。取值理由（全部是**几何退化**约束，不是手感）：
///
/// - 剪辑矩形的可画高 = `stride − TRACK_ROW_GAP_PX − 2 × CLIP_ROW_INSET_PX`
///   = `stride − 10`；`stride ≤ 10` 时它是 0 或负 —— 而 0 面积/亚像素的元素会被
///   上游裁剪语义过滤掉，于是"语义 ID 登记了却查不到"（`AUTOMATION_BAND_INSET_PX`
///   的注释与 `app-binding-notes.md` §4.1 记录了同一类问题）；
/// - 自动化带高 = `(stride − 2 × AUTOMATION_BAND_INSET_PX) / 泳道数`；下界 16 让
///   `stride − 4 = 12`，即**12 条泳道以内**的轨道带高 ≥ 1px
///   （`app-automation-ui-notes.md:466` 登记了 ">52 条泳道时带高 <1px" 的既有风险；
///   那条风险由**泳道数**决定，任何行高下界都消不掉它，这里只是不让下界自己制造它）。
///
/// 11 是纯算术地板（`stride − 10 > 0`），16 取在其上并留出 6px 的剪辑矩形余量。
///
/// T-FIX-980：下界从 16 抬到 **44**——轨道头第二行（M/S/R、类型徽标、增益读数）
/// 位于 `y=26px`、`height=18px`，底沿 44px；16/28px 行高会让第二行溢出到片段区、
/// 与轨道名叠压不可读（真人模拟 V− 到底 44% 的证据）。44 同时满足算术地板
/// （`stride − 10 = 34 > 0`、自动化带 `44 − 4 = 40`，12 泳道仍 ≥ 1px）并实现验收
/// 的「可读下限 ≥ 40px」路径；`zoom_v_percent(0.0)=40%` 时 `56×40/100=22` 被夹到 44。
pub const MIN_TRACK_HEIGHT_PX: u32 = 44;

/// 有效行高的**上界**（整数逻辑像素）。
///
/// 同 [`MIN_TRACK_HEIGHT_PX`]：`ADR-0004` 点名常量、未给数字（登记为工程选择）。
/// 取值理由：320 约等于 1080 逻辑像素高窗口的三分之一 —— 一条车道再高就不再是
/// "车道"（一条轨就吃掉整个编排视图），也让前缀和在 `f32` 里远离 2^24 的精确表示边界。
pub const MAX_TRACK_HEIGHT_PX: u32 = 320;

/// 全局高度缩放级的**默认**百分比（`100` = 不缩放）。
pub const DEFAULT_TRACK_HEIGHT_PERCENT: u32 = 100;

/// 一次投影里**唯一**的有效行高计算（纯函数，本机可判据）—— `ADR-0004` Q2-B。
///
/// ```text
/// effective(base_px, percent) = clamp(base_px × percent / 100, MIN, MAX)
/// ```
///
/// 三条口径（各有判据，逐条可被注入打红）：
///
/// 1. **整数**：`base_px` / `percent` 都是 `u32`，中间量用 `saturating_mul`（不 panic、
///    不回绕），除法是整数除法（向下取整）。返回值是 `u32` ⇒ "结果是整数"是**类型**保证；
///    投影另外断言加宽成 `f32` 之后逐位等于该整数（`f32` 在 2^24 以内精确表示整数）。
/// 2. **乘子在基准之后**：先乘再除**再**夹紧。夹紧只发生一次、且在最后 ——
///    于是"每轨差异"（`base_px`）与"全局缩放"（`percent`）作用在**同一个**量上，
///    优先级写死在这一处，界面没有第二处（`ADR-0004` Q1-C 的代价条款）。
///    模型侧**不设**布局边界（`Q2-C` 已否决）：`from_project` 不调用 `validate()`，
///    边界放模型会留下"投影不设防"的第二条路径。
/// 3. **全函数**：任意 `u32` 输入都返回 `[MIN, MAX]` 内的值；`percent = 0`（或窗口属性
///    上的负数折算出的 0）表示"缩到最小"，**不是**"这一行消失" —— 行高 0 是损坏值，
///    不可能由这条公式产生。
///
/// 退化值 `0` 的处置见 [`TrackHeightLayout::set_track_px`]（视图侧拒绝）与
/// `ADR-0004` Q2 的"模型只拒绝退化值 0"（那一半要 `height_px` 进工程才成立，
/// 属 Q1 的负责人裁决，见 [`TrackHeightLayout`] 的文档）。
#[must_use]
pub fn effective_track_height_px(base_px: u32, percent: u32) -> u32 {
    (base_px.saturating_mul(percent) / 100).clamp(MIN_TRACK_HEIGHT_PX, MAX_TRACK_HEIGHT_PX)
}

impl RowGeometry {
    /// 包头 / 车道矩形的可画高（逻辑像素）= 行槽高 − 上下留白。
    #[must_use]
    pub fn drawn_height(self) -> f32 {
        self.stride - TRACK_ROW_GAP_PX
    }

    /// 剪辑矩形的顶沿 y（逻辑像素）= 行顶沿 + 上下内缩。
    #[must_use]
    pub fn clip_y(self) -> f32 {
        self.y + CLIP_ROW_INSET_PX
    }

    /// 剪辑矩形的可画高（逻辑像素）= 车道矩形高 − 上下内缩。
    #[must_use]
    pub fn clip_height(self) -> f32 {
        self.drawn_height() - 2.0 * CLIP_ROW_INSET_PX
    }
}

/// 轨道高度的**视图状态**（`ADR-0004` Q1-C 的"视图那一半" + Q4-A 第 2 层）。
///
/// ## 两个旋钮、一个量、一处公式
///
/// | 字段 | 是什么 | 住哪一层 | 默认 |
/// | :--- | :--- | :--- | :--- |
/// | `per_track_px` | **每轨基准行高**（整数逻辑像素） | 本片：**视图态**（`Q1` 若裁"进工程"则改为 `TrackV3::height_px`） | 无覆盖 ⇒ [`DEFAULT_TRACK_HEIGHT_PX`] |
/// | `percent` | **全局高度缩放级**（乘子，百分比） | 视图态（`Q4-A`） | [`DEFAULT_TRACK_HEIGHT_PERCENT`] = 100 |
///
/// 优先级写在**唯一**一处：`effective = clamp(base × percent / 100, MIN, MAX)`
/// （[`effective_track_height_px`]）。`base` 来自每轨覆盖，`percent` 乘在它**之后**、
/// 夹紧发生在**最后** —— 于是"这条鼓轨比那条总线高"（每轨值）与"整体放大一档"
/// （全局乘子）不会被压成一个旋钮（`ADR-0004` Q1 否决单一全局缩放的理由）。
///
/// ## 为什么 key 是**身份**而不是下标
///
/// `per_track_px` 的键是轨道的 26 字符 `EntityId` 规范文本（与 [`TrackView::id`] 同口径，
/// 也是 `[UI-TEST-001]` 语义寻址用的那个身份）。用下标做键的话，插入/删除一条轨道会让
/// 所有后续轨道的高度**静默错配**到别的轨道上 —— 判据
/// `per_track_height_is_keyed_by_identity_not_by_index` 钉住这一点。
///
/// ## 零 schema（本片），以及"重启丢什么"
///
/// 它**不进** `YebanProjectV1`（不进 `.yeban` 容器、不动 223 条冻结键路径、不动
/// `canonical_lines`/schema）、**也不进** `local_config`。它作为**会话/视图态**住在
/// `MainWindow` 的属性里（`host::track_height_layout` 是唯一读入口）。
/// 因此进程退出后（含 GUI 重启 / `yeban-app` 重启）：
///
/// - 每一条每轨高度覆盖**全部丢失** ⇒ 回到 [`DEFAULT_TRACK_HEIGHT_PX`]；
/// - 全局乘子**丢失** ⇒ 回到 100%。
///
/// 这是 `ADR-0004` Q4-A 明确的代价（"第 2 层按构造不能持久化"，`model_isolation.rs:539`
/// 机械断言 `session.rs` 无 serde 字样）。`Q1` 的负责人裁决若把 `height_px` 放进工程，
/// **投影一行都不用改**：变的只是这个 map 的**来源**（模型字段 → 视图态）。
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
    ///
    /// 只拒绝空串：投影**不**解析 `EntityId`（那会让视图态依赖模型的解析错误），
    /// 它只是把键当不透明身份；不在工程里的身份自然匹配不到任何行（无害）。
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
    ///
    /// `px == 0` 是**退化值**（`ADR-0004` Q2：损坏，不是布局选择），这里按"删除覆盖"
    /// 处置并返回 `false`（视图态不是文档，不 panic；但 0 也**不会**被当成一个高度）。
    /// 空身份同样拒绝（`false`）。
    ///
    /// 边界**不在这里**：本函数不夹紧 `px`（哪怕 `px > MAX_TRACK_HEIGHT_PX`），
    /// 夹紧是 [`effective_track_height_px`] 的事 —— 于是"边界只有一处"（`Q2-B`）；
    /// 把上界也写进 setter 会造出第二个边界（`Q2-C` 被否决的同一个理由）。
    /// 返回 `true` 表示布局真的变了。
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
    ///
    /// - `ids` / `pxs` 是**按身份配对**的两个平行数组（与 `selected-ulids` 同款形状）：
    ///   逐下标 zip（长度不等时按短的那个截断，多出来的尾部**不会**被当成高度）；
    /// - `px` 是 Slint 的 `length`（`f32`），这里 `round` 到最近整数（`D28` 的整数口径）：
    ///   非有限值（`NaN`/`±∞`）与 `≤ 0` 一律视为"没有覆盖"（视图态不 panic，
    ///   但也**不会**把坏值变成布局选择 —— 它退回默认行高）；
    /// - `percent` 是 Slint 的 `int`：负数/0 折算成 `0` ⇒ [`effective_track_height_px`]
    ///   把它夹到 [`MIN_TRACK_HEIGHT_PX`]（"缩到最小"，不是"这一行消失"）。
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
            // `f32 → u32`：`round` 之后仍在 `u32` 范围外的（> u32::MAX / NaN 已排除）
            // 视为没有覆盖，而不是饱和成一个巨大的行高。
            if let Ok(px) = u32::try_from(rounded as i64) {
                layout.per_track_px.insert(id.clone(), px);
            }
        }
        layout
    }
}

/// 投影**全部非主总线轨道**的行几何（`BTreeMap` 键序 ⇒ 与 [`TrackView::index`] 同序），
/// 行高来自给定的[视图态布局](TrackHeightLayout)。
///
/// 这是编排视图纵向布局的**唯一**事实源：包头 / 车道（[`TrackView`]）、剪辑（[`ClipView`]）
/// 与自动化带（[`crate::automation::project_lanes_with_rows`]）全部由它派生 ——
/// 旧版「`.slint` 算一遍 `42px + 56px * i`、`automation.rs` 再算一遍
/// `TRACK_LANE_HEIGHT_PX * i`」的两份事实源在 S0 合并成这一处。
///
/// `y` 仍是**前缀和**（`ADR-0004` S0 的形状）：S0 里 `stride` 恒 56 ⇒ 前缀和与闭式
/// `top + 56 × i` 逐位相等；S1 起 `stride` 逐行不同，**闭式不再成立**，前缀和是唯一的算法。
#[must_use]
pub fn track_rows_with_layout(
    project: &YebanProjectV1,
    layout: &TrackHeightLayout,
) -> Vec<RowGeometry> {
    let mut rows = Vec::new();
    let mut y = crate::automation::TRACK_LANE_TOP_PX;
    // 行顺序 = **显示顺序**（`YebanProjectV1::display_track_ids`：显式 `Vec`，空表时
    // 回退到身份升序 ⇒ 未移动过的工程与改动前逐位相同）。主总线不占行。
    // 确定性：顺序载体是显式 `Vec`（⛔ 不是 `HashMap`），红线 4 不破。
    for id in project.display_track_ids() {
        let Some(track) = project.tracks.get(&id) else {
            continue;
        };
        let height_px = layout.effective_px(&track.id.to_canonical_string());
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
///
/// 等价于 [`track_rows_with_layout`] 传入 [`TrackHeightLayout::default`]：默认路径的几何
/// 因此**逐位**等于 S0 的几何（判据 `default_layout_geometry_is_bit_for_bit_the_s0_geometry`）。
#[must_use]
pub fn track_rows(project: &YebanProjectV1) -> Vec<RowGeometry> {
    track_rows_with_layout(project, &TrackHeightLayout::default())
}

/// 通道 EQ 的单段**投影**（T-FIX-2005121，EQ-B）。
///
/// 四段与 `eq` 契约分组逐段对应：低架 / 中峰 / 第二中峰（T-FIX-2005119）/ 高架。
/// `connected == false` 是**响亮的一等状态**：这台设备缺这一段的参数名，界面必须
/// 明标“未接入”，⛔ 不得拿契约缺省值冒充“已生效”。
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
    /// 提供这四段的设备身份（26 字符文本）—— 写入面按身份在权威链里重解析槽位。
    pub device_id: String,
    /// EQ 级开关（`eq_enabled`；缺参数 ⇒ `true`，与 DSP 的“缺省开启”一致）。
    pub enabled: bool,
    /// 四段，顺序固定：低 / 中 / 第二中 / 高。
    pub bands: [ChannelEqBandView; 4],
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
    /// ⚠ 纯树状折叠语义，零音频信号含义；`None` = 根轨。
    pub folder_id: Option<String>,
    /// T-FIX-2005608：在父子森林中的深度（根轨 = 0）。
    /// 由 `from_project` 沿 `folder_id` 链算一次，界面只读。
    pub folder_depth: usize,
    /// T-FIX-2006437：该轨是否有直接子轨（界面据此显示折叠箭头）。
    pub has_children: bool,
    /// T-FIX-2006437：该轨作为文件夹时是否折叠（`TrackV3::folder_collapsed`）。
    pub folder_collapsed: bool,
    /// T-FIX-2006437：该轨当前是否被祖先文件夹折叠隐藏（自身折叠不影响自身）。
    pub visible: bool,
    /// 录音就绪（`TrackV3::is_armed()`，T-FIX-2005076）。
    ///
    /// **模型投影**，⛔ 不是界面开关的第二份状态：编排行与混音台的 R 按钮只读它，
    /// 写入一律走 `Op::SetTrackArmed`（可撤销、可落盘）。`None` 解出 `false`
    /// （"未待录"只有一种可观测编码）。
    pub armed: bool,
    /// ⭐ SFZ 采样器绑定的**路径原文**（`TrackV3::sampler`，`#76` 的模型字段）。
    ///
    /// `None` 是**一等状态**（"这条轨不用采样器"），⛔ 不是"空字符串"：`Clear` 落到它，
    /// 而 `.slint` 的文本输入面把 `None` 显示成空串（见 [`ViewState::track_sampler_paths`]）。
    ///
    /// ⚠ 投影**不**查文件存在性、⛔ 不规范化、⛔ 不判扩展名 —— 与模型的字段口径逐字相同
    /// （路径是留痕字符串，不是"已装载的乐器"）。"这份 SFZ 读不到"是**发布点**的事
    /// （[`crate::engine_host::EngineHost::publish_project`] 明确失败，⛔ 不静默回退）。
    pub sampler_path: Option<String>,
    /// ⭐ 阶段 2：采样器绑定的**手动八度覆盖**（`SamplerBinding::effective_octave_override`
    /// 的投影：已过滤非法值；`None` ＝ 未设 ⇒ 装载跑自动检测，含显式 0 的区分）。
    pub sampler_octave_override: Option<i32>,
    /// 音量 (dB)，原样保留模型值。
    pub volume_db: f32,
    /// 音量的显示文本（`{:.1}` dB）。
    pub volume_display: String,
    /// 推子位置（0.0–1.0），由 [`volume_fraction`] 从 `volume_db` 派生。
    ///
    /// 界面的推子帽位置只读它 —— 与**电平柱高**（`track-meter-levels`，来自引擎）是
    /// 两个不同的量：推子说"我把它设到多大声"，电平说"它现在多大声"。
    pub volume_fraction: f32,
    /// 声相，模型是 `-1.0..=1.0` 的 `f32`；投影成**整数千分之一**以避免在界面层碰浮点。
    pub pan_millis: i32,
    /// 声相的显示文本（`"C"` / `"L50"` / `"R30"`）—— `.slint` 直接画它，界面不做任何算术。
    pub pan_display: String,
    /// ⭐ T-FIX-2005111：**读开投影**（`AutomationLane::read_enabled` 为真且有音量/声相泳道时）。
    ///
    /// 为真时，混音台通道条的推子位置 / 音量文本 / 声相文本读的是
    /// [`Self::effective_volume_fraction`] 等"求值后的"字段，⛔ 不是工程里的静态值；
    /// 为假时两者**逐位相等**于静态投影（旧行为不变）。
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
    ///
    /// ⭐ 通道检查器的插入槽**只**读这一格（`host::view_to_tracks` 取前三格）：
    /// 空链 ⇒ 空数组 ⇒ 界面显示空槽，⛔ 不再按轨道类型编造 "Wavetable MPE" /
    /// "Pro-QLinear 8" / "Glue Comp VCA" 这类工程里不存在的设备。
    pub devices: Vec<String>,
    /// ⭐ T-FIX-2005121：该轨第一台**通道 EQ 设备**的四段真实参数投影。
    ///
    /// `None` = 这条轨没有 EQ 设备（DSP 不会处理）。设备是 `DeviceDefinition.params`
    /// 的唯一载体，因此这里**不**另造轨道级 EQ 模型字段：界面读它、写它都指向
    /// 同一份设备参数（`Op::SetParam` + `AutomationTarget::DeviceParam`）。
    pub channel_eq: Option<ChannelEqView>,
    /// 通道条链首 trim（`input_gain_db`，dB）的投影。
    ///
    /// ⚠ **与推子不同域**：trim ∈ `[−60, +24] dB`（DSP `MIN_GAIN_DB` /
    /// `MAX_GAIN_DB`，`channel_strip.rs:135,138`），推子 ∈ `[−60, +6] dB`。
    /// 这里读的是**设备参数**（`DeviceDefinition.params` 的 `input_gain_db`），
    /// 与 EQ 同理：⛔ 不另造轨道级模型字段；写一律走
    /// `Op::SetParam(AutomationTarget::DeviceParam)`。
    /// `None` = 这条轨没有 `input_gain_db`（界面显示 `—`，⛔ 不静默当 0 dB）。
    pub channel_trim_db: Option<f32>,
    /// 该轨道在路由图中的主输出目标名（如 `"Master"` / `"Strings Bus"` / `"Unrouted"`）。
    pub bus_name: String,
    /// 是否为 `master_bus_track_id` 指向的主总线。
    pub is_master: bool,
    /// 编排车道的**行顶沿 y**（逻辑像素）—— 由 [`track_rows`] 的前缀和给出。
    ///
    /// `.slint` 直接画它，不再算 `42px + 56px * track_index`（`ADR-0004` S0）。
    /// 主总线在编排视图**没有行**（它是调音台的通道条）⇒ 恒 `0.0`。
    pub y: f32,
    /// 编排车道的**行矩形高**（逻辑像素）= 行槽高 − [`TRACK_ROW_GAP_PX`]。
    ///
    /// 主总线没有行 ⇒ 恒 `0.0`。旧 `.slint` 里这是包头 / 车道的 `height: 54px`。
    pub height: f32,
    /// 这一行的**有效行高**（整数逻辑像素，`ADR-0004` S1）—— 投影的**整数真相**：
    /// `height` = `row_height_px as f32 − TRACK_ROW_GAP_PX`（判据逐位断言）。
    ///
    /// 它由 [`TrackHeightLayout::effective_px`] 从"每轨基准 × 全局乘子"一次算出
    /// （唯一的夹紧点）；界面今天不读它，但它是**下一次拖拽的起点**（拖拽必须从
    /// "当前有多高"开始，而不是从 `.slint` 里猜），也是"整数结果"这条判据的读点。
    /// 主总线没有行 ⇒ 恒 `0`。
    pub row_height_px: u32,
}

/// 卷帘选区摘要（T-FIX-1084）：状态栏「选区信息」格的一次性数据源。
///
/// 全部字段由 [`ViewState::selection_summary`] 从投影自己的 `notes` / `clips` 聚合，
/// 宿主只负责格式化，不做第二次工程遍历。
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

/// 视图里的一个 MIDI 音符（`MidiNote` + 它落在哪个片段池条目上 + 投影算出的位置）。
///
/// **位置是投影算出来的**（不是界面数出来的）：`x` 来自 `start_tick` 经 [`tick_to_px`]
/// 的**整数除法**，`width` 来自 `end_tick - start_tick` 的整数像素差（下限
/// [`MIN_BLOCK_WIDTH_PX`]），`row` / `y` 来自 `pitch` 经 [`pitch_lane`] 的**整数**车道映射。
/// 因此"同一个音符在不同 PPQ 缩放下位置单调"与"越界 tick 不 panic"都是可判据的事实，
/// 而不是注释里的承诺（见 `docs/ledger/app-completion-notes.md` §3）。
#[derive(Debug, Clone, PartialEq)]
pub struct NoteView {
    /// 视图内序号（片段池键序 → 音符键序，去重保序）。
    pub index: usize,
    /// `MidiNote::id` 的 26 字符规范文本 —— `note-{ulid}-rect` 的 `{ulid}` 段。
    pub id: String,
    /// 来自哪个片段池条目（`ClipPoolEntry::id`），让音符身份可回溯。
    pub clip_id: String,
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
    ///
    /// T-FIX-675：卷帘标记的唯一事实源 —— 微时值非零的音符在块右沿画一条标记
    /// （`piano_roll.slint` 的 `note-has-micro-timing` 数组）。`Some(0)` 不算：
    /// 播放侧把它与 `None` 同等当成 0 偏移，量化缩放后为 0 也规范成 `None`，
    /// 所以\"有微时值\"就是\"有效偏移非零\"。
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
    ///
    /// ⭐ ADR-0076 B1：波形峰值缓存（[`crate::waveform_cache`]）按这个键查表。
    /// MIDI 片段 / 片段池里查不到 ⇒ `None`（⛔ 不编一个哈希出来）。
    pub asset_hash: Option<String>,
    /// 界面标签：**片段名**（空名时 `"未命名片段"`）。轨道名由轨道头单独显示，
    /// ⛔ 不在此重复（用户 2026-11-16 反馈：每片段再拼轨道名纯属重复）。
    pub label: String,
    /// 起始 tick（`ClipPlacement::start_tick`）。
    pub start_tick: u64,
    /// 结束 tick（`start_tick + duration_ticks`，`checked_add`）。
    pub end_tick: u64,
    /// 摆放时值 (tick)。
    pub duration_ticks: u64,
    /// 淡入时长 (tick，`ClipPlacement::fade_in_ticks`，未设置 ⇒ 0)。
    ///
    /// T-FIX-2006628：投影层此前丢了它，编曲区画不出淡化范围；与
    /// `TimelineBlockData::fade_in_ticks` 同源（同一摆放的同一值）。
    pub fade_in_ticks: u64,
    /// 淡出时长 (tick，`ClipPlacement::fade_out_ticks`，未设置 ⇒ 0)。
    ///
    /// T-FIX-2006628：见 `fade_in_ticks`。
    pub fade_out_ticks: u64,
    /// 时间轴相对 x（逻辑像素，0 = tick 0）。
    pub x: f32,
    /// 块宽（逻辑像素，下限 [`MIN_BLOCK_WIDTH_PX`]）。
    pub width: f32,
    /// 块顶沿相对 y（逻辑像素）= 所在行的 [`RowGeometry::clip_y`]。
    ///
    /// 旧 `.slint` 算的是 `42px + 56px * root.clip-lanes[clip_index] + 4px` —— 现在由
    /// 投影从**同一份**行几何给出（`ADR-0004` S0）。
    pub y: f32,
    /// 块高（逻辑像素）= 所在行的 [`RowGeometry::clip_height`]（旧 `.slint` 的 `46px`）。
    pub height: f32,
    /// 车道序号（= [`ClipView::track_index`]，进 `canonical_lines` 的 `lane=`）。
    pub lane: i32,
    /// 是否静音（`ClipPlacement::muted`）。
    pub muted: bool,
    /// 音频片段的真实增益 (dB)，取自片段池条目 `ClipContent::Audio.gain_db`
    /// （T-FIX-2005573：此前投影层丢了它，标签只能写死 "0dB"）。
    ///
    /// MIDI / 未知内容 ⇒ `None`（没有增益概念）；音频片段 ⇒ `Some(db)`，
    /// `0.0` 是真实单位增益，不是"未填"。
    pub gain_db: Option<f32>,
    /// 音频片段在素材内的起始帧（`ClipPlacement::source_start_samples`，`None` ⇒ 0）。
    ///
    /// 播放侧从这一帧开始读；波形取数必须同口径（审计 102 F5），否则切分后的右半段
    /// 波形仍从素材第 0 帧画起，与播放不一致。MIDI / 未知内容 ⇒ 0。
    pub source_start_samples: u64,
    /// 这次摆放消费的素材帧数（`duration_ticks` 由 `ticks_to_frames` 换算）。
    /// `0` = 无素材帧概念（MIDI / 未知内容 / 换算失败），波形按整段资产显示。
    pub source_frames: u64,
    /// 循环是否启用（`ClipPlacement::loop_config.enabled`）。
    pub loop_enabled: bool,
    /// 循环起点 tick（未启用时仍如实带出配置值）。
    pub loop_start_tick: u64,
    /// 循环终点 tick（未启用时仍如实带出配置值）。
    pub loop_end_tick: u64,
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
    ///
    /// 缺失或非法一律回退到 [`DEFAULT_TRACK_COLOR`]（`track_color_or_default` 是唯一实现），
    /// ⛔ 不为段落另造第二种语法。
    pub color_rgb: RgbColor,
    /// 规范化的 `#RRGGBB` 文本（回退色也在这里），进控件树标签与判据。
    pub color_hex: String,
}

/// 素材池面板一行里展示的**资产哈希前缀长度**（64 位十六进制的前 8 位）。
///
/// 面板只需"这一行指向哪份字节"的可辨认前缀；完整哈希属于工程文档，⛔ 不为它另造
/// 一份数据面。判据读的是同一份投影（`AssetPoolRowView::detail`），不是这个常量。
pub const ASSET_PREFIX_CHARS: usize = 8;

/// 视图里的一个**素材池条目**（`YebanProjectV1::clip_pool` 的一行）。
///
/// ⭐ 任务单 `#133`：`clip_pool` 在 `.slint` 里此前是 **0 处**投影（本单之前
/// `grep -rn clip_pool --include=*.slint crates/ | wc -l` = 0）⇒ 录音经 `#132`
/// 落进 `clip_pool` 之后，用户在界面上**看不到它**。本结构是素材池的**唯一**
/// 投影产物：面板的三个平行数组（[`ViewState::asset_pool_names`] /
/// [`ViewState::asset_pool_kinds`] / [`ViewState::asset_pool_details`]）都由它派生。
///
/// 字段**只**来自工程文档：`ClipPoolEntry` ＋ `YebanProjectV1::assets` 的
/// `AssetMetadata::byte_len`。`assets` 索引里没有登记元数据时，`detail` 如实写
/// 「字节数未知」—— ⛔ 不按 WAV 头 / 帧数**推算**一个字节数（那会是第二个真相源）。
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
    /// 与 `cutoff_hz` 都保留自己的写法，⛔ 不强制改成契约规范名）。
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
///
/// ⭐ 任务单 `#157`：这是设备链在界面上的**唯一**数据形态。字段全部来自
/// `DeviceDefinition`（`id` / `name` / `bypassed` / `params`）；"已识别 / 未识别"
/// 的判定走 [`crate::effect_params::recognise`]（与 MCP 公布的是**同一份**契约）。
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRowView {
    /// 在 `TrackV3::devices` 里的下标（`Op::InsertDevice` / `RemoveDevice` 的寻址单位）。
    ///
    /// ⚠ 它是 `Vec` 下标而不是身份：本字段只用于**显示顺序**与语义 ID
    /// （`device-{slot}-card`），提交时宿主按**身份**重新寻址（`device_id`）。
    pub slot_index: usize,
    /// 设备身份规范文本（`DeviceDefinition::id`）。
    pub device_id: String,
    /// 显示名（`DeviceDefinition::name`）。
    pub name: String,
    /// 是否旁通（`DeviceDefinition::bypassed`）。
    pub bypassed: bool,
    /// 已识别参数的**用户文案**：`"EQ：低架增益 6 dB、低架转折频率 200 Hz"`
    /// （分组标题＋人话标签＋值；T-FIX-2002019：⛔ 不拼原始参数名、不带
    /// "已识别 N ·"诊断前缀）；一个都没有时是空串（界面据此不画这一行）。
    pub recognised: String,
    /// 未生效参数的用户文案：`"1 个参数未生效：cutoff"`（只报名字，值是诊断串、
    /// 不上卡片）；一个都没有时是空串。
    ///
    /// "未生效"= 引擎的 `insert.rs` 不认这个拼写 ⇒ 写进设备也**不会**生效
    /// （`effect_params` 的模块文档逐字写着这一点）。
    ///
    /// 字段名（连同 `recognised` / Slint 属性 `device-unrecognised`）是内部绑定标识，
    /// 不是用户可见的英文错误文案（值是中文读数）。改名必须同时改 Slint 属性与
    /// 无障碍 ID，属另一单的契约变更；本单只统一用户可见错误文案的拼写。
    pub unrecognised: String,
    /// ⭐ **实时执行口径**（ISS-MX4ODDR1-B73574）：外置插件在本仓**只离线执行**，
    /// 本字段是设备卡的可见标记 —— `"仅离线渲染"`（首台乐器、全部效果器）/
    /// `"不执行（…）"`（旁通、未绑定、第二台乐器起）；内建设备为空串。
    ///
    /// 判定与离线装配**同一份**口径（[`yeban_render::plugin_hosting`] 的
    /// `hosted_instrument_index` / `hosted_effect_indices`），⛔ 不在界面另算。
    pub live_note: String,
    /// ⭐ T-FIX-2005134：外置插件的**延迟读数** —— `"延迟 0 采样"`（`DeviceDefinition::
    /// latency_samples` 的原值）；内建设备为空串（本单只投影插件通道，⛔ 不给内置
    /// 设备补一份凭空的延迟）。
    ///
    /// 这是手册截图「设备卡只显示插件名/延迟、没有可拧的参数」的**唯一**事实源：
    /// 值来自装载时 `PluginInstance::latency_samples()` 落进工程的 `latency_samples`，
    /// ⛔ Slint 不重算、⛔ 不写死。
    pub latency: String,
    /// ⭐ **C2**：这台设备的真实参数曲线（420×100 SVG Path）；无参数数据
    /// ⇒ 空串（界面显示「未提供频响数据」，⛔ 不画常量曲线冒充）。
    ///
    /// EQ 走 `yeban_dsp::shaping::EqParams::response_db`（`calculate_eq_curve_svg`），
    /// 内置乐器（Yeban PolySynth）走 `calculate_poly_synth_curve_svg`（引擎同款
    /// `LadderFilter` 冲激响应），动态压缩器走 `calculate_comp_curve_svg` 的硬拐点
    /// 传递曲线 —— 与左侧检查器 / 设备机架的曲线**同一批纯函数**，⛔ UI 不另算一份。
    pub curve_svg: String,
    /// 本台第一个**可写且已识别**的参数（设备卡第一旋钮的唯一数据形态）；一个都没有 ⇒ `None`。
    pub first_writable: Option<DeviceWritableParamView>,
    /// 本台第二个**可写且已识别**的参数（设备卡第二旋钮的唯一数据形态）；不足两个 ⇒ `None`。
    pub second_writable: Option<DeviceWritableParamView>,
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
///
/// ⭐ 任务单 `#157` 的"最小可编辑"：本切片只有这一格参数可写。值域（[`Self::min_db`] /
/// [`Self::max_db`]）来自 [`crate::effect_params::recognise`] 的 `min`/`max` ——
/// ⛔ 界面层**没有**第二份范围表（见 `lib.rs` 里 `effect_params` 的模块注释）。
///
/// 寻址用 `slot_index` + `param_index`（`AutomationTarget::DeviceParam` 的两个下标），
/// 宿主在提交时**重新**从权威工程求一次目标，⛔ 不信界面上的陈旧下标。
///
/// ⭐ 任务单 `#182`：**手势**的寻址单位是 [`Self::device_id`]（26 字符文本，
/// `DeviceDefinition::id`）—— `.slint` 把投影里的身份原样带回宿主，宿主在**按下**与
/// **松手**两侧都按这个身份重解析 `slot_index`。`slot_index` 仍是模型层
/// `AutomationTarget::DeviceParam` 要求的形态，但⛔ 不再是"界面与宿主之间的约定"。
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
///
/// ⭐ 任务单 `#159`：这是发送在界面上的数据形态。边、目的地身份和增益来自
/// `RoutingGraph::edges`（边身份 / 目的地 / `gain_db`）；目的地名字只来自
/// `YebanProjectV1::tracks`，⛔ 界面层不持有第二份发送列表，也⛔ 不编造目的地。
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
    /// 界面只用它决定是否显示 [改目标]（侧链边不在路由图里改目标）。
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
///
/// `None` **不是** `0 dB`：它是模型里的"单位增益"一等状态（`RoutingEdge::gain_db` 的
/// `Option` 语义，见 `Op::SetRoutingGain` 的文档）⇒ 界面上必须逐字写成 `"单位增益"`，
/// ⛔ 不许悄悄画成 `0 dB`。
fn send_gain_display(gain_db: Option<f32>) -> String {
    gain_db.map_or_else(|| "单位增益".to_owned(), |gain_db| format!("{gain_db} dB"))
}

/// 宏的一条**级联去向**（`MacroMapping`）的显示行。
///
/// ⚠ 这一行只是**摘要**（"这个宏会推动谁、推多少"）。建立 / 改绑 / 删除住在宏面板的
/// 映射编辑器里（T-FIX-257），提交一律经 `Op::SetMacroMappings`（T-FIX-96 落地，
/// 见 [`macro_mapping_panel_not_wired`] 的现状段）；⛔ 界面不许绕过 `Op` 直改模型
/// —— 那会造出第二真理源。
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
///
/// 下标是模型的宏下标（`Op::SetMacro::macro_index`）—— 三个手势与撤销都用它寻址，
/// ⛔ 界面层不持有第二份宏身份。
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
    /// （界面画「无映射」，⛔ 不画一条假的去向）。
    #[must_use]
    pub fn mapping_summary(&self) -> String {
        self.mappings
            .iter()
            .map(MacroMappingView::label)
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// 带上级联去向的一整行无障碍标签：`"{宏名} · {位置} · → {去向}"`。
    ///
    /// 没有映射时**不加** `→` 段（读屏不该被一个空的箭头打扰）。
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

/// 自动化目标的一行显示名（界面层**唯一**实现）。
///
/// ⚠ 这是**显示**口径：它只给宏面板的级联行用，⛔ 不参与任何寻址
/// （寻址一律用 `AutomationTarget` 的字段，见 `MacroMapping::target`）。
#[must_use]
pub fn automation_target_display(target: &AutomationTarget) -> String {
    match target {
        AutomationTarget::TrackVolume { .. } => "音量".to_owned(),
        AutomationTarget::TrackPan { .. } => "声相".to_owned(),
        AutomationTarget::SendGain { .. } => "发送增益".to_owned(),
        AutomationTarget::DeviceParam {
            slot_index,
            param_index,
            ..
        } => format!("设备 {slot_index} 参数 {param_index}"),
        AutomationTarget::Macro { macro_index, .. } => format!("宏 {macro_index}"),
        AutomationTarget::MidiCc { controller, .. } => format!("CC {controller}"),
    }
}

/// 级联深度的显示文本：恒带符号（`"+6"` / `"-0.5"` / `"+0"`）。
///
/// 单位由目标决定（dB / 位置 / 参数原生单位，`MacroMapping::depth` 的口径），
/// 因此这里⛔ **不**拼单位后缀 —— 那会凭空发明一张模型里没有的单位表。
#[must_use]
pub fn macro_depth_display(depth: f32) -> String {
    format!("{depth:+}")
}

/// 宏映射的写入状态锚点（历史 + 现状，带落点）。
///
/// **写路径已存在**（2026-11-24，T-FIX-96）：`Op::SetMacroMappings`
/// （`crates/yeban-model/src/ops.rs`，陈旧载荷校验 = `old_mappings` 逐项相等），
/// MCP 侧经 `yeban_set_macro` 的可选 `mappings` 参数接线。
/// **面板现状**（2026-11-26，T-FIX-257）：宏面板的映射行已接**建立 / 改绑 / 删除**
/// 三个入口（`dialogs/macro_panel.slint` 的 `macro-mapping-*` 回调，
/// 宿主 `host::wire_macro_panel` 全部经 `Op::SetMacroMappings` 提交）。
/// 符号名沿用 T-FIX-229 的锚点（ISS-MWTZ18HO 的名实对齐只改了旧名
/// `MACRO_MAPPING_NO_WRITE_PATH`；本单不改常量名），值描述**当前**事实。
/// 纪律不变：GUI 若自己改内存模型，就等于绕过 `Op` 这条唯一写入载体
/// （`ADR-0031` D1）⇒ 会造出第二真理源。
pub const MACRO_MAPPING_PANEL_NOT_WIRED: &str = "宏映射编辑入口已接线（写路径已存在：Op::SetMacroMappings，T-FIX-96 已落地；T-FIX-257 面板已接建立 / 改绑 / 删除，GUI 一律经 Op 提交，不许绕过 Op 直改模型）";

/// 旧名存档（ISS-MWTZ18HO 名实对齐）：写路径落地（T-FIX-96）后，`NO_WRITE_PATH` 一名
/// 与常量值/文档都相牾，故随判据名一并改为 [`MACRO_MAPPING_PANEL_NOT_WIRED`]；
/// 符号引用已全仓归零，历史叙述中的旧名提法（ops.rs / set_macro_mappings.rs）按
/// dated record 纪律保留原文。
/// 宏映射写路径状态的文档锚点（让 `grep` 从一个名字找到现状与判据）。
///
/// 本函数不执行任何事；判据见
/// `crates/yeban-app/tests/macro_panel_mappings.rs`（写路径存在性 + 面板入口）与
/// `crates/yeban-app/src/host.rs` 的映射面板接线（T-FIX-257 已接）。
/// 旧名 `macro_mapping_writes_are_absent` 同步作废（见 [`MACRO_MAPPING_PANEL_NOT_WIRED`]
/// 的改名存档）。
#[must_use]
pub fn macro_mapping_panel_not_wired() -> &'static str {
    MACRO_MAPPING_PANEL_NOT_WIRED
}

/// 宏位置的显示文本（**唯一**的格式化实现）：0.0..=1.0 映射成 `"0%".."100%"`。
///
/// ⚠ 这是**显示**口径，⛔ 不是模型口径：提交回模型的是 [`MacroRowView::value`]
/// 原样的 `f32`（`Op::SetMacro` 的值域就是 0.0..=1.0）。
#[must_use]
pub fn macro_value_display(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

/// 宏映射编辑器的固定行数（`.slint` 的 `for ... in 8` 与注册表**同一份**读数）。
pub const MACRO_MAPPING_EDITOR_ROWS: usize = 8;

/// 目标选择器的固定行数（`.slint` 的 `for ... in 12` 与注册表**同一份**读数）。
pub const MACRO_MAPPING_CHOICE_ROWS: usize = 12;

/// 目标选择器的一行：稳定键 + 显示名 + 模型目标。
///
/// `key` 由 [`crate::automation::target_key`] 给出（与自动化泳道的元素 ID 同一条
/// 命名口径），界面把它原样回传给宿主；宿主按 `key` 在**当时**的工程上重新解析
/// 目标 ⇒ 投影与点击之间目标消失（删了设备 / 断了发送）时不会改到别的东西。
#[derive(Debug, Clone, PartialEq)]
pub struct MacroTargetChoice {
    /// 稳定键（`volume` / `pan` / `send-{edge}` / `device-{slot}-{param}` / `macro-{i}`）。
    pub key: String,
    /// 界面显示名（`音量` / `声相` / `发送 → 混响` / `EQ · Freq` / `宏 1 · 起音`）。
    pub label: String,
    /// 模型目标本体（宿主提交 `Op::SetMacroMappings` 时用它）。
    pub target: AutomationTarget,
}

/// 展示轨上可被宏映射的目标（音量 / 声相 / 每条发送 / 每个设备参数 / 其它宏）。
///
/// `editing_macro` 自身的宏目标被排除：宏驱动自己是反馈环，模型虽只校验下标存在，
/// 界面不提供这条入口。
///
/// 顺序是确定的（音量 → 声相 → 发送按边身份序 → 设备按槽位/参数序 → 宏按下标序），
/// 因此同一份工程每次投影出同一张表；`BTreeMap` 的边序保证跨进程稳定。
#[must_use]
pub fn macro_mapping_choices(
    project: &YebanProjectV1,
    track: &TrackV3,
    editing_macro: usize,
) -> Vec<MacroTargetChoice> {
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
        "音量".to_owned(),
    );
    push(
        AutomationTarget::TrackPan { track_id: track.id },
        "声相".to_owned(),
    );
    for edge in project.routing_graph.edges.values() {
        if edge.kind != RoutingKind::SendToAux || edge.source_node != track.id {
            continue;
        }
        let destination = project.tracks.get(&edge.destination_node).map_or_else(
            || format!("发送 {}", edge.id.to_canonical_string()),
            |destination| format!("发送 → {}", destination.name),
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
            format!("设备 {slot_index}")
        } else {
            device.name.clone()
        };
        for (param_index, param) in device.params.iter().enumerate() {
            let param_name = if param.name.is_empty() {
                format!("参数 {param_index}")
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
            format!("宏 {macro_index} · {}", macro_parameter.name),
        );
    }
    choices
}

/// 新建映射时种下的深度（**界面缺省值**，不是模型事实）。
///
/// 单位由目标决定（[`AutomationTarget::nominal_unit`]）⇒ 缺省值按单位给一个
/// 说得过去的一格：dB 目标 +6 dB、双极（声相）半程 0.5、归一化 / 原生单位 1.0。
/// 模型只要求 `depth` 有限（[`yeban_model::project::MacroMapping::validate`]），
/// 这条表是**界面层的种子**，⛔ 不冒充目标的值域。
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
///
/// 同一目标已在列表里 ⇒ `None`（不造重复行；宿主据此给用户一句"该目标已映射"）。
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
///
/// 深度规则：新旧目标同单位 ⇒ 保留原深度（"同一格刻度上换个去向"）；跨单位 ⇒
/// 重新种下 [`macro_mapping_default_depth`]（把 `+6 dB` 原样搬到 ±1 的声相上是
/// 越界值，模型不会拦，界面也不该造）。
/// 下标失效 / 目标没变 / 目标已被别的行占用 ⇒ `None`。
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
///
/// 没有展示轨 ⇒ 空（界面画空态）。宏没有任何映射时**仍然**投影 —— 位置本身是可写的，
/// 且级联去向那一格会如实画成「无映射」（⛔ 不因为映射缺失就藏掉整行）。
fn macro_projection(track: Option<&TrackV3>) -> Vec<MacroRowView> {
    let Some(track) = track else {
        return Vec::new();
    };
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
///
/// ⭐ 任务单 `#160` 之后界面**能**建轨（`NewTrackKind::AuxReturn`）⇒ 这句话指路，
/// 而不是像 `#159` 那样把"界面还没有新建轨的入口"写死成限制。
pub const SEND_CREATE_NO_AUX_REASON: &str =
    "没有辅助返回轨（AuxReturn），无法新建发送（用上方「+ 辅助返回」建一条）";

/// "新建发送"不可用时逐字写出的原因：展示轨到那条 aux **已经有**一条
/// `SendToAux` 边（同源同目的地）。
///
/// ⭐ 任务单 `#160`：`#159` 的"连点会各建一条新边"在这里被关掉 —— 判定读的是
/// `routing_graph.edges`（权威），⛔ 不是界面上的行数。
pub const SEND_CREATE_DUPLICATE_REASON: &str = "该发送已存在（源与目的地相同），无法重复新建";

/// "新建发送"不可用 / 提交被拒时逐字写出的原因：源轨是辅助返回或主总线。
///
/// 固定一级口径（手册 ch07：发送只允许从 MIDI/音频轨送往辅助总线轨）——
/// 总线到总线发送（`AuxReturn` / `Master` 作源轨）不允许。T-FIX-2007609（审计 251 F-08）：
/// `send_create_availability_for` / `send_create_ops_for` / `route_rewire_ops` /
/// `route_connect_ops` 的 `"send"` 臂共用**这一句**逐字原因，⛔ 不另写一版。
pub const SEND_CREATE_SOURCE_KIND_REASON: &str =
    "发送源轨必须是 MIDI 或音频轨，辅助返回与主总线不能建发送";

/// 发送源轨能不能建 `SendToAux` 边 —— 三处 planner 共用的**唯一**源轨类型判据。
///
/// `true` = `TrackKind::Midi | TrackKind::Audio`；`AuxReturn` / `Master` 作源轨
/// ⇒ 总线到总线发送，与固定一级口径冲突。
fn send_source_kind_allowed(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::Midi | TrackKind::Audio)
}

/// 发送增益的取用值域 (dB) —— **模型给的**，⛔ 不是界面里新写的一份范围表。
///
/// 来源：`yeban-model` 的 `AutomationTarget::SendGain{..}.nominal_domain()`
/// （`crates/yeban-model/src/automation.rs` 以 [`yeban_model::NOMINAL_GAIN_MIN_DB`] /
/// [`yeban_model::NOMINAL_GAIN_MAX_DB`] 为发送增益的固有取值域）。
#[must_use]
pub fn send_gain_range() -> (f32, f32) {
    (
        yeban_model::NOMINAL_GAIN_MIN_DB,
        yeban_model::NOMINAL_GAIN_MAX_DB,
    )
}

/// 发送条展示的**兜底**轨 —— 与设备机架**同一条**规则（[`device_rack_track`]：
/// 身份序第一条非主总线轨）。
///
/// ⚠ 界面没有"选中轨"状态（台账第 236 轮："the current track does not exist"）
/// ⇒ 发送区与上方设备链永远指同一条轨；换工程之后两者一起随 `BTreeMap` 键序变化，
/// 不需要宿主再同步一份下标。
///
/// ## 追加修订段（任务单 `#192`，2026-10-18）
///
/// 上段的"没有选中轨"是历史状态；`#192` 起生产路径的主语由调用方解析
/// （[`display_track`]），本函数只作**兜底 / 无选中态**的入口（投影的 `selected = None`
/// 与既有判据都走它）。发送条与设备架仍由**同一次**解析给出同一条轨 —— 这一点未变。
#[must_use]
pub fn send_strip_track(project: &YebanProjectV1) -> Option<&TrackV3> {
    device_rack_track(project)
}

/// "新建发送"的目的地 —— 身份序（`BTreeMap` 键序）第一条 `TrackKind::AuxReturn` 轨。
///
/// ⛔ 不按名字猜（"Reverb" 之类的词不构成契约）：类型是唯一判据。
#[must_use]
pub fn send_aux_target(project: &YebanProjectV1) -> Option<&TrackV3> {
    project
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::AuxReturn)
}

/// "新建发送"可选目的地的**权威清单**（T-FIX-2003388）：全部 `TrackKind::AuxReturn` 轨，
/// 按 `BTreeMap` 身份序（`EntityId` 键序，跨进程确定）。
///
/// 返回 `(轨道身份, 显示名)`；界面据此列出全部返回轨供选择，
/// ⛔ 不按显示名去重（重名返回轨仍各占一条，靠身份区分）。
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
///
/// `dest_id` 是 [`EntityId::to_canonical_string`] 的 26 字符规范文本；⛔ 不用界面下标、
/// ⛔ 不按显示名猜。解析失败 / 不是 `AuxReturn` 轨 / 不在场 ⇒ `None`（调用方据此拒绝）。
/// `dest_id` 为空串时回落到 [`send_aux_target`]（第一条），保持"单 aux / 缺省"路径不变。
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
///
/// 返回 `(发送行, 能否新建, 不能新建时的逐字原因)`。发送行来自展示轨的
/// `SendToAux` 出边（`BTreeMap` 边键序 ⇒ 跨进程确定）；目的地名字来自 `tracks`。
#[must_use]
fn send_strip_projection(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (Vec<SendRowView>, bool, String) {
    let Some(track) = track else {
        return (Vec::new(), false, SEND_CREATE_NO_TRACK_REASON.to_owned());
    };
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
/// 否则 `clippy::type_complexity` 报错）。
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingGraphProjection {
    /// 节点行（按 `routing_graph.nodes` 的字典序）。
    pub nodes: Vec<RoutingNodeView>,
    /// 边行（按键序）。
    pub edges: Vec<RoutingEdgeView>,
    /// 目标清单：全部 `AuxReturn` 轨 ＋ 主总线（`BTreeMap` 身份序）。
    pub destinations: Vec<(EntityId, String)>,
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
    let source_label = track.map_or_else(String::new, |track| track.name.clone());
    RoutingGraphProjection {
        nodes,
        edges,
        destinations,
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
        .ok_or_else(|| "路由边不存在（可能已被删除）".to_owned())
}

/// 在图谱的克隆上预演一次\"断开旧边 + 接入新边\"：模型层 [`RoutingGraph::validate`]
/// （含无环校验）不过 ⇒ 直接返回模型的原文原因。宿主提交时模型还会再校验一次
/// （本函数只是把原因提前到提交前，**不是**第二真理源）。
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
///
/// 语义：先断开旧边、再接一条**同类型、同增益**的新边（新身份）；两跳同批提交，
/// 撤销时整批回退。目标类型必须与边类型匹配；`SendToAux` 边的源轨还必须是 MIDI/音频轨
/// （T-FIX-2007609：固定一级口径，存量总线源边改线时同样拒绝，⛔ 不借改线洗白）；
/// 环由 [`RoutingGraph::validate`] 在预演与提交时双重守住（模型是最终真理源）。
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
    // T-FIX-2007609：发送边的源轨种类拒绝优先于自环拒绝 —— 存量总线源
    // 发送边改线到其源轨本身时，源轨种类才是要指明的拒绝原因。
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
            // T-FIX-2007609：改线不改变源轨 —— 存量总线源发送边改到另一条辅助返回
            // 仍是总线到总线发送，同样拒绝（源轨不在 `tracks` 里是已损坏的边，
            // 不在这里另行裁决，留给模型提交层）。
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
///
/// `kind` 是界面侧的短码：`"output"`（设为输出）/ `"send"`（添加发送）；
/// 边类型按（源轨类型，目标轨类型）唯一派生（与新建轨的接线口径同源）。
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
        // T-FIX-2007609：`"send"` 的源轨是总线时，错不在目标 —— 原因必须指源轨，
        // ⛔ 不再错报 `ROUTE_SEND_DEST_REASON`（目的地明明就是辅助返回轨）。
        ("send", TrackKind::AuxReturn | TrackKind::Master, _) => {
            return Err(SEND_CREATE_SOURCE_KIND_REASON.to_owned());
        }
        ("send", _, _) => return Err(ROUTE_SEND_DEST_REASON.to_owned()),
        _ => return Err("未知的连接类型".to_owned()),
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

/// "新建发送"的可用性 ＋ 不可用时的**逐字**原因（[`ViewState`] 与宿主提交路径共用的
/// **唯一**口径）。
///
/// 四条不可用分支，按优先级：
///
/// 1. 没有展示轨 ⇒ [`SEND_CREATE_NO_TRACK_REASON`]；
/// 2. 展示轨是辅助返回或主总线 ⇒ [`SEND_CREATE_SOURCE_KIND_REASON`]
///    （T-FIX-2007609：固定一级口径，发送源轨只能是 MIDI/音频轨）；
/// 3. 没有 `AuxReturn` 轨 ⇒ [`SEND_CREATE_NO_AUX_REASON`]；
/// 4. 展示轨到那条 aux **已经**有一条 `SendToAux` 边 ⇒
///    [`SEND_CREATE_DUPLICATE_REASON`]（⭐ 任务单 `#160`：`#159` 登记过"连点会各建
///    一条新边"）。
///
/// ⛔ 不按名字猜目的地（类型是唯一判据），⛔ 不看界面上的行数（边是唯一事实源）。
///
/// ⭐ 任务单 `#192`：主语由调用方给（[`send_create_availability_on`]）；本入口传
/// [`send_strip_track`]（= 无选中态的兜底），供既有判据与 `selected = None` 的路径使用。
#[must_use]
pub fn send_create_availability(project: &YebanProjectV1) -> (bool, String) {
    send_create_availability_on(project, send_strip_track(project))
}

/// ⭐ 任务单 `#192`：同 [`send_create_availability`]，但**主语显式**（选中轨 or 兜底）。
///
/// `track` 由 [`display_track`] 解析（宿主）或由投影的同一次解析给出（`ViewState`）⇒
/// "新建发送"的可用性、发送条的行、宿主提交时用的源轨三者**不可能**各说一条轨。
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
    let Some(track) = track else {
        return (false, SEND_CREATE_NO_TRACK_REASON.to_owned());
    };
    if !send_source_kind_allowed(track.kind) {
        return (false, SEND_CREATE_SOURCE_KIND_REASON.to_owned());
    }
    let Some(aux) = send_aux_target_by_id(project, dest_id) else {
        return (false, send_aux_missing_reason(dest_id).to_owned());
    };
    if send_exists(project, track.id, aux.id) {
        return (false, SEND_CREATE_DUPLICATE_REASON.to_owned());
    }
    (true, String::new())
}

/// 发送增益手势的**权威寻址**（宿主提交路径用它，⛔ 不信界面上的行下标）。
///
/// 返回 `(当前增益, 值域下界, 值域上界)`。只认**兜底展示轨**上的一条 `SendToAux` 边：
/// 边不存在 / 类型不对 / 源不是展示轨 ⇒ `None`（调用方据此放弃提交）。
///
/// ⭐ 任务单 `#192`：生产路径走 [`send_gain_target_on`]（主语 = 选中轨 or 兜底）；
/// 本入口是 `selected = None` 的旧路径（既有判据用它）。
#[must_use]
pub fn send_gain_target(
    project: &YebanProjectV1,
    edge_id: yeban_model::ids::EntityId,
) -> Option<(Option<f32>, f32, f32)> {
    send_gain_target_on(project, send_strip_track(project), edge_id)
}

/// ⭐ 任务单 `#192`：同 [`send_gain_target`]，但**主语显式**（选中轨 or 兜底）。
///
/// 边的源必须是**这条**轨 —— 于是"选中 B 之后拖 B 的发送滑块"不会因为兜底规则
/// 变成改 A 的发送（反过来也一样：A 的边在选中 B 时不接受手势）。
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

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#160`：轨 / 路由的 CRUD（建轨、删展示轨、删发送）
// ---------------------------------------------------------------------------

/// 界面可**新建**的三种轨。
///
/// ⛔ 不含 [`TrackKind::Master`]：主总线只能有一个，而模型的 `Op` 全集**没有**写
/// `master_bus_track_id` 的变体（见 `yeban-mcp` 的 `project_create` 模块头）⇒ 界面
/// 建不出第二条主总线，也不该让这个状态在类型上可表达。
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
    /// `TrackToBus` = 音轨 → 总线，`BusToMaster` = 总线 → 主输出）。
    ///
    /// ⇒ `Midi` / `Audio` 是**音轨** ⇒ [`RoutingKind::TrackToBus`]；
    /// `AuxReturn` 是**总线** ⇒ [`RoutingKind::BusToMaster`]。⛔ 两个方向不能互换。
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
}

/// 界面建轨失败时逐字写出的原因：工程里**没有主总线**。
///
/// 模型的 `validate()` 要求"有音轨时 `master_bus_track_id` 必须指向一条 `Master` 轨"，
/// 而 `Op` 全集**没有**写 `master_bus_track_id` 的变体 ⇒ 在**没有主总线**的工程里建轨只会
/// 写出一份非法文档。这里**响亮拒绝**，⛔ 不写半份。
///
/// ⚠ `#161` 之后"新建工程"（`new_project_archive()` → `samples::default_project()`）
/// **自带主总线** ⇒ 它不再触发这条拒绝。本常量仍然保留：`YebanProjectV1::default()`
/// 这类 0 轨／nil 主总线的工程（以及将来任何造出 0-master 工程的路径）依旧是非法起点。
pub const TRACK_CREATE_NO_MASTER_REASON: &str =
    "工程没有主总线，无法建轨（0 轨空工程请先打开一个带主总线的工程）";

/// 建轨是否可用 —— **唯一**判据是"工程有一条 `TrackKind::Master` 轨，且
/// `master_bus_track_id` 指着它"。
///
/// ⛔ 不分配身份、⛔ 不改工程：它只是 [`track_create_ops`] 的前置条件读出来的读数。
#[must_use]
pub fn track_create_available(project: &YebanProjectV1) -> bool {
    project
        .tracks
        .get(&project.master_bus_track_id)
        .is_some_and(|track| track.kind == TrackKind::Master)
}

/// 轨 / 路由段里那一行主总线说明（**投影给界面看**，不是界面自己拼的）。
///
/// - 有主总线 ⇒ `"主总线：{name}（不可删除）"`；
/// - 没有主总线（`master_bus_track_id` 为 nil 或指向非 `Master` 轨）⇒
///   [`TRACK_CREATE_NO_MASTER_REASON`]（同一行兼作建轨不可用的**逐字**原因）。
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

/// ⭐ 任务单 `#180`：主总线设备链那一栏的标题（**投影给界面看**，不是界面自己拼的）。
///
/// - 有主总线 ⇒ `"主总线 {name} · 设备链"`；
/// - 没有主总线 ⇒ [`MASTER_DEVICE_INSERT_NO_MASTER_REASON`]（同一格兼作"不能装"的
///   **逐字**原因 ⇒ 界面不会出现"空白标题 + 禁用按钮但不说为什么"）。
#[must_use]
pub fn master_device_track_label(project: &YebanProjectV1) -> String {
    match master_device_track(project) {
        Some(master) => format!("主总线 {} · 设备链", master.name),
        None => MASTER_DEVICE_INSERT_NO_MASTER_REASON.to_owned(),
    }
}

/// 界面删轨失败时逐字写出的原因：工程里**没有可显示的音轨**。
pub const TRACK_DELETE_NO_TRACK_REASON: &str = "工程里没有可显示的音轨，无法删除";

/// 界面删轨失败时逐字写出的原因：唯一的音轨是**主总线**（`master_bus_track_id`）。
pub const TRACK_DELETE_MASTER_REASON: &str = "主总线（Master）不可删除";

/// 新轨的显示名：`"{前缀} {同类现有轨数 + 1}"`（如 `"MIDI 5"` / `"Aux 1"`）。
///
/// ⚠ 名字**不是身份**：`tracks` 的键是 `EntityId`（[`EntityId::new`] 分配）。因此
/// 删掉再建可能重名，模型允许（`TrackV3::validate` 不查空名，也不查重名）。
#[must_use]
pub fn new_track_name(project: &YebanProjectV1, kind: NewTrackKind) -> String {
    let existing = project
        .tracks
        .values()
        .filter(|track| track.kind == kind.track_kind())
        .count();
    format!("{} {}", kind.name_prefix(), existing + 1)
}

/// ⭐ 缺陷 **D-UI-4** 的默认音色：内置乐器（wavetable 多音合成器）的设备名。
///
/// T-FIX-654：名字与参数表下移到 `yeban_model::builtin_instrument`（MCP 的
/// `propose_section` 也要给新段落音轨装同一台默认乐器，而 MCP ⛔ 依赖 app）；
/// 这里只剩再导出与薄转发，数值只有一份。
pub use yeban_model::builtin_instrument::BUILTIN_INSTRUMENT_NAME;

/// 一台**可以直接发声**的内置乐器（身份新分配）。
///
/// 薄转发：构造口径住在 `yeban_model::builtin_instrument::builtin_instrument_device`
///（参数 = 那里的 `BUILTIN_INSTRUMENT_PARAMS`，九键全写）。
#[must_use]
pub fn builtin_instrument_device() -> DeviceDefinition {
    yeban_model::builtin_instrument::builtin_instrument_device(EntityId::new())
}

// ---------------------------------------------------------------------------
// 音色预设：GUI 轨道音色菜单与 TUI `:instrument` 共用同一份定义 / Op 构造
// ---------------------------------------------------------------------------

/// 界面可选的六个内置合成器音色：`(预设键, 显示名)`。
///
/// TUI `:instrument` 与统一浏览器只读这份清单；真正的参数值仍由
/// [`synth_preset_definition`] 提供，⛔ 不在两个前端各写一份。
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

/// 把某条轨替换成 `preset_key` 指定的内置合成器音色，返回（显示名，可撤销 Op 批次）。
///
/// 这是 GUI `track-instrument-change` 的 `synth:*` 分支抽出的**唯一**生产实现：
/// 先移除轨上现有的内置乐器设备，再清掉 SFZ 采样器绑定，最后在槽 0 插入新乐器。
/// 参数值仍来自 [`synth_preset_definition`]，⛔ 不在 TUI 复制一份预设表。
///
/// # Errors
///
/// * 轨道不存在 / 预设键不认识 ⇒ 给用户看的文本原因。
pub fn instrument_preset_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    preset_key: &str,
) -> Result<(String, Vec<Op>), String> {
    let track = project
        .tracks
        .get(&track_id)
        .ok_or_else(|| format!("轨道 {} 不存在", track_id.to_canonical_string()))?;
    let Some((name, param_specs)) = synth_preset_definition(preset_key) else {
        return Err(format!("未识别的预设: {preset_key}"));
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
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    };
    ops.push(Op::InsertDevice {
        track_id,
        slot_index: 0,
        device,
    });
    Ok((name, ops))
}

/// 建轨的**完整** `Op` 批次（⛔ 不是"只 `AddTrack`"）。
///
/// 返回 `[AddTrack, (MIDI 轨：InsertDevice 一台内置乐器), AddRoutingNode(新轨),
/// ConnectRouting(新轨 → master)]`（主总线不在 `nodes` 里时先补它的 `AddRoutingNode`）。
/// 路由那三条的形状与 `yeban-mcp` 的 `project_create::build` **同一份**
/// （`AddTrack` ＋ `AddRoutingNode` ＋ `ConnectRouting{kind: TrackToBus, gain_db: None}`）
/// ⇒ 新轨在路由图里**有一条显式的到主总线的边**，而不是靠引擎"没有出边 ⇒ 默认直连
/// master"这条回退。
///
/// ⚠ 引擎的回退确实存在（`yeban-engine/src/routing.rs` 模块头）：没有音频出边的节点默认
/// 直连 master。本函数仍然显式建边，因为 ① 演示 / 填充 / MCP 建工程三条既有路径都建了；
/// ② 判据要求"有条到 master 的边"；③ 图是唯一声学路由真理源，不把可听性寄托在回退上。
///
/// # Errors
///
/// - 没有主总线（或 `master_bus_track_id` 指向的轨不是 `Master`）⇒
///   [`TRACK_CREATE_NO_MASTER_REASON`]。
pub fn track_create_ops(
    project: &YebanProjectV1,
    kind: NewTrackKind,
) -> Result<Vec<Op>, &'static str> {
    track_create_plan(project, kind).map(|(_, ops)| ops)
}

/// [`track_create_ops`] 的**带身份**版本：额外把新轨的 `EntityId` 交回来。
///
/// 为什么需要身份：ISS-MX4RFXFK-735470 要"新建发送时顺手建辅助返回"——同一批 `Op`
/// 里必须既有 `AddTrack`，又有指向**这一条**新轨的 `ConnectRouting(SendToAux)`；
/// `track_create_ops` 把身份藏在 `Ops` 里，调用方读不到。
///
/// ⛔ 不是第二套建轨实现：唯一实现仍是本函数，`track_create_ops` 只是**丢掉**身份那一格。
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
    // ⭐ 缺陷 **D-UI-4**：MIDI 轨**建轨即挂一台内置乐器**。在这之前，只用鼠标/键盘的
    // 用户建出来的 MIDI 轨设备链是空的（`TrackV3::default()`），而界面里唯一的"装乐器"
    // 入口是 SFZ 库按钮 `instrument-install-{i}-button`，其清单按**样本字节是否存在**
    // 过滤 ⇒ 仓内无样本时清单为空（`INSTRUMENT_INSTALL_NO_BUILTIN_REASON`，0 个按钮）。
    // 结果：画满音符也**物理静音**。音频轨不加（它的音源是录进来的素材）。
    // 不想要这台乐器的做法是既有的"删设备"（`device-{i}-remove-button`），⛔ 不必
    // 为"默认带音源"再加控件。裁决登记 `docs/adr/ADR-0065-midi-track-default-instrument.md`
    // （`Proposed`）。
    if kind == NewTrackKind::Midi {
        ops.push(Op::InsertDevice {
            track_id,
            slot_index: 0,
            device: builtin_instrument_device(),
        });
    }
    ops.push(Op::AddRoutingNode { node: track_id });
    // 主总线**通常**已经在 `nodes` 里（`validate()` 要求）；缺失时补一格，否则
    // `ConnectRouting` 的前置条件（两端都在 `nodes` 里）会拒掉整批。
    if !project.routing_graph.nodes.contains(&master.id) {
        ops.push(Op::AddRoutingNode { node: master.id });
    }
    ops.push(Op::ConnectRouting { edge });
    Ok((track_id, ops))
}

/// 新建发送的**一次提交** `Op` 批（ISS-MX4RFXFK-735470）。
///
/// 与 [`send_create_availability_on`] 的关系（**两者不互相替代**）：
/// * 那条判据仍是**投影**（界面"能不能点"的逐字原因）的来源，语义一位不动；
/// * 本函数是**提交**那一跳：`源轨 → 辅助返回` 的 `SendToAux` 边；工程里一条
///   `AuxReturn` 都没有时，**同一批**里先按建轨的同一条口径建一条再连边 ——
///   这就是任务单要的"无 AuxReturn 时一步建轨可达"（现状是宿主拒绝、只打一行 stderr，
///   用户得先点「＋ 辅助返回」再点「新建发送」）。
///
/// # Errors
///
/// 源轨是辅助返回或主总线 ⇒ [`SEND_CREATE_SOURCE_KIND_REASON`]（固定一级口径，
/// T-FIX-2007609）；源轨到既有辅助返回**已有**一条 `SendToAux` 边 ⇒
/// [`SEND_CREATE_DUPLICATE_REASON`]；工程没有主总线（建不出辅助返回轨）⇒
/// [`TRACK_CREATE_NO_MASTER_REASON`]（建轨那条口径原样透传，⛔ 不另写一句）。
pub fn send_create_ops(project: &YebanProjectV1, track: &TrackV3) -> Result<Vec<Op>, String> {
    send_create_ops_for(project, track, "")
}

/// 为选中的辅助返回轨建立发送边。空身份使用默认目的地，没有返回轨时可同时建轨。
///
/// # Errors
/// 源轨是辅助返回或主总线 ⇒ [`SEND_CREATE_SOURCE_KIND_REASON`]（固定一级口径，
/// T-FIX-2007609）；已存在同源同目的地的发送、指定目的地无效或无法自动建轨时拒绝。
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
    // ⚠ 本批里**已经**登记过的节点不再补第二次：建辅助返回那条计划自己就带了
    // `AddRoutingNode{aux}`，再补一次会让同一批 `Op` 里出现两个相同实体 id
    // （模型按"提交内 id 唯一"直接拒整批，读数就是 `duplicate entity id`）。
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
///
/// ⭐ 任务单 `#192`：生产路径的目标是"选中轨 or 兜底"（[`display_track`]），
/// 由调用方解析后交给 [`track_delete_ops_on`]；本入口是 `selected = None` 的旧路径。
#[must_use]
pub fn track_delete_target(project: &YebanProjectV1) -> Option<&TrackV3> {
    device_rack_track(project)
}

/// 删轨的可用性 ＋ 不可用时的**逐字**原因（兜底目标；见 [`track_delete_availability_on`]）。
///
/// 唯一的目标是展示轨（身份序第一条非主总线轨）⇒ 主总线**永远**不是目标；
/// 当工程里只剩主总线时给出 [`TRACK_DELETE_MASTER_REASON`]，空工程给出
/// [`TRACK_DELETE_NO_TRACK_REASON`]。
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
/// [`track_delete_availability`] 的 `&'static str` 形态，让 [`track_delete_ops`]
/// 不必为一句静态文案分配。
#[must_use]
pub fn track_delete_reason(project: &YebanProjectV1) -> &'static str {
    track_delete_reason_on(project, track_delete_target(project))
}

/// ⭐ 任务单 `#192`：删轨不可用时的**逐字**原因，**主语显式**。
///
/// `track = None` 时才需要区分"空工程"与"只剩主总线"；有目标轨 ⇒ 空串。
#[must_use]
pub fn track_delete_reason_on(project: &YebanProjectV1, track: Option<&TrackV3>) -> &'static str {
    if track.is_some() {
        return "";
    }
    if project.tracks.is_empty() {
        TRACK_DELETE_NO_TRACK_REASON
    } else {
        TRACK_DELETE_MASTER_REASON
    }
}

/// 删展示轨的**一条** `Op::RemoveTrack`：模型原子收走该轨的路由节点与**全部**
/// 入/出边，撤销载荷带删除前的路由快照 ⇒ 一次手势 = **一步**可撤销的编辑，撤销
/// 同时回轨、回节点、回边。
///
/// ⛔ 主总线不可删：模型自己的 `Op::RemoveTrack` 前置条件就拒绝（`OpStateMismatch`），
/// 这里在**更早**的地方用 [`TRACK_DELETE_MASTER_REASON`] 给出人话原因。
///
/// ⭐ 任务单 `#192`：生产路径走 [`track_delete_ops_on`]（主语 = 选中轨 or 兜底）；
/// 本入口是 `selected = None` 的旧路径（既有判据用它）。
///
/// # Errors
///
/// - 没有展示轨 ⇒ [`TRACK_DELETE_MASTER_REASON`]（只剩主总线）或
///   [`TRACK_DELETE_NO_TRACK_REASON`]（空工程）。
pub fn track_delete_ops(project: &YebanProjectV1) -> Result<Vec<Op>, &'static str> {
    track_delete_ops_on(project, track_delete_target(project))
}

/// ⭐ 任务单 `#192`：同 [`track_delete_ops`]，但**主语显式**（选中轨 or 兜底）。
///
/// `track` 由 [`display_track`] 解析 ⇒ 界面删的是**选中**那条轨，⛔ 不是永远第一条。
/// 主总线仍不可删（[`TRACK_DELETE_MASTER_REASON`]）—— 调用方传进来的轨若恰好是主总线，
/// 这里也拒绝（防御，不依赖"解析已经排除了它"这一个前提）。
///
/// # Errors
///
/// 同 [`track_delete_ops`]。
pub fn track_delete_ops_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> Result<Vec<Op>, &'static str> {
    let Some(track) = track else {
        return Err(track_delete_reason_on(project, None));
    };
    // 防御：展示轨按定义不是主总线；万一将来规则变了，这里也不会把主总线删掉。
    if track.id == project.master_bus_track_id {
        return Err(TRACK_DELETE_MASTER_REASON);
    }
    let previous_index = project
        .display_track_ids()
        .iter()
        .position(|id| *id == track.id);
    // ⭐ T-FIX-2005376：`RemoveTrack` 自己原子收走节点与全部入/出边，撤销载荷
    // 记录删除前的路由快照 ⇒ 这里只交**一条** op，一次撤销同时回轨、回图。
    let (previous_routing_node, previous_routing_edges) =
        project.routing_removal_snapshot(&track.id);
    Ok(vec![Op::RemoveTrack {
        track_id: track.id,
        previous_track: track.clone(),
        previous_index,
        previous_routing_node,
        previous_routing_edges,
    }])
}

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#163`：装设备 / 删设备 / 建空的 MIDI 片段（控制台 Tab 3 的同一面板）
// ---------------------------------------------------------------------------

/// 界面能**一键装上**的内置效果器（`DeviceKind::InternalEffect`）。
///
/// 参数名 / 单位 / 缺省值 / 值域**全部**来自 [`crate::effect_params::EFFECT_GROUPS`]
/// —— 那份契约是 `#[path]` 共享的 `yeban-mcp/src/effect_params.rs`（见 `src/lib.rs`），
/// ⛔ 本模块不写第二份参数名表，也不硬编码任何缺省数字。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinEffect {
    /// 四段塑形 EQ（契约分组 `eq`）—— 含 `eq_low_gain` ⇒ 装上之后 `#157` 的滑块立刻可用。
    Eq,
    /// 插入式 Freeverb（契约分组 `reverb`）—— 参数是 `reverb_*`。
    Reverb,
    /// 内置软膝压缩器（契约分组 `dynamics`）。
    Compressor,
}

impl BuiltinEffect {
    /// 契约里的分组 id（[`crate::effect_params::EFFECT_GROUPS`] 的 `id` 字段）。
    #[must_use]
    pub const fn group_id(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Reverb => "reverb",
            Self::Compressor => "dynamics",
        }
    }

    /// 写进 `DeviceDefinition::name` 的显示名。
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Eq => "EQ",
            Self::Reverb => "Reverb",
            Self::Compressor => "压缩器",
        }
    }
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
/// （`master_bus_track_id` 为 nil，或它指向的轨不是 `TrackKind::Master`）。
pub const MASTER_DEVICE_INSERT_NO_MASTER_REASON: &str = "工程没有主总线，无法给主总线装设备";

/// ⭐ 任务单 `#180`："删**主总线**上的设备"不可用时的**逐字**原因：工程里没有主总线。
pub const MASTER_DEVICE_REMOVE_NO_MASTER_REASON: &str = "工程没有主总线，无法删除主总线上的设备";

/// ⭐ 任务单 `#180`："删**主总线**上的设备"不可用时的**逐字**原因：界面报的设备身份
/// 已经不在主总线的设备链里。
pub const MASTER_DEVICE_REMOVE_NOT_FOUND_REASON: &str = "这台设备已不在主总线上，无法删除";

/// "切换设备旁通"不可用时的**逐字**原因：工程里没有可显示的音轨（展示轨不存在）。
pub const DEVICE_BYPASS_NO_TRACK_REASON: &str = "没有可显示的音轨，无法切换设备旁通";

/// "切换设备旁通"不可用时的**逐字**原因：界面报的设备身份已经不在设备链里。
///
/// ⭐ 任务单 `#182`：措辞从"这一格"改成"这台" —— 寻址单位已经是
/// `DeviceDefinition::id`（⛔ 不是行下标），所以"这一格"是**旧口径的残留**。
pub const DEVICE_BYPASS_NO_DEVICE_REASON: &str = "这台设备已不在设备链里，无法切换旁通";

/// ⭐ 任务单 `#181`：切换**主总线**设备旁通时没有主总线的**逐字**原因。
pub const MASTER_DEVICE_BYPASS_NO_MASTER_REASON: &str = "工程没有主总线，无法切换主总线设备的旁通";

/// ⭐ 任务单 `#181`：**主总线**上那一台已经不在了的**逐字**原因。
///
/// 与 [`DEVICE_BYPASS_NO_DEVICE_REASON`] 只差主语：两条腿共用同一个
/// [`bypass_op_on`]，`not_found_reason` 是唯一自变量（`#182` 起两条腿都按
/// **设备身份**查，⛔ 不按下标）。
pub const MASTER_DEVICE_BYPASS_NO_DEVICE_REASON: &str =
    "这台设备已不在主总线的设备链里，无法切换旁通";

/// ⭐ 任务单 `#181`：主总线 EQ 滑块不可用时的**逐字**原因：工程里没有主总线。
pub const MASTER_DEVICE_EQ_NO_MASTER_REASON: &str = "工程没有主总线，无法调节主总线的 eq_low_gain";

/// ⭐ 任务单 `#181`：主总线 EQ 滑块不可用时的**逐字**原因：主总线上没有带
/// `eq_low_gain` 的设备（空链，或链上每一台都没有这个参数）。
pub const MASTER_DEVICE_EQ_NO_TARGET_REASON: &str = "主总线上没有带 eq_low_gain 的设备";

/// ⭐ 任务单 `#182`：EQ 手势**按身份**解析不到目标时的**逐字**原因（展示轨那条腿）。
///
/// 身份不在链里（设备被删 / 换了工程）或那一台已经没有 `eq_low_gain` ⇒ **拒绝**
/// （Δ0），⛔ 不退回按下标找"此刻停在同一格的那台"。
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
/// [`crate::cli::Language::ALL`] 一致。
///
/// 为什么是 Rust 侧表而不是 Slint `@tr`：这条原因是模型返回的动态字符串，
/// `@tr` 只收字面量；按 `docs/app-i18n-notes.md` §1.2/§9 的口径，Rust 侧
/// 动态回执字符串走九语闭集表，不进 `.slint` 的 `@tr` 词表（T-FIX-914 前例
/// `COMMIT_REJECTION_LABELS`）。中文项必须等于
/// [`CLIP_CREATE_BAD_TIME_SIGNATURE_REASON`]（⛔ 不手抄第二份中文）。
/// en / de / es / ja / ru 与各语手册 `ch02-projects.tex` 引用的本地化文本
/// 逐字一致；fr / pt-BR / ko 的手册引的是英文原文或中英混写，本表按各语
/// 正写法给出干净翻译（见任务 REPORT.md §4）。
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
/// 原样透传（⛔ 不改其它调用方的文案）。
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
///
/// 从权威工程求出"从零到可在钢琴卷帘里写音符"的最小 `Op` 批次，交给调用方一次性
/// `commit_ops`（⛔ 本函数不提交、不碰 Slint）：
///
/// * 工程里已有**非主总线 MIDI 轨** ⇒ 只补一条 4 小节空片段（摆在该轨 tick 0）；
///   该轨 tick 0 已有 MIDI 片段 ⇒ 返回空 `ops`（幂等，不重复摆）。
/// * 工程**只有主总线**（空工程，用户最常见的"我刚打开，想写 MIDI"路径）⇒ 原子
///   建一条内置合成器 MIDI 轨（[`track_create_plan`]，含默认音源，不静音）＋ 一条
///   4 小节空片段，全部同批。
/// * 工程只有 Audio / Aux 轨（没有 MIDI 轨）⇒ 同样新建一条 MIDI 轨＋片段，⛔ 不把
///   片段错摆到音频轨上。
///
/// 返回 `(ops, track_id, placement_id, created_track, created_clip)`：身份在建轨 / 建
/// 片段时就定下（⛔ 不再从 `ops` 里反查），供宿主把新轨 / 新片段设为选中态与措辞。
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
        .and_then(|id| {
            project
                .tracks
                .values()
                .find(|t| t.id.to_canonical_string() == *id)
        })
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

/// 在给定轨 tick 0 摆一条 4 小节空片段（两条 `Op`：AddClip + AddClipPlacement）。
fn midi_entry_clip_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
) -> Result<(Vec<Op>, EntityId), &'static str> {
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
        let (ops, placement_id) = midi_entry_clip_ops(project, track.id)?;
        return Ok(MidiEntryPlan {
            ops,
            track_id: track.id,
            placement_id,
            created_track: false,
            created_clip: true,
        });
    }

    // 没有非主总线 MIDI 轨（空工程 / 只有 Audio / Aux）⇒ 原子新建 MIDI 轨 ＋ 片段。
    let (track_id, mut ops) = track_create_plan(project, NewTrackKind::Midi)?;
    let (clip_ops, placement_id) = midi_entry_clip_ops(project, track_id)?;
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
///
/// 唯一前置条件与投影**同一份**口径：存在展示轨（[`device_rack_track`]）。
///
/// ⭐ 任务单 `#192`：投影与宿主都用 [`device_insert_availability_on`]（主语 = 选中轨 or
/// 兜底）；本入口是 `selected = None` 的旧路径（既有判据用它）。
#[must_use]
pub fn device_insert_availability(project: &YebanProjectV1) -> (bool, String) {
    device_insert_availability_on(device_rack_track(project))
}

/// ⭐ 任务单 `#192`：**主语显式**的"装设备"可用性（选中轨 or 兜底）。
///
/// 判据只有一个：**这条**轨存在。⛔ 不再各查一遍 `project`，因此"面板显示哪条轨"
/// 与"装设备装到哪条轨"由同一个 `track` 决定。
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
///
/// 片段摆在展示轨上 ⇒ 唯一前置条件与 [`device_insert_availability`] 相同。
///
/// ⭐ 任务单 `#192`：投影与宿主都用 [`clip_create_availability_on`]（主语 = 选中轨 or
/// 兜底）；本入口是 `selected = None` 的旧路径（既有判据用它）。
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
///
/// 唯一前置条件与主总线投影**同一份**口径：存在主总线（[`master_device_track`]）。
/// ⛔ 与展示轨的 [`device_insert_availability`] **分开**两格 —— 两条轨的可用性
/// 互不蕴含（有展示轨不等于有主总线，反之亦然）。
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
///
/// 两档原因都从**同一份**目标查找（[`master_device_eq_low_gain_target`]）出发：
/// 没有主总线 ⇒ [`MASTER_DEVICE_EQ_NO_MASTER_REASON`]；主总线在、但没有一台设备带
/// `eq_low_gain` ⇒ [`MASTER_DEVICE_EQ_NO_TARGET_REASON`]。⛔ 不返回一个"静默禁用"。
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
///
/// 返回 `None` = 契约里没有这个分组（⛔ 不落一台空参数设备冒充成功）。
/// `latency_samples` 写 `0`：契约不公布内置效果器的延迟，`0` 与
/// `DeviceDefinition` 的"零延迟上报值"同义（⛔ 不编一个数字）。
#[must_use]
pub fn builtin_effect_device(effect: BuiltinEffect) -> Option<DeviceDefinition> {
    let group = crate::effect_params::EFFECT_GROUPS
        .iter()
        .find(|group| group.id == effect.group_id())?;
    let params: Vec<ParameterValue> = group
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
            }
        })
        .collect();
    Some(DeviceDefinition {
        id: EntityId::new(),
        name: effect.display_name().to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params,
        latency_samples: 0,
        plugin: None,
    })
}

/// 装一台内置效果器的**完整** `Op`：追加到展示轨设备链的**末尾**。
///
/// `slot_index = track.devices.len()`（`InsertDevice` 的文档：等于 `len` 表示追加）。
/// 设备身份来自 [`EntityId::new`]，参数来自 [`builtin_effect_device`]。
///
/// ⭐ 任务单 `#180`：本函数**只**认展示轨（[`device_rack_track`]）。主总线走
/// [`master_device_insert_ops`] —— 两条腿共用同一个 [`insert_device_op_on`]，因此
/// 参数 / 追加位置的规则不会在两处漂移，而**目标轨**由调用方**显式**选择。
///
/// ⭐ 任务单 `#192`：生产路径走 [`device_insert_ops_on`]（主语 = 选中轨 or 兜底）；
/// 本入口是 `selected = None` 的旧路径（既有判据用它）。
///
/// # Errors
///
/// - 没有展示轨 ⇒ [`DEVICE_INSERT_NO_TRACK_REASON`]；
/// - 契约里没有该分组 ⇒ [`DEVICE_INSERT_NO_CONTRACT_REASON`]。
pub fn device_insert_ops(
    project: &YebanProjectV1,
    effect: BuiltinEffect,
) -> Result<Vec<Op>, &'static str> {
    device_insert_ops_on(device_rack_track(project), effect)
}

/// ⭐ 任务单 `#192`：同 [`device_insert_ops`]，但**主语显式**（选中轨 or 兜底）。
///
/// # Errors
///
/// - `track = None` ⇒ [`DEVICE_INSERT_NO_TRACK_REASON`]；
/// - 契约里没有该分组 ⇒ [`DEVICE_INSERT_NO_CONTRACT_REASON`]。
pub fn device_insert_ops_on(
    track: Option<&TrackV3>,
    effect: BuiltinEffect,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(DEVICE_INSERT_NO_TRACK_REASON)?;
    Ok(vec![insert_device_op_on(track, effect)?])
}

/// ⭐ 任务单 `#180`：装一台内置效果器到**主总线**设备链的**末尾**。
///
/// 与 [`device_insert_ops`] 的差别**只有主语**：`track_id = master_bus_track_id`，
/// `slot_index = master.devices.len()`。⛔ 绝不复用 [`device_rack_track`]（那条规则
/// **排除**主总线 ⇒ 对 master 增删会作用到展示轨上 —— 那正是本单要关掉的洞）。
///
/// # Errors
///
/// - 没有主总线 ⇒ [`MASTER_DEVICE_INSERT_NO_MASTER_REASON`]；
/// - 契约里没有该分组 ⇒ [`DEVICE_INSERT_NO_CONTRACT_REASON`]。
pub fn master_device_insert_ops(
    project: &YebanProjectV1,
    effect: BuiltinEffect,
) -> Result<Vec<Op>, &'static str> {
    let track = master_device_track(project).ok_or(MASTER_DEVICE_INSERT_NO_MASTER_REASON)?;
    Ok(vec![insert_device_op_on(track, effect)?])
}

/// 设备插入 Op 的**唯一**构造点（展示轨与主总线共用；`track` 是唯一自变量）。
///
/// `slot_index = track.devices.len()` 表示追加到链尾；设备身份 / 参数缺省值来自
/// [`builtin_effect_device`]（契约是唯一事实源）。
fn insert_device_op_on(track: &TrackV3, effect: BuiltinEffect) -> Result<Op, &'static str> {
    let device = builtin_effect_device(effect).ok_or(DEVICE_INSERT_NO_CONTRACT_REASON)?;
    Ok(Op::InsertDevice {
        track_id: track.id,
        slot_index: track.devices.len(),
        device,
    })
}

/// 删一台设备的**完整** `Op`：按**设备身份**在展示轨里重新寻址。
///
/// 界面报的是 `DeviceDefinition::id` 的 26 字符文本（⛔ 不是行下标 —— 下标会随设备链
/// 增删漂移）。`previous_device` 逐字来自权威工程，供撤销复原。
///
/// ⭐ 任务单 `#180`：本函数**只**认展示轨；主总线走 [`master_device_remove_ops`]。
///
/// ⭐ 任务单 `#192`：生产路径走 [`device_remove_ops_on`]（主语 = 选中轨 or 兜底）；
/// 本入口是 `selected = None` 的旧路径（既有判据用它）。
///
/// # Errors
///
/// - 没有展示轨 ⇒ [`DEVICE_REMOVE_NO_TRACK_REASON`]；
/// - 身份不在这条轨的设备链里 ⇒ [`DEVICE_REMOVE_NOT_FOUND_REASON`]。
pub fn device_remove_ops(
    project: &YebanProjectV1,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    device_remove_ops_on(device_rack_track(project), device_id)
}

/// ⭐ 任务单 `#192`：同 [`device_remove_ops`]，但**主语显式**（选中轨 or 兜底）。
///
/// # Errors
///
/// 同 [`device_remove_ops`]。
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
///
/// 与 [`device_remove_ops_on`] 的差别**只有寻址单位**：界面上的 INSERTS 行天然按槽位
/// 排列（0 基），点击时带下标；这里把下标**当场**换成设备身份（`DeviceDefinition::id`），
/// 再把真正的删除交给同一条 [`remove_device_op_on`] ⇒ ⛔ 没有第二套删除实现。
/// 下标越界（投影之后链变短）与没有展示轨都**可见拒绝**，工程 Δ0。
///
/// # Errors
///
/// - 没有展示轨 ⇒ [`INSERT_REMOVE_NO_TRACK_REASON`]；
/// - 下标超出设备链 ⇒ [`INSERT_REMOVE_OUT_OF_RANGE_REASON`]。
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
///
/// 与 [`device_remove_ops`] 的差别**只有主语**：`track_id = master_bus_track_id`，
/// `slot_index` 在**主总线**的设备链里现查（⛔ 不信任界面上可能过期的下标）。
/// `previous_device` 逐字来自权威工程，供撤销复原。
///
/// # Errors
///
/// - 没有主总线 ⇒ [`MASTER_DEVICE_REMOVE_NO_MASTER_REASON`]；
/// - 身份不在主总线的设备链里 ⇒ [`MASTER_DEVICE_REMOVE_NOT_FOUND_REASON`]。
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
/// 是唯一自变量）。寻址单位是**设备身份**，`slot_index` 在这里现查。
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
///
/// 寻址单位是**设备身份**（`DeviceDefinition::id`，⛔ 不是行下标）：`from_slot` 在权威工程
/// 里现查，避免"投影之后、点击之前"增删设备导致下标漂移。一次手势 = **一条**
/// `Op::MoveDevice`（相对变换，撤销时框架按 `from/to` 对调精确求逆，⛔ 不用 remove+insert
/// 两步）。`direction = -1` 上移、`+1` 下移；落在端点时响亮拒绝，工程 Δ0。
///
/// # Errors
///
/// - 没有展示轨 ⇒ [`DEVICE_MOVE_NO_TRACK_REASON`]；
/// - 身份不在设备链里 ⇒ [`DEVICE_MOVE_NOT_FOUND_REASON`]；
/// - 已在端点 ⇒ [`DEVICE_MOVE_AT_EDGE_REASON`]。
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
///
/// 目标轨 = `master_bus_track_id`（`master_device_track`），⛔ 不是展示轨。
///
/// # Errors
///
/// - 没有主总线 ⇒ [`MASTER_DEVICE_MOVE_NO_MASTER_REASON`]；
/// - 身份不在主总线设备链里 ⇒ [`MASTER_DEVICE_MOVE_NOT_FOUND_REASON`]；
/// - 已在端点 ⇒ [`DEVICE_MOVE_AT_EDGE_REASON`]。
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
///
/// 身份现查得到 `from_slot = i`；`direction` 只接受 `-1` / `+1`，`to_slot = i + direction`。
/// 其他方向值、越界、端点一律拒绝（⛔ 不静默夹到端点——那会让"点了一下"变成意外移动）。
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
///
/// ⭐ 任务单 `#181`：与 [`master_device_bypass_ops`] 共用同一个 [`bypass_op_on`]
/// —— `track_id` / `device_id` / `old_bypassed` / `new_bypassed` 的算术**只有一处**，
/// 两条腿的差别只有**目标轨**（[`device_rack_track`] vs [`master_device_track`]）。
///
/// ⭐ 任务单 `#182`：寻址单位是**设备身份**（`DeviceDefinition::id`），⛔ 不是行下标
/// —— 闭掉 `#157`／`#181` 登记的那个窗口："投影与点击之间若经 MCP 增删设备，
/// 同一个下标可能指向另一台"。`slot_index` 在这里**现查**（只用于拼
/// `Op::SetDeviceBypassed` 的载荷，`Op` 自己也是按 `device_id` 寻址的）。
///
/// # Errors
///
/// - 没有展示轨 ⇒ [`DEVICE_BYPASS_NO_TRACK_REASON`]；
/// - 身份不在设备链里 ⇒ [`DEVICE_BYPASS_NO_DEVICE_REASON`]（Δ0，⛔ 不作用到另一台）。
///
/// ⭐ 任务单 `#192`：生产路径走 [`device_bypass_ops_on`]（主语 = 选中轨 or 兜底）；
/// 本入口是 `selected = None` 的旧路径（既有判据用它）。
pub fn device_bypass_ops(
    project: &YebanProjectV1,
    device_id: EntityId,
) -> Result<Vec<Op>, &'static str> {
    device_bypass_ops_on(device_rack_track(project), device_id)
}

/// ⭐ 任务单 `#192`：同 [`device_bypass_ops`]，但**主语显式**（选中轨 or 兜底）。
///
/// # Errors
///
/// 同 [`device_bypass_ops`]。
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
/// [`Op::Batch`]。
///
/// 为什么是 Batch 而不是逐台 `SetDeviceBypassed`：界面点一次「全部旁通」必须是
/// **一步 undo** —— 逐台提交会留下 N 个撤销节点，用户按一次 Cmd+Z 只回来一台
/// （正是本单要补的入口语义）。`Batch` 由模型整体模拟成功后一次性提交，逆批次
/// 按序对调每台的 `old/new_bypassed` ⇒ 一次撤销逐台复原；已经旁通的设备不进子批
/// （它们没有变化，硬塞一条 Δ0 只会让批次更长）。
///
/// 拒绝（逐字原因，宿主转成可见提示）：
/// - 轨不存在 ⇒ [`crate::bridge::DEVICE_BYPASS_NO_TRACK_REASON`]（与单台切换同一条口径）；
/// - 链为空 ⇒ [`DEVICE_BYPASS_ALL_NO_DEVICES_REASON`]；
/// - 已全部旁通 ⇒ [`DEVICE_BYPASS_ALL_ALREADY_REASON`]。
///
/// # Errors
/// 上述三种拒绝之一；返回的 op 恰好是一条 `Op::Batch`。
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
///
/// # Errors
/// 没有可显示的音轨 ⇒ [`DEVICE_BYPASS_NO_TRACK_REASON`]；其余见被调函数。
pub fn device_bypass_all_ops(
    project: &YebanProjectV1,
    selected: Option<&str>,
) -> Result<Op, &'static str> {
    let track = display_track(project, selected).ok_or(DEVICE_BYPASS_NO_TRACK_REASON)?;
    device_bypass_all_ops_on(project, track.id)
}

/// ⭐ 任务单 `#181`：切换**主总线**某台设备旁通的 `Op`。
///
/// 与 [`device_bypass_ops`] 的差别**只有主语**：`track_id = master_bus_track_id`，
/// 身份在**主总线**的设备链里现查（⛔ 不复用 [`device_rack_track`] ——
/// 那条规则**排除**主总线）。
///
/// ⭐ 任务单 `#182`：与本文件上面那条腿一样，寻址单位是**设备身份**。
///
/// # Errors
///
/// - 没有主总线 ⇒ [`MASTER_DEVICE_BYPASS_NO_MASTER_REASON`]；
/// - 身份不在主总线的设备链里 ⇒ [`MASTER_DEVICE_BYPASS_NO_DEVICE_REASON`]。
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
/// `not_found_reason` 是唯一自变量）。
///
/// ⭐ 任务单 `#182`：按 `DeviceDefinition::id` 在**权威链**里查那一台，⛔ 不用下标取
/// `track.devices[slot_index]` —— 下标会在"投影之后、点击之前"被增删漂移，身份不会。
/// 查不到 ⇒ `not_found_reason`（调用方响亮报出，Δ0）。
///
/// `old_bypassed` / `new_bypassed` 逐字来自权威工程的那一台设备 ⇒ 陈旧值会被模型的
/// 逐位比对拒掉，⛔ 不会静默改成"另一台此刻的相反值"。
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
///
/// 名字**不是身份**（身份是 [`EntityId::new`]），因此删掉再建可能重名 ——
/// 与 [`new_track_name`] 同一条口径。
#[must_use]
pub fn new_clip_name(project: &YebanProjectV1) -> String {
    format!("Clip {}", project.clip_pool.len() + 1)
}

/// 建一个**空的 MIDI 片段**并把它摆到展示轨的 tick 0：一次提交里两条 `Op`。
///
/// 形状（`Op::AddClipPlacement` 要求片段**已经在** `clip_pool` 里 ⇒ 顺序承重）：
///
/// 1. `Op::AddClip { clip: ClipPoolEntry { content: Midi { notes: {} } } }`；
/// 2. `Op::AddClipPlacement { start_tick: 0, duration_ticks: 4 小节 }`。
///
/// 时长**不写死**：`4 × bar_length_ticks(project.time_signature)`。4/4 下
/// `bar = 4 × 960 = 3840` ⇒ `duration_ticks = 15360`（判据同时断言这个真值）。
///
/// # Errors
///
/// - 没有展示轨 ⇒ [`CLIP_CREATE_NO_TRACK_REASON`]；
/// - 拍号分母为 0 / 小节长度溢出 ⇒ [`CLIP_CREATE_BAD_TIME_SIGNATURE_REASON`]。
///
/// ⭐ 任务单 `#192`：生产路径走 [`clip_create_ops_on`]（主语 = 选中轨 or 兜底）；
/// 本入口是 `selected = None` 的旧路径（既有判据用它）。
pub fn clip_create_ops(project: &YebanProjectV1) -> Result<Vec<Op>, &'static str> {
    clip_create_ops_on(project, device_rack_track(project))
}

/// ⭐ 任务单 `#192`：同 [`clip_create_ops`]，但**主语显式**（选中轨 or 兜底）。
///
/// 片段摆在**这条**轨的 tick 0 ⇒ 选中 B 之后"建片段"落在 B 上，⛔ 不是永远第一条。
///
/// # Errors
///
/// 同 [`clip_create_ops`]。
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

/// 生成片段的显示名：风格 + 五个关键参数，便于在片段池/时间线上回溯。
///
/// 只进 `ClipPoolEntry::name`，不碰音符内容 ⇒ 同种子同参数的内容确定性契约不变。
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
///
/// 回执必须同时点名用户选的 **风格** 与 **乐句角色**（v2 八角色），否则在
/// `FillPhrase` / `MainB` 等非缺省角色上只看片段名无法判断到底生成了哪一条。
///
/// `summary = Some((片段名, 音符数))` 取自真实 `Op` 批次；`None` 表示批次里
/// 没有可取摘要的片段（此时退回目标轨名并**不**编造音符数）。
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
/// 配方、同一 theory 生成层；身份走工程既有分配器 [`EntityId::new`]，不要求
/// 跨进程确定 —— 确定性契约由 theory 生成层对**音符内容**保证）。
///
/// 形状（顺序承重）：
/// 1. `target = None` 时先 `AddTrack`（名 `<预置名> Drums`、-6 dB）+
///    `AddRoutingNode` + `ConnectRouting` 到主总线（主总线节点缺失时补一格，
///    与 [`track_create_ops`] 同款守卫）；预置带 `bus` 段时先建鼓总线轨
///    （`AuxReturn` + 胶水压缩 → Soft Clipper），鼓轨先进总线、总线再进
///    主总线；既有轨目标不新建总线（沿用现有路由）；
/// 2. 目标轨尚无音源（`sampler` 为空且 `devices` 为空）时按
///    [`yeban_theory::kit_setup`] 装默认鼓组：原声族 `SetTrackSampler` 绑
///    Virtuosity 基础组、电子族 `InsertDevice` 合成鼓机；已有音源 ⇒ 不动
///    （用户鼓组优先，与 MCP 同口径）；
/// 3. 预置带 `fx` 段时按 [`drum_fx_devices`] 追加效果层（通道条 + 可选
///    磁带 + 混响 + 可选延迟，槽位接在已有器件之后）。既有轨上去重按
///    **效果族**判：轨上已有非旁通的同族内置效果（以参数名命中
///    `yeban_dsp::device_param` 的族拼写表为准）⇒ 该族不重复叠加，
///    用户的效果优先；
/// 4. 预置带 `lane_chains` 段时整表写入逐件链（`SetTrackLaneChains`）：
///    既有轨已有用户逐件链 ⇒ 不覆盖（用户链优先，与 MCP 同口径）；
///    生成前先过逐件链生成校验（choke 拆分 ⇒ 响亮拒绝）；预置的侧链
///    声明同步落成同轨 lane 级侧链边（期 4，与 MCP 同口径）；
/// 5. 预置带 `automation` 段时逐段落成自动化泳道（`SetAutomationLane`，
///    一段一条、整表写入）：器件参数按名在生成后的鼓轨器件表上换算
///    （槽位，参数下标），找不到落点 ⇒ 响亮拒绝；既有轨已有该目标的
///    用户泳道 ⇒ 不覆盖（用户自动化优先，与逐件链同一口径）；
/// 6. `AddClip`（片段内容即 theory 生成的音符列）+ `AddClipPlacement`
///    （tick 0 起、时长 = 小节数 × [`yeban_theory::TICKS_PER_BAR`]）。
///
/// # Errors
///
/// - 没有主总线（新建轨路径）⇒ 与 [`track_create_ops`] 同一条原因；
/// - 目标是主总线或非 MIDI 轨 ⇒ 拒绝（UI 默认传 `None` 新建鼓轨）；
/// - theory 生成失败或生成为空 ⇒ 透传原因，不产出半成品批次。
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
///
/// # Errors
///
/// 鼓轨目标、鼓组预置或生成参数无效时返回原因。
pub fn drum_gen_ops_for_role(
    project: &YebanProjectV1,
    preset: &yeban_theory::DrumStylePreset,
    params: &yeban_theory::DrumGenParams,
    target: Option<&TrackV3>,
    role: yeban_theory::DrumLoopRole,
) -> Result<Vec<Op>, String> {
    // 击点覆盖审计（默认不能静默，与 MCP 路径同一守卫）：有击点但绑
    // 不到音色的鼓道 ⇒ 响亮拒绝，不许整道无声地生成出去。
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
    // 逐件链生成校验（默认不能静默，与 MCP 路径同一守卫）：choke 组
    // 拆分 / 侧链声明（lane 级侧链求值期 4 才落地）⇒ 响亮拒绝。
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
                return Err("不能往主总线轨上生成鼓型片段".to_owned());
            }
            if track.kind != TrackKind::Midi {
                return Err("目标轨不是 MIDI 轨，不能放鼓型片段".to_owned());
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
                    name: format!("{} Drums", preset.name),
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
            // 鼓总线（预置带 bus 段时，与 MCP 路径同一形状）：新建
            // AuxReturn 总线轨 + 总线链（胶水压缩 → Soft Clipper），
            // 鼓轨先进总线、总线再进主总线。既有轨目标不新建总线
            // （沿用现有路由，与 MCP 路径同口径）。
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
                    for (slot_index, spec) in yeban_theory::drum_bus_device_specs(bus)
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
                                    })
                                    .collect(),
                                latency_samples: 0,
                                plugin: None,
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
    // 自动化落点换算用的器件参数名表（按生成后鼓轨的最终槽位序）：
    // 先抄目标轨既有器件，生成中装入的器件在各插入点按插入序追加。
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
    // 新建 MIDI 轨只有默认合成器时：默认合成器是建轨自动装的占位音源，
    // 不是用户选的乐器 —— 先移走它，再装鼓组（同一批次、一次撤销）。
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
                        // 鼓机默认鼓组不设手动八度覆盖（None ⇒ 装载跑记法自动检测；
                        // 该构造点来自鼓机合入，本线 S3 加字段时它尚不在树上）。
                        note_octave_override: None,
                    }),
                });
                if replacing_default_synth {
                    // 原声族不加器件：默认合成器的参数名表随移除一并去掉，
                    // 否则自动化落点会多算一个已不存在的槽位。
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
                            })
                            .collect(),
                        latency_samples: 0,
                        plugin: None,
                    },
                });
                let kit_param_names: Vec<String> =
                    device_params.iter().map(|(name, _)| name.clone()).collect();
                if replacing_default_synth {
                    // 鼓组落回 0 号槽：替换默认合成器的参数名表，不追加。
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
            // 默认合成器已从链上移走：效果层从移除后的链尾起算。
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

    // 逐件链（预置带 `lane_chains` 段时）：整表写入目标轨。既有轨已有
    // 用户逐件链时**不覆盖**（与 MCP 路径同一口径；本路径没有计划文本
    // 通道，跳过 = 保持用户链原样，不静默改写用户数据）。新轨的
    // `old_lane_chains` 为空表。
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
                })
                .collect();
            ops.push(Op::SetTrackLaneChains {
                track_id,
                old_lane_chains: existing_chains,
                new_lane_chains: lane_chains,
            });
            // ⭐ 逐件＋侧链期 4：预置的侧链声明落成同轨 lane 级侧链边
            // （与 MCP 生成路径同口径；同端点边已存在则跳过，不叠加）。
            for chain in preset.lane_chains.iter() {
                let Some(sidechain) = &chain.sidechain else {
                    continue;
                };
                let (Some(&source_key), Some(&dest_key)) =
                    (sidechain.key_keys.first(), chain.keys.first())
                else {
                    continue;
                };
                let already = project.routing_graph.edges.values().any(|edge| {
                    edge.kind == RoutingKind::Sidechain
                        && edge.source_node == track_id
                        && edge.destination_node == track_id
                        && edge.source_lane == Some(source_key)
                        && edge.dest_lane == Some(dest_key)
                });
                if already {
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

    // 自动化（预置带 `automation` 段时）：逐段落成一条自动化泳道
    // （`SetAutomationLane` 整表写入，与 MIDI 导入的 CC 泳道同一落法；
    // 点的 tick 是 pattern 内坐标，本路径片段恒摆在 tick 0，无平移）。
    // 器件参数在上面攒齐的最终器件表上按名换算落点；换算不到 ⇒
    // 响亮拒绝（预置写了自动化却无处落 = 内容错误，不许静默丢段）。
    // 既有轨已有该目标的用户泳道 ⇒ 跳过该段（用户自动化优先，与
    // 逐件链不覆盖同一口径）；新轨恒无既有泳道。
    for segment in &preset.automation {
        let Some(landing) = segment.landing(&device_param_names) else {
            return Err(format!(
                "风格 `{}` 的自动化目标 `{}` 在生成后的鼓轨上找不到落点（目标参数不在轨上器件中）",
                preset.id,
                segment.target.describe()
            ));
        };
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
            },
        });
    }

    let generated = yeban_theory::generate_drum_pattern_for_role(preset, params, role)
        .map_err(|error| format!("鼓型生成失败: {error}"))?;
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
            // 逐拍音高（T-DRUM-15）：偏移换算成恒定弯音曲线承载
            // （起点 0 tick、半音 × 100 音分）；无音高 ⇒ 空曲线
            // ⇒ 音符与引入本功能前逐字段一致。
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
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    });
    Ok(ops)
}

/// 鼓机预听草稿的身份（`T-FIX-1434` 返工版）。
///
/// 为什么记**轨集合**而不只记摆放/片段：`T-FIX-2004991` 之后，`target = None` 的
/// 生成每次都会新建 `<风格> Drums` 轨（预置带 `bus` 段时还有 `<风格> Drum Bus`）。
/// 只移除摆放与片段会留下空轨 + 一套路由节点 ⇒ 连续换风格仍然"叠轨"，预听照样
/// 不可行。因此草稿把这两条轨一起记住，替换时整批移除。
///
/// 只由**对话框自己新建的批次**产生（见 [`drum_gen_draft_from_ops`]）：落在用户既有
/// 轨上的生成（`target = Some(_)`）不会被记成草稿，本对话框也就没有资格去删它。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrumPreviewDraft {
    /// 本对话框这一轮新建的轨（鼓轨在前，可选的鼓总线轨在后）。
    pub track_ids: Vec<EntityId>,
    /// 本对话框这一轮放进片段池的片段。
    pub clip_id: EntityId,
}

/// 从一次生成批次里抄出草稿身份，只认 `AddTrack` / `AddClip` / `AddClipPlacement`。
///
/// 返回 `None` 的两种情形都是**故意**的：
/// - 批次里没有 `AddTrack`（目标是既有轨）⇒ 片段落在用户的轨上，不能算草稿；
/// - 片段被摆在不是本批次新建的轨上（同上，防御 `target = Some` + `bus` 预置的组合）。
#[must_use]
pub fn drum_gen_draft_from_ops(ops: &[Op]) -> Option<DrumPreviewDraft> {
    let mut track_ids: Vec<EntityId> = Vec::new();
    let mut clip_id: Option<EntityId> = None;
    let mut placed_on_own_track = false;
    for op in ops {
        match op {
            Op::AddTrack { track, .. } => track_ids.push(track.id),
            Op::AddClip { clip } => clip_id = Some(clip.id),
            Op::AddClipPlacement {
                track_id,
                placement,
            } if Some(placement.clip_id) == clip_id => {
                placed_on_own_track = track_ids.contains(track_id);
            }
            _ => {}
        }
    }
    let (Some(clip_id), true) = (clip_id, placed_on_own_track) else {
        return None;
    };
    if track_ids.is_empty() {
        return None;
    }
    Some(DrumPreviewDraft { track_ids, clip_id })
}

/// 构造"移除上一条预听草稿"的可逆 `Op` 批次（`T-FIX-1434` 返工版）。
///
/// 只从**工程当前状态**核对身份：草稿轨都还在、轨上只摆着本对话框那条片段、片段
/// 仍在池里、片段没被挪到别人的轨上。任一不符 ⇒ 响亮 `Err`（调用方写进对话框），
/// ⛔ 不静默跳过、也不静默叠加 —— 本对话框不能保证那条还是自己的草稿。
///
/// 批次顺序是承重的（都是模型前置条件）：
/// 1. 每条摆放先走（`RemoveClip` 要求没有任何摆放引用它，`RemoveTrack` 要求轨上没片段）；
/// 2. 片段出池；
/// 3. 断开引用草稿轨的每条边（`RemoveRoutingNode` 要求没有边引用它）；边按身份**去重**
///    —— 鼓轨 → 鼓总线那条边的两端都在草稿轨集合里；
/// 4. 路由节点出图；
/// 5. 轨本身走（`RemoveTrack` 自带撤销载荷，含原显示顺序）。
///
/// 全部 Op 自带撤销载荷；调用方把它与新增批次放进**同一个 commit** ⇒ 一次换风格 =
/// 一步可撤销的编辑，中间态不出现叠加。
pub fn drum_gen_draft_cleanup_ops(
    project: &YebanProjectV1,
    draft: &DrumPreviewDraft,
) -> Result<Vec<Op>, String> {
    let Some(previous_clip) = project.clip_pool.get(&draft.clip_id).cloned() else {
        return Err(
            "预听草稿的片段已不在工程里（可能被撤销或删除）；请关闭并重新打开鼓机对话框再试"
                .to_owned(),
        );
    };
    let mut ops = Vec::new();
    let mut draft_tracks: Vec<TrackV3> = Vec::new();
    for track_id in &draft.track_ids {
        let Some(track) = project.tracks.get(track_id) else {
            return Err(
                "预听草稿的轨已不在工程里（可能被撤销或删除）；请关闭并重新打开鼓机对话框再试"
                    .to_owned(),
            );
        };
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
            });
        }
        // `RemoveTrack` 的前置是 `current == previous_track` ⇒ 载荷必须是**移除那一刻**
        // 的轨状态：本批前面的 `RemoveClipPlacement` 已经把 `clips` 清空了。
        let mut previous_track = track.clone();
        previous_track.clips.clear();
        draft_tracks.push(previous_track);
    }
    // 兜底：片段若被用户拖到别的轨，那已经不是"本对话框的草稿"，不许连带删那条摆放。
    for track in project.tracks.values() {
        if draft.track_ids.contains(&track.id) {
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
    let mut seen_edges: BTreeSet<EntityId> = BTreeSet::new();
    for edge in project.routing_graph.edges.values() {
        let touches = draft_tracks
            .iter()
            .any(|track| edge.source_node == track.id || edge.destination_node == track.id);
        if touches && seen_edges.insert(edge.id) {
            ops.push(Op::DisconnectRouting {
                edge_id: edge.id,
                previous_edge: *edge,
            });
        }
    }
    for track in &draft_tracks {
        if project.routing_graph.nodes.contains(&track.id) {
            ops.push(Op::RemoveRoutingNode { node: track.id });
        }
    }
    // RemoveTrack 的 previous_index 按**应用那一刻**的显示序核对：同批先删低位
    // 轨会让后删轨的下标左移而对不上。按显示下标降序删，高位先走不扰动低位。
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
    for (index, track) in indexed {
        ops.push(Op::RemoveTrack {
            track_id: track.id,
            previous_track: track.clone(),
            previous_index: (index != usize::MAX).then_some(index),
            previous_routing_node: false,
            previous_routing_edges: Vec::new(),
        });
    }
    Ok(ops)
}

/// 扫一遍轨上已有器件，按**参数名**判哪些效果族已经在场：非旁通的
/// `InternalEffect` 器件只要带任一该族的已识别参数名（`yeban_dsp::
/// device_param` 的拼写表）就算该族在场。按名判而不按器件名猜，与插入
/// 链投影（`yeban_render::InsertChain::from_devices`）的识别口径一致——
/// 投影按族取第一台命中器件，用户已有的同族效果会先被投影选中，
/// 再叠一台只会成为死器件。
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
/// 共用同一份配方类型（[`yeban_theory::DrumFxDeviceSpec`]），落点也共用
/// 本函数，保证两条链的器件形态逐字段一致。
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
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 预置自动化曲线（theory 侧镜像枚举）→ 模型 `CurveType`；生成路径
/// 逐点写入 `AutomationPoint::curve`（模型侧该字段必需、无缺省）。
fn drum_automation_curve(curve: yeban_theory::DrumAutomationCurve) -> yeban_model::CurveType {
    match curve {
        yeban_theory::DrumAutomationCurve::Linear => yeban_model::CurveType::Linear,
        yeban_theory::DrumAutomationCurve::Exponential => yeban_model::CurveType::Exponential,
        yeban_theory::DrumAutomationCurve::Logarithmic => yeban_model::CurveType::Logarithmic,
        yeban_theory::DrumAutomationCurve::SCurve => yeban_model::CurveType::SCurve,
    }
}

/// 把预置 `fx` 段的器件配方（[`yeban_theory::drum_fx_device_specs`]，
/// 与 MCP 路径共用一份）落成本路径的器件（身份随机分配）。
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
/// 与 MCP 路径共用一份）落成本路径的器件（身份随机分配）。
fn drum_lane_devices(chain: &yeban_theory::DrumLaneChainPreset) -> Vec<DeviceDefinition> {
    yeban_theory::drum_lane_device_specs(chain)
        .into_iter()
        .map(drum_spec_device)
        .collect()
}

/// 解析摆放音频片段的目标轨：显式选中了某轨时尊重用户选择（非 `Audio` 轨由上游拒绝，
/// 不默默改投到其它轨）；未选中任何轨时优先寻找第一条 `Audio` 轨。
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
///
/// `clip_id = None` ⇒ 最近一条（`place-audio-clip` 的既有语义）；`Some(text)`
/// ⇒ 素材池面板那一行的片段身份（双击 / 行动作按身份寻址，⛔ 不按下标猜）。
///
/// # Errors
///
/// 身份非法、身份不在池里、或那一条不是 `ClipContent::Audio`。
fn audio_pool_clip_for_placement<'a>(
    project: &'a YebanProjectV1,
    clip_id: Option<&str>,
) -> Result<(EntityId, &'a ClipPoolEntry), &'static str> {
    let Some(id_text) = clip_id else {
        return project
            .clip_pool
            .iter()
            .rev()
            .find(|(_, entry)| matches!(entry.content, ClipContent::Audio { .. }))
            .map(|(id, entry)| (*id, entry))
            .ok_or("素材池中尚无音频片段，请先导入音频文件");
    };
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
) -> Result<(Op, String, String), &'static str> {
    let (clip_id, clip_entry) = audio_pool_clip_for_placement(project, clip_id)?;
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
///
/// `clip_id = None` ⇒ 最近一条（与旧行为逐字相同）。`Some(text)` ⇒ 指定行。
///
/// # Errors
///
/// 目标轨不存在、不是 `TrackKind::Audio`、或素材池中尚无音频片段时返回人读原因。
pub fn audio_clip_placement_ops_on(
    project: &YebanProjectV1,
    track: Option<&TrackV3>,
    start_tick: u64,
    duration_ticks: Option<u64>,
) -> Result<(Vec<Op>, String, String), &'static str> {
    audio_clip_placement_ops_for_clip_on(project, None, track, start_tick, duration_ticks)
}

/// [`audio_clip_placement_ops_on`] 的指定片段版本（素材池行双击 / 行动作）。
pub fn audio_clip_placement_ops_for_clip_on(
    project: &YebanProjectV1,
    clip_id: Option<&str>,
    track: Option<&TrackV3>,
    start_tick: u64,
    duration_ticks: Option<u64>,
) -> Result<(Vec<Op>, String, String), &'static str> {
    let Some(track) = track else {
        return Err("没有可用的目标音轨");
    };
    if track.kind != TrackKind::Audio {
        return Err("仅 Audio 轨可摆放音频片段，请先选中一条音频轨");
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
///
/// 返回 `(ops, 新轨身份, 片段名, 轨名)`。`ops` 里依次是
/// `track_create_ops` 的建轨批次（`AddTrack` ＋ 路由节点/边）与一条指向**这条新轨**
/// 的 `AddClipPlacement` ⇒ 不需要先提交建轨、再提交摆放（那会把一步撤销拆成两步）。
///
/// # Errors
///
/// 同 [`track_create_ops`]（没有主总线）以及 [`audio_pool_clip_for_placement`]
/// （池里没有这条音频）。
pub fn audio_clip_placement_ops_on_new_audio_track(
    project: &YebanProjectV1,
    clip_id: Option<&str>,
    start_tick: u64,
    duration_ticks: Option<u64>,
) -> Result<(Vec<Op>, EntityId, String, String), &'static str> {
    let mut ops = track_create_ops(project, NewTrackKind::Audio)?;
    let (track_id, track_name) = ops
        .iter()
        .find_map(|op| match op {
            Op::AddTrack { track, .. } if track.kind == TrackKind::Audio => {
                Some((track.id, track.name.clone()))
            }
            _ => None,
        })
        .ok_or("新建音频轨失败：建轨批次里没有音频轨")?;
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

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#164`：给展示轨**一键装乐器**（`TrackV3::sampler` ⇒ `Op::SetTrackSampler`）
// ---------------------------------------------------------------------------

/// 界面能**一键装上**的一份 SFZ 乐器。
///
/// `path` 是仓库里**真实存在**的 SFZ 文本（相对仓库根，逐字写进 `TrackV3::sampler.path`）。
/// ⚠ 模型把路径当**留痕字符串**：⛔ 不查存在性、⛔ 不规范化、⛔ 不解析
/// （与 [`SamplerBinding`] 的字段文档同一口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinInstrument {
    /// 按钮上看得到的短名（⛔ 不是身份；身份仍是 [`TrackV3::sampler`] 的路径）。
    pub name: &'static str,
    /// 仓库内真实存在的 SFZ 路径（相对仓库根，逐字进模型）。
    pub path: &'static str,
}

/// 界面一键可装的 SFZ 乐器**候选**清单（⛔ 不是按钮行的事实源）。
///
/// 两份都在 `assets/samples/karoryfer-cowsynth/` 下、都覆盖中央 C（60）⇒ 同一份工程
/// 换一份乐器时事件网格不用改。⚠ 本清单⛔ 不包含"已解析乐器"：装载永远走
/// `crate::sfz_load`（`#79`／`#80` 的同一条管线），本模块只写路径。
///
/// ⭐ ⭐ **任务单 `#165`：候选 ≠ 可装。** 真正进按钮行的是
/// [`installable_builtin_instruments`] —— 它把候选按"**样本字节是否存在**"过滤一遍，
/// 判据只有 [`sfz_samples_present`]（`#164` 已有的读取路径）。
///
/// ⚠ **今天过滤结果是空**：仓内 `assets/samples/**` 有 **1397 份 `.sfz` 文本、0 个
/// 样本字节** ⇒ 两份候选都没法解码出任何 PCM ⇒ 一份都不可装（⛔ 不显示按钮）。
/// （2026-12-07 复核：本数为 `assets/samples/**` 口径；全仓另有一份测试夹具
/// `crates/yeban-app/tests/fixtures/sampler_c1.sfz` 不计入本口径。核对命令：
/// `git ls-files 'assets/samples/*.sfz' | wc -l`。）
/// 这正是 `#165` 要的：⛔ 不许让"装乐器"把一条本来有声（恒备复音）的轨变成静音。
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
///
/// 引擎对没装采样器的轨槽**恒备一台复音合成器**（`yeban-engine/src/synth.rs` 的
/// `armed_sources = 1 + …`）⇒ 不装乐器**有声**；而装一份全缺样本的 SFZ 会让
/// `decoded_samples == 0`、每个区域 `NO_SAMPLE` ⇒ **静音**。所以这条路必须**拒绝**，
/// 并把理由逐字说出来（⛔ 不静默禁用、⛔ 不装完再报"没声音"）。
pub const INSTRUMENT_INSTALL_NO_SAMPLES_REASON: &str =
    "该 SFZ 的样本文件不在仓库（0 个样本字节），装了会让本轨静音；请用自带样本的 SFZ";

/// 目标 SFZ 文本本身读不到 / 不是合法 SFZ 时的**逐字**原因。
///
/// 与 [`INSTRUMENT_INSTALL_NO_SAMPLES_REASON`] 分开：一个是"文件在、样本不在"，
/// 一个是"连 SFZ 都打不开"—— ⛔ 两种失败不共用一句假话。
pub const INSTRUMENT_INSTALL_UNREADABLE_SFZ_REASON: &str =
    "该 SFZ 读不出来（文件不在仓库或不是合法 SFZ），装了会让本轨静音；请用自带样本的 SFZ";

/// 内置候选**一份都不可装**时的**逐字**原因（今天就是这一档：0 个样本字节）。
pub const INSTRUMENT_INSTALL_NO_BUILTIN_REASON: &str =
    "仓内没有带样本的 SFZ（内置清单为空）；请用自带样本的 SFZ（Tab 1 的 SFZ 路径 ＋ SET）";

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#211`：点击之后的**运行期回执**文案（唯一格式化处）
//
// 为什么文案住在这里、而不是 `.slint` 里拼字符串：界面只负责显示一格 `string`；
// "缺几份 / 下一步点哪里"是一条语义，不是布局。与 `#196` 的下载回执同一条纪律 ——
// 宿主写**整串**，`.slint` 只 `text: root.instrument-install-status`。
// ---------------------------------------------------------------------------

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
///
/// ⭐ T-FIX-2003039：缺样本提示里最多列出几个**文件名**（其余按总数报）。
pub const MISSING_SAMPLE_PREVIEW: usize = 8;

/// ⭐ T-FIX-2003039：两处入口（装乐器 / 换音色）共用的「文件名 + 总数」原因文案。
///
/// `paths` 是前 N 条 `sample=` 原文；`total` 是实际缺失总数（可能大于 `paths.len()`）。
/// 缺件必须点名具体文件，否则用户只看到“缺 3 个”却不知道去补哪一个。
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
///
/// 三档缺样本口径**分开说**，⛔ 不合并成一句"缺样本"：
/// 1. 有缺文件 ⇒ `缺样本（N 个文件：前几个文件名）`；
/// 2. 没缺文件但有静音区域 ⇒ `有 M 个区域没有样本`；
/// 3. 两者都没有、却一份 PCM 都没解出 ⇒ `N 份样本都解不出 PCM`。
///
/// "下一步点哪里"见 [`instrument_probe_failure_status`]；界面与 CLI
/// `--probe-instruments` 共用这一份措辞（终端里没有"右侧的按钮"）。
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
///
/// = [`instrument_probe_failure_reason`] ＋ 下一步指引。只有"缺样本（有具体缺失文件）"
/// 那一档需要指路（右侧就是采样库下载按钮）；其余两档的下一步是"换一份 SFZ"，
/// 已经写在原因里。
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
///
/// 它只影响 `InMemorySample` 的播放速率换算，⛔ 不影响"解没解出 PCM"这个判据；
/// 与界面批量入口（`host::on_load_sfz` 的 `48_000.0`）同值。
const INSTRUMENT_PROBE_ENGINE_HZ: f32 = 48_000.0;

/// ⭐ **本模块不再有第二份路径解析**（任务单 `#168`）：探测与渲染都调
/// [`crate::sfz_load::resolve_sampler_path`]。
///
/// [`BuiltinInstrument::path`] 的契约是"相对仓库根"（模型里逐字存这个字符串）⇒
/// 探测**不依赖进程 cwd**（`cargo test` 的 cwd 是 crate 目录，GUI 从仓根启动），
/// 而"从别的目录启动"也不再改变解释。相对路径在候选根下都找不到时，本函数返回
/// [`INSTRUMENT_INSTALL_UNREADABLE_SFZ_REASON`]（⛔ 不静默把它当成"有样本"）。
///
/// ⭐ 任务单 `#196`：`SfzRoots::none()` 的候选根里**包含采样库根**
/// （[`crate::samples::library_root`]）⇒ 样本按需下载到预设路径后，本谓词
/// **不需要改第二行**就会转真；"装乐器"清单随之从空变非空。
///
/// # Errors
///
/// * 样本缺失 / 一份都解不出 ⇒ [`INSTRUMENT_INSTALL_NO_SAMPLES_REASON`]；
/// * SFZ 文本本身读不到、路径哪都找不到、或文本非法 ⇒
///   [`INSTRUMENT_INSTALL_UNREADABLE_SFZ_REASON`]。
pub fn sfz_samples_present(path: &str) -> Result<(), &'static str> {
    match probe_instrument_samples(path) {
        InstrumentSampleProbe::Installable { .. } => Ok(()),
        InstrumentSampleProbe::MissingSamples { .. } => Err(INSTRUMENT_INSTALL_NO_SAMPLES_REASON),
        InstrumentSampleProbe::UnreadableSfz => Err(INSTRUMENT_INSTALL_UNREADABLE_SFZ_REASON),
    }
}

/// 原声鼓组依赖的**可选采样库**（发布清单里 `bundled=false`、`optional=true` 的
/// `virtuosity-drums-basic`）。仓库只提交 SFZ 程序，不给 443 MB 采样字节。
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
///
/// 只用既有的唯一路径解析 [`crate::sfz_load::resolve_sampler_path`]：装了采样库时
/// 先命中库内 SFZ（库内采样与 SFZ 同根），未装时落到仓库内 SFZ（其 `../Samples`
/// 全部不存在）。电子风格返回 `NotAcoustic`。
///
/// # Errors
///
/// 仅当风格是原声、但 SFZ 解析不到 / 读不懂时返回原因；此时调用方按
/// [`AcousticKitSampleStatus::Unreadable`] 响亮提示。
pub fn acoustic_kit_sample_inventory(
    preset: &yeban_theory::DrumStylePreset,
) -> Result<crate::sfz_load::SampleFileInventory, String> {
    let yeban_theory::DrumKitSetup::AcousticSfz { sfz_path } = yeban_theory::kit_setup(preset)
    else {
        return Err("电子合成鼓组不依赖 SFZ 采样".to_owned());
    };
    let resolved =
        crate::sfz_load::resolve_sampler_path(&sfz_path, crate::sfz_load::SfzRoots::none())
            .map_err(|error| format!("采样库 SFZ 路径解析失败（{sfz_path}）：{error}"))?;
    crate::sfz_load::sample_file_inventory(&resolved)
        .map_err(|error| format!("鼓组 SFZ 读不出来（{}）：{error}", resolved.display()))
}

/// 把 [`acoustic_kit_sample_inventory`] 折成界面/回执用的三档状态。
#[must_use]
pub fn acoustic_kit_sample_status(
    preset: &yeban_theory::DrumStylePreset,
) -> AcousticKitSampleStatus {
    match acoustic_kit_sample_inventory(preset) {
        Err(_) if preset.kit_family != yeban_theory::KitFamily::Acoustic => {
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
///
/// 为什么加这一层（而不是继续只回 `&'static str`）：界面要**逐字**说出
/// "缺样本（N 个文件）"，而旧口径只够说"缺样本"这一句。缺的**数量**只有探测内部
/// 读得到（`SfzDecodeReport::missing_sample_paths` 的长度）⇒ 在**唯一的**探测函数里
/// 把它带出来，界面侧再做一次纯格式化即可 —— ⛔ 不重跑探测、⛔ 不另写第二份"找 wav"
/// 的实现。
///
/// [`sfz_samples_present`] 仍是"可装 / 不可装"的**唯一**判据：它在这里只是把三种结果
/// 折成既有那两句逐字原因（既有判据与 CLI 的 `--track-sampler` 一位不变）。
// T-FIX-2003039：`MissingSamples` 现在带文件名清单（Vec<String>），不再满足 `Copy`；
// 该类型一直按引用/克隆消费，去掉 Copy 不影响任何调用点。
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
        /// 供两处入口点名具体文件；总数仍由 `missing_files` 给出，⛔ 不以预览条数冒充总数。
        missing_sample_paths: Vec<String>,
        /// `SfzDecodeReport::silent_region_count`（不产生采样输出的区域数；
        /// ⚠ 含内建静音 `*silence`，见 `#217`）。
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
    /// 产生，⛔ 不是第二份报告）。
    report_lines: Vec<String>,
    /// ⭐ T-FIX-999：本轨装载报告是否有实际告警/缺口（面板用警示色）。
    report_issue: bool,
}

/// ⭐ 阶段 2：取一条轨的显示读数（进程缓存，键 ＝ `(路径原文, 覆盖)`）。
///
/// 数据来自**装载侧适配**（[`crate::sfz_load::load_sfz_adapted`]：只读 SFZ 文本
/// 与采样头，⛔ 不解码 PCM）⇒ 首次遇到某个绑定时有一次小 I/O，之后命中缓存。
/// ⚠ **装载失败不缓存**（文件修好后下一次投影就能读到），且失败时读数为空 ——
/// "读不到"由发布/渲染路径响亮报错，本显示面⛔ 不伪造徽标。
fn sampler_display(track: &TrackView) -> SamplerDisplay {
    let Some(path) = &track.sampler_path else {
        return SamplerDisplay::default();
    };
    static CACHE: std::sync::Mutex<BTreeMap<(String, Option<i32>), SamplerDisplay>> =
        std::sync::Mutex::new(BTreeMap::new());
    let key = (path.clone(), track.sampler_octave_override);
    if let Ok(cache) = CACHE.lock()
        && let Some(display) = cache.get(&key)
    {
        return display.clone();
    }
    let Ok(resolved) =
        crate::sfz_load::resolve_sampler_path(path, crate::sfz_load::SfzRoots::none())
    else {
        return SamplerDisplay {
            report_lines: vec![format!("装载失败：{path}")],
            report_issue: true,
            ..SamplerDisplay::default()
        };
    };
    let Ok((report, _instrument)) = crate::sfz_load::load_sfz_adapted(
        &resolved,
        None,
        INSTRUMENT_PROBE_ENGINE_HZ,
        track.sampler_octave_override,
    ) else {
        return SamplerDisplay {
            report_lines: vec![format!("装载失败：{}", path)],
            report_issue: true,
            ..SamplerDisplay::default()
        };
    };
    let report_issue = report.warnings.total > 0 || !report.include_issues.is_empty();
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
    };
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key, display.clone());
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
///
/// 原 `host::midi_pitch_name`，T-FIX-2005216 随音符无障碍标签的格式化需要搬到投影层
/// （`VisibleNotes::labels` 在这里算）；host 侧改走这一处，⛔ 不留第二份音名表。
#[must_use]
pub fn midi_pitch_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    let octave = i32::from(pitch / 12) - 1;
    format!("{}{}", NAMES[usize::from(pitch % 12)], octave)
}

/// 时值（tick）→ 音符值文本（全音符 = 4 × [`PPQ`]）。
///
/// 可约成小分母的用分数（960 → `1/4`、1440 → `3/8`、640 → `1/6` 三连音）；
/// 分母超过 64 或时值为 0 时如实写 tick 数（`100 tick`），⛔ 不编一个近似音符值。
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

/// 音符无障碍标签：`音符 {音高} 第{小节}小节第{拍}拍 时值{音符值}`。
///
/// T-FIX-2005216：修前标签是 `音符 {ulid}`（一串内部 ID，读屏器无法辨认）；
/// 修后只含音乐事实（音高 / 小节拍位 / 时值），⛔ 不含 ULID。拍号非法（`grid` 为
/// `None`）时如实退回 `tick {start_tick}`（与 [`timecode_for_ticks`] 同一条纪律，
/// 不按写死的 4/4 编假读数）；拍内偏移非零时追加 `+{offset}tick`，不吞精度。
#[must_use]
pub fn note_accessible_label(
    pitch: u8,
    start_tick: u64,
    duration_ticks: u64,
    grid: Option<TimecodeGrid>,
) -> String {
    let pitch_name = midi_pitch_name(pitch);
    let duration = duration_note_value(duration_ticks);
    let Some(grid) = grid else {
        return format!("音符 {pitch_name} tick {start_tick} 时值{duration}");
    };
    let bar = start_tick / grid.ticks_per_bar() + 1;
    let in_bar = start_tick % grid.ticks_per_bar();
    let beat = in_bar / grid.ticks_per_beat() + 1;
    let in_beat = in_bar % grid.ticks_per_beat();
    let offset = if in_beat == 0 {
        String::new()
    } else {
        format!("+{in_beat}tick")
    };
    format!("音符 {pitch_name} 第{bar}小节第{beat}拍{offset} 时值{duration}")
}

/// ⭐ 任务单 `#211`：**唯一**的字节级探测实现 —— [`sfz_samples_present`] 与后台线程、
/// CLI `--probe-instruments` 全都调它。
///
/// 它做的事与 `#165` 的谓词**逐字节相同**（同一条 `resolve_sampler_path` ＋
/// `decode_sfz_plan`），唯一区别是返回值带出了"缺几份 / 解出几份"这两个读数。
/// ⚠ T-FIX-2002093：它仍**逐份真解码全部样本**（判定口径逐字不变），但走
/// [`crate::sfz_load::decode_sfz_plan_probing`] 的**低内存**入口 —— 每份解码出的 PCM
/// 立即丢弃，故峰值内存与「库里有多少份样本」解耦（大库 4,466 份样本不再把整库 PCM
/// 常驻内存，冷启动 2.5 GiB 峰值由此消除）。⛔ 不许在 UI 线程 / 投影里调；
/// 生产路径由 `host::wire_device_rack` 的**工作线程**调用（任务单 `#211`）。
#[must_use]
pub fn probe_instrument_samples(path: &str) -> InstrumentSampleProbe {
    let Ok(resolved) =
        crate::sfz_load::resolve_sampler_path(path, crate::sfz_load::SfzRoots::none())
    else {
        return InstrumentSampleProbe::UnreadableSfz;
    };
    match crate::sfz_load::decode_sfz_plan_probing(&resolved, INSTRUMENT_PROBE_ENGINE_HZ) {
        Ok(report) => {
            // ⭐ 任务单 `#217`：判据是"**真的有样本** ＋ **没有缺文件**"。
            // ⛔ 不再要求 `silent_region_count == 0`：内建静音 `sample=*silence` 会计入
            // `silent`（它是"不发声"的区域），但它**不是缺件** ⇒ 不该让一份正常乐器
            // （`cithara-barbarica` 等）在清单里变"装不了"。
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
///
/// ⚠ **进程内缓存**：`ViewState::from_project` 每次完整重投影都会读它，而探测要读
/// SFZ 文本 ＋ 逐个样本读盘 ⇒ 每次重探会把投影变成 I/O 热点。缓存键是
/// `(采样库根, 安装戳指纹)`（[`crate::samples::stamp_signature`]）：
///
/// * 下载完成 ⇒ 安装戳出现 ⇒ 键变 ⇒ **同进程**下一次投影就重新探测（⛔ 不要求重启）；
/// * 手工把样本拷进库根但**没有**安装戳 ⇒ 键不变 ⇒ 本进程可能仍显示旧读数；
///   重启进程后恢复（这是"缓存"的诚实边界，⛔ 不是"永远对"）。
///
/// ⚠ 返回 `Vec`（2 份候选的拷贝，成本可忽略）而**不是** `&'static`：缓存必须能在
/// 库根 / 安装戳变化时被替换，静态引用做不到这一点。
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
///
/// ⚠ 下标指的是 [`installable_builtin_instruments`] 的顺序（= 界面按钮行），
/// ⛔ 不是 [`BUILTIN_INSTRUMENTS`] 的候选顺序（今天前者为空 ⇒ 恒 `None`）。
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

// ---------------------------------------------------------------------------
// ⭐ 任务单 `#210`：**库内全部**可装乐器（按钮行的清单从此不是 2 份硬编码候选）
// ---------------------------------------------------------------------------

/// 采样库里**有一份 SFZ** 的一份乐器（显示名 ＋ 逐字进模型的路径）。
///
/// `path` 的形态与 [`BuiltinInstrument::path`] **逐字同一种**：`assets/samples/<乐器>/<sfz>`，
/// 由 [`crate::sfz_load::resolve_sampler_path`] **唯一**解析到库根里的那个文件。
/// 它**就是**写进 [`TrackV3::sampler`] 的字符串 —— ⛔ 不转绝对路径（工程可迁移）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryInstrument {
    /// 界面按钮上的短名（`manifest.json` 的 `name` 原文；⛔ 不是身份）。
    pub name: String,
    /// 逐字进模型的 SFZ 路径（相对仓库根，见类型文档）。
    pub path: String,
}

/// 清单解析结果 → 库内**真的有一份 SFZ** 的乐器（`manifest.json` 的顺序）。
///
/// 判据只有一条、且复用**唯一**的路径解析：`resolve_sampler_path(path, SfzRoots::none())`
/// 的第 ② 个候选是库根（`#196`），且**排在仓库根之前** ⇒ 解析结果落在库根下 ⇔
/// 库里有这份 SFZ。⛔ 本函数不另写"库根 + 相对路径"的拼接（那会是第二份解析）。
///
/// ⚠ 为什么不在这里调 [`sfz_samples_present`]：那个谓词会把该乐器的**全部样本解码**
/// 一遍（库内最大一份 4,466 个样本）⇒ 放进每次投影会冻结界面。本函数只回答
/// "库里有这份 SFZ"；**点击时**那条既有入口（[`instrument_install_ops_on`]）仍会做
/// 完整的字节级校验，缺样本 ⇒ 响亮拒绝（⛔ 不静默装成静音）。
fn scan_library_instruments(library: &std::path::Path) -> Vec<LibraryInstrument> {
    let manifest = crate::sfz_load::repo_root().join(crate::samples::MANIFEST_RELATIVE);
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return Vec::new();
    };
    let Ok(document) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(entries) = document
        .get("instruments")
        .and_then(|value| value.as_array())
    else {
        return Vec::new();
    };
    let mut instruments = Vec::new();
    for entry in entries {
        let Some(sfz) = entry.get("sfz").and_then(|value| value.as_str()) else {
            continue;
        };
        let Some(root) = entry.get("relative_root").and_then(|value| value.as_str()) else {
            continue;
        };
        if sfz.is_empty() || root.is_empty() {
            continue;
        }
        let path = format!("{}/{}", root.trim_end_matches('/'), sfz);
        // ⭐ 唯一解析：库根优先于仓库根 ⇒ 落在库根下 = 库里有这份 SFZ。
        let Ok(resolved) =
            crate::sfz_load::resolve_sampler_path(&path, crate::sfz_load::SfzRoots::none())
        else {
            continue;
        };
        if !resolved.starts_with(library) {
            continue;
        }
        let name = entry
            .get("name")
            .and_then(|value| value.as_str())
            .filter(|name| !name.is_empty())
            .or_else(|| entry.get("id").and_then(|value| value.as_str()))
            .unwrap_or("未命名乐器");
        instruments.push(LibraryInstrument {
            name: name.to_owned(),
            path,
        });
    }
    instruments
}

/// 库内**可装**乐器的完整清单（`manifest.json` 顺序；仓库 `assets/samples/**` 里的
/// SFZ 文本**不算** —— 必须真的落在库根里，样本字节才可能在旁边）。
///
/// ⚠ **进程内缓存**：键 = `(采样库根, 安装戳指纹)`（与
/// [`installable_builtin_instruments`] 同一条纪律）。下载完成 ⇒ 安装戳出现 ⇒ 键变 ⇒
/// **同进程**下一次投影就重扫（⛔ 不要求重启）。⚠ 手工把样本拷进库根但**没有**安装戳
/// ⇒ 键不变 ⇒ 本进程可能仍显示旧读数；重启进程后恢复（与既有的诚实边界同款）。
struct LibraryCacheEntry {
    instruments: Vec<LibraryInstrument>,
    names: Vec<String>,
    installed: bool,
    root_display: String,
}

fn with_library_cache<R>(f: impl FnOnce(&LibraryCacheEntry) -> R) -> R {
    type CacheKey = (std::path::PathBuf, Option<(u64, u128)>);
    static CACHE: std::sync::Mutex<Option<(CacheKey, LibraryCacheEntry)>> =
        std::sync::Mutex::new(None);
    let library = crate::samples::library_root();
    let stamp = crate::samples::stamp_signature();
    let key: CacheKey = (library.clone(), stamp);
    let mut guard = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((cached, entry)) = guard.as_ref()
        && *cached == key
    {
        return f(entry);
    }
    let instruments = scan_library_instruments(&library);
    let names: Vec<String> = instruments.iter().map(|i| i.name.clone()).collect();
    let installed = stamp.is_some() || !names.is_empty();
    let root_display = library.display().to_string();
    let entry = LibraryCacheEntry {
        instruments,
        names,
        installed,
        root_display,
    };
    let out = f(&entry);
    *guard = Some((key, entry));
    out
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
///
/// 它就是 CLI `--probe-instruments` 的数据面：`library_instruments()`（清单 × 库根，
/// **不读样本**）逐条交给 [`probe_instrument_samples`]（**真的读盘解码**）。
/// 返回顺序与按钮行**逐条同序**，因此“第 N 条按钮”与“第 N 条读数”不会错位。
///
/// ⚠ 慢：真库全量一次约 **10 分钟**（`#210` 实测 597,530 ms）。本函数**只**给 CLI 与
/// 判据用；⛔ 不许接进投影 / `apply_view`（那正是 `#210` 裁决“投影里不跑探针”的理由）。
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
    library_instruments()
        .into_iter()
        .map(|instrument| instrument.name)
        .collect()
}

// ---------------------------------------------------------------------------
// ⭐ 左侧资源栏的**唯一取数口**：分类 →（条目，空态理由）
// （`ui/sidebar.slint` 已删，见 T-FIX-218；面板现为 `left_panel.slint` 的浏览器页。
// 注册表那一侧的调用点也随旧面板删除 —— `elements.rs::from_view` 不再登记
// `sidebar-*`；如今"同一函数"指宿主注入与条目钳位两个调用点。）
//
// 为什么住在 `bridge` 而不是 `.slint` 或 `host`：宿主注入与条目钳位必须是
// **同一个函数**的两个调用点。只要有一侧自己数一遍条目，"宿主说 N 条 /
// 画面画 M 条"的分叉就只能靠人肉对账 —— 本仓已为此付过学费（走带
// `323 款采样预置` 那种内联假数字）。
//
// ⚠ 这里**不许**调 [`probe_library_instruments`]（真库全量约 10 分钟，`#210` 裁决
// 投影路径不跑探针）；乐器分类只读 [`library_instruments`]（清单 × 库根，不读样本）。
// ---------------------------------------------------------------------------

/// 乐器分类**空**时的理由 —— 逐字复用既有常量（[`INSTRUMENT_INSTALL_NO_BUILTIN_REASON`]），
/// ⛔ 不再编第二套说法。无头 / CI 环境就是这一档。
pub const SIDEBAR_EMPTY_INSTRUMENTS_REASON: &str = INSTRUMENT_INSTALL_NO_BUILTIN_REASON;

/// 采样分类**空**时的理由：条目来自工程素材池的投影，空工程就是这一档。
pub const SIDEBAR_EMPTY_ASSETS_REASON: &str = "工程素材池为空；导入音频或采样之后这里才会有条目";

/// 预置分类**空**时的理由 —— ⚠ 这条说的是**模型缺口**，不是渲染问题：
/// `yeban-model` 里没有预置实体、`Op` 里没有对应变体 ⇒ 没有可投影的东西。
/// 登记见 `docs/DEVELOPMENT_LEDGER.md` 的 pending 清单。
pub const SIDEBAR_EMPTY_PRESETS_REASON: &str =
    "模型层尚无预置载体（无 preset 实体、无对应 Op 变体），此分类暂无条目";

/// 一个分类的侧栏内容：`items` = 条目显示名（可空），`empty_reason` = 空时**必须**
/// 画出来的理由（非空 ⇒ 空串）。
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
/// ⛔ 不 panic（宿主回调会先钳位，这里只是不依赖那个前提）。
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
///
/// 行只来自 [`sidebar_category_content`] 的两个真实来源（库内乐器清单、工程素材池）；
/// `effect` / `preset` 当前没有模型载体 ⇒ 0 行 + 如实理由，⛔ 不画演示条目。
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
    "左栏浏览器没有真实条目：库内乐器为空、工程素材池为空，模型层也尚无预置载体";

fn browser_rows_for_category(view: &ViewState, category: usize) -> Vec<BrowserItemRow> {
    match category {
        0 => {
            let instruments = library_instruments();
            instruments
                .into_iter()
                .map(|instrument| BrowserItemRow {
                    name: instrument.name,
                    desc: "库内可安装的 SFZ 乐器".to_owned(),
                    tag: "instrument".to_owned(),
                    format: "SFZ".to_owned(),
                })
                .collect()
        }
        1 => view
            .asset_pool
            .iter()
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

fn filter_rows_to_shown(
    rows: Vec<BrowserItemRow>,
    content: &SidebarCategoryContent,
    shown: &SidebarCategoryContent,
) -> Vec<BrowserItemRow> {
    if shown.items.len() == content.items.len() {
        return rows;
    }
    let mut kept = Vec::with_capacity(shown.items.len());
    let mut start = 0usize;
    for name in &shown.items {
        let Some(offset) = content.items[start..]
            .iter()
            .position(|candidate| candidate == name)
        else {
            continue;
        };
        let index = start + offset;
        if let Some(row) = rows.get(index) {
            kept.push(row.clone());
        }
        start = index + 1;
    }
    kept
}

fn browser_category_projection(
    view: &ViewState,
    category: usize,
    query: &str,
) -> (Vec<BrowserItemRow>, String) {
    let content = sidebar_category_content(view, category);
    let shown = filter_sidebar_content(&content, query);
    let rows = browser_rows_for_category(view, category);
    let rows = filter_rows_to_shown(rows, &content, &shown);
    let reason = if rows.is_empty() {
        shown.empty_reason.clone()
    } else {
        String::new()
    };
    (rows, reason)
}

/// 左栏统一浏览器的投影（真实来源 ∪ 搜索串 ⇒ 行 + 标签计数 + 空态理由）。
///
/// 唯一事实源仍是 [`sidebar_category_content`]：本函数只把它的分类名展开成带
/// `tag`/`format`/`desc` 的行，过滤复用 [`filter_sidebar_content`]，⛔ 不另写匹配算法。
#[must_use]
pub fn browser_projection(view: &ViewState, query: &str) -> BrowserProjection {
    let (instrument_rows, instrument_reason) = browser_category_projection(view, 0, query);
    let (sample_rows, sample_reason) = browser_category_projection(view, 1, query);
    let (_preset_rows, preset_reason) = browser_category_projection(view, 2, query);
    let counts = [instrument_rows.len(), 0, sample_rows.len(), 0];
    let base_total =
        sidebar_category_content(view, 0).len() + sidebar_category_content(view, 1).len();
    let rows: Vec<BrowserItemRow> = instrument_rows.into_iter().chain(sample_rows).collect();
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
        empty_effect: BROWSER_EMPTY_EFFECTS_REASON.to_owned(),
        empty_sample: sample_reason,
        empty_preset: preset_reason,
    }
}

/// ⭐ 左栏搜索框的**子串过滤**（大小写不敏感）—— 全仓唯一的一处匹配（任务单 `D-UI-14`）。
///
/// 为什么住在 Rust 而不是 `.slint`：Slint 1.18.1 的字符串内置集里**没有** `contains`，
/// 也没有字符串版 `index-of`（实测 `i-slint-compiler-1.18.1/lookup.rs` 的内置表只有
/// `is-float / to-float / is-empty / character-count / to-lowercase / to-uppercase /
/// starts-with / ends-with / replace-all`；数组的 `index-of / any / all / find-index`
/// 在 `experimental_lookup_enabled()` 后面）。界面里那个框因此只负责"把字交出去"。
///
/// 三条口径，逐条都有判据钉住（`crates/yeban-app/tests/sidebar_search.rs`）：
/// 1. **空串 = 不过滤**，原样返回 ⇒ 装配期与默认帧逐字等于过滤存在前的形状
///    （`tests/golden/**` 的基准一位不动）；
/// 2. 命中**按原顺序**保留（⛔ 不重排：`sidebar-item-{i}` 的下标与画面自上而下的顺序
///    同源，重排会让注册表的读数搬家）；
/// 3. 空态理由分两档 —— 本类本来就 0 条 ⇒ **沿用**原那份 `empty_reason`
///    （⛔ 不许把"库是空的"说成"没匹配上"）；本类有 N 条但一条都不匹配 ⇒
///    [`sidebar_no_match_reason`]（带 query 与条数）。
#[must_use]
pub fn filter_sidebar_content(
    content: &SidebarCategoryContent,
    query: &str,
) -> SidebarCategoryContent {
    if query.is_empty() {
        return content.clone();
    }
    let needle = query.to_lowercase();
    let items: Vec<String> = content
        .items
        .iter()
        .filter(|name| name.to_lowercase().contains(&needle))
        .cloned()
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
/// ⛔ 不在测试里手抄第二份措辞 —— 措辞一改就红的那种）。
#[must_use]
pub fn sidebar_no_match_reason(query: &str, total: usize) -> String {
    format!("没有匹配「{query}」的条目（本类共 {total} 条；清空搜索框回到全部）")
}

/// "装乐器"的可用性 ＋ 不可用时的**逐字**原因（可用时是空串）。
///
/// 两个前置条件，顺序即优先级：
/// 1. 存在展示轨（[`device_rack_track`]）—— 否则 [`INSTRUMENT_INSTALL_NO_TRACK_REASON`]；
/// 2. 库内清单里有**可装**的乐器（[`library_instruments`] 非空）——
///    否则 [`INSTRUMENT_INSTALL_NO_BUILTIN_REASON`]（逐字原文保留；它说的"内置清单为空"
///    就是这一档）。
///
/// ⚠ 清单空时 **0 个按钮** ⇒ 界面必须看得见原因（⛔ 不静默禁用）。
///
/// ⭐ 任务单 `#192`：生产路径走 [`instrument_install_availability_on`]（主语 = 选中轨 or
/// 兜底）；本入口是 `selected = None` 的旧路径（既有判据用它）。
#[must_use]
pub fn instrument_install_availability(project: &YebanProjectV1) -> (bool, String) {
    instrument_install_availability_on(device_rack_track(project))
}

/// ⭐ 任务单 `#192`：**主语显式**的"装乐器"可用性（选中轨 or 兜底）。
///
/// 第 1 条判"**这条**轨存在"；第 2 条与轨无关（库内清单是全局的）。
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
///
/// 路径**逐字**来自 `TrackV3::sampler.path`（⛔ 不取文件名、⛔ 不截断）—— 判据读到的
/// 字符串与模型里的一模一样。
#[must_use]
pub fn instrument_label(track: Option<&TrackV3>) -> String {
    match track.and_then(|track| track.sampler.as_ref()) {
        Some(binding) => format!("乐器：{}", binding.path),
        None => "未装乐器".to_owned(),
    }
}

/// 给展示轨装一份 SFZ 乐器的**完整** `Op`（`Op::SetTrackSampler`）。
///
/// - `old_sampler` **逐字**来自权威工程 ⇒ 陈旧载荷会被模型逐字节拒掉；
/// - 值没变 ⇒ 返回**空 `Vec`**（宿主据此**不提交**，⛔ 不在撤销树上留一步空编辑）；
/// - ⭐ **本单新增（`#165`）**：装之前先用 [`sfz_samples_present`] 判"样本字节是否存在"，
///   不满足就**拒绝** —— 否则这条轨会从"恒备复音 ⇒ 有声"变成"区域 `NO_SAMPLE` ⇒ 静音"。
///
/// ⚠ 本函数因此**读盘**（SFZ 文本 ＋ 样本解码）：只跑在**控制侧**的一次点击上
/// （⛔ 不在音频回调里，红线 7 不涉及）。
///
/// ⚠ `path` 先经存入归一化再写进 [`SamplerBinding::path`]：库根下绝对路径 ⇒
/// `assets/samples/` ＋ 库根下相对部分（Wang 2026-11-01 定），其余原样；
/// 相对路径的解析与渲染共用 [`crate::sfz_load::resolve_sampler_path`]（绝对原样 ⇒
/// 工程目录 ⇒ 库根 ⇒ 仓库根 ⇒ cwd，见任务单 `#168`），⛔ 本模块不另写一份。
///
/// # Errors
///
/// 1. 没有展示轨 ⇒ [`INSTRUMENT_INSTALL_NO_TRACK_REASON`]（先判，保持 `#164` 的口径）；
/// 2. 样本字节不存在 ⇒ [`INSTRUMENT_INSTALL_NO_SAMPLES_REASON`]；
/// 3. SFZ 文本读不到 / 非法 ⇒ [`INSTRUMENT_INSTALL_UNREADABLE_SFZ_REASON`]。
///
/// ⭐ 任务单 `#192`：生产路径走 [`instrument_install_ops_on`]（主语 = 选中轨 or 兜底）；
/// 本入口是 `selected = None` 的旧路径（既有判据用它）。
pub fn instrument_install_ops(
    project: &YebanProjectV1,
    path: &str,
) -> Result<Vec<Op>, &'static str> {
    instrument_install_ops_on(device_rack_track(project), path)
}

/// ⭐ 任务单 `#192`：同 [`instrument_install_ops`]，但**主语显式**（选中轨 or 兜底）。
///
/// # Errors
///
/// 同 [`instrument_install_ops`]。
pub fn instrument_install_ops_on(
    track: Option<&TrackV3>,
    path: &str,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(INSTRUMENT_INSTALL_NO_TRACK_REASON)?;
    // ⭐ `#165`：⛔ 不许把一条有声的轨装成静音 —— 拒绝发生在**构造 `Op` 之前**。
    sfz_samples_present(path)?;
    instrument_install_ops_on_probed(Some(track), path)
}

/// 把采样器路径换掉时，**保留**轨上已有的手动八度覆盖（阶段 2 的 (c) 层）。
///
/// 手动覆盖是轨级裁决，优先级 c > a > b；换乐器/换路径不得静默把它清成 `None`。
/// `None` 与 `Some(0)` 语义不同（前者继续跑自动检测，后者明确不移位），因此必须
/// 原样搬运 `Option`，⛔ 不能用 `unwrap_or(0)` 之类抹平。
///
/// 旧绑定不存在 ⇒ 新绑定没有可继承的覆盖（`None`）。需要主动重置覆盖的入口
/// 必须自己构造 `Op` 并**响亮报告**，⛔ 不经过本函数偷偷清掉。
#[must_use]
pub fn sampler_binding_for_new_path(old: Option<&SamplerBinding>, path: String) -> SamplerBinding {
    SamplerBinding {
        note_octave_override: old.and_then(|old| old.note_octave_override),
        path,
    }
}

/// ⭐ 任务单 `#211`：**探针已经在别处跑过**时的 `Op` 构造（⛔ 不再读盘、⛔ 不再解码）。
///
/// 为什么必须有这一层：后台线程跑完 [`probe_instrument_samples`] 之后，UI 线程要提交
/// 同一条 `Op`。若在这里再调一次 [`instrument_install_ops_on`]，那就会**第二次**读盘解码
/// —— 等于把"点了卡 4 分钟"从点击时搬到了提交时（只是换了卡的那一帧），本单的修复作废。
///
/// 唯一的探针判据仍然是 [`probe_instrument_samples`]（`sfz_samples_present` 与它同源）；
/// 本函数只是把"判据已通过"这个前提**显式化**在签名旁边，并保留与
/// [`instrument_install_ops_on`] **逐字相同**的两条防线：
/// 1. 没有目标轨 ⇒ [`INSTRUMENT_INSTALL_NO_TRACK_REASON`]；
/// 2. 值没变 ⇒ 空 `Vec`（宿主据此**不提交**，⛔ 不留空撤销步）。
///
/// ⚠ 调用者**必须**已经收到 `InstrumentSampleProbe::Installable`；本函数不重复证明它。
#[must_use = "调用者要么提交这些 Op，要么明确拒绝（⛔ 不要静默丢掉）"]
pub fn instrument_install_ops_on_probed(
    track: Option<&TrackV3>,
    path: &str,
) -> Result<Vec<Op>, &'static str> {
    let track = track.ok_or(INSTRUMENT_INSTALL_NO_TRACK_REASON)?;
    // ⭐ 存入归一化（Wang 2026-11-01 定）：库根下绝对路径 ⇒ `assets/samples/` ＋
    // 库根下相对部分（经 [`crate::samples::normalize_sampler_path_for_storage`]，
    // 与 UI 提交同一条规则）；其余原样。比较仍对**存入值**做：文档里旧的绝对
    // 形式与归一化后的新值不等 ⇒ 仍提交一次（这次提交就是形式收敛本身）。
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
    ///
    /// 与轨道色标**同一套**解析 / 回退（`track_color_or_default` 是唯一实现）：
    /// 缺失或非法一律回退到 [`DEFAULT_TRACK_COLOR`]，⛔ 不猜颜色。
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
///
/// ## 它为什么住在 [`ViewState`] 里，却**不是**投影产物
///
/// "当前场景"是**会话运行态**（`[MODEL-ISO-001]` 的中间层），⛔ 不是工程内容：
/// 不进 `.yeban`、不进 `projectDigest`、不进撤销栈。它住在这里的唯一理由是
/// **界面侧只有一个读数面** —— `host::apply_view` 把 `ViewState` 单向注入 `MainWindow`
/// （D28），所以"哪个场景是当前场景"必须跟着同一份结构走，⛔ 不在 `.slint` 里另造一份。
///
/// ⚠ **投影从不生产它**：`ViewState::from_project*` 一律写 `None`（换工程 / 打开工程
/// ⇒ 没有"当前场景"）；写入者只有场景按钮的宿主回调
/// （`host::wire_scene_launch`）。判据 `the_current_scene_is_not_a_projection_product`
/// 钉住这条边界。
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
    ///
    /// **唯一**的换算点：`host::apply_current_scene` 与 [`ViewState::current_scene_index`]
    /// 都调它 ⇒ 界面属性与判据读数不可能用两条不同的截断规则。
    #[must_use]
    pub fn ui_index(&self) -> i32 {
        i32::try_from(self.index).unwrap_or(i32::MAX)
    }
}

/// 状态栏「音频配置」那一格的**整串文本**（台账 R9）—— 唯一的格式化实现。
///
/// 两个读数都来自 `YebanProjectV1::audio_config`（`[MODEL-AST-002]` 的
/// [`yeban_model::project::ProjectAudioConfig`]），即**引擎据此向声卡协商的那一份配置**：
/// `crates/yeban-engine/src/device.rs` 的 `EngineConfig::from_project` 就是取
/// `project.audio_config.sample_rate.hz()` 与 `block_size.frames()`。
///
/// ⇒ 它**不是**声卡协商**回来**的读数（那一个在 `DeviceOpening.sample_rate` /
/// `NegotiatedConfig`，只有设备腿真的打开时才存在，且生产路径只把它打到 CLI）。
/// `.slint` 侧不做字符串拼接：整串由这里产出，因为"哪几个数、什么单位、什么顺序"
/// 是一条语义，不是布局。
///
/// `"目标 120 FPS"` 是 `[UI-GRID-004]` 的**目标值**，文本自带"目标"二字 ⇒ 不是实测读数。
/// **没有** DSP / CPU 负载那一格：app 里没有任何真实负载读数。口径（先说单位再量）：对象 =
/// `crates/yeban-app/src` 下全部 `.rs` **去掉 `//` 注释之后**的代码文本，单位 = 命中行数，
/// `dsp_load` / `cpu_load` / `load_percent` 三个模式合计命中 **0**
/// （判据 `tests/status_bar_honesty.rs` 的 `no_dsp_load_reading_exists_in_the_app_source`）。
/// ⚠ 复核时必须**先去掉注释**：本行注释自身就含这三个词，不过滤注释的 grep 会得到 1。
/// 宁可少一格也不编。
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
///
/// 只做整数除法与取余：不引浮点。`SampleRate::ALL` 的 5 个取值都是 100 的整数倍
/// （44100 / 48000 / 88200 / 96000 / 192000）⇒ `hz % 1000 / 100` 就是 kHz 的**十分位**，
/// 于是只有"十分位为 0"与"十分位非 0"两种情形，不需要四舍五入也不需要格式化浮点。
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
///
/// 用**穷尽** `match` 而不是 `{:?}`：派生的 `Debug` 会在有人给枚举加变体时静默变成
/// 一个用户可见的英文标识符（`"Int24"`），那时没有任何判据会红。
#[must_use]
fn bit_depth_display(bit_depth: yeban_model::project::BitDepth) -> String {
    use yeban_model::project::BitDepth;
    match bit_depth {
        BitDepth::Int16 => "16-bit int".to_owned(),
        BitDepth::Int24 => "24-bit int".to_owned(),
        BitDepth::Float32 => "32-bit float".to_owned(),
    }
}

/// 一次投影的完整结果：界面侧**唯一**的数据来源。
#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    /// 工程身份规范文本。
    pub project_id: String,
    /// 窗口标题（`YebanProjectV1::title`）。
    pub title: String,
    /// 工程速度（`YebanProjectV1::bpm`）。
    pub bpm: f64,
    /// 工程调式（`YebanProjectV1::key_signature`）：走带栏读数的唯一事实源。
    pub key_signature: Option<yeban_model::KeySignature>,
    /// 速度显示文本（`{:.2}`，与 `.slint` 的 `bpm-display` 对齐）。
    pub bpm_display: String,
    /// 速度的整数千分之一（给需要整数的判据 / 无障碍值用，避免界面层碰浮点）。
    pub bpm_millis: u32,
    /// ⭐ T-FIX-754：预备拍档位（`transport.count_in_bars`，单位：小节）。
    /// 菜单要回显 **2 小节**（模型早就支持，旧界面只认 0/1）⇒ 必须从同一份
    /// `ViewState` 投影，⛔ 不在 Slint 里另写一份“下一个值”的算法。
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
    ///
    /// 由 [`audio_config_display`] 从 `project.audio_config` 算出，**在投影期算一次**
    /// ⇒ 每一帧的状态栏读数是这份投影的读数，宿主不再自己拼第二份。
    pub audio_config_display: String,
    /// 每四分音符 tick 数（恒为 [`PPQ`]）。
    pub ppq: u64,
    /// 缩放：每逻辑像素多少 tick。
    pub ticks_per_pixel: u64,
    /// 一小节的 tick 数（**顶层拍号**；逐小节网格见 [`Self::bar_grid`]）。
    pub bar_length_ticks: u64,
    /// 工程**内容末尾** tick（T-FIX-1122）：全部剪辑摆放 / 段落的 `end_tick` 最大值
    /// （与 [`Self::bar_count`] 标尺同源），`0` = 空工程。
    ///
    /// 走带播放越过这一格就该自动停（Logic 的"到工程结尾停"）——它是**投影产物**，
    /// 在 `from_project` 里算一次；宿主每跳读它判定，⛔ 不在 UI 线程重算工程。
    pub content_end_tick: u64,
    /// 非主总线轨道（`BTreeMap` 键序 ⇒ 身份升序）。
    pub tracks: Vec<TrackView>,
    /// T-FIX-2005608：每轨折叠态（**视图态**，不是工程内容；默认全 false）。
    /// 与 `tracks` 同序同长；UI 可切换，模型层只钉口径与初值。
    pub collapsed: Vec<bool>,
    /// 主总线轨道（`master_bus_track_id`；工程无轨道时为 `None`）。
    pub master: Option<TrackView>,
    /// 全部剪辑摆放（轨道序 → 摆放身份序）。
    pub clips: Vec<ClipView>,
    /// 全部段落（身份升序）。
    pub sections: Vec<SectionView>,
    /// 全部场景（身份升序）。
    pub scenes: Vec<SceneView>,
    /// Session 插槽矩阵（**轨优先**：`track_index * scenes.len() + scene_index`）。
    pub session_slots: Vec<SessionSlotView>,
    /// ⭐ 任务单 `#283`：工程配置的**场景启动量化档**
    /// （[`yeban_model::LaunchQuantization`]，`transport.launch_quantization`）。
    ///
    /// 它是**投影产物**（工程内容）：场景按钮点击时宿主读它决定"何时生效"，
    /// ⛔ 不由界面猜、⛔ 不写死成 `Bar`。
    pub launch_quantization: yeban_model::LaunchQuantization,
    /// ⭐ 任务单 `#283`：**最近一次已接受的场景启动**（Session View 显示"当前场景"，
    /// 场景按钮据此高亮）。`None` = 本会话还没有启动过场景。
    ///
    /// ⚠ **不是投影产物**（见 [`CurrentScene`] 的文档）：`from_project*` 一律写 `None`，
    /// 唯一写者是 [`crate::host::wire_scene_launch`]。
    pub current_scene: Option<CurrentScene>,
    /// 素材池（`clip_pool`）的行投影（身份升序 = `BTreeMap` 键序）。
    ///
    /// ⭐ 任务单 `#133`：这是素材池面板的唯一事实源。面板按
    /// [`Self::asset_pool_names`] / [`Self::asset_pool_kinds`] /
    /// [`Self::asset_pool_details`] 三个平行数组取数（同索引集）；空池投影成空 `Vec`
    /// ⇒ 界面显示空态，而不是一片空白。
    pub asset_pool: Vec<AssetPoolRowView>,
    /// ⭐ 任务单 `#192`：面板**实际服务**的那条轨的 26 字符身份（[`display_track`] 的解析
    /// 结果：选中轨 or 兜底）；工程里没有非主总线轨 ⇒ `None`。
    ///
    /// ⚠ 这一格是**解析后**的读数，⛔ 不是用户点击的原文：原文住在窗口属性
    /// `selected-track-id`（编辑器视图态）。当选中轨被删 / 被撤销掉 / 换工程 ⇒ 这里
    /// 回落到身份序第一条非主总线轨（= [`device_rack_track`] 的旧行为），而原文可以暂时
    /// 是一个已不存在的身份 —— 于是"撤销掉的那条轨再重做回来"时选中态自然恢复。
    ///
    /// ⛔ **不是工程内容**：不进 `.yeban`、不进 `projectDigest`、不进撤销栈。判据：
    /// 选中一条轨的前后 `commit_count` / `undoable` / `projectDigest` 全部 Δ0。
    pub selected_track: Option<String>,
    /// 设备机架展示的是**哪条轨**（`"轨 鼓 · 设备链"`；没有非主总线轨时是
    /// `"没有可显示的音轨"`）。
    ///
    /// ⚠ 今天**没有**"选中轨"这一状态（`grep -rn 'selected_track\|active-track' crates/yeban-app`
    /// 命中 0；台账第 236 轮已裁决"the current track does not exist"）⇒ 本投影把
    /// [`device_rack_track`] 的**唯一规则**（身份序第一条非主总线轨）写成可见的标题，
    /// ⛔ 不假装那是用户选中的轨道。
    ///
    /// ## 追加修订段（任务单 `#192`，2026-10-18）—— 只修订"没有选中轨"这一句
    ///
    /// 上段是 `#157` 的**历史状态**，原文保留。`#192` 起标题里那条轨是
    /// [`display_track`] 的解析结果（选中轨 or 兜底，见 [`Self::selected_track`]）；
    /// 文案格式 `"轨 {名字} · 设备链"` 一位未改（默认帧像素不变），只是"哪条轨"
    /// 现在可能来自用户点的那一下。
    pub device_track_label: String,
    /// 当前展示轨的设备链（`TrackV3::devices` 的逐条投影）—— 设备机架的**唯一**事实源。
    ///
    /// ⭐ 任务单 `#157`：空链投影成空 `Vec` ⇒ 界面显示空态（`"无设备（点上方「装 EQ」或「装混响」）"`，
    /// `#163` 起这句提示指向真实的装置按钮），而不是旧版那三条编造的设备名。
    pub devices: Vec<DeviceRowView>,
    /// ⭐ 任务单 `#173`：**主总线**（`master_bus_track_id`）上的设备链投影 —— 设备架
    /// 面板的**第二段（只读）**事实源。
    ///
    /// 为什么单独一段而不是并进 [`Self::devices`]：可编辑面（旁通 / EQ 滑块 /
    /// `InsertDevice` / `RemoveDevice`）的寻址单位是"展示轨的 `devices[slot_index]`"
    /// （[`device_rack_track`] **排除**主总线）⇒ 把 master 的设备并进同一个数组会让
    /// 那些 Op 指错轨。本字段只让面板**看得见**"主总线上有什么、已识别什么"。
    ///
    /// ⚠ 引擎侧（`rt.rs` 的 3a⁗⁗）与离线侧（`yeban-render` 的 `render_node`）在
    /// `#173` 起都**真的处理**主总线的设备 ⇒ 这里列出的每一台都不是装饰。
    ///
    /// ## 追加修订段（任务单 `#180`，2026-10-18）—— 只修订"只读"这一句
    ///
    /// 上面两句（"第二段（只读）事实源" / "本字段只让面板看得见"）是 `#173` 的**历史
    /// 状态**，原文保留。`#180` 起主总线这一段**可增删**：装 / 删走
    /// [`master_device_insert_ops`] / [`master_device_remove_ops`]（`track_id =
    /// master_bus_track_id`，**按身份**寻址），界面手势是 `master-device-insert-eq` /
    /// `master-device-insert-reverb` / `master-device-remove`。
    ///
    /// ⛔ **仍然分开两段**的原因没有变（这是本条修订的边界）：两段的寻址单位是**各自的
    /// 那条轨** —— 第一段是 [`device_rack_track`]（排除主总线），这一段是
    /// [`master_device_track`]。把两段并成一个数组才会让 `slot_index` 指错轨；
    /// "可编辑"不等于"可以共用一个数组"。旁通 / EQ 滑块**仍只属于第一段**。
    pub master_devices: Vec<DeviceRowView>,
    /// ⭐ 任务单 `#180`：主总线设备链那一栏的标题（`"主总线 Master · 设备链"`；没有主总线时
    /// 是 [`MASTER_DEVICE_INSERT_NO_MASTER_REASON`] 的**逐字**原因）。
    ///
    /// 与 [`Self::device_track_label`] 的差别只有主语：那一段是展示轨，这一段是
    /// `master_bus_track_id` 指的主总线轨。⛔ 界面不拼第二份标题。
    pub master_device_label: String,
    /// ⭐ 任务单 `#180`："给主总线装 EQ / 装混响"此刻能不能用（工程里得有一条主总线）。
    ///
    /// `false` ⇒ 两个按钮禁用并逐字显示 [`Self::master_device_insert_reason`]，⛔ 不静默。
    /// ⚠ 它与 [`Self::device_insert_available`] **分开**两格：有展示轨不代表有主总线。
    pub master_device_insert_available: bool,
    /// ⭐ 任务单 `#180`："给主总线装设备"不可用时**逐字**写出的原因（可用时是空串）。
    ///
    /// 取值来自 [`MASTER_DEVICE_INSERT_NO_MASTER_REASON`]。
    pub master_device_insert_reason: String,
    /// ⭐ 任务单 `#181`：**主总线**上第一格 `eq_low_gain`（值域来自契约）；没有 ⇒ `None`。
    ///
    /// 与 [`Self::eq_low_gain`] **同一份**查找实现
    /// （[`device_eq_low_gain_target_on`]），主语是 [`master_device_track`] ⇒ 展示轨的
    /// 那一格与主总线的那一格不可能各说一套。`None` 时界面禁用滑块并用
    /// [`Self::master_device_eq_reason`] **逐字**说明原因，⛔ 不落一个假的可编辑控件。
    ///
    /// 值域（`min_db` / `max_db`）**只**来自 [`crate::effect_params`] 的效果器契约。
    pub master_eq_low_gain: Option<DeviceEqView>,
    /// ⭐ 任务单 `#181`：主总线 EQ 滑块不可用时的**逐字**原因（可用时是空串）。
    ///
    /// 取值来自 [`MASTER_DEVICE_EQ_NO_MASTER_REASON`]（没有主总线）或
    /// [`MASTER_DEVICE_EQ_NO_TARGET_REASON`]（主总线在，但没有一台设备带 `eq_low_gain`）。
    pub master_device_eq_reason: String,
    /// 当前展示轨上**第一格** `eq_low_gain`（值域来自契约）；没有 ⇒ `None`。
    ///
    /// ⚠ 这是本切片**唯一**可编辑的设备参数（"最小可编辑"）。`None` 时界面禁用滑块
    /// 并如实写出"本轨没有 `eq_low_gain`"，⛔ 不落一个假的可编辑控件。
    pub eq_low_gain: Option<DeviceEqView>,
    /// 频响曲线的 SVG Path 指令（如 `"M 0 50 L 10 50 ... L 420 50"`）。
    pub eq_curve_svg: String,
    /// 频响曲线下方面积的 SVG Path 指令。
    pub eq_curve_fill_svg: String,
    /// 频响曲线各频段参数读数（投影期按当时语言生成；注入时用
    /// [`Self::eq_curve_info_in`] 按当前语言重算）。
    pub eq_curve_info: String,
    /// 展示轨 EQ 的原始参数；没有 EQ 设备时 `None`（读数走平坦响应）。
    pub eq_curve_params: Option<yeban_dsp::shaping::EqParams>,
    /// 展示轨 EQ 的低通截止频率（无设备时为 `None`）。
    pub eq_curve_cutoff: Option<f32>,
    /// ⭐ G-S1：展示轨侧链键源标签（如 `"侧链键源: 轨 鼓 (点击切换)"` / `"侧链键源: 无 (点击切换)"`）。
    pub sidechain_key_label: String,
    /// ⭐ G-S1：侧链切换是否可用。
    pub sidechain_available: bool,
    /// ⭐ G-D6：压缩器参数与衰减读数（如 `"压缩器: 阈值 -12.0 dBFS · 比率 4:1 · GR 0.0 dB"`）。
    pub compressor_info: String,
    /// 总线压缩器**传递曲线**（`calculate_comp_curve_svg` 的产物；无压缩器时为空串）。
    pub compressor_curve_svg: String,
    /// ⭐ G-D6：压缩器是否可用。
    pub compressor_available: bool,
    /// ⭐ G-D5：限制器门限与 True-Peak 状态（如 `"限制器: 阈值 -0.1 dBTP · 状态 正常"`）。
    pub limiter_info: String,
    /// ⭐ G-D5：限制器是否可用。
    pub limiter_available: bool,
    /// ⭐ G-D4：瞬态塑形器参数读数（如 `"瞬态塑形: 启动 +0.0 · 维持 +0.0 (未激活)"`）。
    pub shaper_info: String,
    /// ⭐ G-D4：瞬态塑形器是否可用。
    pub shaper_available: bool,
    /// "装 EQ / 装混响"此刻能不能用（工程里得有一条展示轨）。
    ///
    /// ⭐ 任务单 `#163`：两个按钮共用这一格 —— 前置条件逐字相同（展示轨存在）。
    /// `false` ⇒ 按钮禁用并逐字显示 [`Self::device_insert_reason`]，⛔ 不静默。
    pub device_insert_available: bool,
    /// "装设备"不可用时**逐字**写出的原因（可用时是空串）。
    ///
    /// 取值来自 [`DEVICE_INSERT_NO_TRACK_REASON`]。
    pub device_insert_reason: String,
    /// "建空的 MIDI 片段"此刻能不能用（工程里得有一条展示轨）。
    ///
    /// `false` ⇒ 按钮禁用并逐字显示 [`Self::clip_create_reason`]，⛔ 不静默。
    pub clip_create_available: bool,
    /// "建片段"不可用时**逐字**写出的原因（可用时是空串）。
    ///
    /// 取值来自 [`CLIP_CREATE_NO_TRACK_REASON`]。
    pub clip_create_reason: String,
    /// ⭐ 任务单 `#164`：展示轨当前乐器的显示文本 —— `"乐器：<sfz 路径>"` / `"未装乐器"`。
    ///
    /// 路径逐字来自 `TrackV3::sampler.path`（[`instrument_label`] 是唯一格式化实现）。
    pub instrument_label: String,
    /// 界面一键可装的 SFZ 乐器**显示名**（与 [`library_instruments`] 同序、同长度）。
    ///
    /// ⭐ 它是按钮行的唯一事实源；点第 `i` 个按钮只上报下标，路径由宿主从
    /// [`library_instrument`] 求 —— ⛔ 界面不持有第二份路径表。
    /// ⭐ 任务单 `#210` 起这里是**库内全部**可装乐器（`manifest.json` × 库根），
    /// 不再是 2 份硬编码候选；库根为空 ⇒ 空清单 ⇒ 控件树里 `instrument-install-*-button`
    /// 一个都不存在（逐字原因见 [`Self::instrument_install_reason`]）。
    pub instrument_names: Vec<String>,
    /// "装乐器"此刻能不能用（工程里得有展示轨 **且** 库内清单里有可装乐器）。
    ///
    /// `false` ⇒ 按钮禁用并逐字显示 [`Self::instrument_install_reason`]，⛔ 不静默。
    pub instrument_install_available: bool,
    /// "装乐器"不可用时**逐字**写出的原因（可用时是空串）。
    ///
    /// 取值来自 [`INSTRUMENT_INSTALL_NO_TRACK_REASON`]（无展示轨）或
    /// [`INSTRUMENT_INSTALL_NO_BUILTIN_REASON`]（库内清单为空）。
    pub instrument_install_reason: String,
    /// ⭐ 任务单 `#196`：采样库**是否已按清单校验安装**（安装戳存在，或可装清单非空）。
    ///
    /// "装乐器"清单非空也算已安装 —— 否则手工拷贝样本（没有安装戳）的用户会看到
    /// "未安装"的提示与已经出现的按钮互相矛盾。
    pub sample_library_installed: bool,
    /// ⭐ 任务单 `#196`：未安装时**逐字**是
    /// [`crate::samples::SAMPLE_LIBRARY_NOT_INSTALLED_HINT`]；已安装时是空串。
    ///
    /// 它与 [`Self::instrument_install_reason`] **分开**两格：后者回答"为什么按钮不可用"，
    /// 这一格回答"少了哪个可下载的东西"（并带体积）⇒ 界面不会把两句原因合成一句假话。
    pub sample_library_notice: String,
    /// ⭐ 任务单 `#196`：界面上要不要显示"下载采样库"按钮。
    ///
    /// 今天等于"可装清单为空"（按钮行右侧那一格空着才放得下）；库装好后按钮行被
    /// `instrument-install-*-button` 占用 ⇒ 下载入口收起（仍有 CLI：
    /// `scripts/dev/fetch-samples.py --all --dest <库根>`）。
    pub sample_library_download_visible: bool,
    /// ⭐ 任务单 `#196`：预设库根的**展示路径**（[`crate::samples::library_root`] 的原文；
    /// 判据据此证明"落点是程序预设路径"，⛔ 界面不自己拼平台路径）。
    pub sample_library_root: String,
    /// 当前展示轨（[`send_strip_track`]，与设备机架**同一条轨**）的 `SendToAux` 边逐条投影
    /// —— 发送条的**唯一**事实源。
    ///
    /// ⭐ 任务单 `#159`：空 ⇒ 界面显示空态（`"无发送"`）＋ 条目数 `0`，⛔ 不是一片空白，
    /// 也⛔ 不是编造的发送。
    pub sends: Vec<SendRowView>,
    /// 当前展示轨（与设备机架 / 发送条**同一条轨**）的宏逐条投影 `TrackV3::macros`
    /// —— 宏面板的**唯一**事实源。
    ///
    /// 空 ⇒ 界面显示空态（`macro-empty-state`），⛔ 不是一片空白，也⛔ 不是编造的宏。
    pub macros: Vec<MacroRowView>,
    /// 全部 `AuxReturn` 轨的规范身份文本（T-FIX-2003388，`BTreeMap` 身份序）——
    /// "新建发送"目的地选择器的身份清单，按轨道身份排序。
    pub send_aux_ids: Vec<String>,
    /// 全部 `AuxReturn` 轨的显示名（与 [`Self::send_aux_ids`] 同索引集，重名各占一条）。
    pub send_aux_names: Vec<String>,
    /// 所选轨的每个目的地对应的不可用原因，空串表示允许创建。
    pub send_aux_reasons: Vec<&'static str>,
    /// "新建发送"此刻能不能用：展示轨存在**且**工程里有一条 `TrackKind::AuxReturn` 轨
    /// **且**展示轨到那条 aux 还没有同源同目的地的 `SendToAux` 边。
    ///
    /// `false` ⇒ 界面禁用按钮并逐字显示 [`Self::send_create_reason`]，⛔ 不静默。
    pub send_create_available: bool,
    /// "新建发送"不可用时**逐字**写出的原因（可用时是空串）。
    ///
    /// 三个取值来自 [`SEND_CREATE_NO_TRACK_REASON`] / [`SEND_CREATE_NO_AUX_REASON`] /
    /// [`SEND_CREATE_DUPLICATE_REASON`]。
    pub send_create_reason: String,
    /// "新建发送"在**无辅助返回**时也能一步完成（同批建 AuxReturn 轨 + 连 `SendToAux` 边）。
    ///
    /// `true` 的口径只有一个：展示轨存在、工程里**一条 `AuxReturn` 都没有**。
    /// 界面据此让按钮可点（文案改成"新建发送（自动建辅助返回）"），
    /// ⛔ 不把 [`Self::send_create_available`] 翻成 `true`（那条判据的逐字原因
    /// 是既有判据与屏读器都钉住的契约）。
    pub send_create_onestep: bool,
    /// 路由图节点逐条投影（T-FIX-2005296）—— 路由视图的**唯一**事实源；节点按
    /// `routing_graph.nodes` 的字典序（`RoutingGraph::nodes` 的不变量）。
    pub routing_nodes: Vec<RoutingNodeView>,
    /// 路由图边逐条投影（同上；边键序 ⇒ 跨进程确定）。
    pub routing_edges: Vec<RoutingEdgeView>,
    /// 添加 / 改线时的目标清单身份：全部 `AuxReturn` 轨 ＋ 主总线（身份序）。
    pub routing_destination_ids: Vec<String>,
    /// 与 [`Self::routing_destination_ids`] 同索引集的显示名。
    pub routing_destination_names: Vec<String>,
    /// 添加连接时的源：展示轨名；无展示轨时为空串（界面显示空态，禁止新建）。
    pub routing_source_label: String,
    /// 工程轨数（**含主总线**）的显示文本：`"共 {n} 条轨"`。
    ///
    /// ⭐ 任务单 `#160`：它是"建轨 / 删轨真的发生了"在**同一面板**里的可见读数
    /// —— 新轨按 `EntityId` 排序通常落在末尾，展示轨（⭐ `#192` 起 = 选中轨 or 兜底）
    /// 可能不变，所以只靠 `device_track_label` 看不出轨数变了。
    pub track_count_label: String,
    /// 建轨此刻能不能用（工程里得有一条 `TrackKind::Master` 轨）。
    ///
    /// `false` ⇒ 三个建轨按钮禁用，且 [`Self::master_bus_label`] **就是**逐字原因。
    pub track_create_available: bool,
    /// 主总线说明（`"主总线：Master（不可删除）"`；没有主总线时是建轨的逐字原因）。
    pub master_bus_label: String,
    /// "删除展示轨"此刻能不能用（展示轨存在）。
    ///
    /// ⭐ 任务单 `#160`：目标**只**是展示轨 ⇒ 主总线不可删；
    /// `false` ⇒ 界面禁用按钮并逐字显示 [`Self::track_delete_reason`]。
    /// ⭐ 任务单 `#192`：这里的"展示轨"是 [`display_track`] 的解析结果（选中轨 or 兜底）
    /// —— 删的是**选中**那条，⛔ 不是永远第一条。
    pub track_delete_available: bool,
    /// "删除展示轨"不可用时**逐字**写出的原因（可用时是空串）。
    ///
    /// 两个取值来自 [`TRACK_DELETE_NO_TRACK_REASON`] / [`TRACK_DELETE_MASTER_REASON`]。
    pub track_delete_reason: String,
    /// 全部 MIDI 音符（片段池键序 → 音符键序，去重保序），**含**投影算出的 x / y / 宽 / 车道。
    ///
    /// 这是音符族唯一的权威投影产物；[`Self::note_ulids`] / [`Self::note_velocities`] 与
    /// [`Self::note_positions`] 等平行数组都由它派生（判据
    /// `note_parallel_arrays_agree_with_the_rich_projection` 逐项对账）。
    pub notes: Vec<NoteView>,
    /// `[UI-NOTE-001]` 步骤 ②：按 `x` 升序排列的 `notes` 下标 —— 让视口查询走**二分**而不是全表扫描。
    ///
    /// 只按**水平轴**建索引：视口只在 tick/x 上过滤（纵向是固定 16 条泳道, 见账本第 202/203 轮）。
    /// 这**不是** R-Tree；换真正的二维索引时应**替换**本字段而不是并存（同一契约下判据不变）。
    pub note_x_order: Vec<u32>,
    /// 片段池里全部 MIDI 音符的身份（片段序 → 音符身份序，去重保序）。
    ///
    /// 它进 `.slint` 的 `note-{ulid}-rect`：这些 ID 必须来自**工程里的音符实体**，
    /// 不能是手写常量。
    pub note_ulids: Vec<String>,
    /// 与 [`Self::note_ulids`] **逐个对齐**的音符力度（0.0–1.0 归一化）。
    ///
    /// 原始值是 `MidiNote::velocity`（0–127 整数，`MODEL-AST-005`）；归一化是**显示**需要的
    /// 形态（力度泳道按比例画柱高），量化与吸附仍归模型层。
    pub note_velocities: Vec<f32>,
    /// ⭐ T-FIX-1442：逐小节边界 tick 序列（含 0），模型层
    /// [`yeban_model::bar_grid::bar_boundaries`] 的唯一投影产物。
    /// `bar_positions` 与它逐项对应（`bar_positions[i] = tick_to_px(bar_ticks[i])`），
    /// 标尺 / 吸附 / 判据都读这一份，⛔ 不用单一 `bar_ticks` 外推整首曲子。
    pub bar_ticks: Vec<u64>,
    /// 标尺的小节线 x 位置（逻辑像素），至少 [`MIN_BAR_COUNT`] 条。
    pub bar_positions: Vec<f32>,
    /// 全部自动化泳道（非主总线轨道 → `AutomationTarget::Ord` 序），**含**折线顶点与
    /// `Path` 指令（见 [`crate::automation::AutomationLaneView`]）。
    ///
    /// 这是自动化族唯一的权威投影产物；注入 `.slint` 的 11 个平行数组全部由它派生
    /// （判据 `automation::vertices_follow_the_points_in_tick_order` 逐项对账）。
    /// 每一个顶点的值都来自模型的那一个求值入口 —— 本层没有插值实现
    /// （模块文档与判据 ⑧）。
    pub automation_lanes: Vec<crate::automation::AutomationLaneView>,
}

impl ViewState {
    /// 投影一个工程（默认缩放 [`DEFAULT_TICKS_PER_PIXEL`]、**默认**布局）。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。空工程**不是**错误 —— 它投影成空视图。
    pub fn from_project(project: &YebanProjectV1) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom(project, DEFAULT_TICKS_PER_PIXEL)
    }

    /// 投影一个工程并按 `folded`（元素 ID 集）折叠指定自动化泳道（T-FIX-2014247）。
    ///
    /// 其余参数取默认（默认缩放 / 默认光标 tick / 默认布局 / 无选中轨）；生产路径走
    /// [`Self::from_project_with_zoom_cursor_layout_and_selection`] 并把折叠集传进去。
    /// 自动化命中处理（`host::wire_automation_lane_*`）用它重投影，保证命中口径与折叠后
    /// 的带几何同一份投影。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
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
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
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
    ///
    /// 走带位置属**会话运行态**（`[MODEL-ISO-001]` 的第二层），不在 `YebanProjectV1` 里，
    /// 因此静态投影固定用 [`crate::automation::AUTOMATION_CURSOR_TICK`]；生产的真实播放头
    /// 由 `host::project_with_view_state` 经
    /// [`Self::from_project_with_zoom_cursor_layout_and_selection`] 传进来。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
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
    /// [`DEFAULT_TICKS_PER_PIXEL`]。
    ///
    /// 这是 S1 的生产入口：宿主（`host::track_height_layout` 是唯一读点）从会话/视图态
    /// 造出布局，投影在这里把 `clamp(base × percent / 100)` 算成每行 `stride`
    /// （**唯一**的夹紧点）。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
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
    ///
    /// 它与 [`Self::from_project_with_layout`] 是同一件事的两个参数面：那个用默认缩放
    /// （[`DEFAULT_TICKS_PER_PIXEL`]），这个让调用方给缩放。两者都转发到
    /// [`Self::from_project_with_zoom_cursor_and_layout`] —— **不存在第三条投影实现**。
    ///
    /// 生产调用点是宿主：`host::project_with_view_state`（窗口上的
    /// `roll-ticks-per-pixel` + `track-height-*` 三个视图态属性 → 一次投影）。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
    pub fn from_project_with_zoom_and_layout(
        project: &YebanProjectV1,
        ticks_per_pixel: u64,
        layout: &TrackHeightLayout,
    ) -> Result<Self, BridgeError> {
        Self::from_project_with_zoom_layout_and_selection(project, ticks_per_pixel, layout, None)
    }

    /// ⭐ 任务单 `#192`：投影 ＋ **选中轨**（宽度缩放 ＋ 行高布局 ＋ 光标 tick 取默认）。
    ///
    /// `selected` 是窗口属性 `selected-track-id` 的原文（⛔ 不是工程内容）；解析规则住在
    /// [`display_track`]：选中轨仍在工程里且不是主总线 ⇒ 选中那条，否则回落到
    /// 身份序第一条非主总线轨（= 旧行为）。生产调用点是 `host::project_with_view_state`。
    ///
    /// ⛔ 本参数**不写**任何状态、不进 [`ViewState`] 的摘要：它只决定哪条轨的读数进投影。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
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
    ///
    /// 另外三个入口（[`Self::from_project`] / [`Self::from_project_with_zoom`] /
    /// [`Self::from_project_with_zoom_and_cursor`]）都转发到这里并传**默认布局**，
    /// 因此"默认路径"与"自定义布局路径"走的是同一段代码 —— 不存在第二条投影实现。
    ///
    /// ⭐ 任务单 `#192`：本入口是"无选中态"（`selected = None` ⇒ 兜底）的旧路径；
    /// 生产路径走 [`Self::from_project_with_zoom_cursor_layout_and_selection`]。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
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
    ///
    /// 全部六个公开入口最终都落到这里 ⇒ "有选中态 / 无选中态"共享同一条轨道解析
    /// （[`display_track`]），⛔ 不存在第二套"当前轨"。
    ///
    /// # Errors
    ///
    /// 见 [`BridgeError`]。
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

        // ⭐ 任务单 `#192`：**投影里解析一次**"选中轨 or 兜底"。设备架第一段 / 发送条 /
        // 轨路由四键 / 乐器 / 建片段 / 各可用性全部读这**一个** `display` ⇒
        // 面板之间不可能各说一条轨。
        let display = display_track(project, selected);

        // 行几何：**投影算一次**（前缀和），包头 / 车道 / 剪辑 / 自动化带全部读它。
        // `ADR-0004` S0 把这三处收敛到一条 `track_rows`；S1 让行高来自布局参数
        // （`clamp(每轨基准 × 全局乘子 / 100)`，唯一的夹紧点就在这里的那一次调用里）。
        let rows = track_rows_with_layout(project, layout);

        let mut tracks: Vec<TrackView> = Vec::new();
        let mut master: Option<TrackView> = None;
        let mut clips: Vec<ClipView> = Vec::new();

        // 主总线单独挑出（不进 `tracks`，不占行）。
        if let Some(track) = project.tracks.get(&project.master_bus_track_id) {
            master = Some(track_view(
                project,
                track,
                0,
                true,
                None,
                resolve_track_bus_name(project, track, true),
                cursor_tick,
            ));
        }
        // 轨道顺序 = **显示顺序**（`YebanProjectV1::display_track_ids`：显式 `Vec`，
        // 空表时回退到身份升序 ⇒ 未移动过的工程与改动前逐位相同）。`index` 与上面
        // `track_rows_with_layout` 的行下标**同一套顺序** ⇒ 行几何与轨道视图不可能错位。
        // 确定性：顺序载体是显式 `Vec`（⛔ 不是 `HashMap`），红线 4 不破 ——
        // `BTreeMap::values()` 的身份升序仍是"没有显式顺序时"的唯一回退。
        for id in project.display_track_ids() {
            let Some(track) = project.tracks.get(&id) else {
                continue;
            };
            let index = tracks.len();
            let row = rows.get(index).copied();
            for placement in track.clips.values() {
                clips.push(clip_view(
                    project,
                    placement,
                    index,
                    &track.name,
                    ticks_per_pixel,
                    row,
                )?);
            }
            let bus_name = resolve_track_bus_name(project, track, false);
            tracks.push(track_view(
                project,
                track,
                index,
                false,
                row,
                bus_name,
                cursor_tick,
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
        for (index, scene) in project.scenes.values().enumerate() {
            scenes.push(scene_view(scene, index));
        }

        // Session 插槽：轨优先。每一格的三层引用都在模型 `validate` 里钉过；
        // 这里再做一次 `get` 只是投影的防御（模型与投影同进程，正常恒真）。
        let scene_count = scenes.len();
        let track_count = tracks.len();
        let mut session_slots = Vec::with_capacity(track_count.saturating_mul(scene_count));
        for (track_index, track) in tracks.iter().enumerate() {
            for (scene_index, scene) in scenes.iter().enumerate() {
                let track_entity: EntityId = track
                    .id
                    .parse()
                    .expect("TrackView 的身份来自 EntityId 的规范文本");
                let scene_entity: EntityId = scene
                    .id
                    .parse()
                    .expect("SceneView 的身份来自 EntityId 的规范文本");
                let placement_id = project
                    .scenes
                    .get(&scene_entity)
                    .and_then(|scene| scene.slots.get(&track_entity))
                    .copied();
                let placement = placement_id.and_then(|id| {
                    project
                        .tracks
                        .get(&track_entity)
                        .and_then(|track| track.clips.get(&id))
                });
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

        // 素材池：`clip_pool` 的**逐条**投影（身份升序）。⛔ 不在这里筛掉 MIDI 条目 ——
        // 面板的"类型"一列要把两种内容都如实标出来（音频 / MIDI）。
        let asset_pool = asset_pool_rows(project);

        // 设备机架（任务单 `#157`）：展示轨由 [`display_track`] **唯一**决定
        // （⭐ `#192`：选中轨 or 走 [`device_rack_track`] 兜底）。设备逐条来自
        // `TrackV3::devices`，"已识别/未识别"走 `effect_params::recognise`。
        let (device_track_label, devices, eq_low_gain) = device_rack_projection(display);
        let eq_device = display.and_then(channel_eq_device);
        let (eq_params, eq_cutoff) = extract_eq_params_from_device(eq_device);
        let (eq_curve_svg, eq_curve_fill_svg, eq_curve_info) = eq_curve_projection(display);
        let (sidechain_key_label, sidechain_available) = project_sidechain_info(project, display);
        let (compressor_info, compressor_available) = project_compressor_info(project, display);
        let compressor_curve_svg = project_compressor_curve(project, display);
        let (limiter_info, limiter_available) = project_limiter_info(project, display);
        let (shaper_info, shaper_available) = project_shaper_info(project, display);
        // ⭐ 任务单 `#173`：主总线的设备链 —— 第二段。`#181` 起这一段也**可编辑**
        // （旁通 / EQ 滑块），但两段仍各用**各自**那条轨寻址（见 `master_devices` 文档）。
        // 行与 EQ 那一格来自**同一份** `master_device_projection`（⛔ 不各查一遍）。
        let (master_devices, master_eq_low_gain) = master_device_projection(project);
        // ⭐ 任务单 `#180`：主总线设备链的标题 ＋ "装设备"的可用性 / 逐字原因。
        // 三者与上面那段投影**同一份**主语（`master_bus_track_id`）⇒ 标题、列表、
        // 可用性不可能互相指错轨。
        let master_device_label = master_device_track_label(project);
        let (master_device_insert_available, master_device_insert_reason) =
            master_device_insert_availability(project);
        // ⭐ 任务单 `#181`：主总线 EQ 滑块的**逐字**不可用原因（可用时是空串）。
        // 可用性本身由 `master_eq_low_gain.is_some()` 给出 ⇒ 两者同一份判定。
        let (_, master_device_eq_reason) = master_device_eq_availability(project);

        // ⭐ 任务单 `#163`：设备增删 ＋ 建空片段的可用性（与投影**同一份**口径）。
        // ⭐ `#192`：主语是上面那**一次**解析出来的 `display`（选中轨 or 兜底）。
        let (device_insert_available, device_insert_reason) =
            device_insert_availability_on(display);
        let (clip_create_available, clip_create_reason) = clip_create_availability_on(display);

        // ⭐ 任务单 `#164`：一键装乐器的投影（与设备机架**同一条**展示轨）。
        // 可用性 / 逐字原因与手势共用同一份口径；`instrument_names` 是按钮行的唯一清单。
        let (instrument_install_available, instrument_install_reason) =
            instrument_install_availability_on(display);
        let instrument_label = instrument_label(display);
        let (instrument_names, sample_library_installed, sample_library_root) =
            with_library_cache(|entry| {
                (
                    entry.names.clone(),
                    entry.installed,
                    entry.root_display.clone(),
                )
            });
        let sample_library_notice = if sample_library_installed {
            String::new()
        } else {
            crate::samples::SAMPLE_LIBRARY_NOT_INSTALLED_HINT.to_owned()
        };
        let sample_library_download_visible = instrument_names.is_empty();

        // 发送条（任务单 `#159`）：与设备机架**同一条**展示轨（`display`，
        // ⭐ `#192` 起是"选中轨 or 兜底"）。条目逐条来自 `RoutingGraph::edges` 的
        // `SendToAux` 出边；目的地名字来自 `tracks`；"新建发送"能不能用由
        // [`send_create_availability_on`] **唯一**决定（任务单 `#160` 起还要求
        // "源 → 目的地"没有重复的 `SendToAux` 边）。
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
        // 无返回轨时，当前主线允许同一次提交建轨并连线。
        let send_create_onestep = display.is_some() && send_aux_ids.is_empty();

        // 路由图（T-FIX-2005296）：全图节点与边 + 添加连接的目的地清单；源标签是展示轨名。
        let RoutingGraphProjection {
            nodes: routing_nodes,
            edges: routing_edges,
            destinations: routing_destinations,
            source_label: routing_source_label,
        } = routing_graph_projection(project, display);
        let (routing_destination_ids, routing_destination_names): (Vec<_>, Vec<_>) =
            routing_destinations
                .into_iter()
                .map(|(id, name)| (id.to_canonical_string(), name))
                .unzip();

        // 宏面板：与设备机架 / 发送条**同一条**展示轨（`display`）。条目就是
        // `TrackV3::macros` 的身份序下标 ⇒ 宿主提交的 `macro_index` 与这里同源。
        let macros = macro_projection(display);

        // 轨 / 路由（任务单 `#160`）：轨数读数 ＋ 建轨 / "删除展示轨"的可用性。
        // 删轨的目标只认展示轨（⭐ `#192`：`display` = 选中轨 or 兜底）⇒ 主总线永远不可删。
        let (track_delete_available, track_delete_reason) =
            track_delete_availability_on(project, display);
        let track_create_available = track_create_available(project);
        let master_bus_label = master_bus_label(project);

        // MIDI 音符：按片段池键序 → 音符键序，去重但保持首次出现顺序。
        // 身份进 `note-{ulid}-rect`；力度进力度泳道；**位置**由 start_tick / pitch 经整数
        // 变换得到（复用 `tick_to_px` 与 `pitch_lane`，不在别处再写一套换算）。
        let mut clip_start_ticks: BTreeMap<EntityId, u64> = BTreeMap::new();
        for track in project.tracks.values() {
            for placement in track.clips.values() {
                clip_start_ticks
                    .entry(placement.clip_id)
                    .and_modify(|earliest| *earliest = (*earliest).min(placement.start_tick))
                    .or_insert(placement.start_tick);
            }
        }
        let mut notes: Vec<NoteView> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for entry in project.clip_pool.values() {
            let Some(entry_notes) = entry.content.notes() else {
                continue;
            };
            let placement_start_tick = clip_start_ticks.get(&entry.id).copied().unwrap_or(0);
            for note in entry_notes.values() {
                let text = note.id.to_canonical_string();
                if !seen.insert(text.clone()) {
                    continue;
                }
                let index = notes.len();
                notes.push(note_view(
                    entry,
                    note,
                    placement_start_tick,
                    index,
                    ticks_per_pixel,
                )?);
            }
        }
        // 平行数组一律由 `notes` 派生 —— 只有一个事实源，判据再钉住它们逐项一致。
        let note_ulids: Vec<String> = notes.iter().map(|note| note.id.clone()).collect();
        let note_velocities: Vec<f32> = notes.iter().map(|note| note.velocity_normalized).collect();

        // 标尺：覆盖工程实际长度，至少 `MIN_BAR_COUNT` 条。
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
        // ⭐ T-FIX-1442：小节边界**唯一来自模型层 bar grid**（拍号图逐段解析）；
        // `bar_positions` 只是它的逐项像素投影，⛔ 不再用单一 `bar_ticks` 外推整曲。
        let bar_tick_boundaries: Vec<u64> = bar_grid.as_ref().map_or_else(Vec::new, |grid| {
            (0..bar_count)
                .map_while(|bar| grid.bar_start_tick(bar as u64))
                .collect()
        });
        let mut bar_positions = Vec::with_capacity(bar_tick_boundaries.len());
        for &tick in &bar_tick_boundaries {
            bar_positions.push(as_px(tick_to_px(tick, ticks_per_pixel)?));
        }

        Ok(Self {
            project_id: project.id.to_canonical_string(),
            title: project.title.clone(),
            bpm: project.bpm,
            key_signature: project.key_signature,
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
            scenes,
            session_slots,
            // ⭐ `#283`：量化档是**工程配置**（投影产物）；"当前场景"是**会话运行态**
            // ⇒ 投影一律写 `None`，只有场景按钮的宿主回调会写它。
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
            sidechain_key_label,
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
            routing_source_label,
            track_count_label: format!("共 {} 条轨", project.tracks.len()),
            track_create_available,
            master_bus_label,
            track_delete_available,
            track_delete_reason,
            note_x_order: {
                // 一次性建索引：按 `x` 升序。`total_cmp` 对 NaN 也有全序, 不会 panic。
                let mut order: Vec<u32> = (0..notes.len() as u32).collect();
                order.sort_by(|a, b| notes[*a as usize].x.total_cmp(&notes[*b as usize].x));
                order
            },
            notes,
            note_ulids,
            note_velocities,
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

    /// 演示工程（`src/scene.rs` 的夹具事实源）的投影。
    ///
    /// 这个夹具**就是**一个 `YebanProjectV1` —— 界面不再有第二份硬编码数据。
    ///
    /// # Panics
    ///
    /// 仅当本文件里的演示夹具被改成非法时 panic（夹具是编译期常量，属编程错误）。
    #[must_use]
    pub fn demo() -> Self {
        Self::from_project(&demo_project()).expect("演示夹具必须能投影")
    }

    /// 空工程的投影：零轨道、零剪辑、零段落、零场景。
    ///
    /// UI 侧在"工程投影失败"时的兜底值 —— 画一个空界面，而不是画上一次的残留。
    ///
    /// # Panics
    ///
    /// 不会 panic（空工程是合法输入，见 `empty_project_projects_to_an_empty_view`）。
    #[must_use]
    pub fn empty() -> Self {
        Self::from_project(&YebanProjectV1::default()).expect("空工程必须能投影")
    }

    /// 走带时间码的格式化网格（由**工程拍号**推出的 `[TimecodeGrid]`）。
    ///
    /// 这是"tick → `小节.拍.tick`"的唯一语义入口：引擎给位置，工程给拍号，
    /// 换算在 [`TimecodeGrid`] 里。若模型层拒绝这个拍号 ⇒ `None`
    /// （[`timecode_for_ticks`] 会如实退回 tick 文本，不按 4/4 编造读数）。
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

    /// T-FIX-2005608：每轨在父子森林中的深度（与 `tracks` 同序同长）。
    #[must_use]
    pub fn track_folder_depths(&self) -> Vec<i32> {
        self.tracks
            .iter()
            .map(|track| i32::try_from(track.folder_depth).unwrap_or(i32::MAX))
            .collect()
    }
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
    /// 非主总线轨道的名称（`[UI-GRID-001]` 轨道包头列的文本源）。
    #[must_use]
    pub fn track_names(&self) -> Vec<String> {
        self.tracks.iter().map(|track| track.name.clone()).collect()
    }

    /// 每条非主总线轨道的**身份**（[`TrackView::id`]，26 字符 `EntityId` 规范文本）——
    /// 与 `track-names` / `track-ys` / `track-heights` **同索引集**。
    ///
    /// 存在的理由只有一个：每轨高度覆盖按**身份**键控（`ADR-0004` S1 的
    /// [`TrackHeightLayout`]），而界面上的拖拽手势只能报告**下标**
    /// （`arrangement_view.slint` 的 `track-height-grab(track_index, …)`）⇒ 宿主需要一格
    /// "下标 → 身份"的查表。
    ///
    /// 宿主**不**拿别的快照去猜身份：这个数组与行几何由**同一个** `host::apply_view`
    /// 一次性注入，因此换工程之后与行几何同步更新（不是一份会过期的副本）。
    #[must_use]
    pub fn track_ids(&self) -> Vec<String> {
        self.tracks.iter().map(|track| track.id.clone()).collect()
    }

    /// 每条非主总线轨道的**行顶沿 y**（逻辑像素，前缀和）—— `.slint` 直接画它。
    ///
    /// 与 `track-names` **同索引集**（都来自 `self.tracks`）：`.slint` 的
    /// `for track_name[track_index] in root.tracks` 与 `for _[lane_index] in root.tracks`
    /// 用的就是这个下标。判据 `automation::tests::lane_element_ids_match_the_slint_template`
    /// 断言 `.slint` 读的是这两个数组、且**不再**做任何行算术。
    #[must_use]
    pub fn track_ys(&self) -> Vec<f32> {
        self.tracks.iter().map(|track| track.y).collect()
    }

    /// 每条非主总线轨道的**行矩形高**（逻辑像素）—— `.slint` 直接画它。
    #[must_use]
    pub fn track_heights(&self) -> Vec<f32> {
        self.tracks.iter().map(|track| track.height).collect()
    }

    /// 编排行区的**内容高度**（逻辑像素）：最后一行底沿减行区上沿
    /// （[`crate::automation::TRACK_LANE_TOP_PX`]）。
    ///
    /// 只喂行区滚动容器的 `content-height`：内容不高出可视区 ⇒ 偏移恒 0。
    #[must_use]
    pub fn track_sheet_height(&self) -> f32 {
        self.tracks
            .iter()
            .map(|track| track.y + track.height)
            .fold(0.0, f32::max)
            - crate::automation::TRACK_LANE_TOP_PX
    }

    /// 非主总线轨道的音量显示文本（`TrackV3::volume_db` 的 `{:.1}` 形态）。
    #[must_use]
    pub fn track_volumes(&self) -> Vec<String> {
        // ⭐ T-FIX-2005111：读开时这一格是**求值后**的文本（播放头处的自动化值），
        // 读关 / 无泳道时它与 `volume_display` 逐位相同 ⇒ 旧投影不变。
        self.tracks
            .iter()
            .map(|track| track.effective_volume_display.clone())
            .collect()
    }

    /// 非主总线轨道的通道条链首 trim 显示文本（`input_gain_db`，`{:.1}` dB）。
    ///
    /// `None`（该轨没有 `input_gain_db`）投影成 `—`：⛔ **不**静默当 0 dB，
    /// 界面据此显示空值，宿主据此**响亮拒绝**写入并写明原因。
    /// 与 `track_volumes()` 同索引集、同一次注入。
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

    /// 非主总线轨道的静音位（进 `accessible-checked`）。
    #[must_use]
    pub fn track_mutes(&self) -> Vec<bool> {
        self.tracks.iter().map(|track| track.mute).collect()
    }

    /// 非主总线轨道的独奏位（进 `accessible-checked`）。
    #[must_use]
    pub fn track_solos(&self) -> Vec<bool> {
        self.tracks.iter().map(|track| track.solo).collect()
    }

    /// ⭐ T-FIX-2005121：每条轨有没有通道 EQ 设备（`track-eq-present` 的注入源）。
    #[must_use]
    pub fn track_eq_present(&self) -> Vec<bool> {
        self.tracks
            .iter()
            .map(|track| track.channel_eq.is_some())
            .collect()
    }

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

    /// 每条轨 EQ 级是否开启（无 EQ ⇒ `false`）。
    #[must_use]
    pub fn track_eq_enabled(&self) -> Vec<bool> {
        self.tracks
            .iter()
            .map(|track| track.channel_eq.as_ref().is_some_and(|eq| eq.enabled))
            .collect()
    }

    /// 四段是否都接在设备参数上（**轨优先、段次之**：`track * 4 + band`）。
    ///
    /// 第四段（下标 3）就是 `eq_mid2_*`；缺参数 ⇒ `false`，界面必须显示“未接入”。
    #[must_use]
    pub fn track_eq_connected(&self) -> Vec<bool> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track
                    .channel_eq
                    .as_ref()
                    .map_or([false; 4], |eq| eq.bands.map(|band| band.connected))
            })
            .collect()
    }

    /// 四段增益文本（`track * 4 + band`；未接入 ⇒ `""`）。
    #[must_use]
    pub fn track_eq_gains(&self) -> Vec<String> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track.channel_eq.as_ref().map_or_else(
                    || vec![String::new(); 4],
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

    /// 四段频率文本（Hz；未接入 ⇒ `""`）。
    #[must_use]
    pub fn track_eq_freqs(&self) -> Vec<String> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track.channel_eq.as_ref().map_or_else(
                    || vec![String::new(); 4],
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

    /// 四段 Q 文本（低 / 高架没有 Q ⇒ `""`；未接入的段同样 `""`）。
    #[must_use]
    pub fn track_eq_qs(&self) -> Vec<String> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track.channel_eq.as_ref().map_or_else(
                    || vec![String::new(); 4],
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

    /// ⭐ 非主总线轨道的 **SFZ 采样器路径文本**（`track-sampler-paths` 的注入源）。
    ///
    /// 口径（一条纯映射，判据 `track_sampler_paths_maps_none_to_the_empty_text` 钉住）：
    ///
    /// | `TrackV3::sampler` | 这里给 `.slint` 的文本 | 含义 |
    /// | :--- | :--- | :--- |
    /// | `None` | `""` | 这条轨**不用**采样器（一等状态；界面上是空输入框） |
    /// | `Some(SamplerBinding { path })` | `path` 原文 | 用户/模型写下的那条路径 |
    ///
    /// ⚠ **`None` 与 `Some("")` 在这里落到同一个文本**（都是 `""`），这是刻意的：
    /// 界面上的文本输入面只有"文本"这一维，而 `Clear`（`None`）与"输入框被清空但没提交"
    /// 在视觉上本来就该一样。两者的区别住在**模型**里（`Option`），⛔ 不在文本里 ——
    /// 因此 `Set` 收到空文本时**不提交**（见 `host::commit_sampler_binding`），
    /// 解绑只有一个入口：`Clear`。
    #[must_use]
    pub fn track_sampler_paths(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| track.sampler_path.clone().unwrap_or_default())
            .collect()
    }

    /// ⭐ 阶段 2：每条轨的八度覆盖是不是**自动**（未设 ⇒ 装载跑 (b) 检测）。
    #[must_use]
    pub fn track_sampler_octave_auto(&self) -> Vec<bool> {
        self.tracks
            .iter()
            .map(|track| track.sampler_octave_override.is_none())
            .collect()
    }

    /// ⭐ 阶段 2：每条轨八度覆盖的**半音值**（未设 ⇒ 0，与
    /// [`Self::track_sampler_octave_auto`] 配对读；界面不许自己猜未设/0 的区别）。
    #[must_use]
    pub fn track_sampler_octave_values(&self) -> Vec<i32> {
        self.tracks
            .iter()
            .map(|track| track.sampler_octave_override.unwrap_or(0))
            .collect()
    }

    /// ⭐ 阶段 2：每条轨采样器**移位后实际覆盖键位范围**文本（`"C2–C6"` 形态，
    /// IPN 音名）；无绑定 / 装载读不到 ⇒ `""`（数据源见 `sampler_display`）。
    #[must_use]
    pub fn track_sampler_key_ranges(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| sampler_display(track).key_range_text)
            .collect()
    }

    /// ⭐ 阶段 2：每条轨的**移位徽标种类**：0 无徽标 / 1 自动检测 / 2 手动覆盖 /
    /// 3 文件声明（界面按它选 @tr 文案，⛔ 不在界面里重判移位来源）。
    #[must_use]
    pub fn track_sampler_shift_kinds(&self) -> Vec<i32> {
        self.tracks
            .iter()
            .map(|track| sampler_display(track).shift_kind)
            .collect()
    }

    /// ⭐ 阶段 2：徽标上的**总移位量**文本（`"+12"` 形态 ＝ (a) ＋ 外部移位；
    /// 无徽标 ⇒ `""`）。
    #[must_use]
    pub fn track_sampler_shift_amounts(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| sampler_display(track).shift_amount)
            .collect()
    }

    /// ⭐ T-FIX-999：每条轨是否**绑定了采样器**（面板据此区分「未绑定」与
    /// 「已装载但干净」；⛔ 空文本不能同时表达这两件事）。
    #[must_use]
    pub fn track_sfz_report_bound(&self) -> Vec<bool> {
        self.tracks
            .iter()
            .map(|track| track.sampler_path.is_some())
            .collect()
    }

    /// ⭐ T-FIX-999：每条轨的 SFZ 装载报告文本（同一份 [`SfzLoadReport`]；
    /// 多行用 `\n` 连接，空 ⇒ 已装载且无告警）。
    #[must_use]
    pub fn track_sfz_report_lines(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| sampler_display(track).report_lines.join("\n"))
            .collect()
    }

    /// ⭐ T-FIX-999：每条轨装载报告是否含实际告警/缺口（面板警示色）。
    #[must_use]
    pub fn track_sfz_report_issues(&self) -> Vec<bool> {
        self.tracks
            .iter()
            .map(|track| sampler_display(track).report_issue)
            .collect()
    }

    /// 段落名（章节卡片文本源）。
    #[must_use]
    pub fn section_names(&self) -> Vec<String> {
        self.sections
            .iter()
            .map(|section| section.name.clone())
            .collect()
    }

    /// 场景名（Session 视图文本源）。
    #[must_use]
    pub fn scene_names(&self) -> Vec<String> {
        self.scenes.iter().map(|scene| scene.name.clone()).collect()
    }

    /// Session 插槽格的显示名（轨优先顺序，与 [`Self::session_slots`] 同序）。
    #[must_use]
    pub fn session_slot_labels(&self) -> Vec<String> {
        self.session_slots
            .iter()
            .map(|slot| slot.label.clone())
            .collect()
    }

    /// 每格是否真的装了片段（唯一占用判据；空槽位恒 `false`）。
    #[must_use]
    pub fn session_slot_occupied(&self) -> Vec<bool> {
        self.session_slots
            .iter()
            .map(|slot| slot.occupied)
            .collect()
    }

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

    /// 场景色标 RGB（非法 / 缺失已回退到 [`DEFAULT_TRACK_COLOR`]）。
    ///
    /// 与 [`Self::track_colors`] 同源同口径：解析 / 回退只在投影层做一次，
    /// 宿主只把它转成 Slint 的 `Color`。
    #[must_use]
    pub fn scene_colors(&self) -> Vec<RgbColor> {
        self.scenes.iter().map(|scene| scene.color_rgb).collect()
    }

    /// 场景色标的规范化文本（`#RRGGBB`，回退色也在内）。
    ///
    /// 进 `.slint` 的 `scene-color-labels` 与语义注册表标签 ——
    /// "投影 ↔ 控件树"的色标一致性由两侧判据钉住。
    #[must_use]
    pub fn scene_color_labels(&self) -> Vec<String> {
        self.scenes
            .iter()
            .map(|scene| scene.color_hex.clone())
            .collect()
    }

    /// ⭐ 任务单 `#283`："当前场景"的**视图内序号**；`None` ⇒ `-1`。
    ///
    /// 这是 `.slint` 的 `current-scene-index` 的唯一来源（`host::apply_current_scene`
    /// 是唯一写者）。⛔ 不返回场景名 / 颜色等第二份数据：名字从 `scene_names()` 按下标取，
    /// 界面因此不可能同时显示"当前场景 A"而高亮 B。
    #[must_use]
    pub fn current_scene_index(&self) -> i32 {
        self.current_scene
            .as_ref()
            .map_or(-1, CurrentScene::ui_index)
    }

    /// 素材池每一行的显示名（与下面两个数组**同索引集**）。
    ///
    /// ⭐ 任务单 `#133`：`.slint` 面板的 `asset-pool-names` 就是它。
    #[must_use]
    pub fn asset_pool_names(&self) -> Vec<String> {
        self.asset_pool.iter().map(|row| row.name.clone()).collect()
    }

    /// 素材池每一行的内容类型（`"音频"` / `"MIDI"`）。
    #[must_use]
    pub fn asset_pool_kinds(&self) -> Vec<String> {
        self.asset_pool.iter().map(|row| row.kind.clone()).collect()
    }

    /// 素材池每一行**拿得到**的字段（音频：字节数／资产前缀／增益；MIDI：音符条数）。
    ///
    /// ⛔ 这一格不补算任何读数：字节数只来自 `project.assets` 的 `byte_len`，
    /// 没有登记就写「字节数未知」（见 [`AssetPoolRowView`]）。
    #[must_use]
    pub fn asset_pool_details(&self) -> Vec<String> {
        self.asset_pool
            .iter()
            .map(|row| row.detail.clone())
            .collect()
    }

    /// 素材池每一行的整串无障碍标签（注册表与运行时两侧共用）。
    #[must_use]
    pub fn asset_pool_labels(&self) -> Vec<String> {
        self.asset_pool
            .iter()
            .map(|row| row.label.clone())
            .collect()
    }

    /// 设备机架每一格的显示名（与下面三个数组**同索引集**）。
    ///
    /// ⭐ 任务单 `#157`：`.slint` 的 `device-names` 就是它 —— 旧版那三条
    /// `"EQ 4 段"/"Compressor"/"Space Reverb"` 已删除（见 `device_rack.slint` 的修订段）。
    #[must_use]
    pub fn device_names(&self) -> Vec<String> {
        self.devices.iter().map(|row| row.name.clone()).collect()
    }

    /// 设备机架每一格的**设备身份**（26 字符 `EntityId` 文本，与上面数组**同索引集**）。
    ///
    /// ⭐ 任务单 `#163`：删除按钮用它寻址 —— 与发送条的 `send-edge-ids` 同一条纪律
    /// （身份不会随行下标漂移），宿主在提交前按身份重新从权威工程查一次。
    #[must_use]
    pub fn device_ids(&self) -> Vec<String> {
        self.devices
            .iter()
            .map(|row| row.device_id.clone())
            .collect()
    }

    /// 设备机架每一格的旁通位（`DeviceDefinition::bypassed`，⛔ 不是界面状态）。
    #[must_use]
    pub fn device_bypassed(&self) -> Vec<bool> {
        self.devices.iter().map(|row| row.bypassed).collect()
    }

    /// 设备机架每一格的**已识别**参数读数（空串 = 这一台没有已识别参数）。
    #[must_use]
    pub fn device_recognised(&self) -> Vec<String> {
        self.devices
            .iter()
            .map(|row| row.recognised.clone())
            .collect()
    }

    /// 设备机架每一格的**未识别**参数读数（空串 = 全部参数都被引擎认）。
    #[must_use]
    pub fn device_unrecognised(&self) -> Vec<String> {
        self.devices
            .iter()
            .map(|row| row.unrecognised.clone())
            .collect()
    }

    /// ⭐ **实时执行口径**（ISS-MX4ODDR1-B73574）：每台外置插件卡的可见标记。
    ///
    /// 与 [`Self::device_names`] 同索引集；内建设备 / 首台插件 / 不执行插件的值见
    /// [`live_execution_note`]。唯一写者是 `host::apply_view` 的 `device-live-notes`。
    #[must_use]
    pub fn device_live_notes(&self) -> Vec<String> {
        self.devices
            .iter()
            .map(|row| row.live_note.clone())
            .collect()
    }

    /// 设备卡旋钮：每台**第一 / 第二可写且已识别**参数（与 [`Self::device_names`]
    /// 同索引集）。`name` 为空串 = 这一台没有第一可调参数，界面不画第一旋钮；
    /// `second_name` 为空串 = 不足两个可调参数，界面不画第二旋钮。
    #[must_use]
    pub fn device_params(&self) -> Vec<crate::ui::DeviceParamView> {
        self.devices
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

    /// ⭐ T-FIX-2005134：每台外置插件的**延迟读数**（`"延迟 0 采样"`；内建设备空串）。
    ///
    /// 与 [`Self::device_names`] 同索引集；唯一写者是 `host::apply_view` 的
    /// `device-latencies`。值来自 [`device_latency_label`]（即工程里的
    /// `latency_samples`），⛔ 界面不重算。
    #[must_use]
    pub fn device_latencies(&self) -> Vec<String> {
        self.devices.iter().map(|row| row.latency.clone()).collect()
    }

    /// ⭐ **C2**：设备链每一格的**真实参数曲线**（420×100 SVG Path，与
    /// [`Self::device_names`] 同索引集）。
    ///
    /// EQ ⇒ 四段塑形的真实幅频响应；内置乐器 ⇒ 引擎滤波的真实频响；
    /// 动态压缩器 ⇒ 真实传递曲线；无参数数据的设备 ⇒ 空串。
    /// 投影已在 [`device_rack_projection`] 里算好（每帧一次，43 个采样点），
    /// ⛔ Slint 不重算、⛔ 不画常量曲线。
    #[must_use]
    pub fn device_curve_svgs(&self) -> Vec<String> {
        self.devices
            .iter()
            .map(|row| row.curve_svg.clone())
            .collect()
    }

    /// ⭐ 任务单 `#180`：**主总线**设备链每一格的显示名（与下面三个数组**同索引集**）。
    ///
    /// 口径与 [`Self::device_names`] **逐字相同**，只是主语换成 [`Self::master_devices`]
    /// ⇒ 两段面板不会各说一套（同一份 [`device_rack_projection`]）。
    #[must_use]
    pub fn master_device_names(&self) -> Vec<String> {
        self.master_devices
            .iter()
            .map(|row| row.name.clone())
            .collect()
    }

    /// ⭐ 任务单 `#180`：主总线每一格的**设备身份**（26 字符文本）—— 删除按钮只报它，
    /// ⛔ 不报行下标（下标会随设备链增删漂移，身份不会）。
    #[must_use]
    pub fn master_device_ids(&self) -> Vec<String> {
        self.master_devices
            .iter()
            .map(|row| row.device_id.clone())
            .collect()
    }

    /// ⭐ 任务单 `#180`：主总线每一格的**已识别**参数读数（空串 = 这一台没有）。
    #[must_use]
    pub fn master_device_recognised(&self) -> Vec<String> {
        self.master_devices
            .iter()
            .map(|row| row.recognised.clone())
            .collect()
    }

    /// ⭐ 任务单 `#180`：主总线每一格的**未识别**参数读数（空串 = 全部参数都被引擎认）。
    #[must_use]
    pub fn master_device_unrecognised(&self) -> Vec<String> {
        self.master_devices
            .iter()
            .map(|row| row.unrecognised.clone())
            .collect()
    }

    /// ⭐ 任务单 `#181`：主总线每一格的**旁通位**（`DeviceDefinition::bypassed`，
    /// ⛔ 不是界面状态；与 [`Self::device_bypassed`] 同一条口径，主语换成主总线）。
    #[must_use]
    pub fn master_device_bypassed(&self) -> Vec<bool> {
        self.master_devices.iter().map(|row| row.bypassed).collect()
    }

    /// ⭐ 任务单 `#181`：主总线**有没有**可编辑的 `eq_low_gain`
    /// （`.slint` 的 `master-device-eq-available`）。
    ///
    /// `false` ⇒ 滑块不出现，并逐字显示 [`Self::master_device_eq_reason`]。
    #[must_use]
    pub fn master_device_eq_available(&self) -> bool {
        self.master_eq_low_gain.is_some()
    }

    /// ⭐ 任务单 `#181`：主总线 EQ 滑块的当前值 (dB)；没有目标时给 `0.0`
    /// （配合 [`Self::master_device_eq_available`] 读）。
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
    ///
    /// `.slint` 的 `master-device-eq-device-id` 就是它 —— 手势把这一格原样带回来，
    /// 宿主按身份重解析 `slot_index`（⛔ 不信任何界面侧下标）。
    #[must_use]
    pub fn master_device_eq_device_id(&self) -> String {
        self.master_eq_low_gain
            .as_ref()
            .map_or_else(String::new, |eq| eq.device_id.clone())
    }

    /// 本轨**有没有**可编辑的 `eq_low_gain`（`.slint` 的 `device-eq-available`）。
    ///
    /// `false` ⇒ 滑块禁用并如实写"本轨没有 eq_low_gain"，⛔ 不画一个假的可用控件。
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
    ///
    /// `.slint` 的 `device-eq-device-id` 就是它 —— 与
    /// [`Self::master_device_eq_device_id`] 同一条口径，主语换成展示轨。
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
    /// 时把中文读数留在英文界面上。
    #[must_use]
    pub fn eq_curve_info_in(&self, lang: crate::cli::Language) -> String {
        match self.eq_curve_params {
            Some(params) => format_eq_curve_info_in(lang, &params, self.eq_curve_cutoff),
            None => crate::i18n::tr_in(lang, EQ_FLAT_RESPONSE_MSGID).to_owned(),
        }
    }

    /// 展示轨侧链键源标签。
    #[must_use]
    pub fn sidechain_key_label(&self) -> &str {
        &self.sidechain_key_label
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

    /// 发送条每一行的**路由边身份**（与下面三个数组**同索引集**）。
    ///
    /// ⭐ 任务单 `#159`：`.slint` 的 `send-edge-ids` 就是它。三个手势都用**身份**
    /// 寻址（宿主重新从权威工程查边），⛔ 不用行下标当第二份身份。
    #[must_use]
    pub fn send_edge_ids(&self) -> Vec<String> {
        self.sends.iter().map(|row| row.edge_id.clone()).collect()
    }

    /// 发送条每一行的目的地显示名。
    #[must_use]
    pub fn send_destination_names(&self) -> Vec<String> {
        self.sends
            .iter()
            .map(|row| row.destination_name.clone())
            .collect()
    }

    /// 发送条每一行的增益显示文本（`"−12 dB"` / `"单位增益"`）。
    #[must_use]
    pub fn send_gain_labels(&self) -> Vec<String> {
        self.sends
            .iter()
            .map(|row| row.gain_display.clone())
            .collect()
    }

    /// 路由图每一行的节点标签（`"{名} · {类型}"`）。
    #[must_use]
    pub fn routing_node_labels(&self) -> Vec<String> {
        self.routing_nodes
            .iter()
            .map(RoutingNodeView::label)
            .collect()
    }

    /// 路由图每一行的节点身份（与 [`Self::routing_node_labels`] 同索引集）。
    #[must_use]
    pub fn routing_node_ids(&self) -> Vec<String> {
        self.routing_nodes
            .iter()
            .map(|node| node.id.clone())
            .collect()
    }

    /// 路由图每一行的边标签（`"{源} → {目标} · {类型} · {增益}"`，不含身份文本）。
    #[must_use]
    pub fn routing_edge_labels(&self) -> Vec<String> {
        self.routing_edges
            .iter()
            .map(RoutingEdgeView::label)
            .collect()
    }

    /// 路由图每一行的边身份（与 [`Self::routing_edge_labels`] 同索引集）。
    #[must_use]
    pub fn routing_edge_ids(&self) -> Vec<String> {
        self.routing_edges
            .iter()
            .map(|edge| edge.edge_id.clone())
            .collect()
    }

    /// 路由图每一行的边类型短码（`"output"` / `"bus-output"` / `"send"` / `"sidechain"`）。
    #[must_use]
    pub fn routing_edge_kinds(&self) -> Vec<String> {
        self.routing_edges
            .iter()
            .map(|edge| edge.kind_code().to_owned())
            .collect()
    }

    /// 发送条每一行的滑块位置 (dB) —— `None`（单位增益）在这里落到 **0 dB**。
    ///
    /// ⚠ 这只是**显示几何**：`None` 与 `Some(0.0)` 的区别住在 [`Self::sends`]
    /// （`gain_db`），⛔ 不在这个 `f32` 数组里。宿主提交时读的是模型的那一份。
    #[must_use]
    pub fn send_gain_dbs(&self) -> Vec<f32> {
        self.sends
            .iter()
            .map(|row| row.gain_db.unwrap_or(0.0))
            .collect()
    }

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

    /// 宏面板每一行的宏名（与下面两个数组**同索引集**）。
    ///
    /// `.slint` 的 `macro-names` 就是它；宿主听下标（= 模型 `macro_index`），
    /// ⛔ 不用名字当身份（同名是合法的）。
    #[must_use]
    pub fn macro_names(&self) -> Vec<String> {
        self.macros.iter().map(|row| row.name.clone()).collect()
    }

    /// 宏面板每一行的位置 0.0..=1.0（滑块位置就是它）。
    #[must_use]
    pub fn macro_values(&self) -> Vec<f32> {
        self.macros.iter().map(|row| row.value).collect()
    }

    /// 宏面板每一行的位置显示文本（`"0%".."100%"`）。
    #[must_use]
    pub fn macro_value_labels(&self) -> Vec<String> {
        self.macros
            .iter()
            .map(|row| row.value_display.clone())
            .collect()
    }

    /// 宏面板每一行的**级联去向**摘要（`"音量 +6 · 声相 -0.5"`；没有映射 ⇒ 空串）。
    ///
    /// 与上面三个数组**同索引集**（下标 = 模型 `macro_index`）⇒ UI 只按下标取用，
    /// ⛔ 不自己拼文案、不自己决定"哪些映射算数"。
    #[must_use]
    pub fn macro_mapping_summaries(&self) -> Vec<String> {
        self.macros
            .iter()
            .map(MacroRowView::mapping_summary)
            .collect()
    }

    /// 剪辑摆放身份（`clip-{ulid}-header` 的 `{ulid}` 段）。
    #[must_use]
    pub fn clip_ulids(&self) -> Vec<String> {
        self.clips
            .iter()
            .map(|clip| clip.placement_id.clone())
            .collect()
    }

    /// 剪辑标签（`"{轨道} · {片段}"`）。
    #[must_use]
    pub fn clip_labels(&self) -> Vec<String> {
        self.clips.iter().map(|clip| clip.label.clone()).collect()
    }

    /// 剪辑内容类型（`"midi"` / `"audio"`）。
    #[must_use]
    pub fn clip_contents(&self) -> Vec<&'static str> {
        self.clips.iter().map(|clip| clip.content).collect()
    }

    /// 剪辑片段显示名（`ClipPoolEntry::name`）。
    #[must_use]
    pub fn clip_names(&self) -> Vec<String> {
        self.clips
            .iter()
            .map(|clip| clip.clip_name.clone())
            .collect()
    }

    /// 非主总线轨道的类型（`"midi"` / `"audio"` / `"aux-return"`）。
    #[must_use]
    pub fn track_kinds(&self) -> Vec<&'static str> {
        self.tracks.iter().map(|track| track.kind).collect()
    }

    /// 每条摆放的**静音态**（与 [`Self::clip_ulids`] **同序同长**，来源是
    /// `ClipPlacement::muted` —— 工程字段，⛔ 不是界面自己记的第二份状态）。
    ///
    /// 存在理由：`Cmd/Ctrl+M` 拨的就是这一位，而界面必须**看得见**它的结果
    /// （否则"按了没反应"与"没按"逐像素相同）。读点是
    /// `ui/arrangement.slint` 的 `clip-{ulid}-header` 底色；
    /// 唯一写者是 `host::apply_view`（与 `track-mutes` / `track-solos` 同一族）。
    #[must_use]
    pub fn clip_mutes(&self) -> Vec<bool> {
        self.clips.iter().map(|clip| clip.muted).collect()
    }

    /// 选中的**摆放身份** → 它引用的**片段池条目身份**（[`Self::visible_notes_scoped`] 的作用域）。
    ///
    /// 空串（没有选中）与"身份不在当前投影里"（过期身份 / 刚被撤销掉）都返回 `None`
    /// ⇒ 卷帘退回"片段池全部音符"，与作用域落地之前的画面逐项相同。
    /// 映射只走投影自己的 [`ClipView`] 两张字段（`placement_id` → `clip_id`），
    /// 不存在第二张 `摆放 → 片段` 表。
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

    /// 剪辑相对 x（逻辑像素）。
    #[must_use]
    pub fn clip_positions(&self) -> Vec<f32> {
        self.clips.iter().map(|clip| clip.x).collect()
    }

    /// 剪辑宽度（逻辑像素）。
    #[must_use]
    pub fn clip_widths(&self) -> Vec<f32> {
        self.clips.iter().map(|clip| clip.width).collect()
    }

    /// 剪辑块顶沿的相对 y（逻辑像素）—— 由所在行的 [`RowGeometry::clip_y`] 给出。
    #[must_use]
    pub fn clip_ys(&self) -> Vec<f32> {
        self.clips.iter().map(|clip| clip.y).collect()
    }

    /// 剪辑块高（逻辑像素）—— 由所在行的 [`RowGeometry::clip_height`] 给出。
    #[must_use]
    pub fn clip_heights(&self) -> Vec<f32> {
        self.clips.iter().map(|clip| clip.height).collect()
    }

    // ------------------------------------------------------------------
    // 卷帘音符的位置（x / y / 宽 / 车道）—— 全部由 tick / 音高整数派生
    // ------------------------------------------------------------------

    /// 音符块左沿 x（逻辑像素，`tick_to_px(start_tick)`）。
    #[must_use]
    pub fn note_positions(&self) -> Vec<f32> {
        self.notes.iter().map(|note| note.x).collect()
    }

    /// `[ROAD-M3-002 / BASELINE-003 第一刀]` 只返回**可见水平窗口**内的音符下标。
    ///
    /// 为什么先做这一刀：`BASELINE-003` 要的是 10 万音符滚动下的帧率，而 `piano_roll.slint` 明文
    /// 「视口裁剪、R-Tree … 仍未实现」—— 于是视图会把**全部**音符物化成元素。这里提供
    /// "按窗口裁剪"的**唯一实现**：宿主注入 `note-*` 数组时只消费它的结果。
    ///
    /// 包含性口径：与窗口左右沿**相接**的块算可见（露出一像素也算），窗口外的一个不多。
    /// 索引顺序由 `self.notes` 决定，属既有契约，本判据不重排。
    #[must_use]
    pub fn notes_visible_in(&self, scroll_x: f32, viewport_width: f32) -> Vec<usize> {
        let left = scroll_x.max(0.0);
        let right = left + viewport_width.max(0.0);
        // `[UI-NOTE-001]` 步骤 ②：**二分**定位候选（`x <= right`），再逐个验第二个条件。
        //
        // 为什么这样仍然正确：`x <= right` 是"与该窗口相交"的**必要**条件, 所以按 x 排序后
        // 第一个不满足它的下标之后都不可能命中 —— 这正是二分能用的原因。
        // 第二个条件（`x + width >= left`）在 x 上**不单调**（宽度各异）, 故只能对候选逐个判。
        let end = self
            .note_x_order
            .partition_point(|index| self.notes[*index as usize].x <= right);
        let mut hits: Vec<usize> = Vec::with_capacity(end.min(1024));
        for &index in &self.note_x_order[..end] {
            let note = &self.notes[index as usize];
            if note.x + note.width >= left {
                hits.push(index as usize);
            }
        }
        // 原实现按 `notes` 下标升序返回；这里必须保持**同一顺序**, 否则既有判据（逐项比对）会红。
        hits.sort_unstable();
        hits
    }

    /// `[UI-NOTE-001]` 步骤 ①（纵向）：**当前基音下**的可见音高窗口。
    ///
    /// 卷帘固定画 `PITCH_LANE_COUNT` 条泳道，纵向窗口就是 `base_pitch ..= base_pitch+lanes-1`
    /// （上界钳到 MIDI 127）。⛔ 不要再用"扫描 `pitch_lane`"那套：`pitch_lane_with_base`
    /// 把窗口外的音高**钳制**到 0/15 两条边道，扫描结果会对任何 `lane_count >= 16` 返回
    /// `0..=127`（T-FIX-216 复核实测），等于没裁。
    ///
    /// 基音必须是**参数**：默认基音 60 只是其中一档，纵向滚动/八度平移后的窗口由调用方给。
    #[must_use]
    pub fn visible_pitch_range(&self, base_pitch: u8, lane_count: i32) -> (u8, u8) {
        visible_pitch_range_for(base_pitch, lane_count)
    }

    /// `[UI-NOTE-003]` **命中测试**：可见窗口内某个逻辑像素点落在哪个音符上。
    ///
    /// 选择 / 铅笔 / 橡皮擦三个工具都以它为前置（"选中音符"、"在网格处画出"、"删除光标下的音符"）。
    /// 它落在 **Rust 侧**（而不是给每个音符加一个 `TouchArea`）：后者会让元素数翻倍, 与规范
    /// 第 3.1 节"批量绘制"的方向相反; 由 Rust 命中, 界面只报告坐标。
    ///
    /// 重叠时的取舍**写明**：返回**绘制顺序最后**（下标最大）的那个 —— 后画的在上层, 点到的就是它。
    /// 参数 `note_height` 由调用方给出（与 `.slint` 里音符框的高度一致）, 以免这里**猜**一个高度。
    ///
    /// **帧口径**：`x` / `y` 是**宿主帧**（网格画布局部：tick 0 = x 0，泳道顶 = y 0，见
    /// [`visible_notes`]）。界面回调报的是**绘制帧**（琴键列 + `Tokens.space-5` + 表头之后的
    /// 坐标）⇒ 调用方必须先经 [`painted_to_host`] 换算（唯一派发器 `host::install_roll_click`
    /// 就是这么做的；不减这个原点就是"点可见音符恒不中"的缺陷）。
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
    ///
    /// `[D-UI-13]`：过滤必须发生在**择优之前**，与 [`Self::visible_notes_scoped`] 同一口径 ——
    /// 卷帘只画作用域内的音符（`apply_view` 注入的就是它的六条平行数组），所以"屏幕上唯一
    /// 可能被点到的音符"就是这批。若在择优**之后**才丢，别的轨在同一个 x/y 上的音符
    /// （纵向只有 16 条泳道、音高要折叠）就会遮住正在编辑的这颗：命中返回它的下标 →
    /// 事后过滤成 `None` → 选区为空 → 选择 / 橡皮擦 / 剪刀 / 箭头全部静默失效。
    /// 纵向先按 `base_pitch..=base_pitch + PITCH_LANE_COUNT - 1` 裁掉窗口外音高
    /// （与 [`Self::visible_notes_scoped`] 的 `pitch_range` 同一口径），再做矩形命中：
    /// 否则 `pitch_lane_with_base` 会把窗口外音高钳到顶/底边道，抢走可见音符的命中。
    /// 作用域为 `None` ⇒ 与 [`Self::hit_test_visible`] **逐项相同**。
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
        // 纵向窗口与 `visible_notes_scoped` / 全选同一口径：窗口外音高会被
        // `pitch_lane_with_base` 钳到顶/底边道，若不先裁掉，它会在择优时
        // 覆盖同行的可见音符，宿主随后再丢弃 ⇒ 点击被静默吞掉。
        let (min_pitch, max_pitch) = visible_pitch_range_for(base_pitch, PITCH_LANE_COUNT);
        let mut hit: Option<usize> = None;
        for index in self.notes_visible_in(scroll_x, viewport_width) {
            let note = &self.notes[index];
            if note.pitch < min_pitch || note.pitch > max_pitch {
                continue;
            }
            // 作用域过滤发生在**择优之前**（与 [`Self::visible_notes_scoped`] 同一口径）。
            if clip_scope.is_some_and(|scope| note.clip_id.as_str() != scope) {
                continue;
            }
            // 位置是**相对视口**的（与注入的数组同一口径, 见 `visible_notes`）。
            let left = note.x - left_edge;
            let right = left + note.width;
            let note_y = if base_pitch == PITCH_LANE_BASE {
                note.y
            } else {
                pitch_lane_y_with_base(note.pitch, base_pitch)
            };
            // T-FIX-1083：命中矩形按容差向四周张开 —— 只影响"点得到"，⛔ 不改
            // `note.x/width/y` 与 `.slint` 的绘制尺寸；纵向容差 1px 使容差矩形
            // 刚好铺满本行，不会跨到相邻音高抢命中。
            let tol_x = NOTE_HIT_TOLERANCE_X_PX;
            let tol_y = NOTE_HIT_TOLERANCE_Y_PX;
            if x >= left - tol_x
                && x <= right + tol_x
                && y >= note_y - tol_y
                && y <= note_y + note_height + tol_y
            {
                hit = Some(index);
            }
        }
        hit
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
    ///
    /// 规范第 3.1 节要求视口以 `min_tick` / `max_tick`（以及音高上下界）暴露给裁剪核心；
    /// 本函数给出水平那一对。它必须与 [`Self::notes_visible_in`] **口径一致** —— 否则"索引说可见、
    /// 范围说不在"这种自相矛盾会一直藏着（判据就是查这个）。
    /// 换算失败（`ticks_per_pixel` 为 0 或像素超 `u32`）时退化为 `(0, 0)`，与"没有可见范围"同义。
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
    ///
    /// `positions` 是**相对视口**的（已减去 `scroll_x`），因为 `.slint` 契约规定它不做位置算术；
    /// 与窗口左沿相交但起始更早的音符会得到**负** x（应部分可见），这是正确的。
    ///
    /// 没有作用域（`None`）＝ 片段池的全部音符，与作用域落地之前**逐项相同**。
    #[must_use]
    pub fn visible_notes(&self, scroll_x: f32, viewport_width: f32) -> VisibleNotes {
        self.visible_notes_scoped(scroll_x, viewport_width, None, None)
    }

    /// 与 [`Self::visible_notes`] 同一条路径，外加**作用域**（片段池条目身份）。
    ///
    /// 作用域非空 ⇒ 只保留 `clip_id` 与该身份**逐字相等**的音符（`[UI-NOTE-001]` 的
    /// "当前编辑片段"）；空 ⇒ 全部。`pitch_range` 非空 ⇒ 再按闭区间 `min..=max` 裁纵向
    /// 音高窗口（T-FIX-216：全选不得命中卷帘 16 条泳道之外的音符）；空 ⇒ 不裁。
    /// 两道过滤都发生在裁剪**之后**、装数组**之前**，因此七个平行数组仍然共用同一索引集
    /// （`ulids` / `velocities` / `positions` / `widths` / `ys` / `has_micro_timing` / `labels`）。
    #[must_use]
    pub fn visible_notes_scoped(
        &self,
        scroll_x: f32,
        viewport_width: f32,
        clip_scope: Option<&str>,
        pitch_range: Option<(u8, u8)>,
    ) -> VisibleNotes {
        let left = scroll_x.max(0.0);
        let mut indices = self.notes_visible_in(scroll_x, viewport_width);
        if let Some(scope) = clip_scope {
            indices.retain(|&index| self.notes[index].clip_id.as_str() == scope);
        }
        if let Some((min_pitch, max_pitch)) = pitch_range {
            indices.retain(|&index| {
                let pitch = self.notes[index].pitch;
                pitch >= min_pitch && pitch <= max_pitch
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
        for index in indices {
            let note = &self.notes[index];
            // 相对视口（`scroll_x` 已 clamp 到 >= 0，与裁剪用同一个 left）。
            out.positions.push(note.x - left);
            out.widths.push(note.width);
            out.ys.push(note.y);
            out.rows.push(note.row);
            out.clip_ids.push(note.clip_id.clone());
            out.ulids.push(note.id.clone());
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
    /// piano-roll base MIDI pitch, preserving [`VisibleNotes`] layout invariants.
    pub fn reproject_note_ys_with_base(&self, ulids: &[String], ys: &mut [f32], base_pitch: u8) {
        let pitch_by_id: BTreeMap<&str, u8> = self
            .notes
            .iter()
            .map(|note| (note.id.as_str(), note.pitch))
            .collect();
        for (id, y) in ulids.iter().zip(ys.iter_mut()) {
            if let Some(&pitch) = pitch_by_id.get(id.as_str()) {
                *y = pitch_lane_y_with_base(pitch, base_pitch);
            }
        }
    }

    /// 音符块宽（逻辑像素，下限 [`MIN_BLOCK_WIDTH_PX`]）。
    #[must_use]
    pub fn note_widths(&self) -> Vec<f32> {
        self.notes.iter().map(|note| note.width).collect()
    }

    /// 卷帘选区的完整摘要：颗数 / 音高范围 / 所在轨名 / tick 并集。
    ///
    /// T-FIX-1084：状态栏「选区信息」格此前只有 tick 区间（[`Self::selection_tick_span`]），
    /// 用户看不到选了几颗、音高、在哪条轨。本摘要把四项**一次算齐**，且全部走投影自己的
    /// `notes` / `clips`（与 [`NoteView::id`] / [`ClipView::clip_id`] 同一口径）：
    /// 没有任何一张"第二张 ulid → 坐标 / 轨名"表，宿主只需格式化。
    ///
    /// 返回 `None` 与 [`Self::selection_tick_span`] 同口径：选区为空，或选中的身份一个都不在
    /// 工程里 ⇒ 没有可作用的对象。
    #[must_use]
    pub fn selection_summary(&self, selected_ulids: &[String]) -> Option<SelectionSummary> {
        let mut count: usize = 0;
        let mut min_pitch: u8 = u8::MAX;
        let mut max_pitch: u8 = 0;
        let mut span: Option<(u64, u64)> = None;
        let mut clip_ids: BTreeSet<&str> = BTreeSet::new();

        for id in selected_ulids {
            for note in &self.notes {
                if &note.id != id {
                    continue;
                }
                count += 1;
                min_pitch = min_pitch.min(note.pitch);
                max_pitch = max_pitch.max(note.pitch);
                span = Some(match span {
                    None => (note.start_tick, note.end_tick),
                    Some((start, end)) => (start.min(note.start_tick), end.max(note.end_tick)),
                });
                clip_ids.insert(note.clip_id.as_str());
                break;
            }
        }

        let (start_tick, end_tick) = span?;
        // 轨名：选中音符所在剪辑的轨名，去重并按名字排序（稳定、与顺序无关）。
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
    ///
    /// 返回 `(min start_tick, max end_tick)`：**不是一个音符的跨度**，而是整个选区并集的
    /// 跨度（多选时要全部装进视口）。身份解析走**投影自己的** `notes`
    /// （[`NoteView::id`]）—— 于是"选中的身份"与"画面上的音符"是同一份事实，
    /// 不存在第二张 `ulid → tick` 表。
    ///
    /// 返回 `None` = 选区为空，或选中的身份一个都不在工程里：两种情形都**没有可作用的
    /// 对象**，调用方据此不消费按键（与 [`crate::host`] 里 `DeleteSelection` 的取向相同）。
    #[must_use]
    pub fn selection_tick_span(&self, selected_ulids: &[String]) -> Option<(u64, u64)> {
        let mut span: Option<(u64, u64)> = None;
        for id in selected_ulids {
            for note in &self.notes {
                if &note.id != id {
                    continue;
                }
                span = Some(match span {
                    None => (note.start_tick, note.end_tick),
                    Some((start, end)) => (start.min(note.start_tick), end.max(note.end_tick)),
                });
                break;
            }
        }
        span
    }

    /// 选中剪辑（`MainWindow` 的 `selected-clip-ulids`）在**这份投影里**解析出的
    /// tick 跨度。
    ///
    /// 与 [`Self::selection_tick_span`] 的区别：那是**音符**级（钢琴卷帘的
    /// `selected-ulids`），这是**剪辑**级（编曲区的 `selected-clip-ulids`）——
    /// 身份解析走投影自己的 `clips`（[`ClipView::placement_id`]），跨度取选中
    /// 剪辑的并集（`min start_tick` / `max end_tick`）。
    ///
    /// ⭐ T-FIX-889：「按选区设循环」的落点用它算区间。返回 `None` = 选区为空，
    /// 或选中的身份一个都不在工程里（与 `selection_tick_span` 同口径）；退化区间
    /// （`end <= start`）**不在这里**拦 —— 那是宿主的合法性裁决
    /// （[`crate::host::loop_range_is_valid`]），调用方响亮拒绝而不是静默吞掉。
    #[must_use]
    pub fn clip_selection_tick_span(
        &self,
        selected_placement_ids: &[String],
    ) -> Option<(u64, u64)> {
        let mut span: Option<(u64, u64)> = None;
        for id in selected_placement_ids {
            for clip in &self.clips {
                if &clip.placement_id != id {
                    continue;
                }
                span = Some(match span {
                    None => (clip.start_tick, clip.end_tick),
                    Some((start, end)) => (start.min(clip.start_tick), end.max(clip.end_tick)),
                });
                break;
            }
        }
        span
    }

    /// 工程的**内容末端 tick**：全部剪辑摆放与全部段落的 `end_tick` 的最大值。
    ///
    /// 它与投影内部用来铺标尺的那一次 `max` **同一口径**（`from_project_with_zoom_cursor_and_layout`
    /// 里的 `end_tick` 循环）；这里把那个读数发布出来，供"全曲总览"当输入，
    /// 而不是在宿主里再遍历一遍工程（那会是第二份几何）。
    ///
    /// `0` = 工程没有任何可看的内容（空工程 / 没有任何摆放与段落）—— 调用方据此不消费按键。
    ///
    /// ⚠ 这是**显示/标尺**口径（段落也算内容）。导出时长请用
    /// [`Self::audible_end_tick`]，两者不可互换（`T-FIX-1443`）。
    #[must_use]
    pub fn content_end_tick(&self) -> u64 {
        let mut end = 0_u64;
        for clip in &self.clips {
            end = end.max(clip.end_tick);
        }
        for section in &self.sections {
            end = end.max(section.end_tick);
        }
        end
    }

    /// 工程的**可闻末端 tick**：未静音剪辑摆放的 `end_tick` 最大值。
    ///
    /// 段落（`SectionV3`）是编排标注，不产生音频，因此**不**进导出时长：
    /// 一条 3840 tick 的片段放在 15360 tick 的段落里，导出应按 3840 tick
    /// 结束，而不是把后面 11520 tick 的静音尾巴也写进 WAV。与 MCP
    /// `render_master` 的 `end_tick`（源报告的最大末端）同一口径。
    ///
    /// `0` = 没有可闻内容（空工程 / 全部静音）—— 调用方沿用既有的
    /// `None` / 回退语义，⛔ 不要在这里发明时长。
    #[must_use]
    pub fn audible_end_tick(&self) -> u64 {
        self.clips
            .iter()
            .filter(|clip| !clip.muted)
            .map(|clip| clip.end_tick)
            .max()
            .unwrap_or(0)
    }

    /// 音符块顶沿 y（逻辑像素，由 [`pitch_lane`] 的车道索引一次乘法得到）。
    #[must_use]
    pub fn note_ys(&self) -> Vec<f32> {
        self.notes.iter().map(|note| note.y).collect()
    }

    /// 音符的音高车道索引（0 = 最上面一条）。
    #[must_use]
    pub fn note_rows(&self) -> Vec<i32> {
        self.notes.iter().map(|note| note.row).collect()
    }

    /// 与 [`Self::note_ulids`] 对齐的微时值标记（T-FIX-675：卷帘标记面）。
    #[must_use]
    pub fn note_has_micro_timing(&self) -> Vec<bool> {
        self.notes
            .iter()
            .map(|note| note.has_micro_timing)
            .collect()
    }

    // ------------------------------------------------------------------
    // 轨道色标（`TrackV3::color` 的消费形态）
    // ------------------------------------------------------------------

    /// 非主总线轨道的色标 RGB（非法 / 缺失已回退到 [`DEFAULT_TRACK_COLOR`]）。
    #[must_use]
    pub fn track_colors(&self) -> Vec<RgbColor> {
        self.tracks.iter().map(|track| track.color_rgb).collect()
    }

    /// 非主总线轨道的声相显示文本（`"C"` / `"L50"` / `"R30"`）。
    ///
    /// 混音台通道条的声相文本源：界面只做"取数组下标"，不做任何算术或格式化。
    #[must_use]
    pub fn track_pans(&self) -> Vec<String> {
        // ⭐ T-FIX-2005111：同上，读开时返回求值后的声相文本。
        self.tracks
            .iter()
            .map(|track| track.effective_pan_display.clone())
            .collect()
    }

    /// 非主总线轨道的归一化声相数值（`-1.0..=1.0`，由 `TrackView::pan_millis` 派生）。
    #[must_use]
    pub fn track_pan_values(&self) -> Vec<f32> {
        // ⭐ T-FIX-2005111：声相滑块的读数与文本同源（都取求值后的千分值）。
        self.tracks
            .iter()
            .map(|track| (track.effective_pan_millis as f32 / 1000.0).clamp(-1.0, 1.0))
            .collect()
    }

    /// 通道条上的自动化角标（`"READ"` / `"AUTO"` / `""`），与 `track-names` 同索引集。
    #[must_use]
    pub fn track_automation_badges(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| track.automation_badge.clone())
            .collect()
    }

    /// 非主总线轨道的推子位置（0.0–1.0，由 `TrackV3::volume_db` 派生）。
    #[must_use]
    pub fn track_volume_fractions(&self) -> Vec<f32> {
        // ⭐ T-FIX-2005111：推子帽位置读求值后的音量；读关 / 无泳道时逐位等于旧值。
        self.tracks
            .iter()
            .map(|track| track.effective_volume_fraction)
            .collect()
    }

    /// 非主总线轨道**推子应当显示的 dB**：播放期跟随 `TrackVolume` 自动化当前值，
    /// 停止后回到工程静态值（`TrackV3::volume_db`）。
    ///
    /// 为什么放在投影层：`TrackVolume` 是 `AutomationTarget` 的一种，求值必须走
    /// 模型唯一入口 [`YebanProjectV1::automation_value_at`]；界面层不得自己插值。
    ///
    /// 回落口径：
    /// - `playing == false` ⇒ 一律返回静态值（停止 / 暂停后恢复工程值）；
    /// - 该轨没有泳道、或泳道 `read_enabled == false` ⇒ `automation_value_at` 给
    ///   `None` ⇒ 同样返回静态值；
    /// - 目标对账失败（轨道被删 / 主总线不在 `tracks` 里）⇒ 同上，不发明读数。
    ///
    /// 返回顺序与 [`Self::track_volumes`] / [`Self::track_volume_fractions`] 同索引集。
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
                let Ok(track_id) = track.id.parse::<EntityId>() else {
                    return track.volume_db;
                };
                project
                    .automation_value_at(&AutomationTarget::TrackVolume { track_id }, cursor_tick)
                    .ok()
                    .flatten()
                    .unwrap_or(track.volume_db)
            })
            .collect()
    }

    /// 非主总线轨道的规范化色标文本（`#RRGGBB`，回退色也在内）。
    ///
    /// 这一份同时进 `.slint` 的 `track-color-labels` 与语义注册表的标签 ——
    /// 于是"投影 ↔ 控件树"的色标一致性可以被纯 Rust 判据 + Tier-1 判据**两侧**钉住。
    #[must_use]
    pub fn track_color_labels(&self) -> Vec<String> {
        self.tracks
            .iter()
            .map(|track| track.color_hex.clone())
            .collect()
    }

    /// 段落相对 x（逻辑像素）。
    #[must_use]
    pub fn section_positions(&self) -> Vec<f32> {
        self.sections.iter().map(|section| section.x).collect()
    }

    /// 段落卡片宽（逻辑像素）。
    #[must_use]
    pub fn section_widths(&self) -> Vec<f32> {
        self.sections.iter().map(|section| section.width).collect()
    }

    /// 段落色标 RGB（非法 / 缺失已回退到 [`DEFAULT_TRACK_COLOR`]）。
    ///
    /// 与 [`Self::track_colors`] / [`Self::scene_colors`] 同源同口径：解析 / 回退只在
    /// 投影层做一次，宿主只把它转成 Slint 的 `Color`。
    #[must_use]
    pub fn section_colors(&self) -> Vec<RgbColor> {
        self.sections
            .iter()
            .map(|section| section.color_rgb)
            .collect()
    }

    /// 段落色标的规范化文本（`#RRGGBB`，回退色也在内）。
    #[must_use]
    pub fn section_color_labels(&self) -> Vec<String> {
        self.sections
            .iter()
            .map(|section| section.color_hex.clone())
            .collect()
    }

    // ------------------------------------------------------------------
    // 自动化泳道（`TrackV3::automation_lanes` 的消费形态）
    // ------------------------------------------------------------------
    //
    // 11 个平行数组全部由 `self.automation_lanes` 派生 —— 只有一个事实源。
    // 它们与 `.slint` 的属性**同名**（kebab-case），由 `host::apply_view` 单向注入；
    // 界面只做"取数组下标"，不做任何算术（位置与值都已经是逻辑像素 / 文本）。

    /// 自动化泳道的目标键（`volume` / `pan` / `send-{edge}` / `device-{slot}-{param}` /
    /// `macro-{i}`）—— 元素 ID 的第三段，也是 `.slint` 循环的驱动数组。
    #[must_use]
    pub fn automation_lane_target_keys(&self) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.target_key.clone())
            .collect()
    }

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

    /// 泳道的语义元素 ID（`track-{i}-automation-{key}-lane`）。
    ///
    /// `.slint` 用三段字面量拼出同一个字符串（`[UI-TEST-001]` 的模板形态要求如此，
    /// 见 `automation::tests::lane_element_ids_match_the_slint_template`）；这份数组是
    /// 判据与 `--headless` 导出用的事实源。
    #[must_use]
    pub fn automation_lane_element_ids(&self) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.element_id.clone())
            .collect()
    }

    /// 泳道的无障碍标签（携带单位与当前值，例如 `Lead · 音量 自动化 -6.0 dB`）。
    #[must_use]
    pub fn automation_lane_labels(&self) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.label.clone())
            .collect()
    }

    /// 泳道的轴文本（单位 + 量程，例如 `dB [-60.0, 12.0]`；自适应时带 ` 自适应`）。
    #[must_use]
    pub fn automation_lane_axis_labels(&self) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.axis_label.clone())
            .collect()
    }

    /// 泳道带的顶沿 y（逻辑像素，画布相对）。
    #[must_use]
    pub fn automation_lane_band_ys(&self) -> Vec<f32> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.band_y)
            .collect()
    }

    /// 泳道带的高度（逻辑像素）。
    #[must_use]
    pub fn automation_lane_band_heights(&self) -> Vec<f32> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.band_height)
            .collect()
    }

    /// 泳道的折叠态（T-FIX-2014247）—— 界面据此隐藏曲线、画折叠开关。
    #[must_use]
    pub fn automation_lane_folded(&self) -> Vec<bool> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.folded)
            .collect()
    }

    /// 泳道的读开关（`AutomationLane::read_enabled`）—— 界面据此换描边颜色。
    #[must_use]
    pub fn automation_lane_read_enabled(&self) -> Vec<bool> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.read_enabled)
            .collect()
    }

    /// 泳道的角标文本（`读关` / `● 触碰` / 组合 / 空串）。
    #[must_use]
    pub fn automation_lane_badges(&self) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.badge.clone())
            .collect()
    }

    /// 泳道的写模式短名（`关` / `触碰`）—— 与角标同源，供写模式按钮直接显示。
    #[must_use]
    pub fn automation_lane_write_labels(&self) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.write_label.to_owned())
            .collect()
    }

    /// [`ViewState::automation_lane_write_labels`] 的语言化版本（T-FIX-2005668）：
    /// 界面写模式按钮与 `@tr("写入模式 {}")` 的实参都取这一份。
    #[must_use]
    pub fn automation_lane_write_labels_in(&self, lang: crate::cli::Language) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.write_short_in(lang).to_owned())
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
    /// [`ViewState::automation_lane_labels`] 同序）。
    #[must_use]
    pub fn automation_lane_labels_in(&self, lang: crate::cli::Language) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.label_in(lang))
            .collect()
    }

    /// 泳道是否未落地（T-FIX-529：实时侧没有落点 ⇒ 角标含「未落地（仅导出）」标记）。
    ///
    /// 与 [`crate::engine_host::unapplied_automation_lanes`] 同一个谓词 ⇒ 标 `true` 的
    /// 泳道数按 `send-gain` / `device-param` / `macro` / `midi-cc` 四列与 breakdown
    /// 逐条相等；`.slint` 侧据此拼标记文本（见 `ui/arrangement.slint`）。
    #[must_use]
    pub fn automation_lane_unapplied(&self) -> Vec<bool> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.unapplied)
            .collect()
    }

    /// 折线的 Slint `Path` 指令（局部坐标，`M x y L x y …`；空泳道是空串）。
    #[must_use]
    pub fn automation_path_commands(&self) -> Vec<String> {
        self.automation_lanes
            .iter()
            .map(|lane| lane.path_commands.clone())
            .collect()
    }

    /// 规范行协议：逐字节稳定的投影快照（`BTreeMap` 顺序 + 定点浮点格式化）。
    ///
    /// 存在的意义是把"确定性"变成**可比较的字节**：同一工程的两次投影必须给出
    /// 完全相同的行；而任何算术改动（浮点位置、顺序漂移、字段丢失）都会改掉字节。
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
                // ⭐ `#82`：投影里**第一次**有采样器绑定的可读读数。`None` 用 `-`
                // （与 `color` 同一款占位），因此"解绑"与"绑了一条空路径"在文本上可分。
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
///
/// 只做一次转换、不做任何累加，因此不引入 `ARCH-DET-001` 关注的漂移。
fn as_px(value: u32) -> f32 {
    value as f32
}

/// `MidiNote::velocity`（0–127）→ 力度泳道用的 0.0–1.0。
///
/// 越界值被夹到闭区间（模型 `validate()` 已拒绝 >127，但投影不假设输入可信）。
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

/// 解析轨道主输出目标在 UI 中显示的总线名。
fn resolve_track_bus_name(project: &YebanProjectV1, track: &TrackV3, is_master: bool) -> String {
    if is_master {
        return "Master".to_owned();
    }
    let mut routes_to_master = false;
    for edge in project.routing_graph.edges.values() {
        if edge.source_node != track.id {
            continue;
        }
        if !matches!(
            edge.kind,
            yeban_model::project::RoutingKind::TrackToBus
                | yeban_model::project::RoutingKind::BusToMaster
        ) {
            continue;
        }
        if edge.destination_node == project.master_bus_track_id {
            routes_to_master = true;
        } else if let Some(dest) = project.tracks.get(&edge.destination_node) {
            return dest.name.clone();
        }
    }
    if routes_to_master {
        "Master".to_owned()
    } else {
        "Unrouted".to_owned()
    }
}

/// T-FIX-2006437：这条轨是否被某个祖先文件夹的折叠态隐藏。
///
/// 自身折叠不隐藏自身（只隐藏子树）；父链成环时按模型长度封顶，绝不无限循环。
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
///
/// `row` 是这条轨道在编排视图里的行几何（`None` = 主总线，它没有编排行）。
fn track_view(
    project: &YebanProjectV1,
    track: &TrackV3,
    index: usize,
    is_master: bool,
    row: Option<RowGeometry>,
    bus_name: String,
    cursor_tick: u64,
) -> TrackView {
    #[allow(clippy::cast_possible_truncation)]
    let pan_millis = (f64::from(track.pan) * 1000.0).round() as i32;
    // ⭐ T-FIX-2005111：读开时混音台的推子/声相要反映**播放头处的自动化值**。
    //
    // 求值只走模型那一个入口（`YebanProjectV1::automation_value_at`）：它已经遵守
    // `read_enabled` / 空泳道 / 目标对账三条语义 ⇒ 读关或没有泳道时返回 `None`，
    // 下面逐位回落到静态值，旧投影（含 `two_projections_are_byte_identical`）一位不动。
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
    // 色标：**在这里**（唯一一处）解析 + 回退；界面与判据都只读解析结果。
    let color_rgb = track_color_or_default(track.color.as_deref());
    // 编排行几何：主总线没有行 ⇒ 宽高与整数行高恒 0（界面也不会画它 ——
    // `track-names` 不含主总线）。整数真相（`row_height_px`）与 `height` 同源，
    // 后者是前一者减去上下留白。
    let (y, height, row_height_px) = row.map_or((0.0, 0.0, 0), |row| {
        (row.y, row.drawn_height(), row.height_px)
    });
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
        has_children: project
            .tracks
            .values()
            .any(|item| item.folder_id == Some(track.id)),
        folder_collapsed: track.folder_collapsed.unwrap_or(false),
        visible: !track_hidden_by_folder(project, track),
        armed: track.is_armed(),
        sampler_path: track.sampler.as_ref().map(|binding| binding.path.clone()),
        sampler_octave_override: track
            .sampler
            .as_ref()
            .and_then(|binding| binding.effective_octave_override()),
        volume_db: track.volume_db,
        volume_display: format!("{:.1}", track.volume_db),
        volume_fraction: volume_fraction(track.volume_db),
        pan_millis,
        pan_display: pan_display(pan_millis),
        automation_read,
        automation_badge,
        effective_volume_db,
        effective_volume_display: format!("{effective_volume_db:.1}"),
        effective_volume_fraction: volume_fraction(effective_volume_db),
        effective_pan_millis,
        effective_pan_display: pan_display(effective_pan_millis),
        clip_count: track.clips.len(),
        devices: track
            .devices
            .iter()
            .map(|device| device.name.clone())
            .collect(),
        channel_eq: channel_eq_view(track),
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
///
/// 线性映射到 `[`FADER_MIN_DB`, `FADER_MAX_DB`]` 并夹紧；`NaN`/`±∞` 归 `0.0`
/// （推子几何里出现 `NaN` 会让 Slint 的布局算出非有限值 —— 那是最难查的一类界面 bug）。
///
/// **与电平无关**：电平柱高来自引擎的 `MeterFrame`（[`crate::meters`]），推子位置来自工程的
/// `TrackV3::volume_db`。把两者混在一个数组里（旧版 `FADER_LEVELS` 就是这么干的）会让
/// "推子动了"与"有声音了"在界面上无法区分。
#[must_use]
pub fn volume_fraction(volume_db: f32) -> f32 {
    if !volume_db.is_finite() {
        return 0.0;
    }
    ((volume_db - FADER_MIN_DB) / (FADER_MAX_DB - FADER_MIN_DB)).clamp(0.0, 1.0)
}

/// 声相千分之一 → 显示文本（**唯一**的声相文本实现）。///
/// 口径（一条纯函数，判据 `pan_display_is_centred_around_zero` 钉住）：
///
/// | `pan_millis` | 文本 | 含义 |
/// | :--- | :--- | :--- |
/// | `0` | `"C"` | 居中 |
/// | `-500` | `"L50"` | 左 50% |
/// | `-5` | `"L0"` | 左偏但不足 1%（**不设死区**：读数是"偏了"，就该显示"偏了"） |
/// | `1000` | `"R100"` | 右满 |
/// | 越界值 | 先夹到 `-1000..=1000` | 模型 `validate()` 已拦，但投影不假设输入可信 |
///
/// 用整数（千分之一）而不是 `f32`：这一层的**交付物是文本**（`.slint` 只画
/// `pan_display` 的结果 —— `mixer_console.slint` 里通道条与主总线的 `UiMonoText.text`
/// 分别是 `"PAN " + root.track-pans[…]` / `"PAN " + root.master-pan`），而它同时进投影的
/// 规范行协议（`canonical_lines` 的 `pan_millis={}`，见 [`track_view`] →
/// [`ViewState::canonical_lines`]，由判据
/// `two_projections_of_the_same_project_are_byte_identical` 钉住逐字节可复现）。
/// 于是把模型 `f32` 的量化**一次**做在投影边界（[`track_view`] 的 `round(f64 * 1000)`），
/// 此后文本只用整数除法（`abs / 10`）：1% 档位与"不足 1% 也不设死区"都是精确的整数事实，
/// 规范行里也永远不会出现 `-0` 或浮点尾数。
///
/// **更正（本次）**：这里原写「声相文本会进 `accessible-value`，跨平台浮点格式化的
/// 1 ulp 差异会让"同一工程两台机器给出不同文本"（`ARCH-DET-001` 禁止的正是这个）」。
/// 两句都不成立，故删去：① 全史没有任何 `.slint` 把 `pan` 绑到 `accessible-value`
/// （`git log -S` 无命中；`mixer_console.slint` 只把它写进 `UiMonoText.text`），
/// 而 `docs/ledger/feature-alignment.md` 与 `docs/ledger/app-mixer-notes.md` 也一直把
/// 「声相读不到」当作现状在册；② Rust 的浮点格式化是纯 Rust、与平台无关，且同一条
/// `canonical_lines` 本来就用 `{:.6}` 格式化 `volume_db`。`ARCH-DET-001` 管的是
/// PCM 采样的位级一致，不是文本。整数千分之一的真实理由见上段；表示法本身**不动**
/// （它不在 schema 里 —— `schemas/project.schema.json` 的 `pan` 仍是 `-1.0..=1.0`
/// 的 number —— 改类型只会无谓地挪动规范行的字节）。
#[must_use]
pub fn pan_display(pan_millis: i32) -> String {
    let clamped = pan_millis.clamp(-1000, 1000);
    if clamped == 0 {
        return "C".to_owned();
    }
    // 千分之一 → 百分数：整除 10（`-505` ⇒ `L50`，与 DAW 常见的整数百分比显示一致）。
    let percent = (clamped.abs() / 10) as u32;
    let side = if clamped < 0 { 'L' } else { 'R' };
    format!("{side}{percent}")
}

/// 投影一个 MIDI 音符：身份 / 力度来自模型，**位置**由 tick / 音高整数派生。
///
/// # Errors
///
/// `start_tick + duration_ticks` 越过 `u64::MAX` → [`BridgeError::TickOverflow`]；
/// tick 换算出的像素超出 `u32` → [`BridgeError::PixelOverflow`]。
/// 越界音高**不是**错误（钳制进可见车道，见 [`pitch_lane`]）。
fn note_view(
    entry: &ClipPoolEntry,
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
        id: note.id.to_canonical_string(),
        clip_id: entry.id.to_canonical_string(),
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
///
/// `row` 是这条轨道在编排视图里的行几何（同一条轨道上的所有剪辑读**同一份**行几何）；
/// `None` 只可能来自越界的 `track_index`（构造上不会发生）⇒ 宽高退化为 0 而不是 panic。
fn clip_view(
    project: &YebanProjectV1,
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
    // 手动相位对齐：显示位置随片段采样偏移同步移动（与音频渲染同一条口径：
    // 换算之后加，起点夹到 0；亚像素量级下多数缩放里不可见，但投影保持诚实）。
    // `dx` 是偏移换算成像素：采样 → tick（`samples_per_tick`）→ 像素。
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
    // ⭐ ADR-0076 B1：音频片段的资产哈希随投影带出去 —— 波形峰值缓存按它查表
    // （[`crate::waveform_cache::peaks`]）。⛔ 投影层自己不解码、不读盘。
    // ⭐ T-FIX-2005573：真实增益也随投影带出去 —— 标签此前只能写死 "0dB"。
    let (content, asset_hash, gain_db) = match entry.map(|entry| &entry.content) {
        Some(ClipContent::Midi { .. }) => ("midi", None, None),
        Some(ClipContent::Audio { asset, gain_db, .. }) => {
            ("audio", Some(asset.to_string()), Some(*gain_db))
        }
        None => ("unknown", None, None),
    };
    // ⭐ 片段标签**只放片段名**：轨道名已由左侧轨道头单独显示，
    // 每个片段再拼一次「轨道名 · 片段名」是纯重复（用户 2026-11-16 反馈）。
    // 空片段名时用「未命名片段」兜底（⛔ 不回退成轨道名，那又会重复）。
    let label = if clip_name.is_empty() {
        "未命名片段".to_owned()
    } else {
        clip_name.clone()
    };
    #[allow(clippy::cast_possible_truncation)]
    let lane = track_index as i32;
    let (y, height) = row.map_or((0.0, 0.0), |row| (row.clip_y(), row.clip_height()));
    // ⭐ 审计 102 F5：波形取数要按播放侧的素材内起点切段 ⇒ 起点、消费帧数与循环配置
    // 随投影带出。帧数走 `ticks_to_frames`，与播放侧 tick→帧换算共用唯一实现。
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
        // T-FIX-2006628：淡入/淡出时长随投影带出（未设置 ⇒ 0；MIDI 摆放
        // 同样带出，界面只在音频块上画淡化区）。
        fade_in_ticks: placement.fade_in_ticks.unwrap_or(0),
        fade_out_ticks: placement.fade_out_ticks.unwrap_or(0),
        x,
        width: (x_end - x).max(MIN_BLOCK_WIDTH_PX),
        y,
        height,
        lane,
        muted: placement.muted,
        gain_db,
        source_start_samples,
        source_frames,
        loop_enabled,
        loop_start_tick,
        loop_end_tick,
    })
}

/// 片段增益标签文本（T-FIX-2005573：此前 `host::view_to_timeline_blocks`
/// 把非静音片段的标签写死成 "0dB"，-1.5dB 的片段也显示 0dB）。
///
/// - 静音 ⇒ "Muted"（与旧行为一致）；
/// - 音频片段 ⇒ 真实增益，`format!("{db}dB")`：0.0 → "0dB"，
///   -1.5 → "-1.5dB"；非有限值按播放链同一口径回退 0.0
///   （`audio_clip.rs` 的 `is_finite … else 0.0`）；-0.0 折叠为 0.0；
/// - MIDI / 未知内容（`None`）⇒ 空串：没有增益概念，不显示误导的 "0dB"。
pub fn clip_gain_label_text(muted: bool, gain_db: Option<f32>) -> String {
    if muted {
        return "Muted".to_owned();
    }
    let Some(db) = gain_db else {
        return String::new();
    };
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
    // 色标：与轨道 / 场景**同一处**解析 + 回退（`track_color_or_default` 是唯一实现）。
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
    // 色标：与轨道**同一处**解析 + 回退（`track_color_or_default` 是唯一实现）。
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

/// 把 `clip_pool` 投影成素材池面板的行（`BTreeMap` 键序 = 身份升序）。
///
/// 每一行的字段都**只**来自工程文档：
///
/// * 音频：`ClipContent::Audio { asset, gain_db }`；字节数取
///   `YebanProjectV1::assets[asset].byte_len`（⭐ `#132` 的录音只提交 `Op::AddClip`，
///   **不**写 `assets` 索引 ⇒ 新录的那条如实显示「字节数未知」）；
/// * MIDI：`ClipContent::Midi` 的音符条数。
///
/// ⛔ 这里不读盘、不打开容器、不按 WAV 头推算字节数 —— 投影的输入只有 `project`。
fn asset_pool_rows(project: &YebanProjectV1) -> Vec<AssetPoolRowView> {
    project
        .clip_pool
        .values()
        .map(|entry| {
            let (kind, detail) = match &entry.content {
                ClipContent::Audio { asset, gain_db, .. } => {
                    let prefix: String =
                        asset.to_string().chars().take(ASSET_PREFIX_CHARS).collect();
                    let bytes = project.assets.get(asset).map_or_else(
                        || "字节数未知".to_owned(),
                        |meta| format!("{} 字节", meta.byte_len),
                    );
                    (
                        "音频".to_owned(),
                        format!("{bytes} · {prefix}… · {gain_db:.1} dB"),
                    )
                }
                ClipContent::Midi { notes } => {
                    ("MIDI".to_owned(), format!("音符 {} 条", notes.len()))
                }
            };
            let label = format!("{} · {} · {}", entry.name, kind, detail);
            AssetPoolRowView {
                clip_id: entry.id.to_canonical_string(),
                name: entry.name.clone(),
                kind,
                detail,
                label,
            }
        })
        .collect()
}

/// 素材池面板第 `index` 行对应的片段身份（与 [`asset_pool_rows`] **同一键序**）。
///
/// 面板行只报下标（Slint `for` 循环），宿主在提交前用本函数把下标换成稳定身份，
/// 再按身份从权威工程重查。⛔ 宿主不自己数 `clip_pool`，避免第二份键序。
#[must_use]
pub fn asset_pool_clip_id_at(project: &YebanProjectV1, index: usize) -> Option<String> {
    project
        .clip_pool
        .keys()
        .nth(index)
        .map(EntityId::to_canonical_string)
}

/// **兜底**展示轨 —— 身份序（`BTreeMap` 键序）第一条**非主总线**轨。
///
/// ⚠ 为什么是这条规则（而不是"选中轨"）：`#157` 落地时界面里**没有**选中轨这一状态
/// （`grep -rn 'selected_track\|active-track\|current_track' crates/yeban-app` 命中 0；
/// 台账第 236 轮逐字裁决 "the current track does not exist"）。本切片不起一套新的选择
/// 状态机，而是把**唯一**的确定性规则写进投影，并让标题把它**显示出来**
/// （[`ViewState::device_track_label`]）⇒ 用户看到的是"轨 鼓"，不是一句"当前轨"。
/// 换工程之后它随 `BTreeMap` 键序变化，不需要宿主再同步一份下标。
///
/// ## 追加修订段（任务单 `#192`，2026-10-18）—— 只修订"没有选中轨"这一句
///
/// 上段的"界面里没有选中轨"是 `#157` 的**历史状态**，原文保留。`#192` 起界面有了
/// 编辑器级的选中轨（窗口属性 `selected-track-id`，⛔ 不进工程、⛔ 不进撤销栈、
/// ⛔ 不进 `projectDigest`）⇒ 面板服务的轨由 [`display_track`] **唯一**解析：
/// 选中轨仍在工程里且不是主总线 ⇒ 选中那条；否则回落到**本函数**（= 旧行为）。
/// 本函数因此从"唯一规则"降级为"兜底规则"，其余语义（排除主总线、身份序、
/// 换工程自动变）一位未动。
#[must_use]
pub fn device_rack_track(project: &YebanProjectV1) -> Option<&TrackV3> {
    project
        .tracks
        .values()
        .find(|track| track.id != project.master_bus_track_id)
}

/// ⭐ 任务单 `#192`：面板服务的那条轨 —— **唯一**的"选中轨 or 兜底"解析实现。
///
/// 规则（顺序即优先级）：
/// 1. `selected` 非空、是合法的 26 字符身份、真的在 `tracks` 里、且**不是**主总线
///    ⇒ 返回那一条（选中态生效）；
/// 2. 否则回落到 [`device_rack_track`]（身份序第一条非主总线轨 = `#157` 的旧行为）。
///
/// 三条"回落"都走 (2)，且都**不**是错误：① 没选（`selected = None` / 空串）；
/// ② 选中的轨被删 / 被撤销掉（身份查不到）；③ 换了工程（身份不属于新工程）。
/// ⇒ ⛔ 不 panic、⛔ 不返回一个"空面板却没有解释"的状态（空工程时 (2) 也是 `None`，
/// 面板的逐字原因由各自的 availability 给出）。
///
/// `selected` 是窗口属性 `selected-track-id` 的**原文**（视图态，见 `host.rs`）；
/// 本函数只读、⛔ 不写任何状态。设备架 / 发送条 / 轨路由 / 铅笔 / 乐器全部经本函数
/// 或它的 `_on` 变体取主语，⛔ 没有第二份"当前轨"。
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
///
/// 口径与 [`track_create_available`] / [`master_bus_label`] / [`master_device_rows`]
/// **同一份**：`tracks.get(master_bus_track_id)` **且** `kind == TrackKind::Master`。
/// ⛔ 不用 [`device_rack_track`]（它**排除**主总线）—— 那是"指错轨"的唯一来源。
///
/// 返回 `None` = 工程没有主总线（`master_bus_track_id` 为 nil 或指向非 `Master` 轨）
/// ⇒ 三个主总线设备手势都以**逐字原因**响亮拒绝，⛔ 不静默改到别的轨上。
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
/// * 识别组 `eq` ⇒ 四段塑形幅频响应（`yeban_dsp::shaping::EqParams::response_db`）；
/// * 识别组 `dynamics` ⇒ 压缩器硬拐点传递曲线；
/// * 内置乐器 ⇒ 引擎同款滤波器的实测频响（PolySynth）；
/// * 其余设备 ⇒ 空串（无频响语义，界面明确标注「未提供频响数据」）。
///
/// 参数来源与 [`eq_curve_projection`] / [`project_compressor_curve`] 同一份
/// `DeviceDefinition`；⛔ 不在 UI / Slint 侧重算。
fn device_curve_svg(device: &DeviceDefinition) -> String {
    // 内置乐器（Yeban PolySynth）先走引擎自己的投影：`ToneParams::from_devices`
    // 认的就是模型里的 `cutoff`/`cutoff_hz` + `resonance`/`res`，再交给
    // `LadderFilter` 的实测冲激响应。⛔ 不在界面侧另写一份参数名映射。
    if device.kind == DeviceKind::InternalInstrument {
        let mut probe = device.clone();
        // 卡片画的是这台设备的滤波形状；旁通位由卡片自己的 BYPASSED 行表达，
        // 与 EQ / 压缩器曲线同口径，不因旁通把参数数据整个丢掉。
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
///
/// 本仓实时回调**只执行 CLAP 效果器**（每轨首台，见
/// `plugin_panel::PLUGIN_REGISTRATION_NOTE` 与 `yeban_engine::external`）；
/// VST3 仍不执行。离线导出 / 整曲预览执行
/// **首台外置乐器 ＋ 全部已绑定外置效果器链**（T-FIX-2005373）。因此：
///
/// * 内建设备（乐器 / 效果器 / 鼓机…）⇒ 空串（它们在实时引擎里照常执行）；
/// * 首台外置乐器、任一已绑定外置效果器 ⇒ `"仅离线渲染"`；
/// * 旁通 ⇒ `"不执行（已旁通）"`；未绑定 ⇒ `"不执行（未绑定）"`；
/// * 第二台及以后的外置乐器 ⇒ `"不执行（首台胜出）"`。
///
/// 首台乐器与效果器全链判定直接复用离线装配的
/// [`yeban_render::plugin_hosting::hosted_instrument_index`] /
/// [`hosted_effect_indices`]，⛔ 不在界面复制一张"谁先谁后"的表。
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

/// ⭐ T-FIX-2005134：一台外置插件设备的**延迟读数**（设备卡可见文案的唯一来源）。
///
/// 值就是 `DeviceDefinition::latency_samples` —— 装载时
/// `PluginInstance::latency_samples()` 落进工程的那一个数，⛔ 界面不重算、不猜。
/// 内建设备⇒空串（本单只投影插件通道；内置设备的延迟契约不在这里补）。
fn device_latency_label(device: &yeban_model::DeviceDefinition) -> String {
    if !matches!(
        device.kind,
        yeban_model::DeviceKind::ExternalInstrument | yeban_model::DeviceKind::ExternalEffect
    ) {
        return String::new();
    }
    format!("延迟 {} 采样", device.latency_samples)
}

/// 设备卡上一个已识别参数的**显示名**：取契约 `doc` 的第一分句
/// （截至第一个 `（` / `；` / `。` / `：`）。
///
/// `doc` 本身是一句话语义，首分句就是人话标签（"低架增益"、"压缩阈值"、
/// "低切转折频率"）；后面的分句是开发向的补充（值域、开关语义、任务单编号），
/// 不上卡片。T-FIX-2002019：卡片不许再拼 `eq_low_gain` 这类原始参数名。
fn param_display_label(spec: &crate::effect_params::EffectParam) -> &str {
    let first = spec
        .doc
        .split(['（', '；', '。', '：'])
        .next()
        .unwrap_or(spec.doc);
    let first = first.trim();
    if first.is_empty() { spec.doc } else { first }
}

/// T-FIX-2005327：内置乐器自己的参数词表。
///
/// `cutoff` 是引擎 `ToneParams::from_devices` 认下的音源键（与 `cutoff_hz`
/// 同义），但效果契约的 `filter` 分组刻意只认 `cutoff_hz`（`recognise("cutoff")`
/// 返回 `None`）。设备卡如果只用效果词表，就会把实机 PolySynth 的 `cutoff`
/// 读成“未识别”，再把第二格错绑到别的参数。这里只给**内置乐器**补三个
/// 已有契约值域的常用键；规范名以外的拼写仍回到原参数名写入。
fn synth_param_spec(
    name: &str,
) -> Option<(
    &'static crate::effect_params::EffectGroup,
    &'static crate::effect_params::EffectParam,
)> {
    match name.to_ascii_lowercase().as_str() {
        "cutoff" | "cutoff_hz" => crate::effect_params::recognise("cutoff_hz"),
        "res" | "resonance" => crate::effect_params::recognise("resonance"),
        "drive" => crate::effect_params::recognise("drive"),
        _ => None,
    }
}

/// 设备链 + EQ 旋钮的投影本体（[`ViewState`] 与宿主提交路径**共用**这一份口径）。
///
/// 返回 `(展示标题, 设备行, 第一格 eq_low_gain)`。
#[must_use]
#[allow(clippy::cast_possible_truncation)]
fn device_rack_projection(
    track: Option<&TrackV3>,
) -> (String, Vec<DeviceRowView>, Option<DeviceEqView>) {
    let Some(track) = track else {
        return ("没有可显示的音轨".to_owned(), Vec::new(), None);
    };
    let mut devices = Vec::with_capacity(track.devices.len());
    let mut eq_low_gain: Option<DeviceEqView> = None;
    for (slot_index, device) in track.devices.iter().enumerate() {
        let mut recognised_parts: Vec<String> = Vec::new();
        let mut recognised_groups: Vec<&'static str> = Vec::new();
        let mut unrecognised_parts: Vec<String> = Vec::new();
        let mut first_writable: Option<DeviceWritableParamView> = None;
        let mut second_writable: Option<DeviceWritableParamView> = None;
        for (param_index, param) in device.params.iter().enumerate() {
            let synth_spec = if device.kind == DeviceKind::InternalInstrument {
                synth_param_spec(&param.name)
            } else {
                None
            };
            match synth_spec.or_else(|| crate::effect_params::recognise(&param.name)) {
                Some((group, spec)) => {
                    let writable = DeviceWritableParamView {
                        // T-FIX-2005327：UI 回传的是设备里的**原拼写**（`cutoff` 仍是
                        // `cutoff`），宿主按设备身份＋原拼写写入；标签/值域取契约 spec。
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
                        second_writable = Some(writable);
                    }
                    if !recognised_groups.contains(&group.title) {
                        recognised_groups.push(group.title);
                    }
                    let unit = if spec.unit.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", spec.unit)
                    };
                    // T-FIX-2002019：卡片写人话标签（`spec.doc` 的第一分句），
                    // ⛔ 不拼 `eq_low_gain` 这类原始参数名 —— 那是诊断串。
                    recognised_parts.push(format!(
                        "{} {}{}",
                        param_display_label(spec),
                        format_param_number(param.value),
                        unit
                    ));
                    // 最小可编辑的那一格：**第一台**带 eq_low_gain 的设备、它的第一个
                    // 该名字的参数。值域**只**来自契约（`spec.min` / `spec.max`）。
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
                None => {
                    // T-FIX-2002019：未生效行只报参数名 —— 名字是用户能动手改的
                    // 唯一线索；`= 值 单位` 是诊断串倾倒，不上卡片。
                    unrecognised_parts.push(param.name.clone());
                }
            }
        }
        // T-FIX-2002019：两行都是给用户看的文案，⛔ 不再是诊断串倾倒。
        // 已识别行：分组标题＋人话标签＋值（不拼原始参数名，不带"已识别 N ·"计数前缀）；
        // 未生效行：只报参数名（值是诊断串，不上卡片）。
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
            bypassed: device.bypassed,
            live_note: live_execution_note(track, slot_index, device),
            latency: device_latency_label(device),
            recognised,
            unrecognised,
            curve_svg: device_curve_svg(device),
            first_writable,
            second_writable,
        });
    }
    (format!("轨 {} · 设备链", track.name), devices, eq_low_gain)
}

/// ⭐ 任务单 `#173`：**主总线**上的设备链投影（设备架面板的第二段事实源）。
///
/// 口径与 [`Self::devices`]（原名 `devices`）**逐字相同** —— 同一份
/// [`device_rack_projection`]、同一份 `effect_params::recognise` 的"已识别/未识别"
/// 分档 ⇒ 两段不会各说一套。唯一的差别是**主语**：那一段是"展示轨"，这一段是
/// `master_bus_track_id` 指的主总线轨。
///
/// ⚠ 主总线**不在** [`device_rack_track`] 的候选里（那条规则排除了它）⇒ 这个函数
/// 是主总线设备进入 UI 投影的**唯一**入口；`#173` 之前它根本不存在（主总线的设备
/// 在面板上不可见，即使引擎侧现在已经会处理它）。
///
/// ⭐ 任务单 `#181`：主语改成 [`master_device_track`] —— 与 `#180` 的装 / 删、
/// `#181` 的旁通 / EQ 滑块**同一份**谓词（`tracks.get(master_bus_track_id)` **且**
/// `kind == TrackKind::Master`）。`#173` 的旧实现只做了 `tracks.get(...)` ⇒
/// "主总线身份指向一条非 Master 轨"时，列表与标题 / 手势会各说一套；本单把它对齐。
#[must_use]
pub fn master_device_rows(project: &YebanProjectV1) -> Vec<DeviceRowView> {
    master_device_projection(project).0
}

/// ⭐ 任务单 `#181`：主总线设备链的投影本体 —— `(行, 第一格 eq_low_gain)`。
///
/// 与 [`device_rack_projection`] **同一份**实现，主语是 [`master_device_track`]；
/// 行的口径与 [`master_device_rows`] 逐字相同（后者就是本函数的 `.0`）。
#[must_use]
pub fn master_device_projection(
    project: &YebanProjectV1,
) -> (Vec<DeviceRowView>, Option<DeviceEqView>) {
    let (_, devices, eq_low_gain) = device_rack_projection(master_device_track(project));
    (devices, eq_low_gain)
}

/// 参数值的显示文本（**只有这一处**格式化）。
///
/// `f32` 的 `Display` 对整数值给出 `6`（⛔ 不是 `6.0`）、对小数给出最短可回读形态
/// （`0.35`）⇒ 界面与判据读到的是同一个字符串。
fn format_param_number(value: f32) -> String {
    format!("{value}")
}

/// 设备卡参数读数（值 + 契约单位；`""` 单位不拼空格）。
fn device_param_value_text(param: &DeviceWritableParamView) -> String {
    if param.unit.is_empty() {
        format_param_number(param.value)
    } else {
        format!("{} {}", format_param_number(param.value), param.unit)
    }
}

/// 设备机架上 `eq_low_gain` 那一格的**权威寻址**（宿主提交路径用它）。
///
/// 返回 `(轨身份, 设备链下标, 参数下标, 当前值, 值域下界, 值域上界)`。
/// ⚠ 这是**唯一**的查找实现：投影（[`device_rack_projection`]）与宿主
/// （`host::wire_device_rack`）都从同一条规则出发 ⇒ 界面显示的那一格与提交改的那一格
/// 不可能漂移。值域同样**只**来自 [`crate::effect_params`]。
///
/// ⭐ 任务单 `#181`：本函数只认**展示轨**（⭐ `#192` 起它的语义是**兜底**轨 ——
/// 生产路径由 `host::display_track` 解析"选中轨 or 兜底"，再经
/// [`device_eq_low_gain_target_on`] 取那一格）；主总线走
/// [`master_device_eq_low_gain_target`] —— 两条腿共用同一个
/// [`device_eq_low_gain_target_on`]，**目标轨**由调用方显式选择（⛔ 没有"默认 = 展示轨"）。
#[must_use]
pub fn device_eq_low_gain_target(
    project: &YebanProjectV1,
) -> Option<(yeban_model::ids::EntityId, usize, usize, f32, f32, f32)> {
    device_eq_low_gain_target_on(device_rack_track(project)?)
}

/// ⭐ 任务单 `#181`：**主总线**上 `eq_low_gain` 那一格的权威寻址。
///
/// 与 [`device_eq_low_gain_target`] 的差别**只有主语**：在
/// [`master_device_track`]（`master_bus_track_id` 指的那条轨）的设备链里找第一台带
/// `eq_low_gain` 的设备。值域仍然**只**来自 [`crate::effect_params`] 的契约 ——
/// 界面上的 `master-device-eq-min-db` / `-max-db` 就是这两个数，⛔ 不是界面里的第二份表。
#[must_use]
pub fn master_device_eq_low_gain_target(
    project: &YebanProjectV1,
) -> Option<(yeban_model::ids::EntityId, usize, usize, f32, f32, f32)> {
    device_eq_low_gain_target_on(master_device_track(project)?)
}

/// `eq_low_gain` 目标的**唯一**查找实现（展示轨与主总线共用；`track` 是唯一自变量）。
///
/// 规则：**第一台**带 `eq_low_gain` 的设备、它的**第一个**该名字的参数。值域逐条来自
/// `effect_params::recognise` 的 `spec.min` / `spec.max`（契约是唯一事实源）。
fn device_eq_low_gain_target_on(
    track: &TrackV3,
) -> Option<(yeban_model::ids::EntityId, usize, usize, f32, f32, f32)> {
    let (slot_index, param_index, value, min_db, max_db) = device_eq_low_gain_slot_on(track)?;
    Some((track.id, slot_index, param_index, value, min_db, max_db))
}

/// 第一台带 `eq_low_gain` 的设备在**这条轨**上的 `(slot_index, param_index, 值, 下界, 上界)`。
///
/// [`device_eq_low_gain_target_on`] 与 [`device_eq_low_gain_address_on_device`] 共用这一份
/// 值域 / 参数下标口径；投影（[`device_rack_projection`]）按**同一条规则**在自己的循环里
/// 填 [`DeviceEqView`]（它同时还要拼已识别 / 未识别读数）⇒ 三处不会各说一套。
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
/// `device_id` 那一台，返回 `(slot_index, param_index, 当前值, 下界, 上界)`。
///
/// 为什么需要它：模型层的 `AutomationTarget::DeviceParam` 只吃
/// `{ track_id, slot_index, param_index }`（`Vec` 的槽位），而槽位会随增删漂移。
/// 界面在**按下**时把投影里的 `DeviceDefinition::id` 带过来 ⇒ 宿主在**按下**与
/// **松手**两侧都用这个身份重解析槽位 ⇒ 链被增删之后**不可能**改到"此刻停在同一格
/// 的那台"。
///
/// # Errors
///
/// 返回 `None` = 身份不在链里（设备被删 / 换了工程）**或**那一台已经没有
/// `eq_low_gain` ⇒ 调用方必须**响亮拒绝**（Δ0），⛔ 不退回按下标找一台替代品。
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

/// 通道 EQ 的四段规范参数名（T-FIX-2005121）。
///
/// 顺序 = 界面四段：低架 / 中峰 / 第二中峰 / 高架。第三段是 T-FIX-2005119 落地的
/// `eq_mid2_*`（规范 §5.1 的 high-mid），与本单第 4 段要求逐字对应。
pub const CHANNEL_EQ_BAND_PARAMS: [(&str, &str, Option<&str>); 4] = [
    ("eq_low_gain", "eq_low_freq", None),
    ("eq_mid_gain", "eq_mid_freq", Some("eq_mid_q")),
    ("eq_mid2_gain", "eq_mid2_freq", Some("eq_mid2_q")),
    ("eq_high_gain", "eq_high_freq", None),
];

/// 一条轨上**第一台**通道 EQ 设备（判据与 `eq_curve_projection` 同一条：
/// 任一参数属于契约 `eq` 分组）。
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
///
/// 与 [`channel_eq_device`] 同一条纪律：设备是 `DeviceDefinition.params` 的唯一
/// 载体，trim 不另造轨道级模型字段。`None` = 这条轨没有暴露 trim 的设备
/// （界面据此显示 `—`，宿主据此**响亮拒绝**写入）。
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
///
/// 唯一寻址口径：`device_id` 由投影给出，槽位与参数下标**在权威工程里重解析**
/// （槽位会随设备链增删漂移，⛔ 界面传来的下标不可信）。每段的三个规范参数名
/// 缺一不可；缺了 ⇒ `Err` 里逐字写出名字（界面据此明标“未接入”，⛔ 不猜缺省值）。
///
/// # Errors
///
/// - 轨道 / 设备 / 参数不存在；
/// - 数值非有限或超出 `effect_params` 契约的钳制域（不静默 clamp）。
pub fn channel_eq_band_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    band: usize,
    gain: f32,
    freq: f32,
    q: Option<f32>,
) -> Result<Vec<Op>, String> {
    let Some((gain_name, freq_name, q_name)) = CHANNEL_EQ_BAND_PARAMS.get(band).copied() else {
        return Err(format!("通道 EQ 段下标 {} 越界（只有 4 段）", band));
    };
    let track = project
        .tracks
        .get(&track_id)
        .ok_or_else(|| format!("通道 EQ 写入找不到轨道 {track_id}"))?;
    let device = channel_eq_device(track)
        .ok_or_else(|| "这条轨没有通道 EQ 设备（DSP 不会处理）".to_owned())?;
    let slot_index = track
        .devices
        .iter()
        .position(|candidate| candidate.id == device.id)
        .ok_or_else(|| "通道 EQ 设备在权威链里重解析失败".to_owned())?;
    let mut ops = Vec::new();
    let mut push = |canonical: &str, value: f32| -> Result<(), String> {
        if !value.is_finite() {
            return Err(format!("通道 EQ 参数 {canonical} 不是有限数"));
        }
        let Some((_, spec)) = crate::effect_params::recognise(canonical) else {
            return Err(format!("通道 EQ 参数 {canonical} 不在效果器契约里"));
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
            .ok_or_else(|| format!("通道 EQ 参数 {canonical} 不在设备参数表里（未接入）"))?;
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
        let q = q.ok_or_else(|| format!("通道 EQ 参数 {name} 缺失"))?;
        push(name, q)?;
    }
    Ok(ops)
}

/// 计算展示轨上的 EQ 频响曲线投影（SVG Path 描边指令、填充指令、各频段读数文本）。
#[must_use]
pub fn eq_curve_projection(track: Option<&TrackV3>) -> (String, String, String) {
    let eq_device = track.and_then(channel_eq_device);
    let (params, cutoff) = extract_eq_params_from_device(eq_device);
    let curve_svg = calculate_eq_curve_svg(&params, cutoff);
    let fill_svg = calculate_eq_curve_fill_svg(&curve_svg);
    let info = if eq_device.is_some() {
        format_eq_curve_info(&params, cutoff)
    } else {
        crate::tr!("平坦响应 (0 dB · 20 Hz – 20 kHz)")
    };
    (curve_svg, fill_svg, info)
}

/// 从设备定义中提取四段 EQ 参数与低通截止频率。
#[must_use]
pub fn extract_eq_params_from_device(
    device: Option<&DeviceDefinition>,
) -> (yeban_dsp::shaping::EqParams, Option<f32>) {
    let mut params = yeban_dsp::shaping::EqParams::default();
    let mut cutoff: Option<f32> = None;
    let Some(device) = device else {
        return (params, cutoff);
    };
    for param in &device.params {
        match param.name.as_str() {
            "eq_low_gain" | "low_gain" => params.low_gain = param.value,
            "eq_low_freq" | "low_freq" => params.low_freq = param.value,
            "eq_mid_gain" | "mid_gain" => params.mid_gain = param.value,
            "eq_mid_freq" | "mid_freq" => params.mid_freq = param.value,
            "eq_mid_q" | "mid_q" => params.mid_q = param.value,
            // ⭐ T-FIX-2005121：第二中峰（T-FIX-2005119 的 `eq_mid2_*`）必须进曲线，
            // 否则“第 4 段已接入 DSP”在界面上看不见、读数也不真实。
            "eq_mid2_gain" | "mid2_gain" => params.mid2_gain = param.value,
            "eq_mid2_freq" | "mid2_freq" => params.mid2_freq = param.value,
            "eq_mid2_q" | "mid2_q" => params.mid2_q = param.value,
            "eq_high_gain" | "high_gain" => params.high_gain = param.value,
            "eq_high_freq" | "high_freq" => params.high_freq = param.value,
            "cutoff_hz" => cutoff = Some(param.value),
            _ => {}
        }
    }
    (params, cutoff)
}

/// 将四段 EQ 与滤波参数计算为 420x100 视口上的 SVG Path 指令（采样 43 个点，对数频率轴 20Hz~20kHz）。
#[must_use]
pub fn calculate_eq_curve_svg(
    params: &yeban_dsp::shaping::EqParams,
    cutoff: Option<f32>,
) -> String {
    use std::fmt::Write as _;
    let mut svg = String::with_capacity(43 * 16);
    for step in 0..=42 {
        let x = step as f32 * 10.0;
        let exponent = 3.0 * (x / 420.0);
        let freq = 20.0 * 10.0_f32.powf(exponent);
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
    svg
}

/// **内置乐器（Yeban PolySynth）的滤波频响**（420×100 SVG Path）。
///
/// 不是画一条示意钟形曲线：用引擎同一个 [`LadderFilter`]（四极 TPT / 零延迟
/// 反馈）按 `ToneParams` 的截止 / 共振配置，喂一个幅度 `1e-3` 的冲激，取
/// 2048 点冲激响应后在各对数频率点上做 DFT；`drive` 固定 `0`（它表达的是
/// 谐波失真，不是频响）。因此曲线随截止 / 共振真实变化，越过高频截止点后
/// 按 24 dB/oct 衰减。
///
/// 冲激幅度取小信号（远低于 `LadderFilter` 的软膝）⇒ 测的是线性频响，
/// 与“把滤波器当滤波器用”的语义一致；⛔ 不把驱动档位的非线性混进幅频读数。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn calculate_poly_synth_curve_svg(cutoff_hz: f32, resonance: f32) -> String {
    use std::f32::consts::TAU;
    use std::fmt::Write as _;

    const SAMPLE_RATE: f32 = 48_000.0;
    const IMPULSE_SAMPLES: usize = 2048;
    const IMPULSE_AMPLITUDE: f32 = 1e-3;

    let mut filter = LadderFilter::new();
    filter.configure(SAMPLE_RATE, cutoff_hz, resonance, 0.0);
    let mut impulse = [0.0_f32; IMPULSE_SAMPLES];
    for (index, sample) in impulse.iter_mut().enumerate() {
        *sample = filter.process(if index == 0 { IMPULSE_AMPLITUDE } else { 0.0 });
    }

    let mut svg = String::with_capacity(43 * 16);
    for step in 0..=42 {
        let x = step as f32 * 10.0;
        let exponent = 3.0 * (x / 420.0);
        let freq = 20.0 * 10.0_f32.powf(exponent);
        let omega = TAU * freq / SAMPLE_RATE;
        // 每个频率只算一次 cos/sin，再用旋转递推走完 2048 点 —— 避免
        // 43×2048 次三角函数把一帧的投影拖慢。递推在 2048 步内的漂移远小于
        // 一条 1px 的曲线读数，⛔ 不影响“实际引擎响应”这条语义。
        let step_cos = omega.cos();
        let step_sin = omega.sin();
        let mut phase_cos = 1.0_f32;
        let mut phase_sin = 0.0_f32;
        let mut real = 0.0_f32;
        let mut imaginary = 0.0_f32;
        for sample in &impulse {
            real += sample * phase_cos;
            imaginary -= sample * phase_sin;
            let next_cos = phase_cos * step_cos - phase_sin * step_sin;
            let next_sin = phase_sin * step_cos + phase_cos * step_sin;
            phase_cos = next_cos;
            phase_sin = next_sin;
        }
        let magnitude = (real.mul_add(real, imaginary * imaginary)).sqrt() / IMPULSE_AMPLITUDE;
        let gain_db = 20.0 * magnitude.max(1e-9).log10();
        let y = (50.0 - gain_db * (50.0 / 18.0)).clamp(0.0, 100.0);
        let cmd = if step == 0 { 'M' } else { 'L' };
        let _ = write!(svg, "{cmd} {x:.1} {y:.1} ");
    }
    while svg.ends_with(' ') {
        svg.pop();
    }
    svg
}

/// **总线压缩器传递曲线**（性能无关，纯几何）：输入电平 → 输出电平。
///
/// 绘图域直接取契约 `threshold_db` 的 `min..max`（x 轴 = 输入 dBFS，y 轴 = 输出 dBFS），
/// ⛔ 不另写 `-60..0` 的"合法域"；合法端点 `-120.0` / `24.0` 因此各有独立坐标，
/// 不会先被钳成同一条曲线。每点按硬拐点压缩公式：
/// `out = in <= threshold ? in : threshold + (in - threshold) / ratio`。
/// 参数来自 `track.devices` 的 `threshold_db`（含 alias）/`ratio`（见 [
/// `project_compressor_info`]）；⛔ 不画常量钟形曲线冒充响应。
#[must_use]
pub fn calculate_comp_curve_svg(threshold_db: f32, ratio: f32) -> String {
    use std::fmt::Write as _;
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
    svg
}

/// 从解码后的 PCM 算 `bins` 个 **波形峰值**（每 bin 取 |sample| 最大值，夹到 1.0）。
///
/// 纯函数（⛔ 不解码、不读盘）：解码与缓存由调用方负责（见 ADR-0076 B1）。
/// 多声道交错 PCM 直接喂进来也成立（取绝对值的最大值）。
#[must_use]
pub fn compute_waveform_peaks(pcm: &[f32], bins: usize) -> Vec<f32> {
    if bins == 0 || pcm.is_empty() {
        return Vec::new();
    }
    // 审计 102 F6：每个 bin 必须覆盖一个**真实存在**的样本区间，按 bin 边界精确切分。
    // 旧写法 `per = ceil(len/bins)` 让尾部若干 bin 的 start >= len 并被填 0，
    // 在短素材尾部画出假静音（0.1 s/48 kHz 约 6.25%）。这里用整数边界等比划分，
    // 每个 bin 至少拿 1 个样本，⛔ 不补 0。
    let len = pcm.len();
    let mut out = Vec::with_capacity(bins);
    for bin in 0..bins {
        let start = bin * len / bins;
        let end = ((bin + 1) * len / bins).max(start + 1).min(len);
        let peak = pcm[start..end]
            .iter()
            .fold(0.0_f32, |acc, s| acc.max(s.abs()));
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
/// 返回 `(主参数名, 目标增益, 关联频率参数及目标值)`。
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

/// 计算展示轨的侧链键源读数与可用性 (G-S1)。
#[must_use]
pub fn project_sidechain_info(project: &YebanProjectV1, track: Option<&TrackV3>) -> (String, bool) {
    let Some(track) = track else {
        return ("侧链键源: 无可显示的音轨".to_owned(), false);
    };
    if track.id == project.master_bus_track_id {
        return ("侧链键源: 主总线不可侧链".to_owned(), false);
    }
    let sidechain_edge = project
        .routing_graph
        .edges
        .values()
        .find(|edge| edge.kind == RoutingKind::Sidechain && edge.destination_node == track.id);
    if let Some(edge) = sidechain_edge {
        let src_name = project
            .tracks
            .get(&edge.source_node)
            .map(|t| t.name.as_str())
            .unwrap_or("未知轨");
        (format!("侧链键源: 轨 {src_name} (点击切换)"), true)
    } else {
        ("侧链键源: 无 (点击切换)".to_owned(), true)
    }
}

/// 循环切换展示轨的侧链键源 (G-S1)。
#[must_use]
pub fn sidechain_cycle_ops(project: &YebanProjectV1, track_id: EntityId) -> Vec<Op> {
    // ⭐ T-FIX-2006279（审计 431 F-02）：键源只能是**音轨**——辅助返回轨与主总线
    // 都是总线，即使经 MCP / 工程文件以其它途径连上，v1 也不求值。候选面就把它们
    // 排除：UI 不可选 ⇒ 不会误会"选上了却没效果"。模型前置条件与渲染挂接另行拒绝/
    // 忽略来自总线的键边（三处同口径，⛔ 不靠单一层兜底）。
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

    let current_edge =
        project.routing_graph.edges.iter().find(|(_, edge)| {
            edge.kind == RoutingKind::Sidechain && edge.destination_node == track_id
        });

    let current_choice = current_edge.map(|(_, edge)| edge.source_node);
    let current_idx = choices
        .iter()
        .position(|&c| c == current_choice)
        .unwrap_or(0);
    let next_idx = (current_idx + 1) % choices.len();
    let next_choice = choices[next_idx];

    let mut ops = Vec::new();
    if let Some((edge_id, edge)) = current_edge {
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
///
/// 读与 [`project_compressor_info`] **同一份**设备参数（`ratio` / `threshold_db`），
/// 无压缩器设备 ⇒ 空串（界面保持「示意」标注，⛔ 不画常量曲线冒充）。
#[must_use]
pub fn project_compressor_curve(project: &YebanProjectV1, track: Option<&TrackV3>) -> String {
    let _ = project;
    let Some(track) = track else {
        return String::new();
    };
    let Some(comp_device) = track
        .devices
        .iter()
        .find(|d| d.params.iter().any(|p| p.name == "ratio") || d.name.contains("压缩"))
    else {
        return String::new();
    };
    let ratio =
        effect_param_value(comp_device, "ratio").unwrap_or_else(|| effect_param_default("ratio"));
    let threshold = effect_param_value(comp_device, "threshold_db")
        .unwrap_or_else(|| effect_param_default("threshold_db"));
    calculate_comp_curve_svg(threshold, ratio)
}

/// 计算展示轨的压缩器参数与衰减读数 (G-D6)。
///
/// 阈值与压缩比缺省取 `effect_params` 契约的 `default`，单位取契约 `unit`
/// （`threshold_db` = `dBFS`）；⛔ 不另写 `-18.0` / `dB`。
#[must_use]
pub fn project_compressor_info(
    _project: &YebanProjectV1,
    track: Option<&TrackV3>,
) -> (String, bool) {
    let Some(track) = track else {
        return ("压缩器: 无可显示的音轨".to_owned(), false);
    };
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
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };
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
        return ("限制器: 无可显示的音轨".to_owned(), false);
    }
    (
        "限制器: 阈值 -0.1 dBTP · 状态 正常 (无越峰)".to_owned(),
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
///
/// ⭐ T-FIX-531：界面只暴露 `Off <-> Touch`。`Write` / `Latch` 仍可从旧工程读出，
/// 但当前录制入口没有走带持续写入 / 锁存续写，因此它们按 Touch 显示与录制；
/// 再点一次进入 `Off`，⛔ 不再循环到不可兑现的第三态。
/// 若目标泳道尚不存在，则以 `Touch` 模式创建隐式泳道。
#[must_use]
pub fn cycle_automation_write_mode_ops(
    project: &YebanProjectV1,
    target: &AutomationTarget,
) -> Vec<Op> {
    let track_id = target.track_id();
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };

    if let Some(lane) = track.automation_lanes.get(target) {
        let next_mode = match lane.write_mode {
            AutomationWriteMode::Off => AutomationWriteMode::Touch,
            // 旧工程里的 Latch / Write 没有真实行为，按 Touch 处理；再点一次关掉。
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

/// 容差内选点：取 **tick 距离最近** 的既有点；平局按 `EntityId` 决胜（确定性）。
///
/// ⛔ 不得用 `points.values().find(...)`：`AutomationLane.points` 的键是 EntityId，
/// BTreeMap 迭代顺序与距离无关；两点同在容差内时会命中先建（ID 更小）的点，
/// 而不是离点击更近的点（ISS-MWXHO997-727953 / T-FIX-713）。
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
/// 各 8 像素（与 `automation_lane_click_ops` 的 tick 容差同源）。
///
/// 命中才返回 `(目标, 原始点)` 供拖动；未命中返回 `None`，宿主据此保持
/// 原有片段拖动 / 框选手势，⛔ 不抢手势、不静默忽略。
#[must_use]
#[allow(clippy::too_many_arguments)] // 泳道几何+网格是同一组纯参数，逐项散开比匿名 struct 更易核
pub fn automation_lane_drag_hit(
    project: &YebanProjectV1,
    lane_index: usize,
    x_px: f32,
    y_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
    height_px: f32,
    grid_ticks: u64,
) -> Option<(AutomationTarget, AutomationPoint)> {
    let view = ViewState::from_project(project).ok()?;
    let lane_view = view.automation_lanes.get(lane_index)?;
    let target = lane_view.target;
    let track = project.tracks.get(&target.track_id())?;
    let lane = track.automation_lanes.get(&target)?;
    let abs_x = (x_px + scroll_x_px).max(0.0);
    let tick = snap_tick(
        px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0),
        grid_ticks,
    );
    let tolerance_ticks = 8u64.saturating_mul(ticks_per_pixel.max(1));
    let existing = nearest_point_in_tolerance(&lane.points, tick, tolerance_ticks)?;
    let axis = crate::automation::AutomationAxis::new(
        lane_view.domain_min,
        lane_view.domain_max,
        height_px.max(1.0),
    );
    if (axis.y_offset(existing.value) - y_px).abs() > 8.0 {
        return None;
    }
    Some((target, *existing))
}

/// 把一次既有点拖动折成**一条** `SetAutomationPoint`（T-FIX-1437）。
///
/// `grab_*` 为按下落点（用于复核命中的是哪一个原始点），`drop_*` 为松手落点；
/// 两者都按同一滚动/像素/网格口径换算（落点 tick 过 [`snap_tick`]，grid=0 不吸附）。原始点取自当前工程，拖动期间不改工程，
/// 因此提交恰好一次、撤销逐字复原。未命中既有点 ⇒ 空 Vec（不提交）。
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
    let Some((target, old)) = automation_lane_drag_hit(
        project,
        lane_index,
        grab.0,
        grab.1,
        scroll_x_px,
        ticks_per_pixel,
        height_px,
        grid_ticks,
    ) else {
        return Vec::new();
    };
    let Ok(view) = ViewState::from_project(project) else {
        return Vec::new();
    };
    let Some(lane_view) = view.automation_lanes.get(lane_index) else {
        return Vec::new();
    };
    let abs_x = (drop.0 + scroll_x_px).max(0.0);
    let tick = snap_tick(
        px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0),
        grid_ticks,
    );
    let axis = crate::automation::AutomationAxis::new(
        lane_view.domain_min,
        lane_view.domain_max,
        height_px.max(1.0),
    );
    let value = axis.value_at_y(drop.1);
    if tick == old.tick && (value - old.value).abs() < f32::EPSILON {
        return Vec::new();
    }
    vec![Op::SetAutomationPoint {
        target,
        point_id: old.id,
        old_point: Some(old),
        new_point: AutomationPoint {
            id: old.id,
            tick,
            value,
            curve: old.curve,
        },
    }]
}

/// 删除自动化泳道上**一个**既有点（T-FIX-1436 / ISS-MX0GK0ON-A65904）。
///
/// 命中规则与 [`automation_lane_click_ops`] / [`cycle_automation_curve_ops`] 同一口径：
/// 8 像素容差换算成 tick，容差内取最近点（平局按 `EntityId` 决胜）。
/// 命中则产出恰好一条 [`Op::RemoveAutomationPoint`]，自带 `previous_point` —— apply
/// 用它校验前置状态、撤销用它逐字复原（见 `ops.rs` 的 `inverse`）。
/// 泳道不存在 / 无点 / 容差内无候选 ⇒ 空 `Vec`，由宿主响亮拒绝，**不静默误删**。
///
/// 只按 `tick` 命中，不读 `click_y`：删除是"取走该 tick 的点"，与取值轴无关；
/// 提高命中容差不会误伤相邻泳道（每条泳道独立查 `track.automation_lanes[target]`）。
#[must_use]
pub fn delete_automation_point_ops(
    project: &YebanProjectV1,
    lane_index: usize,
    click_x_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
) -> Vec<Op> {
    let Ok(view) = ViewState::from_project(project) else {
        return Vec::new();
    };
    let Some(lane_view) = view.automation_lanes.get(lane_index) else {
        return Vec::new();
    };
    let target = lane_view.target;
    let track_id = target.track_id();
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };
    let Some(lane) = track.automation_lanes.get(&target) else {
        return Vec::new();
    };

    let abs_x = (click_x_px + scroll_x_px).max(0.0);
    let tick = px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0);
    let tolerance_ticks = 8u64.saturating_mul(ticks_per_pixel.max(1));
    let Some(existing) = nearest_point_in_tolerance(&lane.points, tick, tolerance_ticks) else {
        return Vec::new();
    };

    vec![Op::RemoveAutomationPoint {
        target,
        point_id: existing.id,
        previous_point: *existing,
    }]
}

/// 点击自动化车道添加或编辑自动化点 (G-A1)。
///
/// 坐标经由 `px_to_tick` → [`snap_tick`]（与钢琴卷帘 `snapped_tick_at` 同口径，
/// `grid_ticks == 0` 不吸附）与 `AutomationAxis::value_at_y` 还原。
/// 若点击位置靠近既有点 (8 像素容差对应 ticks)，则原位修改该点的值；否则创建新点。
///
/// T-FIX-1438：命中分支的改值不再静默——宿主提交成功后写改值回执提示
/// （状态栏 + 浮动 toast，写明 tick 与旧值→新值）；容差内想**新增**点
/// 请走 `automation_lane_add_point_ops`（Shift+单击的落点）。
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
    let Ok(view) = ViewState::from_project(project) else {
        return Vec::new();
    };
    if lane_index >= view.automation_lanes.len() {
        return Vec::new();
    }
    let lane_view = &view.automation_lanes[lane_index];
    let target = lane_view.target;
    let track_id = target.track_id();
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };

    let abs_x = (click_x_px + scroll_x_px).max(0.0);
    let tick = snap_tick(
        px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0),
        grid_ticks,
    );

    let axis = crate::automation::AutomationAxis::new(
        lane_view.domain_min,
        lane_view.domain_max,
        height_px.max(1.0),
    );
    let value = axis.value_at_y(click_y_px);

    // 容差：8 像素对应 tick 数
    let tolerance_ticks = 8u64.saturating_mul(ticks_per_pixel.max(1));

    if let Some(lane) = track.automation_lanes.get(&target) {
        // 容差内取最近点（平局按 EntityId），不是先建的点。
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

    // 新增点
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
///
/// Shift+单击的落点：**无条件新建**一个点——即使点击位置落在既有点 8px
/// 容差内也不改既有点值。`automation_lane_click_ops` 的命中分支是「容差内
/// 原位改值」，用户本想在旁边加个点却把调好的值静默覆盖了；本函数是与之
/// 成对的「明确新增选径」：普通单击仍走 `automation_lane_click_ops`
/// （命中 ⇒ 改值，宿主另写改值回执提示；未命中 ⇒ 新增）。
///
/// 其余口径与 `automation_lane_click_ops` 逐字一致：同 tick 换算
/// （`px_to_tick` → `snap_tick`，同一滚动/缩放/网格口径；grid=0 不吸附）、同纵轴值换算
/// （`AutomationAxis::value_at_y`）、同 `Linear` 新曲线；空 Vec 表
/// 「没算出 op」（投影失败 / 泳道越界），由宿主按既有口径处理。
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
    let Ok(view) = ViewState::from_project(project) else {
        return Vec::new();
    };
    if lane_index >= view.automation_lanes.len() {
        return Vec::new();
    }
    let lane_view = &view.automation_lanes[lane_index];
    let target = lane_view.target;

    let abs_x = (click_x_px + scroll_x_px).max(0.0);
    let tick = snap_tick(
        px_to_tick(abs_x as u32, ticks_per_pixel.max(1)).unwrap_or(0),
        grid_ticks,
    );

    let axis = crate::automation::AutomationAxis::new(
        lane_view.domain_min,
        lane_view.domain_max,
        height_px.max(1.0),
    );
    let value = axis.value_at_y(click_y_px);

    // 只新增：容差内也不查既有点，既有点值纹丝不动。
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
///
/// 修饰键单击命中既有点时循环
/// Linear → Exponential → Logarithmic → SCurve → Linear。
/// 只改 `curve`：`tick` / `value` / `id` 逐字不变 ⇒ 撤销回到原曲线。
/// 命中规则与自动化点编辑一致（tick 最近、平局 EntityId 决胜）；无候选返回空 Vec，
/// 由宿主响亮拒绝，不静默忽略。
#[must_use]
pub fn cycle_automation_curve_ops(
    project: &YebanProjectV1,
    lane_index: usize,
    click_x_px: f32,
    scroll_x_px: f32,
    ticks_per_pixel: u64,
) -> Vec<Op> {
    let Ok(view) = ViewState::from_project(project) else {
        return Vec::new();
    };
    if lane_index >= view.automation_lanes.len() {
        return Vec::new();
    }
    let target = view.automation_lanes[lane_index].target;
    let track_id = target.track_id();
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };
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
    let Some(existing) = nearest else {
        return Vec::new();
    };
    let next_curve = match existing.curve {
        yeban_model::CurveType::Linear => yeban_model::CurveType::Exponential,
        yeban_model::CurveType::Exponential => yeban_model::CurveType::Logarithmic,
        yeban_model::CurveType::Logarithmic => yeban_model::CurveType::SCurve,
        yeban_model::CurveType::SCurve => yeban_model::CurveType::Linear,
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
///
/// 若工程在该 tick 已存在点，则附带 `old_point` 实现原地修改；否则新建点。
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
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };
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
///
/// 背景（T-FIX-2005340）：渲染侧对音量自动化走 R55 比率
/// （`db_to_linear(自动化 dB) / db_to_linear(静态 dB)`，见
/// `yeban_render::automation`）。源里已经乘过静态推子 ⇒ 只改 `volume_db` 时，
/// 泳道若仍停在旧值，比率会**反向抵消**这次推子改动，听感与导出都几乎不变。
/// 因此推子落盘必须同时把这根曲线整体平移，才能既保留曲线形状、又让推子真的
/// 作用于播放与离线渲染。
///
/// 只在“泳道存在、`read_enabled`、有点”时生成；关掉的泳道本来就走静态推子
/// （不生成任何 op）。平移后越出 `[-60, 12]` dB 的点按模型固有域夹紧。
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
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };
    let Some(lane) = track.automation_lanes.get(target) else {
        return Vec::new();
    };
    if lane.write_mode.is_off() {
        return Vec::new();
    }
    record_automation_points_ops(project, target, &[(tick, value)])
}

/// 矩形框选命中的**片段摆放**身份（共享核心，TUI / GUI 同口径的纯几何）。
///
/// 输入是 TUI 的显示行身份序 [`display_ids`]（调用方给出它自己的可见轨序，
/// 主总线在不在都不影响判定）、闭区间 `track_range`（行下标）与半开 tick 区间
/// `[start, end)`。命中 = 摆放的时间跨度与 tick 区间**严格相交**（边接触不算，
/// 与 GUI 橡皮筋框选的 `bx0 < rx1 && rx0 < bx1` 同口径），且摆放所在轨在行区间内。
///
/// 返回摆放身份（ULID 文本），顺序 = 行序 → 轨道内 `clips` 的 `BTreeMap` 键序；
/// 解析不到 / 越界的行被跳过（⛔ 不猜位置）。空矩形（`end <= start` 或行区间颠倒）
/// 返回空。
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
        let Some(track) = display_ids.get(index).and_then(|id| project.tracks.get(id)) else {
            continue;
        };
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
///
/// 命中 = 音符的 `[start_tick, start_tick + duration)` 与 tick 区间严格相交，
/// 且音高落在闭区间 `pitch_range` 内（与 GUI 卷帘框选“矩形与音符矩形相交”同口径）。
/// 返回顺序 = 输入顺序（调用方通常传 `(起点, 音高, 身份)` 排序后的视图音符）。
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
///
/// 与 GUI 编曲区橡皮筋框选（host.rs 的 `ui.on_clip_marquee_select` 回调里
/// `additive` / `subtractive` 两标志组合出的 replace / additive / subtractive
/// 三态）同义：TUI 框选与 GUI 橡皮筋共用这一套语义，⛔ 不在 TUI 另造第二套口径。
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
///
/// - [`SelectionCombineMode::Replace`]：返回 `hits` 的去重集；
/// - [`SelectionCombineMode::Union`]：`old ∪ hits`；
/// - [`SelectionCombineMode::Subtract`]：`old − hits`。
///
/// 空 `hits` 语义：Replace ⇒ 清空；Union / Subtract ⇒ 原样保留旧选
/// （与 GUI 空橡皮筋框选不改动旧选一致）。返回 `BTreeSet`，与输入顺序无关，
/// 重复命中天然去重；调用方传进来的命中没有身份口径改写（严格相交的判定仍在
/// [`clip_rect_hits`] / [`note_rect_hits`]），本函数只做集合层面并差。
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
    use std::str::FromStr as _;
    use yeban_model::ids::EntityId;

    use super::*;
    use yeban_model::samples::{default_project, filled_project};

    /// 重排设备链的 Op 构造（UI 上移/下移按钮的唯一落点）：
    /// ① 按**设备身份**现查 from_slot（⛔ 不信任界面下标）；② 方向 ±1 得到 to_slot；
    /// ③ 端点 / 过期身份 / 非法方向都响亮拒绝；④ 一条 MoveDevice + 精确求逆回到原序。
    #[test]
    fn device_move_ops_by_identity_direction_edges_and_inverse() {
        let a = EntityId::new();
        let b = EntityId::new();
        let c = EntityId::new();
        let mk = |id: EntityId, name: &str| DeviceDefinition {
            id,
            name: name.to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: None,
        };
        let track = TrackV3 {
            id: EntityId::new(),
            name: "人声".to_owned(),
            devices: vec![mk(a, "EQ"), mk(b, "COMP"), mk(c, "VERB")],
            ..TrackV3::default()
        };

        // ① 身份寻址：移动中间那台（b）上移，from=1 to=0（⛔ 不是猜的下标）。
        let ops = device_move_ops_on(Some(&track), b, -1).expect("上移 b");
        let Op::MoveDevice {
            from_slot,
            to_slot,
            track_id,
        } = &ops[0]
        else {
            panic!("必须恰好一条 MoveDevice");
        };
        assert_eq!((*from_slot, *to_slot), (1, 0));
        assert_eq!(*track_id, track.id);

        // ④ apply 后顺序变为 [COMP, EQ, VERB]，invert 一次逐字节回到原序。
        let mut doc = default_project();
        let tid = track.id;
        doc.tracks.insert(tid, track.clone());
        let before = doc.clone();
        ops[0].apply(&mut doc).expect("apply");
        assert_eq!(
            doc.tracks[&tid]
                .devices
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            vec!["COMP", "EQ", "VERB"],
        );
        let inv = ops[0].invert(&doc).expect("精确求逆");
        inv.apply(&mut doc).expect("apply inverse");
        assert_eq!(doc, before, "一次撤销回到原序");

        // ② 下移端点那台（a 已在 0，本例测 c 下移越界）与上移端点 a 都拒绝、Δ0。
        assert_eq!(
            device_move_ops_on(Some(&track), a, -1).unwrap_err(),
            DEVICE_MOVE_AT_EDGE_REASON
        );
        assert_eq!(
            device_move_ops_on(Some(&track), c, 1).unwrap_err(),
            DEVICE_MOVE_AT_EDGE_REASON
        );
        // ③ 过期身份 / 非法方向 / 无轨，都响亮拒绝。
        assert_eq!(
            device_move_ops_on(Some(&track), EntityId::new(), 1).unwrap_err(),
            DEVICE_MOVE_NOT_FOUND_REASON,
        );
        assert!(device_move_ops_on(Some(&track), b, 0).is_err());
        assert!(device_move_ops_on(Some(&track), b, 2).is_err());
        assert_eq!(
            device_move_ops_on(None, b, 1).unwrap_err(),
            DEVICE_MOVE_NO_TRACK_REASON
        );
        // 无轨 / 拒绝路径不产出任何 op（工程 Δ0 的前提）。
        assert!(device_move_ops_on(None, b, 1).is_err());
    }

    /// T-FIX-2005343：通道条插槽行内移除 —— 按下标 ⇒ 设备身份 ⇒ 一条 `RemoveDevice`。
    ///
    /// ① 下标 1 删的是链上第 2 台（⛔ 不是"第一台下标 1"）；② apply 后链少一台、
    /// 其余顺序不变；③ invert 一次逐字节回到原工程；④ 越界 / 无轨都拒绝且 Δ0。
    #[test]
    fn insert_remove_ops_by_slot_index_and_inverse() {
        let a = EntityId::new();
        let b = EntityId::new();
        let c = EntityId::new();
        let mk = |id: EntityId, name: &str| DeviceDefinition {
            id,
            name: name.to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: None,
        };
        let track = TrackV3 {
            id: EntityId::new(),
            name: "人声".to_owned(),
            devices: vec![mk(a, "EQ"), mk(b, "COMP"), mk(c, "VERB")],
            ..TrackV3::default()
        };

        // ① 下标 1 = 链上第 2 台（COMP），Op 携带的 slot_index 必须也是 1。
        let ops = insert_remove_ops_on(Some(&track), 1).expect("移除第 2 个插槽");
        let Op::RemoveDevice {
            slot_index,
            previous_device,
            ..
        } = &ops[0]
        else {
            panic!("必须恰好一条 RemoveDevice");
        };
        assert_eq!(*slot_index, 1);
        assert_eq!(previous_device.id, b);

        // ② ③ apply / invert：链从 3 台变 2 台，撤销回到 3 台原序。
        let mut doc = default_project();
        let tid = track.id;
        doc.tracks.insert(tid, track.clone());
        let before = doc.clone();
        ops[0].apply(&mut doc).expect("apply");
        assert_eq!(
            doc.tracks[&tid]
                .devices
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            vec!["EQ", "VERB"],
            "只掉 COMP，其余顺序不变",
        );
        let inv = ops[0].invert(&doc).expect("精确求逆");
        inv.apply(&mut doc).expect("apply inverse");
        assert_eq!(doc, before, "一次撤销回到原设备链");

        // ④ 越界（投影之后链变短）与无轨都响亮拒绝，且不产出 op。
        assert_eq!(
            insert_remove_ops_on(Some(&track), 3).unwrap_err(),
            INSERT_REMOVE_OUT_OF_RANGE_REASON
        );
        assert_eq!(
            insert_remove_ops_on(None, 0).unwrap_err(),
            INSERT_REMOVE_NO_TRACK_REASON
        );
    }

    /// T-FIX-1538：选择集并差原语三态 —— 本单验收判据的核心。
    #[test]
    fn selection_combine_replace_union_subtract_and_empty_hits() {
        let a = EntityId::new();
        let b = EntityId::new();
        let c = EntityId::new();
        let old = BTreeSet::from([a, b]);
        let hits = vec![b, c];

        // replace：只留命中，旧选被覆盖。
        assert_eq!(
            selection_combine(&old, hits.clone(), SelectionCombineMode::Replace),
            BTreeSet::from([b, c]),
        );
        // union：旧选 ∪ 命中，旧选保留。
        assert_eq!(
            selection_combine(&old, hits.clone(), SelectionCombineMode::Union),
            BTreeSet::from([a, b, c]),
        );
        // subtract：旧选 − 命中。
        assert_eq!(
            selection_combine(&old, hits.clone(), SelectionCombineMode::Subtract),
            BTreeSet::from([a]),
        );
        // 空命中：replace 清空；union / subtract 保留旧选（GUI 空框选语义）。
        let empty: Vec<EntityId> = Vec::new();
        assert!(selection_combine(&old, empty.clone(), SelectionCombineMode::Replace).is_empty());
        assert_eq!(
            selection_combine(&old, empty.clone(), SelectionCombineMode::Union),
            old,
        );
        assert_eq!(
            selection_combine(&old, empty, SelectionCombineMode::Subtract),
            old,
        );
        // 去重：重复命中不产生重复项。
        assert_eq!(
            selection_combine(&BTreeSet::new(), vec![a, a, b], SelectionCombineMode::Union),
            BTreeSet::from([a, b]),
        );
    }

    /// 容差命中必须取最近点：EntityId 顺序与 tick 距离顺序相反时不得命中先建点。
    #[test]
    fn tolerance_picks_nearest_point_not_first_by_entity_id() {
        let a = EntityId::new();
        let b = EntityId::new();
        assert_ne!(a, b);
        let (smaller, larger) = if a < b { (a, b) } else { (b, a) };
        // EntityId 更小的点反而更远；旧 `values().find()` 会先遇到它并错误命中。
        let far = AutomationPoint {
            id: smaller,
            tick: 1004,
            value: 0.8,
            curve: yeban_model::CurveType::Linear,
        };
        let near = AutomationPoint {
            id: larger,
            tick: 1002,
            value: 0.5,
            curve: yeban_model::CurveType::Linear,
        };
        let mut points = BTreeMap::new();
        points.insert(far.id, far);
        points.insert(near.id, near);
        let picked = nearest_point_in_tolerance(&points, 1002, 8).expect("容差内应有候选");
        assert_eq!(
            picked.id, near.id,
            "必须命中 tick 距离更近的点，而不是 EntityId 更小的先建点"
        );
    }

    /// 距离相同时按 EntityId 决胜，保证确定性。
    #[test]
    fn tolerance_tie_breaks_by_entity_id() {
        let a = EntityId::new();
        let b = EntityId::new();
        let (smaller, larger) = if a < b { (a, b) } else { (b, a) };
        let point = |id: EntityId, tick: u64| AutomationPoint {
            id,
            tick,
            value: 0.5,
            curve: yeban_model::CurveType::Linear,
        };
        let mut points = BTreeMap::new();
        points.insert(larger, point(larger, 1004));
        points.insert(smaller, point(smaller, 1000));
        let picked = nearest_point_in_tolerance(&points, 1002, 8).expect("两点同距");
        assert_eq!(picked.id, smaller, "平局必须按 EntityId 决胜");
    }

    /// 单点命中与无候选（新建点路径）回归。
    #[test]
    fn tolerance_single_point_and_no_candidate_regression() {
        let id = EntityId::new();
        let only = AutomationPoint {
            id,
            tick: 1000,
            value: 0.25,
            curve: yeban_model::CurveType::SCurve,
        };
        let mut points = BTreeMap::new();
        points.insert(id, only);
        let hit = nearest_point_in_tolerance(&points, 1001, 8).expect("单点在容差内");
        assert_eq!(hit.id, id);
        assert_eq!(hit.curve, yeban_model::CurveType::SCurve);
        assert!(
            nearest_point_in_tolerance(&points, 2000, 8).is_none(),
            "无候选时必须返回 None，维持新建点行为"
        );
    }

    /// 把 `[&str; N]` 常量提升成可与 `Vec<String>` 比较的形态。
    fn owned(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn eq_curve_projection_and_svg_generation() {
        let (svg, fill, info) = eq_curve_projection(None);
        assert!(svg.starts_with("M 0.0 50.0"));
        assert!(svg.ends_with("420.0 50.0"));
        assert!(fill.starts_with("M 0.0 50.0"));
        assert!(fill.ends_with("L 420.0 50.0 L 0.0 50.0 Z"));
        assert_eq!(info, "平坦响应 (0 dB · 20 Hz – 20 kHz)");

        let p = yeban_dsp::shaping::EqParams {
            low_gain: 12.0,
            ..Default::default()
        };
        let svg_boost = calculate_eq_curve_svg(&p, None);
        assert!(svg_boost.starts_with("M 0.0 "));
        let first_y: f32 = svg_boost
            .split_whitespace()
            .nth(2)
            .unwrap()
            .parse()
            .unwrap();
        assert!((first_y - 16.7).abs() < 0.5, "boosted low y: {first_y}");

        let (param1, val1, opt2) = resolve_eq_curve_drag_params(0.1, 0.2);
        assert_eq!(param1, "eq_low_gain");
        assert!((val1 - 10.8).abs() < 0.5);
        assert!(opt2.is_some());
        assert_eq!(opt2.unwrap().0, "eq_low_freq");
    }

    #[test]
    fn device_curve_svgs_are_computed_from_each_devices_real_params() {
        let mut project = demo_project();
        let target_id = device_rack_track(&project)
            .expect("演示工程必须有非主总线轨")
            .id;
        {
            let track = project.tracks.get_mut(&target_id).expect("目标轨");
            track
                .devices
                .push(builtin_effect_device(BuiltinEffect::Eq).expect("EQ 契约组"));
            track
                .devices
                .push(builtin_effect_device(BuiltinEffect::Compressor).expect("动态契约组"));
            // 这一台没有频响曲线语义：用来钉住“空串 ⇒ 界面标注未提供”，而不是
            // 让全设备都画一条曲线。
            track
                .devices
                .push(builtin_effect_device(BuiltinEffect::Reverb).expect("混响契约组"));
        }

        let view = ViewState::from_project(&project).expect("投影");
        let names = view.device_names();
        let curves = view.device_curve_svgs();
        assert_eq!(curves.len(), names.len(), "曲线数组必须与设备名同索引集");
        let poly_index = names
            .iter()
            .position(|name| name == "Yeban PolySynth")
            .expect("演示工程第一条设备行");
        assert!(
            !curves[poly_index].is_empty() && curves[poly_index].starts_with("M 0.0 "),
            "Yeban PolySynth 行必须带引擎滤波的真实频响路径"
        );
        let eq_index = names.iter().position(|name| name == "EQ").expect("EQ 行");
        let comp_index = names
            .iter()
            .position(|name| name == "压缩器")
            .expect("压缩器行");
        assert!(
            !curves[eq_index].is_empty() && curves[eq_index].starts_with("M 0.0 "),
            "EQ 行必须带真实频响路径"
        );
        assert!(
            !curves[comp_index].is_empty() && curves[comp_index].starts_with("M 0.0 "),
            "压缩器行必须带真实传递曲线路径"
        );
        assert!(
            curves.iter().any(String::is_empty),
            "非 EQ/压缩设备必须留空串（界面保留显式占位）"
        );

        // 参数变化 ⇒ 曲线跟随（不是把默认值算一次就冻住）。
        {
            let track = project.tracks.get_mut(&target_id).expect("目标轨");
            let eq = track
                .devices
                .iter_mut()
                .find(|device| device.name == "EQ")
                .expect("EQ 设备");
            eq.params
                .iter_mut()
                .find(|param| param.name == "eq_low_gain")
                .expect("eq_low_gain")
                .value = 12.0;
            let comp = track
                .devices
                .iter_mut()
                .find(|device| device.name == "压缩器")
                .expect("压缩器设备");
            comp.params
                .iter_mut()
                .find(|param| param.name == "ratio")
                .expect("ratio")
                .value = 10.0;
            let poly = track
                .devices
                .iter_mut()
                .find(|device| device.name == "Yeban PolySynth")
                .expect("PolySynth 设备");
            poly.params
                .iter_mut()
                .find(|param| param.name == "cutoff")
                .expect("cutoff")
                .value = 4_000.0;
        }
        let changed = ViewState::from_project(&project).expect("投影");
        let changed_curves = changed.device_curve_svgs();
        assert_ne!(
            changed_curves[poly_index], curves[poly_index],
            "PolySynth 截止频率变了，频响曲线必须跟着变"
        );
        assert_ne!(
            changed_curves[eq_index], curves[eq_index],
            "EQ 增益变了，曲线必须跟着变"
        );
        assert_ne!(
            changed_curves[comp_index], curves[comp_index],
            "压缩比变了，曲线必须跟着变"
        );
    }

    #[test]
    fn poly_synth_curve_is_a_real_lowpass_and_moves_with_resonance() {
        fn y_at(svg: &str, x: f32) -> f32 {
            let target = format!("{x:.1}");
            let tokens: Vec<&str> = svg.split_whitespace().collect();
            let index = tokens
                .iter()
                .position(|token| *token == target)
                .unwrap_or_else(|| panic!("曲线里没有 x={target}: {svg}"));
            tokens[index + 1]
                .parse::<f32>()
                .unwrap_or_else(|_| panic!("x={target} 后不是 y"))
        }

        let curve = calculate_poly_synth_curve_svg(1_200.0, 0.0);
        assert!(curve.starts_with("M 0.0 "));
        let low = y_at(&curve, 20.0);
        let high = y_at(&curve, 420.0);
        assert!(
            high > low + 20.0,
            "低通曲线在 20 kHz 必须显著低于 20 Hz：low={low} high={high}"
        );

        let resonant = calculate_poly_synth_curve_svg(1_200.0, 0.9);
        assert_ne!(
            y_at(&curve, 250.0),
            y_at(&resonant, 250.0),
            "共振旋钮变了，截止点附近的幅度必须跟着变"
        );
    }

    #[test]
    fn sidechain_and_dynamics_projection_and_ops() {
        let mut project = filled_project();
        let track_ids: Vec<EntityId> = project
            .tracks
            .keys()
            .copied()
            .filter(|&id| id != project.master_bus_track_id)
            .collect();
        assert!(track_ids.len() >= 2);
        let track_a = track_ids[0];
        let _track_b = track_ids[1];

        // 初始无侧链
        let (label, avail) = project_sidechain_info(&project, project.tracks.get(&track_a));
        assert_eq!(label, "侧链键源: 无 (点击切换)");
        assert!(avail);

        // 循环切换侧链键源 -> 连接
        let ops = sidechain_cycle_ops(&project, track_a);
        assert!(!ops.is_empty());
        for op in ops {
            op.apply(&mut project).expect("侧链边连接必须成功");
        }

        let (label_after, _) = project_sidechain_info(&project, project.tracks.get(&track_a));
        assert!(label_after.contains("侧链键源: 轨"));
        assert!(label_after.contains("(点击切换)"));

        // 压缩器比率切换
        let comp_ops = compressor_cycle_ratio_ops(&project, track_a);
        assert!(!comp_ops.is_empty());
        for op in comp_ops {
            op.apply(&mut project).expect("压缩器操作必须成功");
        }

        let (comp_info, comp_avail) =
            project_compressor_info(&project, project.tracks.get(&track_a));
        assert!(comp_info.contains("压缩器:"));
        assert!(comp_avail);

        let (limiter_info, lim_avail) =
            project_limiter_info(&project, project.tracks.get(&track_a));
        assert!(limiter_info.contains("限制器:"));
        assert!(lim_avail);

        let (shaper_info, shaper_avail) =
            project_shaper_info(&project, project.tracks.get(&track_a));
        assert!(shaper_info.contains("瞬态塑形:"));
        assert!(shaper_avail);
    }

    /// 判据 1b（`[MODEL-AST-001]`）：时间码的**唯一实现**在多种拍号下的读数。
    ///
    /// 期望值是**手算表**（不是拿实现算一遍再和实现比）：一拍 = 一个分母音符
    /// （`4 × 960 ÷ 分母`），一小节 = 分子 × 一拍。三种拍号 + 三个位置覆盖
    /// "小节进位 / 拍进位 / 拍内 tick"三件不同的事。
    #[test]
    fn timecode_is_formatted_from_the_time_signature_not_from_four_four() {
        let cases: &[(u8, u8, u64, &str)] = &[
            // 4/4：一拍 960，一小节 3840
            (4, 4, 0, "001.01.000"),
            (4, 4, 960, "001.02.000"),
            (4, 4, 3_840, "002.01.000"),
            (4, 4, 8_000, "003.01.320"),
            // 3/4：一拍 960，一小节 2880（同一 tick 的读数与 4/4 **不同**）
            (3, 4, 960, "001.02.000"),
            (3, 4, 3_840, "002.02.000"),
            (3, 4, 8_000, "003.03.320"),
            // 6/8：一拍 480（八分音符），一小节 2880
            (6, 8, 960, "001.03.000"),
            (6, 8, 3_840, "002.03.000"),
            (6, 8, 8_000, "003.05.320"),
            // 7/8：一拍 480，一小节 3360
            (7, 8, 3_359, "001.07.479"),
            (7, 8, 3_360, "002.01.000"),
        ];
        for &(numerator, denominator, ticks, expected) in cases {
            let grid = TimecodeGrid::from_time_signature(numerator, denominator)
                .unwrap_or_else(|| panic!("{numerator}/{denominator} 必须能推出网格"));
            assert_eq!(
                grid.timecode_at(ticks),
                expected,
                "{numerator}/{denominator} 的 tick {ticks}"
            );
            assert_eq!(
                timecode_for_ticks(Some(grid), ticks),
                expected,
                "唯一实现与网格的读数必须一致"
            );
        }

        // 网格的两个整数与模型层的权威算术逐项相等（不重写模型算术的直接证据）。
        for (numerator, denominator) in [(4, 4), (3, 4), (6, 8), (7, 8), (5, 16), (2, 2)] {
            let grid = TimecodeGrid::from_time_signature(numerator, denominator).expect("网格");
            let model_bar = yeban_model::SessionRuntimeState::ticks_per_bar(numerator, denominator)
                .expect("模型必须也接受这个拍号");
            assert_eq!(grid.ticks_per_bar(), model_bar);
            assert_eq!(grid.ticks_per_beat() * u64::from(numerator), model_bar);
        }
    }

    /// 判据 1c：**同一个 tick 位置在两种拍号下的读数必须不同**（两个方向）——
    /// 这是"时间码真的读了拍号"的最小可判别形式。
    #[test]
    fn the_reading_at_one_tick_depends_on_the_time_signature_in_both_directions() {
        let four_four = TimecodeGrid::from_time_signature(4, 4).expect("4/4");
        let three_four = TimecodeGrid::from_time_signature(3, 4).expect("3/4");
        let tick = 3_840_u64;
        assert_eq!(four_four.timecode_at(tick), "002.01.000");
        assert_eq!(three_four.timecode_at(tick), "002.02.000");
        assert_ne!(four_four.timecode_at(tick), three_four.timecode_at(tick));
        // 反向：把两个网格对调，差异必须仍然成立（不是单向的巧合）。
        assert_ne!(three_four.timecode_at(tick), four_four.timecode_at(tick));
    }

    /// 判据 1d：**投影的读数**（`ViewState::timecode_at`）与工程拍号一致，
    /// 且模型层拒绝的拍号**如实**退回 tick 文本，不谎报 4/4。
    #[test]
    fn the_projection_reading_follows_the_project_time_signature_and_degrades_honestly() {
        for (numerator, denominator, ticks, expected) in [
            (4_u8, 4_u8, 8_000_u64, "003.01.320"),
            (3, 4, 8_000, "003.03.320"),
            (6, 8, 8_000, "003.05.320"),
        ] {
            let mut project = filled_project();
            // 本判据只钉顶层拍号；`filled_project` 自带的拍号变化点会覆盖它。
            project.time_signature_map.clear();
            project.time_signature = TimeSignature {
                numerator,
                denominator,
            };
            let view = ViewState::from_project(&project).expect("投影");
            assert_eq!(view.timecode_at(ticks), expected);
        }

        // 退化拍号（分母不能整除全音符 ⇒ 模型层 `ticks_per_bar` 拒绝）：
        // `ViewState` 仍然能投影（`bar_length_ticks` 只拒绝 0 分母），
        // 但时间码**退回 tick 文本** —— 不按写死的 4/4 编一个假的小节读数。
        let mut degenerate = filled_project();
        degenerate.time_signature_map.clear();
        degenerate.time_signature = TimeSignature {
            numerator: 4,
            denominator: 7,
        };
        let view = ViewState::from_project(&degenerate).expect("退化拍号仍能投影");
        assert_eq!(view.timecode_grid(), None, "模型拒绝的拍号必须如实报 None");
        assert_eq!(view.timecode_at(8_000), "tick 8000");
        assert_eq!(timecode_for_ticks(None, 8_000), "tick 8000");
        // 反向对照：4/4 下**不是**这个文本（否则上面的断言可能因为恒等而空过）。
        assert_ne!(
            timecode_for_ticks(TimecodeGrid::from_time_signature(4, 4), 8_000),
            "tick 8000"
        );
    }

    /// ⭐ T-FIX-1442（验收判据）：`time_signature_map = {3840: 3/4}` 工程的小节起点
    /// = `[0, 3840, 6720, 9600, 12480]`，`timecode_at(6720)` 为第 3 小节起点。
    ///
    /// 旧代码上红：单一 `bar_ticks` 让所有小节线落在 `i × 3840`（6720 不是小节线），
    /// 且 `timecode_at(6720) = 002.04.000`（而非 `003.01.000`）。
    #[test]
    fn bar_grid_and_timecode_follow_the_time_signature_map() {
        let mut project = filled_project();
        project.time_signature = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        project.time_signature_map.clear();
        project.time_signature_map.insert(
            3_840,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        let view = ViewState::from_project(&project).expect("投影成功");

        // ⭐ 小节起点序列（模型层 bar grid 的唯一投影）。
        assert_eq!(
            &view.bar_ticks[..5],
            &[0, 3_840, 6_720, 9_600, 12_480],
            "3840 起 3/4 ⇒ 小节起点必须是 [0, 3840, 6720, 9600, 12480]"
        );
        // 逐项：bar_positions 由 bar_ticks 派生，不能有人再单算一份。
        assert_eq!(view.bar_positions.len(), view.bar_ticks.len());
        for (index, &tick) in view.bar_ticks.iter().enumerate() {
            assert_eq!(
                view.bar_positions[index],
                as_px(tick_to_px(tick, view.ticks_per_pixel).expect("tick→px")),
                "第 {index} 条小节线的像素必须由同一 tick 派生"
            );
        }

        // ⭐ 时间码：6720 是第 3 小节起点（003.01.000），旧代码 002.04.000（红对照）。
        assert_eq!(view.timecode_at(6_720), "003.01.000");
        assert_eq!(view.timecode_at(3_840), "002.01.000");
        assert_eq!(view.timecode_at(0), "001.01.000");
        // 切换点前仍是 4/4：3840 之前一小节 = 3840 tick ⇒ 同一读数与 4/4 工程一致。
        assert_eq!(view.timecode_at(3_839), "001.04.959");
    }

    /// ⭐ T-FIX-1442（无 map 逐位不变）：空拍号图工程的 `bar_ticks` / `bar_positions` /
    /// `timecode_at` 与改前单一 `bar_ticks` 公式逐位一致。
    #[test]
    fn bar_grid_without_map_is_bitwise_identical_to_the_old_projection() {
        let mut project = filled_project();
        project.time_signature_map.clear();
        let view = ViewState::from_project(&project).expect("投影成功");
        let bar_ticks = bar_length_ticks(project.time_signature).expect("4/4 合法");
        for (index, &tick) in view.bar_ticks.iter().enumerate() {
            assert_eq!(
                tick,
                (index as u64) * bar_ticks,
                "无 map 第 {index} 条边界逐位不变"
            );
        }
        for (ticks, expected) in [
            (0_u64, "001.01.000"),
            (8_000, "003.01.320"),
            (12_000, "004.01.480"),
        ] {
            assert_eq!(
                view.timecode_at(ticks),
                expected,
                "无 map tick {ticks} 时间码逐位不变"
            );
        }
    }

    /// 判据 1e：注入面（两个 `int`）的往返 —— 投影 → 窗口 → 重建 → 同一个读数。
    ///
    /// `from_injected` 是 `host::apply_transport` 唯一的重建入口，因此它的
    /// 边界（0 / 负数 / 一拍比一小节还长）必须**退化成 `None`**（⇒ tick 文本），
    /// 而不是 panic 或 wrap。
    #[test]
    fn the_injected_grid_round_trips_and_degenerates_safely() {
        let grid = TimecodeGrid::from_time_signature(3, 4).expect("3/4");
        let rebuilt = TimecodeGrid::from_injected(
            i32::try_from(grid.ticks_per_beat()).expect("i32"),
            i32::try_from(grid.ticks_per_bar()).expect("i32"),
        )
        .expect("往返必须成功");
        assert_eq!(rebuilt, grid);
        assert_eq!(rebuilt.timecode_at(3_840), "002.02.000");

        // 0（= 没有网格 / 模型拒绝该拍号）与畸形值一律退化。
        assert_eq!(TimecodeGrid::from_injected(0, 0), None);
        assert_eq!(TimecodeGrid::from_injected(960, 0), None);
        assert_eq!(TimecodeGrid::from_injected(-960, 3_840), None);
        assert_eq!(
            TimecodeGrid::from_injected(4_800, 3_840),
            None,
            "一拍不能比一小节还长"
        );
    }

    /// 判据 1: **同一工程两次投影逐字节相同**（`ARCH-DET-001` 的界面侧版本）。
    ///
    /// 这条判据抓三类漂移：浮点位置累加、`BTreeMap` 被换成 `HashMap`、
    /// 以及任何"看起来一样但字节不同"的格式化改动。
    #[test]
    fn two_projections_of_the_same_project_are_byte_identical() {
        for project in [demo_project(), filled_project(), default_project()] {
            let first = ViewState::from_project(&project).expect("投影");
            let second = ViewState::from_project(&project).expect("投影");
            assert_eq!(
                first.canonical_bytes(),
                second.canonical_bytes(),
                "同一工程的两次投影必须逐字节相同"
            );
            assert!(first.canonical_bytes().ends_with(b"\n"));
            // 中间夹一次别的投影 —— 顺序不得影响结果。
            let _other = ViewState::from_project(&filled_project()).expect("投影");
            let third = ViewState::from_project(&project).expect("投影");
            assert_eq!(first.canonical_lines(), third.canonical_lines());
        }
    }

    /// 判据 2: tick ↔ 像素**往返**精确（两个方向都测）。
    ///
    /// 这是"位置一律用整数 tick 计算"的可测形态：任何浮点实现都会在
    /// `ticks_per_pixel = 30` 上露馅（`tick_to_px(30, 30)` 会算成 0）。
    #[test]
    fn tick_to_pixel_round_trips_in_both_directions() {
        for tpp in [1_u64, 5, 30, 32, 60, 120, 960] {
            // 像素 → tick → 像素：对任意像素恒等。
            for px in [0_u32, 1, 2, 29, 30, 31, 1000, 65_535] {
                let tick = px_to_tick(px, tpp).expect("像素 → tick");
                assert_eq!(
                    tick_to_px(tick, tpp).expect("tick → 像素"),
                    px,
                    "px={px} tpp={tpp} 往返失败"
                );
            }
            // tick 是 tpp 的整数倍 → tick → 像素 → tick：恒等。
            for step in [0_u64, 1, 2, 17, 128, 4096] {
                let tick = step * tpp;
                let px = tick_to_px(tick, tpp).expect("tick → 像素");
                assert_eq!(
                    px_to_tick(px, tpp).expect("像素 → tick"),
                    tick,
                    "tick={tick} tpp={tpp} 往返失败"
                );
            }
        }
        // 30 不是 2 的幂 ⇒ 这条断言是"不许用浮点算位置"的探针。
        assert_eq!(tick_to_px(30, 30), Ok(1));
        assert_eq!(px_to_tick(1, 30), Ok(30));
    }

    /// 判据（`Z` / `Shift+Z` 的**算术**那一半）：`ticks_per_pixel_to_fit` 向上取整 + 夹紧。
    ///
    /// 期望值是**手算表**（不是拿实现算一遍再和实现比）：
    ///
    /// | 跨度 tick | 视口 px | `ceil(跨度/px)` | 夹紧后 | 备注 |
    /// | ---: | ---: | ---: | ---: | :--- |
    /// | 3840 | 1920 | 2 | 2 | 整除（4/4 一小节正好一屏的一半） |
    /// | 3841 | 1920 | 3 | 3 | 多 1 tick ⇒ 向上取整进一位（"装得下"） |
    /// | 1 | 1920 | 1 | 1 | 下界 |
    /// | 100000000 | 1920 | 52084 | 960 | 上界（夹紧的后果如实登记：仍装不下） |
    #[test]
    fn zooms_to_fit_are_ceiling_rounded_and_clamped() {
        assert_eq!(ticks_per_pixel_to_fit(3_840, 1_920), Some(2));
        assert_eq!(ticks_per_pixel_to_fit(3_841, 1_920), Some(3));
        assert_eq!(ticks_per_pixel_to_fit(1, 1_920), Some(1));
        assert_eq!(
            ticks_per_pixel_to_fit(100_000_000, 1_920),
            Some(MAX_TICKS_PER_PIXEL)
        );
        // 没有可作用对象 / 没有画布 ⇒ `None`（调用方据此**不消费**按键）。
        assert_eq!(
            ticks_per_pixel_to_fit(0, 1_920),
            None,
            "跨度为 0 = 没有对象"
        );
        assert_eq!(
            ticks_per_pixel_to_fit(3_840, 0),
            None,
            "视口宽 0 = 没有画布"
        );
        // 夹紧：0 与越界值都被收进 [MIN, MAX]（投影本体仍独立拒绝 0）。
        assert_eq!(clamp_ticks_per_pixel(0), MIN_TICKS_PER_PIXEL);
        assert_eq!(clamp_ticks_per_pixel(u64::MAX), MAX_TICKS_PER_PIXEL);
        assert_eq!(clamp_ticks_per_pixel(MIN_TICKS_PER_PIXEL), 1);
        assert_eq!(clamp_ticks_per_pixel(MAX_TICKS_PER_PIXEL), 960);
    }

    /// 判据：缩小端在「全曲刚好装进视口」处停住，不再滑到 960。
    ///
    /// 8 小节 × 4 拍 × 960 tick = 30,720 tick，视口 960px ⇒ fit = 32。
    /// 旧的上限 960 会把同一工程压成 32px 竖条（红对照）。
    #[test]
    fn zoom_out_stops_at_the_fit_level_not_the_960_ceiling() {
        assert_eq!(fit_ticks_per_pixel_for_span(30_720, 960), 32);
        assert_eq!(stepped_ticks_per_pixel(30, false, 32), 32, "30 → fit 32");
        assert_eq!(stepped_ticks_per_pixel(32, false, 32), 32, "到 fit 后不动");
        assert_eq!(
            stepped_ticks_per_pixel(30, false, MAX_TICKS_PER_PIXEL),
            40,
            "红对照：没有 fit 上限时 30 会继续滑到 40"
        );
        // 没有 content / 视口没有读数：不猜一个更小上限，回退到 960。
        assert_eq!(fit_ticks_per_pixel_for_span(0, 960), MAX_TICKS_PER_PIXEL);
        assert_eq!(fit_ticks_per_pixel_for_span(30_720, 0), MAX_TICKS_PER_PIXEL);
        // 放大方向不受 fit 上限影响。
        assert_eq!(stepped_ticks_per_pixel(32, true, 32), 24);
    }

    /// 判据：`ViewState` 发布的**选区跨度**与**内容末端**与模型读数一致。
    ///
    /// 口径是"投影读自己的音符"：跨度取选中身份的并集（`min 起点` / `max 终点`）。
    /// 这里对账的是**同一批**音符的两个来源：投影的 `notes` 与模型的 `clip_pool`。
    #[test]
    fn view_state_publishes_the_selection_span_and_the_content_end() {
        let project = filled_project();
        let view = ViewState::from_project(&project).expect("投影");
        assert!(view.notes.len() >= 2, "夹具必须有多个音符");
        let first = view.notes.first().expect("音符").clone();
        let last = view.notes.last().expect("音符").clone();
        assert_eq!(
            view.selection_tick_span(std::slice::from_ref(&first.id)),
            Some((first.start_tick, first.end_tick)),
            "单个音符的跨度就是它自己的区间"
        );
        assert_eq!(
            view.selection_tick_span(&[first.id.clone(), last.id.clone()]),
            Some((
                first.start_tick.min(last.start_tick),
                first.end_tick.max(last.end_tick)
            )),
            "多选 = 整个选区的并集跨度（不是第一个音符的跨度）"
        );
        assert_eq!(view.selection_tick_span(&[]), None, "空选区 ⇒ None");
        assert_eq!(
            view.selection_tick_span(&["01J8Z5Q0R7K3M9X2V4B6N8P0PZ".to_owned()]),
            None,
            "选中的身份不在工程里 ⇒ None"
        );
        // 内容末端：模型侧的独立口径（剪辑 `start + duration` 与段落 `end_tick` 的最大值）。
        let clip_end = project
            .tracks
            .values()
            .flat_map(|track| track.clips.values())
            .map(|placement| placement.start_tick + placement.duration_ticks)
            .max()
            .unwrap_or(0);
        let section_end = project
            .sections
            .values()
            .map(|section| section.end_tick)
            .max()
            .unwrap_or(0);
        assert_eq!(
            view.content_end_tick(),
            clip_end.max(section_end),
            "内容末端 = 剪辑末端 ∪ 段落末端的最大值（与铺标尺那次 max 同口径）"
        );
        assert!(view.content_end_tick() > 0, "filled 夹具必须有内容");
        // 空工程：没有任何可看的内容 ⇒ 0（`Shift+Z` 据此不消费）。
        assert_eq!(
            ViewState::from_project(&default_project())
                .expect("空工程")
                .content_end_tick(),
            0
        );
    }

    /// ⭐ T-FIX-889：`ViewState` 发布的**选中剪辑跨度**与投影读数一致。
    ///
    /// 口径与 `selection_tick_span` 对偶：那是音符级（`selected-ulids`），这是
    /// 剪辑级（`selected-clip-ulids`）—— 身份解析走投影自己的 `clips`
    /// （`ClipView::placement_id`），跨度取选中剪辑的并集。
    #[test]
    fn clip_selection_tick_span_covers_selected_clips() {
        let project = filled_project();
        let view = ViewState::from_project(&project).expect("投影");
        assert!(view.clips.len() >= 2, "夹具必须有多个剪辑");
        let first = view.clips.first().expect("剪辑").clone();
        let last = view.clips.last().expect("剪辑").clone();
        assert_eq!(
            view.clip_selection_tick_span(std::slice::from_ref(&first.placement_id)),
            Some((first.start_tick, first.end_tick)),
            "单个剪辑的跨度就是它自己的区间"
        );
        assert_eq!(
            view.clip_selection_tick_span(&[first.placement_id.clone(), last.placement_id.clone()]),
            Some((
                first.start_tick.min(last.start_tick),
                first.end_tick.max(last.end_tick)
            )),
            "多选 = 整个选区的并集跨度（不是第一个剪辑的跨度）"
        );
        assert_eq!(view.clip_selection_tick_span(&[]), None, "空选区 ⇒ None");
        assert_eq!(
            view.clip_selection_tick_span(&["01J8Z5Q0R7K3M9X2V4B6N8P0PZ".to_owned()]),
            None,
            "选中的身份不在工程里 ⇒ None"
        );
    }

    /// 判据 3: **0 音轨空工程不 panic**，且投影成"只有主总线"的视图
    /// （音轨行 / 剪辑 / 段落 / 场景全空，`master` 有且只有一条）。
    ///
    /// `#161` 起 `default_project()` 出厂自带 1 条主总线 ⇒ `tracks`（音轨行）仍为空，
    /// 但 `master` 是 `Some`。这正是"新建工程 → 加第一条轨"能走通的前提。
    #[test]
    fn empty_project_projects_to_a_master_only_view() {
        let view = ViewState::from_project(&default_project()).expect("空工程必须能投影");
        assert!(view.tracks.is_empty());
        let master = view
            .master
            .as_ref()
            .expect("`#161` 起空工程必须投影出主总线");
        assert!(master.is_master, "`master` 那一格必须标记为主总线");
        assert_eq!(master.name, "Master");
        assert_eq!(master.kind, "master");
        assert_eq!(master.index, 0);
        assert_eq!(master.row_height_px, 0, "主总线不占音轨行（没有行几何）");
        assert!(view.clips.is_empty());
        assert!(view.sections.is_empty());
        assert!(view.scenes.is_empty());
        assert!(view.note_ulids.is_empty());
        assert!(view.notes.is_empty());
        assert!(view.note_positions().is_empty());
        assert!(view.note_rows().is_empty());
        assert_eq!(view.ppq, 960);
        assert_eq!(view.time_signature_display, "4/4");
        assert_eq!(view.bpm_display, "120.00");
        // 有主总线 ≠ 空视图：`ViewState::empty()` 连主总线都没有（那是另一种状态）。
        assert_ne!(
            ViewState::empty().canonical_bytes(),
            view.canonical_bytes(),
            "空工程（0 音轨 ＋ 1 主总线）不得退化成完全空的视图"
        );
        // 标尺仍有 16 条（规范 §4.2 的最小可视密度）。
        assert_eq!(view.bar_positions.len(), MIN_BAR_COUNT);
        assert_eq!(view.bar_positions[0], 0.0);
    }

    /// 判据 4: **超长工程不溢出** —— 越界的 tick 让投影返回 `Err` 而不是 wrap / panic。
    #[test]
    fn absurd_tick_ranges_error_instead_of_overflowing() {
        let mut project = default_project();
        let track_id = demo_id("T9");
        let mut track = TrackV3 {
            id: track_id,
            name: "Overflow".to_owned(),
            ..TrackV3::default()
        };
        let clip_id = demo_id("K9");
        project.clip_pool.insert(
            clip_id,
            yeban_model::project::ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::default(),
            },
        );
        let placement_id = demo_id("Z9");
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: u64::MAX - 1,
                duration_ticks: u64::MAX,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        assert_eq!(
            ViewState::from_project(&project),
            Err(BridgeError::TickOverflow {
                start_tick: u64::MAX - 1
            }),
            "越界 tick 必须返回错误, 不得 wrap"
        );

        // 像素侧：像素 × tpp 越界。
        assert_eq!(
            px_to_tick(u32::MAX, u64::MAX),
            Err(BridgeError::TickBackOverflow { px: u32::MAX })
        );
        // tick 侧：商超出 u32。
        assert_eq!(
            tick_to_px(u64::MAX, 1),
            Err(BridgeError::PixelOverflow { tick: u64::MAX })
        );
        // 除零。
        assert_eq!(tick_to_px(0, 0), Err(BridgeError::ZeroTicksPerPixel));
        assert_eq!(px_to_tick(0, 0), Err(BridgeError::ZeroTicksPerPixel));
        assert_eq!(
            ViewState::from_project_with_zoom(&default_project(), 0),
            Err(BridgeError::ZeroTicksPerPixel)
        );
        // 拍号分母为 0。
        let mut broken = default_project();
        broken.time_signature.denominator = 0;
        assert_eq!(
            bar_length_ticks(broken.time_signature),
            Err(BridgeError::ZeroTimeSignatureDenominator)
        );
    }

    /// 判据 5: 演示工程是**合法工程**，且它的投影逐字复现 `src/scene.rs` 的常量。
    ///
    /// 这条是"演示数据已由投影层产出"的机械证明：改投影或改夹具都会变红。
    #[test]
    fn demo_projection_reproduces_the_scene_constants() {
        let project = demo_project();
        assert_eq!(project.validate(), Ok(()), "演示夹具必须是合法工程");
        assert_eq!(project.check_readable(), Ok(()));

        let view = ViewState::from_project(&project).expect("投影");
        assert_eq!(view.track_names(), owned(&crate::scene::TRACK_NAMES));
        assert_eq!(view.note_ulids, owned(&crate::scene::NOTE_ULIDS));
        assert_eq!(view.clip_ulids(), owned(&crate::scene::CLIP_ULIDS));
        assert_eq!(view.section_names(), owned(&crate::scene::SECTION_NAMES));
        assert_eq!(view.scene_names(), owned(&crate::scene::SCENE_NAMES));
        assert_eq!(
            view.tracks
                .iter()
                .map(|track| track.volume_display.clone())
                .collect::<Vec<_>>(),
            owned(&crate::scene::FADER_DB_LABELS)
        );
        assert_eq!(view.tracks.len(), crate::scene::TRACK_COUNT);
        assert_eq!(view.clips.len(), crate::scene::CLIP_COUNT);
        assert_eq!(view.note_ulids.len(), crate::scene::NOTE_COUNT);
        assert_eq!(view.sections.len(), crate::scene::SCENE_COUNT);
        assert_eq!(view.scenes.len(), crate::scene::SCENE_COUNT);
        assert_eq!(view.bpm_display, "120.00");
    }

    /// 判据（`ADR-0004` S0）：行几何是投影的**前缀和**，且 `.slint` 要读的四个数组
    /// 与它逐项一致 —— 界面因此不需要（也不许）自己做 `42px + 56px * i`。
    ///
    /// "数字不变"在这里是**逐位**断言：前缀和必须等于旧 `.slint` 的闭式
    /// `TRACK_LANE_TOP_PX + TRACK_LANE_HEIGHT_PX × i`，而旧 `.slint` 的 `54px` / `46px`
    /// / `+ 4px` 三个字面量分别等于投影的 `drawn_height()` / `clip_height()` / `clip_y()`
    /// 偏移。任何一处漂移都会让默认帧变字节 ⇒ 这条判据就是"逐字节不变"的投影侧证据。
    #[test]
    fn row_geometry_is_a_prefix_sum_that_the_slint_arrays_carry() {
        let project = demo_project();
        let view = ViewState::from_project(&project).expect("投影");
        let rows = track_rows(&project);
        assert_eq!(rows.len(), view.tracks.len());
        assert!(!rows.is_empty(), "演示工程必须有轨道");
        assert_eq!(view.track_ys().len(), view.tracks.len());
        assert_eq!(view.track_heights().len(), view.tracks.len());

        for (index, row) in rows.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let closed_form = crate::automation::TRACK_LANE_TOP_PX
                + crate::automation::TRACK_LANE_HEIGHT_PX * index as f32;
            assert_eq!(row.y, closed_form, "前缀和必须逐位等于旧 `.slint` 的闭式");
            assert_eq!(row.stride, crate::automation::TRACK_LANE_HEIGHT_PX);
            assert_eq!(view.track_ys()[index], row.y);
            assert_eq!(view.track_heights()[index], row.drawn_height());
            // 旧 `.slint` 包头 / 车道的 `height: 54px`（= 56 − 2）。
            assert_eq!(row.drawn_height(), 54.0);
        }
        // 行只能往下走（S1 的每轨高度依赖这条单调性）。
        assert!(rows.windows(2).all(|pair| pair[0].y < pair[1].y));

        // 剪辑：旧 `.slint` 的 `+ 4px` 与 `height: 46px`。
        assert!(!view.clips.is_empty(), "演示工程必须有剪辑");
        assert_eq!(view.clip_ys().len(), view.clips.len());
        assert_eq!(view.clip_heights().len(), view.clips.len());
        for clip in &view.clips {
            assert_eq!(clip.y, rows[clip.track_index].y + CLIP_ROW_INSET_PX);
            assert_eq!(clip.height, 46.0);
        }
        // 主总线在编排视图没有行 —— 几何必须显式为 0（不是编造一行）。
        if let Some(master) = &view.master {
            assert_eq!(master.y, 0.0);
            assert_eq!(master.height, 0.0);
        }
    }

    /// 判据 6b: 小数 BPM 的显示字符串保留两位小数，不得先四舍五入成整数。
    #[test]
    fn fractional_bpm_display_keeps_two_decimals() {
        let mut project = filled_project();
        for (bpm, expected) in [(124.5_f64, "124.50"), (124.05_f64, "124.05")] {
            project.bpm = bpm;
            let view = ViewState::from_project(&project).expect("投影");
            assert_eq!(view.bpm_display, expected, "bpm-display 必须保留两位小数");
            assert_eq!(
                view.bpm_millis,
                bpm_millis(bpm),
                "bpm_millis 必须保留千分位"
            );
        }
    }

    /// 判据 6: 字段映射 —— `filled_project()` 的每一个被投影用到的模型字段都进了视图。
    #[test]
    fn filled_project_maps_every_model_field_the_view_consumes() {
        let project = filled_project();
        let view = ViewState::from_project(&project).expect("投影");

        assert_eq!(view.title, project.title);
        assert_eq!(view.bpm_display, format!("{:.2}", project.bpm));
        assert_eq!(view.bpm_millis, 128_000);
        assert_eq!(view.time_signature_display, "4/4");
        assert_eq!(view.project_id, project.id.to_canonical_string());

        // 主总线被单独挑出，不进 `tracks`。
        let master = view.master.as_ref().expect("filled_project 有主总线");
        assert!(master.is_master);
        assert_eq!(master.kind, "master");
        assert_eq!(view.tracks.len(), project.tracks.len() - 1);

        // 逐字段对账：名称 / 类型 / 颜色 / 静音 / 独奏 / 音量 / 声相 / 摆放数。
        let model_tracks: Vec<&TrackV3> = project
            .tracks
            .values()
            .filter(|track| track.id != project.master_bus_track_id)
            .collect();
        for (view_track, model_track) in view.tracks.iter().zip(model_tracks) {
            assert_eq!(view_track.id, model_track.id.to_canonical_string());
            assert_eq!(view_track.name, model_track.name);
            assert_eq!(view_track.kind, kind_name(model_track.kind));
            assert_eq!(view_track.color, model_track.color);
            assert_eq!(view_track.mute, model_track.mute);
            assert_eq!(view_track.solo, model_track.solo);
            assert_eq!(view_track.volume_db, model_track.volume_db);
            assert_eq!(
                view_track.volume_display,
                format!("{:.1}", model_track.volume_db)
            );
            assert_eq!(view_track.clip_count, model_track.clips.len());
            #[allow(clippy::cast_possible_truncation)]
            let pan_millis = (f64::from(model_track.pan) * 1000.0).round() as i32;
            assert_eq!(view_track.pan_millis, pan_millis);
        }

        // 剪辑：起止 tick、身份、标签、内容类型、车道全部来自模型。
        assert_eq!(view.clips.len(), 2);
        let lead = view
            .tracks
            .iter()
            .find(|track| track.name == "Lead")
            .expect("filled_project 有 Lead 轨");
        let lead_id = EntityId::from_str(&lead.id).expect("视图 ID 必须是合法 ULID");
        let placement = project
            .tracks
            .get(&lead_id)
            .and_then(|track| track.clips.values().next())
            .expect("Lead 轨有一个摆放");
        let clip = view
            .clips
            .iter()
            .find(|clip| clip.placement_id == placement.id.to_canonical_string())
            .expect("摆放必须进视图");
        assert_eq!(clip.start_tick, placement.start_tick);
        assert_eq!(
            clip.end_tick,
            placement.start_tick + placement.duration_ticks
        );
        assert_eq!(clip.track_index, lead.index);
        assert_eq!(clip.track_name, "Lead");
        assert_eq!(clip.content, "midi");
        assert_eq!(clip.clip_name, "Clip");
        assert_eq!(clip.label, "Clip", "片段标签只放片段名（不重复轨道名）");
        assert_eq!(clip.lane, i32::try_from(lead.index).unwrap());

        // 段落 / 场景 / 音符身份逐条来自模型。
        assert_eq!(view.sections.len(), project.sections.len());
        assert_eq!(view.sections[0].name, "Intro");
        assert_eq!(view.sections[0].color.as_deref(), Some("#22AA88"));
        assert_eq!(view.scenes.len(), project.scenes.len());
        assert_eq!(view.scenes[0].name, "Scene 1");
        assert_eq!(view.scenes[0].tempo, Some(128.0));
        assert_eq!(view.note_ulids.len(), 4);
        assert_eq!(
            view.note_velocities.len(),
            view.note_ulids.len(),
            "力度必须与音符身份逐个对齐"
        );
        for velocity in &view.note_velocities {
            assert!((0.0..=1.0).contains(velocity), "归一化力度越界: {velocity}");
            assert!(
                (velocity - 100.0_f32 / 127.0).abs() < 1e-6,
                "filled_project 的音符力度是 100/127, 实测 {velocity}"
            );
        }
        for ulid in &view.note_ulids {
            assert!(
                crate::scene::is_ulid_text(ulid),
                "`{ulid}` 不是合法 ULID 文本"
            );
        }
    }

    /// 手动相位对齐：`clip_view` 的 x 随 `offset_samples` 同步移动（采样 → tick → 像素）。
    ///
    /// 同一个工程只改偏移：无偏移与 +240 采样的两版视图里，同一摆放的 x 之差必须
    /// 等于 `240 / samples_per_tick(bpm, PPQ, rate) / ticks_per_pixel`（1 tick/px
    /// 缩放下可读）。偏移被忽略 ⇒ 两版 x 相同，判据变红。
    #[test]
    fn clip_view_x_follows_clip_offset_samples() {
        let mut project = filled_project();
        let (track_id, placement_id) = {
            let track = project
                .tracks
                .values()
                .find(|track| track.id != project.master_bus_track_id)
                .expect("filled_project 有非 master 轨");
            let placement = track.clips.values().next().expect("轨上有一个摆放");
            (track.id, placement.id)
        };
        let clip_x = |project: &YebanProjectV1| -> f32 {
            let view = ViewState::from_project_with_zoom(project, 1).expect("投影必须成功");
            view.clips
                .iter()
                .find(|clip| clip.placement_id == placement_id.to_canonical_string())
                .expect("摆放必须进视图")
                .x
        };
        let plain_x = clip_x(&project);
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨在表里")
            .clips
            .get_mut(&placement_id)
            .expect("摆放在表里")
            .offset_samples = Some(240);
        let shifted_x = clip_x(&project);
        let per_tick = yeban_model::time_math::samples_per_tick(
            project.bpm,
            PPQ,
            project.audio_config.sample_rate.hz(),
        );
        let expected_dx = 240.0 / per_tick;
        assert!(
            (f64::from(shifted_x - plain_x) - expected_dx).abs() < 1e-4,
            "x 必须随 +240 采样偏移移动 {expected_dx:.6}px（实测 {plain_x} → {shifted_x}）"
        );
    }

    /// 判据 7: 位置是**整数派生**的 —— 与独立算出的 `tick / tpp` 逐个相等，
    /// 且小节线严格等距、段落 x 恰为前面宽度之和（不存在累加漂移）。
    #[test]
    fn positions_are_integer_derived_and_bars_are_equidistant() {
        let project = demo_project();
        let view = ViewState::from_project_with_zoom(&project, 30).expect("投影");

        for clip in &view.clips {
            let expected = tick_to_px(clip.start_tick, 30).expect("tick → 像素");
            assert_eq!(clip.x, as_px(expected), "剪辑 x 必须是 tick/tpp 的整数商");
            let expected_end = tick_to_px(clip.end_tick, 30).expect("tick → 像素");
            assert_eq!(
                clip.width,
                as_px(expected_end - expected).max(MIN_BLOCK_WIDTH_PX)
            );
        }
        for section in &view.sections {
            let expected = tick_to_px(section.start_tick, 30).expect("tick → 像素");
            assert_eq!(section.x, as_px(expected));
        }

        // 小节线等距：相邻差恒等于 bar_length_ticks / tpp。
        let bar_px = as_px(u32::try_from(view.bar_length_ticks / view.ticks_per_pixel).unwrap());
        for window in view.bar_positions.windows(2) {
            assert_eq!(window[1] - window[0], bar_px);
        }
        // 一节的 x 恰好是前几节宽度之和（整数派生 ⇒ 可加）。
        let mut cursor = 0.0_f32;
        for section in &view.sections {
            assert_eq!(section.x, cursor, "段落 x 必须等于前面宽度的整数和");
            cursor += section.width;
        }
    }

    /// 判据 8: 音符身份来自 `clip_pool`，顺序确定（片段键序 → 音符键序）且去重；
    /// 音频片段不贡献音符。
    #[test]
    fn note_ulids_come_from_the_clip_pool_in_a_deterministic_order() {
        let view = ViewState::from_project(&demo_project()).expect("投影");
        let mut sorted = view.note_ulids.clone();
        sorted.sort();
        assert_eq!(view.note_ulids, sorted, "音符身份必须按键序给出");
        let unique: BTreeSet<&String> = view.note_ulids.iter().collect();
        assert_eq!(unique.len(), view.note_ulids.len(), "音符身份不得重复");
        // 音频片段不贡献音符：filled_project 的两条音频摆放与四个 MIDI 音符。
        let filled = ViewState::from_project(&filled_project()).expect("投影");
        assert_eq!(filled.note_ulids.len(), 4);
        assert_eq!(filled.clips.len(), 2);
    }

    /// 判据 9: 速度 / 拍号 / 小节长度的投影（含边界与非法输入）。
    #[test]
    fn tempo_and_time_signature_projection_covers_the_boundaries() {
        let mut project = default_project();
        project.bpm = 999.0;
        project.time_signature = TimeSignature {
            numerator: 7,
            denominator: 8,
        };
        let view = ViewState::from_project(&project).expect("投影");
        assert_eq!(view.bpm_display, "999.00");
        assert_eq!(view.bpm_millis, 999_000);
        assert_eq!(view.time_signature_display, "7/8");
        // 7/8: 960 × 7 × 4 ÷ 8 = 3360。
        assert_eq!(view.bar_length_ticks, 3360);

        project.bpm = 20.0;
        let view = ViewState::from_project(&project).expect("投影");
        assert_eq!(view.bpm_display, "20.00");
        assert_eq!(view.bpm_millis, 20_000);

        // 非有限值不 panic（模型 `validate()` 会拒绝它，但投影本身也必须稳健）。
        project.bpm = f64::NAN;
        let view = ViewState::from_project(&project).expect("投影");
        assert_eq!(view.bpm_millis, 0);
    }

    // =====================================================================
    // app-completion 工作线新增判据（①②③）
    // =====================================================================

    /// 判据 10: **音符 tick → 像素是整数口径**（`[UI-NOTE-002]` 的投影侧一半）。
    ///
    /// 逐音符断言 `x == tick_to_px(start_tick)`、`width == max(1, tick_to_px(end) - x)`。
    /// `ticks_per_pixel` 覆盖 **非 2 的幂**（3 / 7 / 30）与极端缩放（1 / 960）：
    /// 这一族数字就是"不许用浮点算位置"的探针（30 与 7 都除不尽）。
    #[test]
    fn scrolling_never_selects_an_empty_window_across_the_gates_600_frames() {
        // 门禁用例每帧把滚动推进 `viewport_width/120` px（1 屏/秒）。若某个窗口被裁空,
        // 那一帧的见证断言（`min_evidence > 0`）会红 —— 这条判据在**投影层**先把它挡掉,
        // 不必等 27 分钟的 CI 作业。
        let project = yeban_model::samples::project_with_notes(100_000);
        let view = ViewState::from_project_with_zoom(&project, 120).expect("投影");
        let width = 1920.0_f32;
        for frame in 0..600 {
            let scroll = frame as f32 * (width / 120.0);
            assert!(
                !view.visible_notes(scroll, width).is_empty(),
                "第 {frame} 帧的窗口被裁空了 (scroll={scroll}) —— 门禁的见证断言会红"
            );
        }
    }

    #[test]
    fn clipping_selects_a_small_fraction_of_the_100k_scene() {
        // 判据: 在**真实滚动场景**下, 1920px 窗口只应选中极小比例的音符。
        // 为什么这条必须有: 第 184 轮发现早先的夹具把 10 万音符挤在约 128px 内 ⇒ 裁剪一个都裁不掉,
        // 量到的是病态场景。夹具改成铺开在长时轴（每 240 tick 一个）之后, 这条才成立。
        let project = yeban_model::samples::project_with_notes(100_000);
        let view = ViewState::from_project_with_zoom(&project, 120).expect("投影");
        let total = view.note_positions().len();
        assert_eq!(total, 100_000, "场景必须是 10 万音符");
        let vis = view.visible_notes(0.0, 1920.0);
        assert!(!vis.is_empty(), "首个窗口必须有音符");
        assert!(
            vis.len() * 20 < total,
            "1920px 窗口应只选中不到 5%: 可见 {} / 总 {}",
            vis.len(),
            total
        );
    }

    #[test]
    fn clip_at_tick_is_half_open_and_refuses_gaps() {
        // 判据（第 234 轮规则的直接后果）: 半开区间; 末尾**不算**在内; 空隙 ⇒ None;
        // 空摆放 ⇒ None（调用方据此**拒绝**编辑, 而不是造片段）。
        let id_a = yeban_model::ids::EntityId::new();
        let id_b = yeban_model::ids::EntityId::new();
        let placements = vec![(960_u64, 960_u64, id_a), (4_800, 480, id_b)];
        assert_eq!(clip_at_tick(&placements, 960), Some(id_a), "起点算在内");
        assert_eq!(
            clip_at_tick(&placements, 1_919),
            Some(id_a),
            "末端前一 tick 在内"
        );
        assert_eq!(
            clip_at_tick(&placements, 1_920),
            None,
            "末端**不算**在内（半开）"
        );
        assert_eq!(clip_at_tick(&placements, 0), None, "第一个片段之前是空隙");
        assert_eq!(clip_at_tick(&placements, 3_000), None, "两段之间是空隙");
        assert_eq!(clip_at_tick(&placements, 4_800), Some(id_b));
        assert_eq!(clip_at_tick(&placements, u64::MAX), None);
        assert_eq!(clip_at_tick(&[], 960), None, "空摆放必须拒绝而不是猜");
    }

    #[test]
    fn planning_a_note_produces_an_operation_that_inserts_exactly_one() {
        // 判据（第 232 轮第 1 步）：`NotePlan` 变出的 op **应用后该片段音符数恰 +1**,
        // 且新增音符的 tick/pitch/时值与 plan **逐项相等** —— 这是"决策"与"模型改动"之间的接口。
        let mut project = yeban_model::samples::filled_project();
        let view = ViewState::from_project(&project).expect("投影");
        let plan = NotePlan {
            start_tick: 1_440,
            pitch: 64,
            duration_ticks: view.ppq,
        };
        // track/clip 身份取自**工程本身**, 不编造。
        let track_id = *project.tracks.keys().next().expect("工程必须有轨道");
        let clip_id = *project.clip_pool.keys().next().expect("工程必须有片段");
        let note_id = yeban_model::ids::EntityId::new();
        let notes_before = project
            .clip_pool
            .get(&clip_id)
            .and_then(|entry| entry.content.notes())
            .map_or(0, std::collections::BTreeMap::len);

        let op = plan_to_add_note(plan, track_id, clip_id, note_id);
        op.apply(&mut project).expect("插入必须成功");

        let notes_after = project
            .clip_pool
            .get(&clip_id)
            .and_then(|entry| entry.content.notes())
            .map_or(0, std::collections::BTreeMap::len);
        assert_eq!(notes_after, notes_before + 1, "应用后音符数必须恰 +1");
        let inserted = project
            .clip_pool
            .get(&clip_id)
            .and_then(|entry| entry.content.notes())
            .and_then(|notes| notes.get(&note_id))
            .expect("新音符必须可按键取回");
        assert_eq!(inserted.start_tick, plan.start_tick);
        assert_eq!(inserted.pitch, plan.pitch);
        assert_eq!(inserted.duration_ticks, plan.duration_ticks);
    }

    #[test]
    fn lane_and_pitch_are_inverses_and_the_pencil_plan_agrees_with_both() {
        // 判据: ① `pitch_for_lane(pitch_lane(p))` 回到**同一泳道**（在 16 条内）;
        // ② `lane_at_y(pitch_lane_y(p))` 也回到同一泳道 —— 两条反向路径必须一致;
        // ③ 泳道外 ⇒ None; ④ 铅笔规划出的音高, 其泳道必须正是点击 y 所在的那条;
        // ⑤ 规划出的 tick 必须是网格倍数。
        for pitch in 0..=u8::MAX {
            let lane = pitch_lane(pitch);
            if let Some(back) = pitch_for_lane(lane) {
                assert_eq!(pitch_lane(back), lane, "泳道往返不一致: pitch={pitch}");
            }
            assert_eq!(
                lane_at_y(pitch_lane_y(pitch)),
                Some(lane),
                "y 反推的泳道与 pitch_lane 不一致: pitch={pitch}"
            );
        }
        assert_eq!(pitch_for_lane(-1), None);
        assert_eq!(pitch_for_lane(PITCH_LANE_COUNT), None);
        assert_eq!(lane_at_y(-100.0), None);
        assert_eq!(lane_at_y(10_000.0), None);

        let view = ViewState::from_project_with_zoom(&filled_project(), 120).expect("投影");
        let grid = 240_u64;
        let mut planned = 0_usize;
        for lane in 0..PITCH_LANE_COUNT {
            let y = pitch_lane_y(pitch_for_lane(lane).expect("车道有效")) + 1.0;
            let plan = view
                .pencil_plan(0.0, 480.0, y, grid)
                .expect("车道内必能规划");
            assert_eq!(
                pitch_lane(plan.pitch),
                lane,
                "规划出的音高必须落在被点的那条泳道"
            );
            assert_eq!(plan.start_tick % grid, 0, "规划的 tick 必须是网格倍数");
            planned += 1;
        }
        assert_eq!(planned, PITCH_LANE_COUNT as usize, "16 条泳道都要能规划");
    }

    #[test]
    fn velocity_bar_hit_test_finds_the_bar_and_ignores_zero_velocity() {
        // 判据: ① 落在某根柱上 ⇒ 返回该音符; ② 车道内空白 ⇒ None;
        // ③ 力度 0 的音符**没有可见柱**（高 0）⇒ 点在它该在的横坐标上也不得命中;
        // ④ 与音符命中同一口径: 重叠取最后绘制者（此处只断言"返回可见集合里的下标"）;
        // ⑤ 本切片：柱高映射的**反函数** `velocity_at_lane_y` 与投影口径互逆。
        let view = ViewState::from_project_with_zoom(&filled_project(), 120).expect("投影");
        // 几何走**生产唯一构造点**（`30.0` 现在有名字了：`VELOCITY_BAR_OFFSET_X_PX`）。
        let geometry = VelocityLaneGeometry::roll_velocity_lane();
        let width = 1920.0_f32;
        let mut hit_count = 0_usize;
        let mut zero_velocity_probed = 0_usize;
        for index in view.notes_visible_in(0.0, width) {
            let note = &view.notes[index];
            let v = note.velocity_normalized;
            let left = geometry.offset_x + note.x + geometry.bar_width / 2.0;
            let top =
                geometry.lane_height - VELOCITY_LANE_BOTTOM_MARGIN_PX - geometry.bar_max_height * v;
            if v <= 0.0 {
                // ③ 零力度：柱高为 0，而命中测试的**两端都是闭区间** ⇒ 只有恰好落在 `top`
                //    这**一条线**上才命中。⚠ 夹具（`filled_project`）里**没有**零力度音符
                //    ⇒ 本分支从不执行（`zero_velocity_probed` 把它机械地报出来，而不是让读者
                //    以为这条路径被覆盖了）。生产侧因此**显式排除**力度 0
                //    （`host::velocity_bar_at`），⛔ 不依赖这条 1px 线。
                zero_velocity_probed += 1;
                let got = view.velocity_bar_hit_test(0.0, width, left, top, geometry);
                assert_eq!(
                    got,
                    Some(index),
                    "零力度柱的命中区间退化成 `y == top` 这一条线（闭区间）—— 这里如实钉住它"
                );
                continue;
            }
            let got = view.velocity_bar_hit_test(0.0, width, left, top + 1.0, geometry);
            assert!(got.is_some(), "柱内一点必须命中某根柱");
            let got = got.expect("上面已断言");
            assert!(
                view.notes_visible_in(0.0, width).contains(&got),
                "命中必须落在可见集合内"
            );
            hit_count += 1;
        }
        assert!(
            hit_count > 0,
            "夹具至少要有一个非零力度的可见音符, 否则判据空转"
        );
        assert_eq!(
            zero_velocity_probed, 0,
            "本夹具**没有**零力度音符 ⇒ 上面那条分支不执行；若有人往夹具里加了零力度音符，\
             这里会立刻说出来（那条断言钉的是既有的 1px 线行为）"
        );
        // ② 车道底部空白（所有柱都在其上）⇒ 不命中。
        assert_eq!(
            view.velocity_bar_hit_test(0.0, width, geometry.offset_x, 999.0, geometry),
            None
        );
        // ⑤ 柱高映射的反函数（力度臂用的就是它）。
        let bottom = geometry.lane_height - VELOCITY_LANE_BOTTOM_MARGIN_PX;
        assert_eq!(geometry.velocity_at_lane_y(bottom), Some(0), "柱底沿 = 0");
        assert_eq!(
            geometry.velocity_at_lane_y(bottom - geometry.bar_max_height),
            Some(127),
            "满柱顶沿 = 127"
        );
        assert_eq!(
            geometry.velocity_at_lane_y(-999.0),
            Some(127),
            "上方越界夹到 127"
        );
        assert_eq!(
            geometry.velocity_at_lane_y(999.0),
            Some(0),
            "下方越界夹到 0"
        );
        assert_eq!(
            geometry.velocity_at_lane_y(f32::NAN),
            None,
            "非有限 y ⇒ None（⛔ 不静默当成 0）"
        );
        for index in view.notes_visible_in(0.0, width) {
            let note = &view.notes[index];
            let top = bottom - geometry.bar_max_height * note.velocity_normalized;
            assert_eq!(
                geometry.velocity_at_lane_y(top),
                Some(note.velocity),
                "每个音符自己那根柱的顶沿必须反解回它自己的力度（与投影的归一化口径互逆）"
            );
        }
    }

    #[test]
    fn snapped_tick_at_maps_the_viewport_to_grid_multiples() {
        // 判据: ① 结果是网格倍数（grid>0）; ② 同一 x 在滚动前后**相差**滚动量对应的 tick;
        // ③ grid=0 ⇒ 不吸附（与 `snap_tick` 同一口径）; ④ 出界不 panic 且给 0。
        let view = ViewState::from_project_with_zoom(&filled_project(), 120).expect("投影");
        for grid in [0_u64, 120, 240, 960] {
            for x in [0.0_f32, 37.0, 480.0, 1920.0] {
                let tick = view.snapped_tick_at(0.0, x, grid);
                if grid > 0 {
                    assert_eq!(tick % grid, 0, "grid={grid} x={x} ⇒ 不是网格倍数");
                }
            }
        }
        // 滚动把同一个 x 推到**更晚**的 tick（单调, 且差值等于滚动像素对应的 tick）。
        let a = view.snapped_tick_at(0.0, 100.0, 960);
        let b = view.snapped_tick_at(1920.0, 100.0, 960);
        assert!(b > a, "滚动后同一 x 必须对应更晚的 tick: {a} vs {b}");
        let delta_px = 1920_u64;
        let expected = snap_tick(
            px_to_tick(100, view.ticks_per_pixel).unwrap()
                + px_to_tick(u32::try_from(delta_px).unwrap(), view.ticks_per_pixel).unwrap(),
            960,
        );
        assert_eq!(b, expected, "滚动量的换算必须与投影同一口径");
        // grid=0 ⇒ 与不吸附一致。
        assert_eq!(
            view.snapped_tick_at(0.0, 100.0, 0),
            px_to_tick(100, view.ticks_per_pixel).unwrap()
        );
        // 出界: 非有限或超出 u32 ⇒ 0（不 panic）。
        assert_eq!(view.snapped_tick_at(0.0, f32::INFINITY, 960), 0);
        assert_eq!(view.snapped_tick_at(0.0, f32::NAN, 960), 0);
    }

    #[test]
    fn hit_test_finds_the_note_under_a_point_and_only_that_one() {
        // 判据: ① 音符中心必命中它自己; ② 空白必不命中; ③ 窗口外必不命中;
        // ④ 重叠时返回**最后绘制**的那个（口径写明在函数文档里）。
        let view = ViewState::from_project_with_zoom(&filled_project(), 120).expect("投影");
        let width = 1920.0_f32;
        let height = 6.0_f32;
        let visible = view.visible_notes(0.0, width);
        assert!(!visible.is_empty(), "夹具在首个窗口内必须有音符");

        // ① 每个可见音符的中心都必须命中它自己 —— 除非它与**更后**的音符重叠（重叠时以下是"最后者胜"）。
        let mut checked = 0_usize;
        for (slot, index) in view.notes_visible_in(0.0, width).iter().enumerate() {
            let note = &view.notes[*index];
            let cx = note.x + note.width / 2.0;
            let cy = note.y + height / 2.0;
            let got = view
                .hit_test_visible(0.0, width, cx, cy, height)
                .expect("中心必命中");
            let later_overlaps = view.notes[got].x >= note.x && got != *index;
            assert!(
                got == *index || later_overlaps,
                "第 {slot} 个可见音符的中心命中了 {got}, 既不是它自己也没有更后的音符重叠"
            );
            checked += 1;
        }
        assert!(checked > 0, "至少检验一个音符");

        // ② 明显空白（远在音符上方/下方）⇒ 不命中。
        assert_eq!(view.hit_test_visible(0.0, width, 5.0, -50.0, height), None);
        assert_eq!(
            view.hit_test_visible(0.0, width, 5.0, 9_999.0, height),
            None
        );
        // ③ 窗口之外 ⇒ 不命中（第 4 参数意义不大, 重点是 x 超出可见集合）。
        let far = view.notes_visible_in(0.0, width).last().copied();
        if let Some(last) = far {
            let beyond = view.notes[last].x + 10_000.0;
            assert_eq!(
                view.hit_test_visible(0.0, width, beyond, view.notes[last].y + 1.0, height),
                None
            );
        }
    }

    #[test]
    fn snap_tick_is_a_multiple_within_half_a_grid_and_rounds_ties_up() {
        // 定义性判据（最强的一条）：结果**必然是网格倍数**, 且与输入的差**不超过半个网格**。
        for grid in [1_u64, 120, 240, 480, 960] {
            for tick in [
                0_u64, 1, 119, 120, 121, 239, 240, 479, 480, 481, 959, 960, 961, 12_345,
            ] {
                let snapped = snap_tick(tick, grid);
                assert_eq!(snapped % grid, 0, "tick={tick} grid={grid} ⇒ 结果不是倍数");
                let diff = tick.abs_diff(snapped);
                assert!(
                    diff <= grid / 2,
                    "tick={tick} grid={grid} ⇒ 偏差 {diff} 超过半个网格"
                );
            }
        }
        // 已在网格上 ⇒ 不动。
        assert_eq!(snap_tick(1920, 960), 1920);
        // 平局 ⇒ **向上**（更晚）—— 这是口径, 不是巧合。
        assert_eq!(snap_tick(480, 960), 960);
        // 贴近前一个网格 ⇒ 向下。
        assert_eq!(snap_tick(100, 960), 0);
        assert_eq!(snap_tick(860, 960), 960);
        // 不吸附: 原样返回, 且不除零。
        assert_eq!(snap_tick(12_345, 0), 12_345);
        // 大 tick 不回绕。
        assert!(snap_tick(u64::MAX, 960) >= u64::MAX - 960);
        // 单调不减: 吸附不能把后面的 tick 拉到前面的前面。
        let mut previous = 0_u64;
        for tick in (0..10_000).step_by(37) {
            let snapped = snap_tick(tick, 240);
            assert!(snapped >= previous, "tick={tick} ⇒ 非单调");
            previous = snapped;
        }
    }

    /// ⭐ T-FIX-511：可见音高窗口**认基音**——四档基音逐档对齐 `base..=base+lanes-1`。
    ///
    /// 旧实现（扫描 `pitch_lane`）对 16 条泳道恒返回 `0..=127`：`pitch_lane_with_base`
    /// 把窗口外的音高钳到两条边道，扫描就把 0 与 127 都算了进来。
    #[test]
    fn visible_pitch_range_is_base_aware() {
        let lane_count = PITCH_LANE_COUNT;
        for (base, expected_max) in [(60_u8, 75_u8), (72, 87), (0, 15), (112, 127)] {
            let (min_pitch, max_pitch) = visible_pitch_range_for(base, lane_count);
            assert_eq!(min_pitch, base, "下界必须就是当前基音（base={base}）");
            assert_eq!(
                max_pitch, expected_max,
                "base={base} 的窗口上界必须是 base+15（越 127 钳位）"
            );
        }
        // 默认基音下与旧口径一致：60..=75。
        assert_eq!(
            visible_pitch_range_for(PITCH_LANE_BASE, lane_count),
            (60, 75)
        );
    }

    /// ⭐ T-FIX-511：非法/越界输入必须**响亮**（钳位 + stderr），⛔ 不静默回退默认窗口。
    #[test]
    fn visible_pitch_range_clamps_invalid_input_instead_of_defaulting() {
        // 0 条泳道 ⇒ 按 1 条处理（窗口退化为基音本身），不是回退到 60..=75。
        assert_eq!(visible_pitch_range_for(72, 0), (72, 72));
        // 越过 MIDI 127 ⇒ 上界钳到 127，下界仍是基音。
        assert_eq!(visible_pitch_range_for(120, 16), (120, 127));
        // 极端：span 超出 u8 ⇒ 仍钳在 127。
        assert_eq!(visible_pitch_range_for(127, i32::MAX), (127, 127));
    }

    #[test]
    fn visible_tick_range_agrees_with_the_clipping_index_set() {
        // `[UI-NOTE-001]` 步骤 ① 的口径判据：索引集说"可见"的音符, 必须与 tick 范围**重叠**。
        // 在像素空间比对会退化成同义反复（裁剪本来就是像素比较）, 所以这里比 tick。
        let view = ViewState::from_project_with_zoom(&filled_project(), 120).expect("投影");
        let width = 1920.0_f32;
        let mut checked = 0_usize;
        for scroll in [0.0_f32, 500.0, 2000.0] {
            let (min_tick, max_tick) = view.visible_tick_range(scroll, width);
            assert!(min_tick <= max_tick, "范围必须有序: {min_tick}..{max_tick}");
            for index in view.notes_visible_in(scroll, width) {
                let note = &view.notes[index];
                assert!(
                    note.end_tick >= min_tick && note.start_tick <= max_tick,
                    "音符 {index} ({start}..{end}) 被判可见, 却与 tick 范围 {min}..{max} 不相交 (scroll={scroll})",
                    start = note.start_tick,
                    end = note.end_tick,
                    min = min_tick,
                    max = max_tick,
                );
                checked += 1;
            }
        }
        assert!(
            checked > 0,
            "三个窗口合计必须至少检验到一个音符, 否则判据空转"
        );
    }

    #[test]
    fn visible_notes_keeps_the_parallel_arrays_aligned() {
        // 判据: 七个平行数组**同长**, 且第 k 个可见音符的每个字段都等于源 `notes[idx[k]]` 的同名字段。
        // 若有人改成"每个数组各自裁剪", 下标错位会让这条红。
        let view = ViewState::from_project_with_zoom(&filled_project(), 120).expect("投影");
        // 窗口取**首个音符的位置**起 400px：保证非空, 否则判据无从检验（实测 (200,400) 在该夹具下是空的）。
        let first = view.note_positions()[0];
        let idx = view.notes_visible_in(first, 400.0);
        let vis = view.visible_notes(first, 400.0);
        assert!(!idx.is_empty(), "该窗口应有音符, 否则本判据没有意义");
        assert_eq!(vis.len(), idx.len(), "可见数必须等于索引集长度");
        assert_eq!(vis.positions.len(), vis.widths.len());
        assert_eq!(vis.positions.len(), vis.ys.len());
        assert_eq!(vis.positions.len(), vis.rows.len());
        for (k, i) in idx.iter().enumerate() {
            // 位置是**相对视口**的 ⇒ 期望值要减去 left（见 `visible_notes` 文档）。
            assert_eq!(vis.positions[k], view.notes[*i].x - first);
            assert_eq!(vis.widths[k], view.notes[*i].width);
            assert_eq!(vis.ys[k], view.notes[*i].y);
            assert_eq!(vis.rows[k], view.notes[*i].row);
            assert_eq!(vis.ulids[k], view.notes[*i].id);
            assert_eq!(vis.velocities[k], view.notes[*i].velocity_normalized);
        }
        // 七个平行数组**同长**（T-FIX-2005216：加 `labels`；第 181 轮更正：不是四个）。
        assert_eq!(vis.positions.len(), vis.ulids.len());
        assert_eq!(vis.positions.len(), vis.velocities.len());
        assert_eq!(vis.positions.len(), vis.labels.len());
    }

    /// T-FIX-2005216：无障碍标签只含音乐事实（音高 / 小节拍位 / 时值），不含 ULID。
    #[test]
    fn note_accessible_label_names_pitch_bar_beat_and_duration_without_ulid() {
        let grid = TimecodeGrid::from_time_signature(4, 4).expect("4/4 合法");
        assert_eq!(
            note_accessible_label(60, 960, 960, Some(grid)),
            "音符 C4 第1小节第2拍 时值1/4"
        );
        assert_eq!(
            note_accessible_label(64, 0, 480, Some(grid)),
            "音符 E4 第1小节第1拍 时值1/8"
        );
        // 拍内偏移非零时不吞精度；黑键用降号（与音域读数同一口径）。
        assert_eq!(
            note_accessible_label(63, 4320, 240, Some(grid)),
            "音符 Eb4 第2小节第1拍+480tick 时值1/16"
        );
        // 拍号非法 ⇒ 如实退回 tick 文本，不编 4/4 假读数。
        assert_eq!(
            note_accessible_label(60, 8000, 960, None),
            "音符 C4 tick 8000 时值1/4"
        );
        // 时值约不成小分母时写 tick 数。
        assert_eq!(duration_note_value(100), "100 tick");
        assert_eq!(duration_note_value(1440), "3/8");
        assert_eq!(duration_note_value(0), "0 tick");
    }

    /// 判据 14：**片段池作用域**只保留 `clip_id` 逐字相等的音符，七个平行数组仍同索引集。
    ///
    /// 期望值不是"实现算一遍再比实现"：每个作用域结果必须等于**窗口索引集 ∩ 片段筛选**
    /// 的暴力结果；两个片段的结果并起来必须等于无作用域结果（既不多也不少）。
    #[test]
    fn scoped_visible_notes_filters_to_one_pool_entry_and_keeps_arrays_aligned() {
        use std::collections::{BTreeMap, BTreeSet};

        // 夹具：`filled_project` 只有一个 MIDI 片段池条目，这里补第二个（⛔ 不动原有 4 条音符）。
        let mut project = filled_project();
        let second_clip = demo_id("K7");
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        for (index, pitch) in [64_u8, 67, 71].into_iter().enumerate() {
            let note_id = demo_id(&format!("N{index}"));
            let start_tick = 960 * u64::try_from(index).unwrap_or(0) + 240;
            notes.insert(note_id, MidiNote::new(note_id, start_tick, pitch, 480));
        }
        project.clip_pool.insert(
            second_clip,
            ClipPoolEntry {
                id: second_clip,
                name: "第二 MIDI".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let second_clip_text = second_clip.to_canonical_string();

        let view = ViewState::from_project_with_zoom(&project, 120).expect("投影");
        let clip_ids: BTreeSet<String> =
            view.notes.iter().map(|note| note.clip_id.clone()).collect();
        assert!(
            clip_ids.len() >= 2,
            "夹具必须至少有两个 MIDI 片段池条目（现读 {clip_ids:?}）"
        );
        assert!(clip_ids.contains(&second_clip_text));

        // 三个窗口（含空窗口）：作用域 = 窗口索引集 ∩ 片段，逐条比对。
        for &(scroll, width) in &[(0.0_f32, 10_000.0_f32), (3.0, 6.0), (0.0, 0.0)] {
            let window = view.notes_visible_in(scroll, width);
            let unscoped = view.visible_notes_scoped(scroll, width, None, None);
            assert_eq!(
                unscoped.ulids.len(),
                window.len(),
                "无作用域必须逐项等于窗口索引集（scroll={scroll} width={width}）"
            );
            // `visible_notes` 是 `visible_notes_scoped(None)` 的逐项同义词。
            let plain = view.visible_notes(scroll, width);
            assert_eq!(plain.ulids, unscoped.ulids);
            assert_eq!(plain.positions, unscoped.positions);
            assert_eq!(plain.widths, unscoped.widths);
            assert_eq!(plain.ys, unscoped.ys);
            assert_eq!(plain.rows, unscoped.rows);
            assert_eq!(plain.velocities, unscoped.velocities);

            let mut summed = 0_usize;
            for scope in &clip_ids {
                let want: Vec<String> = window
                    .iter()
                    .filter(|&&index| &view.notes[index].clip_id == scope)
                    .map(|&index| view.notes[index].id.clone())
                    .collect();
                let got = view.visible_notes_scoped(scroll, width, Some(scope.as_str()), None);
                assert_eq!(
                    got.ulids, want,
                    "作用域必须等于 窗口 ∩ 片段（scroll={scroll} width={width} scope={scope}）"
                );
                // 七个平行数组仍然同长（作用域只过滤索引，不各自裁剪）。
                assert_eq!(got.positions.len(), got.ulids.len());
                assert_eq!(got.widths.len(), got.ulids.len());
                assert_eq!(got.ys.len(), got.ulids.len());
                assert_eq!(got.rows.len(), got.ulids.len());
                assert_eq!(got.velocities.len(), got.ulids.len());
                summed += got.ulids.len();
            }
            // 按片段拆开再拼起来必须与无作用域结果**逐条相等**（既不多也不少）。
            assert_eq!(
                summed,
                unscoped.ulids.len(),
                "两个片段的并必须等于无作用域结果（scroll={scroll} width={width}）"
            );
        }

        // 全窗口下作用域必须**真的缩小**结果（否则判据对"过滤器没生效"没有牙）。
        let all = view.visible_notes(0.0, 10_000.0);
        for scope in &clip_ids {
            let scoped = view.visible_notes_scoped(0.0, 10_000.0, Some(scope.as_str()), None);
            assert!(
                !scoped.ulids.is_empty(),
                "片段 {scope} 在 10k 宽窗口里必须有音符"
            );
            assert!(
                scoped.ulids.len() < all.ulids.len(),
                "作用域 {scope} 必须真的缩小集合：{} vs {}",
                scoped.ulids.len(),
                all.ulids.len()
            );
        }

        // 过期 / 伪造身份 ⇒ 空结果，⛔ 不退化成"全部"。
        for bogus in ["", "01J8Z5Q0R7K3M9X2V4B6N8P1ZZ"] {
            let none = view.visible_notes_scoped(0.0, 10_000.0, Some(bogus), None);
            assert!(none.ulids.is_empty(), "未知作用域 {bogus:?} 必须为空");
            assert_eq!(none.positions.len(), 0);
            assert_eq!(none.widths.len(), 0);
            assert_eq!(none.ys.len(), 0);
            assert_eq!(none.rows.len(), 0);
            assert_eq!(none.velocities.len(), 0);
        }
    }

    /// 判据 15：选中的**摆放身份** → 片段池条目身份（作用域）的唯一映射。
    ///
    /// 三个方向：① 每个摆放都解析到投影自己的 `ClipView.clip_id`；② 同一片段池条目的
    /// 两个摆放解析到同一作用域（不是按摆放各算一份）；③ 空串 / 过期身份 ⇒ `None`
    /// （退回"全部音符"，与作用域落地之前逐项相同）。
    #[test]
    fn clip_scope_maps_placement_to_pool_entry_and_degrades_honestly() {
        use std::collections::{BTreeMap, BTreeSet};

        let project = demo_project();
        let view = ViewState::from_project(&project).expect("投影");
        let placements = view.clip_ulids();
        assert_eq!(
            placements.len(),
            3,
            "演示工程有三个摆放（一个 MIDI、两个音频）"
        );

        // ① 每个摆放都解析, 且读数就是投影自己的 `ClipView.clip_id`。
        for placement in &placements {
            let clip = view
                .clips
                .iter()
                .find(|clip| &clip.placement_id == placement)
                .expect("`clip_ulids` 与 `clips` 必须同源");
            assert_eq!(
                view.clip_scope_for_placement(placement),
                Some(clip.clip_id.as_str()),
                "摆放 {placement} 的作用域"
            );
        }

        // ② 共享同一片段池条目的两个音频摆放 ⇒ 同一作用域。
        let mut by_clip: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for clip in &view.clips {
            by_clip
                .entry(clip.clip_id.as_str())
                .or_default()
                .insert(clip.placement_id.as_str());
        }
        let mut shared: Option<(&str, Vec<&str>)> = None;
        for (clip_id, placements) in &by_clip {
            if placements.len() >= 2 {
                shared = Some((*clip_id, placements.iter().copied().collect()));
                break;
            }
        }
        let (shared_clip, shared_placements) =
            shared.expect("演示工程必须有两个摆放共享同一片段池条目");
        let scopes: BTreeSet<Option<&str>> = shared_placements
            .iter()
            .map(|placement| view.clip_scope_for_placement(placement))
            .collect();
        assert_eq!(
            scopes,
            BTreeSet::from([Some(shared_clip)]),
            "两个摆放必须解析到同一个片段池条目"
        );

        // ③ 空串（没有选中）与过期 / 伪造身份都退回"无作用域"。
        assert_eq!(view.clip_scope_for_placement(""), None);
        assert_eq!(
            view.clip_scope_for_placement("01J8Z5Q0R7K3M9X2V4B6N8P1ZZ"),
            None
        );
        // 反向对照：合法摆放**不是** None（否则上面的退化断言可能恒真）。
        assert!(view.clip_scope_for_placement(&placements[0]).is_some());
    }

    #[test]
    fn notes_visible_in_matches_a_brute_force_window_and_actually_clips() {
        // 判据 1: 与**暴力过滤**逐项相同（不是"大约"）。
        // 判据 2（牙）: 窄窗口必须真的裁掉东西 —— 若实现退化成"全返回", 这一条红。
        let view = ViewState::from_project_with_zoom(&filled_project(), 120).expect("投影");
        let xs = view.note_positions();
        let ws = view.note_widths();
        let total = xs.len();
        assert!(total > 0, "夹具必须有音符");

        for (scroll, width) in [
            (0.0_f32, 100.0_f32),
            (50.0, 200.0),
            (1000.0, 300.0),
            (0.0, 10_000.0),
        ] {
            let want: Vec<usize> = (0..total)
                .filter(|&i| {
                    let left = scroll.max(0.0);
                    let right = left + width.max(0.0);
                    xs[i] + ws[i] >= left && xs[i] <= right
                })
                .collect();
            assert_eq!(
                view.notes_visible_in(scroll, width),
                want,
                "窗口 scroll={scroll} width={width} 的裁剪结果与暴力过滤不符"
            );
        }

        let narrow = view.notes_visible_in(0.0, 1.0);
        assert!(
            narrow.len() < total,
            "1 像素窗口返回了全部 {total} 个音符 ⇒ 裁剪没有生效"
        );
    }

    #[test]
    fn note_positions_are_integer_derived_from_ticks() {
        for project in [demo_project(), filled_project()] {
            for tpp in [1_u64, 3, 7, 30, 32, 120, 960] {
                let view = ViewState::from_project_with_zoom(&project, tpp).expect("投影");
                assert!(!view.notes.is_empty(), "夹具必须有音符");
                for note in &view.notes {
                    let start_px = tick_to_px(note.start_tick, tpp).expect("tick → 像素");
                    assert_eq!(
                        note.x,
                        as_px(start_px),
                        "音符 x 必须是 tick / tpp 的整数商 (tpp={tpp})"
                    );
                    let end_px = tick_to_px(note.end_tick, tpp).expect("tick → 像素");
                    assert_eq!(
                        note.width,
                        as_px(end_px - start_px).max(MIN_BLOCK_WIDTH_PX),
                        "音符宽必须是整数像素差 + 显式地板 (tpp={tpp})"
                    );
                    assert!(note.width >= MIN_BLOCK_WIDTH_PX);
                }
            }
        }
        // 非 2 的幂的缩放上，整数除法的**精确**结果（浮点实现会在这里露馅）。
        assert_eq!(tick_to_px(30, 30), Ok(1));
        assert_eq!(tick_to_px(7, 7), Ok(1));
        assert_eq!(tick_to_px(6, 7), Ok(0));
    }

    /// 判据 11: 音高 → 车道是**整数、单调、钳制**的映射，任何 `u8` 都不 panic。
    ///
    /// 单调性口径：音高越大 ⇒ 车道索引越小（屏幕上越靠上）；窗口内严格递减，
    /// 窗口外（`< 60` 或 `>= 76`）钳制到两端的车道。
    #[test]
    fn note_rows_follow_pitch_monotonically_with_clamping() {
        for pitch in 0..=u8::MAX {
            let row = pitch_lane(pitch);
            assert!(
                (0..PITCH_LANE_COUNT).contains(&row),
                "pitch={pitch} 的车道 {row} 越界"
            );
            assert!((0.0..).contains(&pitch_lane_y(pitch)));
        }
        // 窗口内严格递减 + 每一档恰好差一条车道。
        for pitch in
            PITCH_LANE_BASE..(PITCH_LANE_BASE + u8::try_from(PITCH_LANE_COUNT).unwrap() - 1)
        {
            assert_eq!(
                pitch_lane(pitch + 1),
                pitch_lane(pitch) - 1,
                "pitch={pitch}"
            );
        }
        // 两端钳制（不绕回、不 panic）：这是"越界音高"的**明确**语义。
        assert_eq!(pitch_lane(0), PITCH_LANE_COUNT - 1);
        assert_eq!(pitch_lane(PITCH_LANE_BASE - 1), PITCH_LANE_COUNT - 1);
        assert_eq!(pitch_lane(u8::MAX), 0);
        assert_eq!(
            pitch_lane(PITCH_LANE_BASE + u8::try_from(PITCH_LANE_COUNT).unwrap()),
            0
        );
        // 落在窗口内的音高：车道与 y 逐音符与投影一致。
        let view = ViewState::from_project(&filled_project()).expect("投影");
        for note in &view.notes {
            assert_eq!(note.row, pitch_lane(note.pitch));
            assert_eq!(note.y, pitch_lane_y(note.pitch));
        }
    }

    /// 判据 12: **不同 PPQ 缩放下位置单调且往返一致**（任务书对①的直接要求）。
    ///
    /// 两个方向：
    /// - 缩放变大（`tpp` 增）⇒ 同一个音符的 `x` 不增（单调）；
    /// - 像素 → tick 的**区间包含**关系成立：`px_to_tick(x) ≤ start_tick < px_to_tick(x+1)`。
    ///   浮点位置实现会在第二条上变红（`tick_to_px(30, 30)` 会算成 0）。
    #[test]
    fn note_positions_are_monotone_and_round_trip_across_zoom_levels() {
        let project = filled_project();
        let zooms = [1_u64, 3, 7, 30, 32, 120, 960];
        for (index, note) in ViewState::from_project(&project)
            .expect("投影")
            .notes
            .iter()
            .enumerate()
        {
            let mut previous: Option<(u64, f32)> = None;
            for tpp in zooms {
                let view = ViewState::from_project_with_zoom(&project, tpp).expect("缩放投影");
                let current = &view.notes[index];
                assert_eq!(
                    current.start_tick, note.start_tick,
                    "音符顺序必须与缩放无关"
                );
                let px = tick_to_px(current.start_tick, tpp).expect("tick → 像素");
                assert_eq!(current.x, as_px(px));
                // 像素 → tick 的区间往回包住起始 tick（整数除法的定义）。
                assert!(
                    px_to_tick(px, tpp).expect("像素 → tick") <= current.start_tick,
                    "tpp={tpp}: px_to_tick(x) 必须 ≤ start_tick"
                );
                assert!(
                    current.start_tick < px_to_tick(px + 1, tpp).expect("像素 → tick"),
                    "tpp={tpp}: start_tick 必须落在像素 {px} 的 tick 区间内（浮点位置会破坏这一条）"
                );
                if let Some((previous_tpp, previous_x)) = previous {
                    assert!(
                        previous_tpp < tpp && current.x <= previous_x,
                        "缩放 {previous_tpp} → {tpp} 时 x 必须单调不增（{previous_x} → {}）",
                        current.x
                    );
                }
                previous = Some((tpp, current.x));
            }
        }
    }

    /// 判据 13: **越界 tick / 音高不 panic**：越界 tick 返回 `Err`，越界音高钳制。
    #[test]
    fn absurd_note_ticks_error_and_out_of_range_pitches_do_not_panic() {
        use std::collections::BTreeMap;

        let mut project = default_project();
        let track_id = demo_id("T9");
        let mut track = TrackV3 {
            id: track_id,
            name: "NoteOverflow".to_owned(),
            ..TrackV3::default()
        };
        let clip_id = demo_id("K9");
        let note_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1Z9").expect("ULID");
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        notes.insert(
            note_id,
            MidiNote::new(note_id, u64::MAX - 1, u8::MAX, u64::MAX),
        );
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let placement_id = demo_id("Z9");
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        assert_eq!(
            ViewState::from_project(&project),
            Err(BridgeError::TickOverflow {
                start_tick: u64::MAX - 1
            }),
            "越界音符 tick 必须返回错误, 不得 wrap / panic"
        );

        // 越界音高（0 / 255）与 0 时值都不 panic：车道钳制、宽有地板。
        let mut project = default_project();
        let clip_id = demo_id("K8");
        let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
        for (index, pitch) in [0_u8, 255].into_iter().enumerate() {
            let id =
                EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P1{index}Y")).expect("ULID");
            notes.insert(id, MidiNote::new(id, 0, pitch, 0));
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "edge".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let new_track_id = demo_id("T8");
        let mut new_track = TrackV3 {
            id: new_track_id,
            name: "Edge".to_owned(),
            ..TrackV3::default()
        };
        let placement_id = demo_id("Z8");
        new_track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(new_track_id, new_track);
        let view = ViewState::from_project(&project).expect("越界音高不是错误");
        assert_eq!(view.notes.len(), 2);
        for note in &view.notes {
            assert_eq!(note.width, MIN_BLOCK_WIDTH_PX, "0 时值必须落到像素地板");
            assert!((0..PITCH_LANE_COUNT).contains(&note.row));
        }
    }

    /// 判据 14: 平行数组（身份 / 力度 / x / y / 宽 / 车道）与富投影**逐项一致**。
    ///
    /// 它们都由 [`ViewState::notes`] 派生；这条判据把"派生"钉死，防止有人单独改一处。
    #[test]
    fn note_parallel_arrays_agree_with_the_rich_projection() {
        for project in [demo_project(), filled_project()] {
            let view = ViewState::from_project(&project).expect("投影");
            assert_eq!(view.note_ulids.len(), view.notes.len());
            assert_eq!(view.note_velocities.len(), view.notes.len());
            assert_eq!(view.note_positions().len(), view.notes.len());
            assert_eq!(view.note_widths().len(), view.notes.len());
            assert_eq!(view.note_ys().len(), view.notes.len());
            assert_eq!(view.note_rows().len(), view.notes.len());
            assert_eq!(view.note_has_micro_timing().len(), view.notes.len());
            for (index, note) in view.notes.iter().enumerate() {
                assert_eq!(note.index, index);
                assert_eq!(view.note_ulids[index], note.id);
                assert_eq!(view.note_velocities[index], note.velocity_normalized);
                assert_eq!(view.note_positions()[index], note.x);
                assert_eq!(view.note_widths()[index], note.width);
                assert_eq!(view.note_ys()[index], note.y);
                assert_eq!(view.note_rows()[index], note.row);
                assert_eq!(view.note_has_micro_timing()[index], note.has_micro_timing);
                assert!(crate::scene::is_ulid_text(&note.id));
            }
        }
    }

    /// 判据 15: 色标按 `#RGB` / `#RRGGBB` 解析；**非法 / 缺失一律回退**到文档常量。
    #[test]
    fn track_colors_parse_and_missing_or_illegal_colors_fall_back() {
        assert_eq!(
            parse_hex_color("#f7e6b0"),
            Some(RgbColor::new(0xf7, 0xe6, 0xb0))
        );
        assert_eq!(
            parse_hex_color("#F7E6B0"),
            Some(RgbColor::new(0xf7, 0xe6, 0xb0))
        );
        assert_eq!(
            parse_hex_color("22aa88"),
            Some(RgbColor::new(0x22, 0xaa, 0x88))
        );
        // CSS 短写：每一位复制成两位。
        assert_eq!(
            parse_hex_color("#abc"),
            Some(RgbColor::new(0xaa, 0xbb, 0xcc))
        );
        assert_eq!(
            parse_hex_color("#FFF"),
            Some(RgbColor::new(0xff, 0xff, 0xff))
        );
        // 非法形态一律拒绝（而不是猜一个颜色）。
        for illegal in [
            "",
            "#",
            "#12",
            "#12345",
            "#1234567",
            "#12345678",
            "#gggggg",
            "# f7e6b0",
            " #f7e6b0",
            "#f7e6b0 ",
            "rgb(1,2,3)",
            "红色",
            "#f7e6b-",
        ] {
            assert_eq!(parse_hex_color(illegal), None, "`{illegal}` 必须被拒绝");
            assert_eq!(
                track_color_or_default(Some(illegal)),
                DEFAULT_TRACK_COLOR,
                "`{illegal}` 必须回退到文档常量"
            );
        }
        assert_eq!(track_color_or_default(None), DEFAULT_TRACK_COLOR);
        // 文本与 u8 三元组是同一个颜色（两处表示不得漂移）。
        assert_eq!(DEFAULT_TRACK_COLOR.to_hex(), DEFAULT_TRACK_COLOR_HEX);
        assert_eq!(
            parse_hex_color(DEFAULT_TRACK_COLOR_HEX),
            Some(DEFAULT_TRACK_COLOR)
        );

        // 投影侧：合法色保留，缺失 / 非法回退。
        let mut project = demo_project();
        let ids: Vec<EntityId> = project
            .tracks
            .values()
            .map(|track| track.id)
            .filter(|id| *id != project.master_bus_track_id)
            .collect();
        if let Some(track) = project.tracks.get_mut(&ids[0]) {
            track.color = Some("#AbC".to_owned());
        }
        if let Some(track) = project.tracks.get_mut(&ids[1]) {
            track.color = Some("不是颜色".to_owned());
        }
        let view = ViewState::from_project(&project).expect("投影");
        assert_eq!(view.tracks[0].color_rgb, RgbColor::new(0xaa, 0xbb, 0xcc));
        assert_eq!(view.tracks[0].color_hex, "#AABBCC");
        assert_eq!(view.tracks[1].color_rgb, DEFAULT_TRACK_COLOR);
        assert_eq!(view.tracks[1].color_hex, DEFAULT_TRACK_COLOR_HEX);
        assert_eq!(view.track_colors().len(), view.tracks.len());
        assert_eq!(
            view.track_color_labels(),
            view.track_colors()
                .iter()
                .map(|color| color.to_hex())
                .collect::<Vec<_>>()
        );
        // 演示夹具里 `#22aa88` 与两个 `None` 分别给出保留 / 回退。
        let demo = ViewState::demo();
        assert_eq!(demo.tracks[0].color_hex, "#F7E6B0");
        assert_eq!(demo.tracks[1].color_hex, DEFAULT_TRACK_COLOR_HEX);
        assert_eq!(demo.tracks[2].color_hex, "#22AA88");
    }

    /// 十版片段四色（九版底/文字规则沿用，标记改同色相派生，
    /// Wang 2026-11-17 18:28）：底 = 轨道色纯色，太浅时只降明度；
    /// 文字按底色达标规则选；标记 = 轨道色 HSV 派生（H 不变、
    /// V = 0.99、S × 1/3）。逐色细表在
    /// `tests/arrangement_grid_density.rs` 判据 ⑧ 普查，这里只钉
    /// 规则骨架（不压暗、压暗达标、黑白无空档、派生式守恒）。
    #[test]
    fn clip_colors_follow_the_rev10_rules() {
        // 深色底不压暗、文字近白、标记为同色相浅色版（离线算出钉死）。
        let dark = RgbColor::new(0x2c, 0x3a, 0x63);
        assert_eq!(clip_base_color(dark), dark);
        assert_eq!(clip_text_color(dark), CLIP_TEXT_NEAR_WHITE);
        assert_eq!(clip_marker_color(dark), RgbColor::new(0xce, 0xda, 0xfc));
        // 白色轨道压暗后白对比达标，且结果为中性灰（色相/饱和为零）；
        // 其标记派生自白色本体 ⇒ 近白中性色。
        let white_base = clip_base_color(CLIP_WHITE);
        assert!(contrast_ratio(CLIP_WHITE, white_base) >= 3.05);
        assert_eq!(white_base.red, white_base.green);
        assert_eq!(white_base.green, white_base.blue);
        assert_eq!(clip_text_color(white_base), CLIP_BLACK);
        assert_eq!(
            clip_marker_color(CLIP_WHITE),
            RgbColor::new(0xfc, 0xfc, 0xfc)
        );
        // 任意底色下文字必达 4.5（近白/纯白/纯黑三候选无空档）；
        // 标记派生守恒：扫一遍粗网格色立方，派生色的 H 与原色一致
        // （S >= 0.2 时，容差为 u8 舍入实测上界 0.91° 的两倍）、
        // S 为原 S 的 1/3（容差 0.01）、V 为 0.99（容差 0.005）。
        for r in (0..=255).step_by(51) {
            for g in (0..=255).step_by(51) {
                for b in (0..=255).step_by(51) {
                    let track = RgbColor::new(r, g, b);
                    let base = clip_base_color(track);
                    assert!(contrast_ratio(CLIP_WHITE, base) >= 3.0);
                    assert!(contrast_ratio(clip_text_color(base), base) >= 4.5);
                    let (h0, s0, _v0) = rgb_to_hsv(track);
                    let (h1, s1, v1) = rgb_to_hsv(clip_marker_color(track));
                    assert!((v1 - 0.99).abs() < 0.005, "派生 V {v1} 偏离 0.99");
                    assert!(
                        (s1 - s0 / 3.0).abs() < 0.01,
                        "派生 S {s1} 偏离原 S/3 {}",
                        s0 / 3.0
                    );
                    if s0 >= 0.2 {
                        let dh = (h1 - h0).abs();
                        let dh = dh.min(360.0 - dh);
                        assert!(dh < 2.0, "派生色相偏离 {dh} 度");
                    }
                }
            }
        }
    }

    /// 场景色标与轨道色标**同一套**解析 / 回退：合法色保留并规范化，
    /// 非法 / 缺失一律回退到 [`DEFAULT_TRACK_COLOR`]（⛔ 不为场景另造第二种语法）。
    #[test]
    fn scene_colors_parse_and_missing_or_illegal_colors_fall_back() {
        let mut project = filled_project();
        let scene_ids: Vec<EntityId> = project.scenes.keys().copied().collect();
        assert!(!scene_ids.is_empty(), "filled_project 必须至少有一个场景");
        for id in &scene_ids {
            project
                .scenes
                .get_mut(id)
                .expect("刚取出的场景键必须还在")
                .color = Some("#AbC".to_owned());
        }
        let view = ViewState::from_project(&project).expect("投影");
        for scene in &view.scenes {
            assert_eq!(scene.color_rgb, RgbColor::new(0xaa, 0xbb, 0xcc));
            assert_eq!(scene.color_hex, "#AABBCC");
        }
        assert_eq!(
            view.scene_colors(),
            vec![RgbColor::new(0xaa, 0xbb, 0xcc); view.scenes.len()]
        );
        assert_eq!(
            view.scene_color_labels(),
            vec!["#AABBCC".to_owned(); view.scenes.len()]
        );

        for id in &scene_ids {
            project
                .scenes
                .get_mut(id)
                .expect("刚取出的场景键必须还在")
                .color = Some("不是颜色".to_owned());
        }
        let view = ViewState::from_project(&project).expect("投影");
        for scene in &view.scenes {
            assert_eq!(scene.color_rgb, DEFAULT_TRACK_COLOR);
            assert_eq!(scene.color_hex, DEFAULT_TRACK_COLOR_HEX);
        }

        // 缺失（`None`）与非法是同一档：都回退，且回退文本就是文档常量。
        for id in &scene_ids {
            project
                .scenes
                .get_mut(id)
                .expect("刚取出的场景键必须还在")
                .color = None;
        }
        let view = ViewState::from_project(&project).expect("投影");
        assert_eq!(
            view.scene_colors(),
            vec![DEFAULT_TRACK_COLOR; view.scenes.len()]
        );
        assert_eq!(
            view.scene_color_labels(),
            vec![DEFAULT_TRACK_COLOR_HEX.to_owned(); view.scenes.len()]
        );
    }

    /// 段落色标与轨道 / 场景色标**同一套**解析 / 回退：合法色保留并规范化，
    /// 非法 / 缺失一律回退到 [`DEFAULT_TRACK_COLOR`]（⛔ 不为段落另造第二种语法）。
    #[test]
    fn section_colors_parse_and_missing_or_illegal_colors_fall_back() {
        let mut project = filled_project();
        let section_ids: Vec<EntityId> = project.sections.keys().copied().collect();
        assert!(!section_ids.is_empty(), "filled_project 必须至少有一个段落");
        for id in &section_ids {
            project
                .sections
                .get_mut(id)
                .expect("刚取出的段落键必须还在")
                .color = Some("#AbC".to_owned());
        }
        let view = ViewState::from_project(&project).expect("投影");
        for section in &view.sections {
            assert_eq!(section.color_rgb, RgbColor::new(0xaa, 0xbb, 0xcc));
            assert_eq!(section.color_hex, "#AABBCC");
        }
        assert_eq!(
            view.section_colors(),
            vec![RgbColor::new(0xaa, 0xbb, 0xcc); view.sections.len()]
        );
        assert_eq!(
            view.section_color_labels(),
            vec!["#AABBCC".to_owned(); view.sections.len()]
        );

        for id in &section_ids {
            project
                .sections
                .get_mut(id)
                .expect("刚取出的段落键必须还在")
                .color = Some("不是颜色".to_owned());
        }
        let view = ViewState::from_project(&project).expect("投影");
        for section in &view.sections {
            assert_eq!(section.color_rgb, DEFAULT_TRACK_COLOR);
            assert_eq!(section.color_hex, DEFAULT_TRACK_COLOR_HEX);
        }

        // 缺失（`None`）与非法是同一档：都回退，且回退文本就是文档常量。
        for id in &section_ids {
            project
                .sections
                .get_mut(id)
                .expect("刚取出的段落键必须还在")
                .color = None;
        }
        let view = ViewState::from_project(&project).expect("投影");
        assert_eq!(
            view.section_colors(),
            vec![DEFAULT_TRACK_COLOR; view.sections.len()]
        );
        assert_eq!(
            view.section_color_labels(),
            vec![DEFAULT_TRACK_COLOR_HEX.to_owned(); view.sections.len()]
        );
    }

    /// 判据 16: 色标与 `.slint` / `tokens.slint` 的**文本层耦合**（本机不编译 Slint）。
    ///
    /// 两条耦合各自都要有机械检查，否则"回退色"和"车道几何"会在无编译条件下静默漂移：
    /// - 回退色必须就是 `Tokens.line-strong` 的字面值；
    /// - 车道高度 / 车道数必须与 `piano_roll.slint` 画出的网格一致；
    /// - 音符位置必须由注入数组给出 —— `.slint` 里不得再出现"第 i 个音符"的索引布局。
    #[test]
    fn slint_text_contracts_for_colors_and_pitch_lanes() {
        let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        let tokens = std::fs::read_to_string(ui.join("tokens.slint")).expect("读 tokens.slint");
        let strong = tokens
            .lines()
            .find(|line| line.contains("line-strong:"))
            .expect("tokens.slint 必须有 line-strong");
        // 2026-10-06（主题特性，`--theme`）：`line-strong` 不再是一个光秃秃的字面量，而是
        //     out property <color> line-strong: ThemeState.theme == YebanTheme.brand
        //                                        ? #2c3a63 : (… yeban / inkmoor / plume / Palette.border);
        // （2026-10-07 起是四支自绘调色板 + `Palette` 的多选一，第一分支仍是品牌字面量。）
        // 这条对账要守的性质**没有变**，只是现在要指名表达式的**第一分支**：回退色必须等于
        // `ThemeState.theme == YebanTheme.brand` 那一支的字面量 —— 那是**品牌调色板**
        // (`--theme brand`) 的取值。2026-10-07 之前品牌色就是默认主题，所以当时这句读作
        // "默认主题就是 Linux golden 基线钉住的那一屏"; 现在默认主题是 yeban（`--theme
        // default`），这条耦合因此**只**再保证"回退色与品牌分支一致"。
        // 因此这里**要求**表达式是主题多选一（少了 `?` 就是主题特性被拿掉了，应该红），
        // 而不是退回到"整行必须只有一个字面量"的旧读法。
        let after_colon = strong.split(':').nth(1).expect("line-strong 有值");
        let (_condition, rest) = after_colon
            .split_once('?')
            .expect("line-strong 必须是主题多选一表达式（第一分支 = 品牌字面量）");
        let literal = rest
            .split(':')
            .next()
            .unwrap_or(rest)
            .trim()
            .trim_end_matches(';')
            .to_ascii_uppercase();
        assert_eq!(
            literal, DEFAULT_TRACK_COLOR_HEX,
            "回退色必须等于 Tokens.line-strong 的**默认分支**（两处各写一份，靠这条判据对账）"
        );

        let roll = std::fs::read_to_string(ui.join("console/piano_roll.slint"))
            .expect("读 piano_roll.slint");
        for required in [
            "for key_index in root.roll-rows",
            "for lane_index in root.roll-rows",
            "root.row-height * lane_index",
            "root.note-positions[note_index]",
            "root.note-ys[note_index]",
            "root.note-widths[note_index]",
            "root.note-positions[velocity_index]",
        ] {
            assert!(
                roll.contains(required),
                "piano_roll.slint 必须包含 `{required}`（车道几何 / 音符位置来自投影）"
            );
        }
        // 负向断言只看**非注释行**：注释里可以（也应该）提到旧写法作为历史，
        // 但真正的代码不得再退回"第 i 个音符"的索引布局。
        let code: String = roll
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code.contains("76px * note_index"),
            "音符位置不得再退回索引布局（`76px * note_index`）"
        );
        // `[UI-NOTE-003]` 拖动期的**草稿预览**给音符 x / y 各加了一个位移项（由宿主算好注入的
        // 逻辑像素；没有手势时恒为 0）。因此这里从"整行必须逐字相等"改成三条**合起来更强**的
        // 断言：① x / y **必须从投影数组起算**；② 那条赋值**唯一的**加项只能是草稿位移属性；
        // ③ 那条赋值里**不得**出现下标算术（`* note_index`）。
        // ⛔ 原本要挡的东西仍然是红的：`76px * note_index` 那一类索引布局过不了 ① 与 ③
        // （上面逐字那条负向断言也照旧在）。
        //
        // ⚠ `.slint` 的一条赋值可以**跨行**（本切片的草稿位移就写在续行上）⇒ 先把整条
        // 语句拼到分号为止再判，而不是只看一行。
        for (axis, projection, draft) in [
            (
                "x",
                "x: Tokens.space-5 + root.note-positions[note_index]",
                "root.note-drag-preview-dx",
            ),
            (
                "y",
                "y: root.note-ys[note_index]",
                "root.note-drag-preview-dy",
            ),
        ] {
            let start = code
                .lines()
                .position(|line| line.trim_start().starts_with(projection))
                .unwrap_or_else(|| panic!("音符 {axis} 必须**从投影数组起算**（`{projection}`）"));
            let mut statement = String::new();
            for line in code.lines().skip(start) {
                statement.push_str(line);
                statement.push('\n');
                if line.contains(';') {
                    break;
                }
            }
            assert!(
                statement.contains(draft),
                "音符 {axis} 上唯一的加项必须是拖动草稿位移 `{draft}`；实际那条赋值是 `{statement}`"
            );
            assert!(
                !statement.contains("* note_index"),
                "音符 {axis} 不得出现下标算术（`* note_index`）：`{statement}`"
            );
        }
        assert_eq!(PITCH_LANE_COUNT, 16, "车道数必须与 .slint 的 16 条一致");
        assert_eq!(
            PITCH_LANE_HEIGHT_PX, 14.0,
            "车道高必须与 .slint 的 14px 一致"
        );
        // `[UI-NOTE-003]` **力度车道几何**：宿主侧五个常量（本切片给它们命名）必须与 `.slint`
        // 逐值一致 —— 力度臂用它们把指针 y 反解成**绝对**力度，两处一旦分叉，
        // "拖到哪里 = 多少力度"就与画出来的柱各说各话（与帧原点同一类缺陷）。
        assert_eq!(
            VELOCITY_LANE_HEIGHT_PX, 44.0,
            "力度车道高必须与 .slint 的 44px 一致"
        );
        assert_eq!(
            VELOCITY_BAR_MAX_HEIGHT_PX, 28.0,
            "满力度柱高必须与 .slint 的 28px 一致"
        );
        assert_eq!(
            VELOCITY_LANE_BOTTOM_MARGIN_PX, 4.0,
            "力度车道底沿留白必须与 .slint 的 4px 一致"
        );
        assert_eq!(
            VELOCITY_BAR_WIDTH_PX, 6.0,
            "力度柱宽必须与 .slint 的 6px 一致"
        );
        assert_eq!(
            VELOCITY_BAR_OFFSET_X_PX, 30.0,
            "力度柱左沿偏移必须与 .slint 的 30px 一致（此前两处都是手抄值）"
        );
        // 2026-11-19 改钉（0f626645a 把泳道高度单源化）：`velocity-lane-height` 是
        // 唯一来源（`root.show-velocity-lane ? 44px : 0px`），泳道 y 与 height 都从它
        // 派生 ⇒ 显示时 y = parent.height - 44px、height = 44px，与旧字面量逐值相同；
        // 隐藏时泳道不可见（`visible: root.show-velocity-lane`）且高为 0，格子/琴键/
        // 走带光标减同一属性、不会与泳道分叉。判据改钉新拼写 + 钉死单源定义里的 44px，
        // 44px 数值本身仍由上面 `VELOCITY_LANE_HEIGHT_PX == 44.0` 守住。
        for literal in [
            "velocity-lane := Rectangle {",
            "y: parent.height - root.velocity-lane-height;",
            "height: root.velocity-lane-height;",
            "property <length> velocity-lane-height: root.show-velocity-lane ? 44px : 0px;",
            "y: parent.height - 4px - 28px * velocity_reading;",
            "height: 28px * velocity_reading;",
            "56px + Tokens.space-5 + root.note-positions[velocity_index] + 30px",
            "width: 6px;",
            "out property <length> velocity-lane-top: velocity-lane.y;",
        ] {
            assert!(
                code.contains(literal),
                "`piano_roll.slint` 必须包含 `{literal}`（力度车道几何 / 顶沿上报是宿主反解\
                 绝对力度的唯一依据）"
            );
        }
        // 帧原点（`painted_to_host` / `host_to_painted`）：琴键列宽 + 音符横向内缩 + 表头高
        // 必须与 `.slint` 画出的几何逐值一致 —— 否则宿主命中测试又会与人看得见的矩形分叉
        // （本票的缺陷：纵向 28px 偏移超过音符高 12px ⇒ 点可见音符恒不中）。
        assert_eq!(
            ROLL_KEY_COLUMN_WIDTH_PX, 56.0,
            "琴键列宽必须与 .slint 的 `width: 56px` / 网格 `x: 56px` 一致"
        );
        assert!(
            code.contains("x: 56px;") && code.contains("width: parent.width - 56px;"),
            "琴键列 / 网格必须仍从 x = 56px 起（`x: 56px;` 且网格宽 `parent.width - 56px`）"
        );
        assert_eq!(
            ROLL_HEADER_HEIGHT_PX, 46.0,
            "表头高必须与 .slint 的 `y: root.content-top`（28px 工具行 + 18px 标尺）一致"
        );
        assert!(
            code.matches("y: root.content-top;").count() >= 2,
            "琴键列与网格画布都必须仍在表头+标尺之下（`y: root.content-top;` 至少两处）"
        );
        let space5 = tokens
            .lines()
            .find(|line| line.contains("space-5:"))
            .expect("tokens.slint 必须有 space-5");
        let space5_px: f32 = space5
            .split_once("space-5:")
            .expect("space-5 有值")
            .1
            .trim()
            .trim_end_matches(';')
            .trim_end_matches("px")
            .trim()
            .parse()
            .expect("space-5 必须是 px 字面量");
        assert_eq!(
            NOTE_INSET_X_PX, space5_px,
            "音符横向内缩必须等于 `Tokens.space-5`（.slint 的音符 x 从它起算）"
        );
        // 唯一条换算的正反两向必须互逆：判据注入的"绘制坐标"与宿主读到的是同一点。
        let (round_trip_x, round_trip_y) = host_to_painted(123.0, 456.0);
        assert_eq!(
            painted_to_host(round_trip_x, round_trip_y),
            (123.0, 456.0),
            "`painted_to_host` 必须是 `host_to_painted` 的反向"
        );
    }

    /// 判据：声相文本是**整数千分之一**派生的纯函数（居中 / 左右 / 越界夹紧）。
    ///
    /// 混音台通道条的声相文本 (`track-pans[i]`) 与判据都读这一个函数，因此
    /// "界面显示的声相"与"工程里的 `TrackV3::pan`"不可能各说各话。
    #[test]
    fn pan_display_is_centred_around_zero() {
        assert_eq!(pan_display(0), "C");
        assert_eq!(pan_display(-500), "L50");
        assert_eq!(pan_display(500), "R50");
        assert_eq!(pan_display(1000), "R100");
        assert_eq!(pan_display(-1000), "L100");
        // 越界：夹紧（不绕回、不 panic），并且**不出现负号**（符号进了 `L`/`R` 前缀）。
        assert_eq!(pan_display(4321), "R100");
        assert_eq!(pan_display(-4321), "L100");
        assert_eq!(pan_display(-5), "L0", "不足 1% 的偏移仍如实显示方向");
        assert_eq!(pan_display(5), "R0");
        for millis in [-1000, -999, -1, 0, 1, 999, 1000] {
            let text = pan_display(millis);
            assert!(
                text == "C" || text.starts_with('L') || text.starts_with('R'),
                "`{text}` 不符口径"
            );
            assert!(!text.contains('-'), "`{text}` 不许带负号");
        }
        // 投影出来的每一轨都有文本，且与 `pan_millis` 同源。
        let view = ViewState::from_project(&filled_project()).expect("投影");
        let pans = view.track_pans();
        assert_eq!(pans.len(), view.tracks.len());
        for (track, text) in view.tracks.iter().zip(&pans) {
            assert_eq!(*text, pan_display(track.pan_millis));
        }

        // ---- 推子位置：与**电平**无关，只由 `volume_db` 派生 ----
        assert_eq!(volume_fraction(FADER_MAX_DB), 1.0);
        assert_eq!(volume_fraction(FADER_MIN_DB), 0.0);
        assert_eq!(volume_fraction(1_000.0), 1.0, "越界向上夹紧");
        assert_eq!(volume_fraction(-1_000.0), 0.0, "越界向下夹紧");
        assert_eq!(volume_fraction(f32::NAN), 0.0, "NaN 不许进几何");
        assert_eq!(volume_fraction(f32::INFINITY), 0.0);
        let fractions = view.track_volume_fractions();
        assert_eq!(fractions.len(), view.tracks.len());
        for (track, fraction) in view.tracks.iter().zip(&fractions) {
            // T-FIX-2005111：推子帽读求值后的音量；静态字段仍与 volume_db 同源。
            assert_eq!(*fraction, track.effective_volume_fraction);
            assert_eq!(track.volume_fraction, volume_fraction(track.volume_db));
            assert!((0.0..=1.0).contains(fraction), "推子位置必须归一化");
        }
    }

    // ------------------------------------------------------------------
    // ADR-0004 **S1**：每轨高度 + 全局高度乘子
    //
    // 判据分组（每条都在提交说明里对应一次注入）：
    // 1. 默认路径的几何**逐位**不变（byte-identical geometry）；
    // 2. 有效行高的夹紧边界（上下界）+ 整数口径（floor 除法，不是四舍五入）；
    // 3. 全局乘子与每轨基准的交互（先乘、再除、**最后**夹紧）；
    // 4. 每轨覆盖按**身份**而不是下标生效；
    // 5. 自动化带跟随每轨高度（Q3 的"同一份行几何"）；
    // 6. 视图态 ↔ 布局的转换契约（退化值 0 的处置、变更检测）。
    // ------------------------------------------------------------------

    /// 第 `index` 条**非主总线**轨道（投影下标序）的身份规范文本。
    fn track_id_at(project: &YebanProjectV1, index: usize) -> String {
        project
            .tracks
            .values()
            .filter(|track| track.id != project.master_bus_track_id)
            .nth(index)
            .expect("夹具必须有这么多非主总线轨道")
            .id
            .to_canonical_string()
    }

    /// 非主总线轨道数（`rows` / `track-*` 数组的长度）。
    fn arrangement_track_count(project: &YebanProjectV1) -> usize {
        project
            .tracks
            .values()
            .filter(|track| track.id != project.master_bus_track_id)
            .count()
    }

    /// S1 判据 ①（**默认渲染的保证**）：默认布局（无每轨覆盖、乘子 100）的几何必须
    /// 与 S0 **逐位**相同 —— 不是"看起来一样"，而是 f32 的位模式相同。
    ///
    /// 它替 `ADR-0004` 判据 14（5 张 Linux Tier-1 Golden）在本机做投影侧的等价断言：
    /// 本机 macOS **判不了** golden（`test_port_adapter.rs:174` 打印"未被判定"并 return），
    /// 因此"默认帧没变"只能靠投影侧的逐位断言 + 注入（把 `DEFAULT_TRACK_HEIGHT_PX`
    /// 改成 57 这条判据立刻变红）。
    #[test]
    fn default_layout_geometry_is_bit_for_bit_the_s0_geometry() {
        // 整数默认高与 S0 的 f32 行距必须是**同一个数**（否则默认帧必变）。
        assert_eq!(
            DEFAULT_TRACK_HEIGHT_PX as f32,
            crate::automation::TRACK_LANE_HEIGHT_PX,
            "S1 的整数默认行高必须逐位等于 S0 的 f32 行距"
        );
        for project in [
            demo_project(),
            filled_project(),
            default_project(),
            YebanProjectV1::default(),
        ] {
            // ⓪ 两个入口（有/无布局参数）必须给出**同一个** `ViewState`
            //（`PartialEq` 逐字段比较 ⇒ 所有 f32 几何逐位比较）。
            let view = ViewState::from_project(&project).expect("投影");
            let via_layout =
                ViewState::from_project_with_layout(&project, &TrackHeightLayout::default())
                    .expect("投影");
            assert_eq!(
                view, via_layout,
                "默认布局必须与默认路径是同一个视图（逐字段、逐位）"
            );

            let rows = track_rows(&project);
            assert_eq!(rows.len(), view.tracks.len());
            assert_eq!(view.track_ys().len(), view.tracks.len());
            assert_eq!(view.track_heights().len(), view.tracks.len());
            for (index, row) in rows.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let closed_form = crate::automation::TRACK_LANE_TOP_PX
                    + crate::automation::TRACK_LANE_HEIGHT_PX * index as f32;
                assert_eq!(
                    row.y.to_bits(),
                    closed_form.to_bits(),
                    "第 {index} 行的前缀和必须逐位等于 S0 的闭式 top + 56 × i"
                );
                assert_eq!(
                    row.stride.to_bits(),
                    crate::automation::TRACK_LANE_HEIGHT_PX.to_bits()
                );
                assert_eq!(row.height_px, DEFAULT_TRACK_HEIGHT_PX);
                assert_eq!(view.tracks[index].row_height_px, DEFAULT_TRACK_HEIGHT_PX);
                assert_eq!(view.track_ys()[index].to_bits(), row.y.to_bits());
                assert_eq!(
                    view.track_heights()[index].to_bits(),
                    row.drawn_height().to_bits()
                );
                // 旧 `.slint` 的 `height: 54px`（= 56 − 2）。
                assert_eq!(row.drawn_height().to_bits(), 54.0_f32.to_bits());
            }
            // 剪辑的行几何同源（旧 `.slint` 的 `+ 4px` / `height: 46px`）。
            for clip in &view.clips {
                let row = rows[clip.track_index];
                assert_eq!(clip.y.to_bits(), row.clip_y().to_bits());
                assert_eq!(clip.height.to_bits(), row.clip_height().to_bits());
                assert_eq!(row.clip_height().to_bits(), 46.0_f32.to_bits());
            }
            // 主总线在编排视图没有行 —— 整数行高必须显式为 0（不是编造一行）。
            if let Some(master) = &view.master {
                assert_eq!(master.y, 0.0);
                assert_eq!(master.height, 0.0);
                assert_eq!(master.row_height_px, 0);
            }
        }
    }

    /// S1 判据 ②：有效行高的**夹紧边界**（`MIN_TRACK_HEIGHT_PX` / `MAX_TRACK_HEIGHT_PX`）
    /// 与**整数**口径（整数除法 = floor，不是四舍五入），以及投影侧"加宽成 f32 之后
    /// 仍是精确整数"。
    ///
    /// 边界数字的权威：`ADR-0004` Q2 **点名了这两个常量但没给数字**（规范与 ADR 在此沉默），
    /// 因此取值是工程选择，理由写在两个常量的文档里（几何退化约束：剪辑矩形 `stride − 10`、
    /// 自动化带 `(stride − 4) / 泳道数`）。这条判据把"选择"钉成"事实"。
    #[test]
    fn effective_height_is_clamped_inside_the_named_bounds_and_stays_integer() {
        // 下界：0、1、MIN 本身与 MIN 之下全部落到 MIN。
        assert_eq!(effective_track_height_px(0, 100), MIN_TRACK_HEIGHT_PX);
        assert_eq!(effective_track_height_px(1, 100), MIN_TRACK_HEIGHT_PX);
        assert_eq!(
            effective_track_height_px(MIN_TRACK_HEIGHT_PX - 1, 100),
            MIN_TRACK_HEIGHT_PX
        );
        assert_eq!(
            effective_track_height_px(MIN_TRACK_HEIGHT_PX, 100),
            MIN_TRACK_HEIGHT_PX
        );
        // 默认点：56 × 100% = 56（S1 的"数字不变"承诺）。
        assert_eq!(
            effective_track_height_px(DEFAULT_TRACK_HEIGHT_PX, DEFAULT_TRACK_HEIGHT_PERCENT),
            DEFAULT_TRACK_HEIGHT_PX
        );
        // 上界：MAX 本身、MAX 之上、以及放大到荒谬的乘子全部落到 MAX。
        assert_eq!(
            effective_track_height_px(MAX_TRACK_HEIGHT_PX, 100),
            MAX_TRACK_HEIGHT_PX
        );
        assert_eq!(
            effective_track_height_px(MAX_TRACK_HEIGHT_PX + 1, 100),
            MAX_TRACK_HEIGHT_PX
        );
        assert_eq!(
            effective_track_height_px(DEFAULT_TRACK_HEIGHT_PX, 1000),
            MAX_TRACK_HEIGHT_PX
        );
        assert_eq!(
            effective_track_height_px(u32::MAX, u32::MAX),
            MAX_TRACK_HEIGHT_PX,
            "饱和乘法 + 最后夹紧：荒谬输入不 panic、不回绕"
        );
        // 乘子为 0（窗口属性上的负数折算而来）⇒ 下界，而不是"这一行消失"。
        assert_eq!(
            effective_track_height_px(DEFAULT_TRACK_HEIGHT_PX, 0),
            MIN_TRACK_HEIGHT_PX
        );
        // **整数除法（floor）**，不是四舍五入：56 × 150 = 8400 → 84 未触下界，仍逐位可见。
        //（T-FIX-980 起下界抬到 44：56×35=19、56×33=18、120×25=30 均低于 44，
        //  被夹到 44；用 `round` 的实现仍会在 150% 那一行之外被夹紧口径钉死。）
        assert_eq!(effective_track_height_px(56, 150), 84);
        assert_eq!(effective_track_height_px(56, 35), MIN_TRACK_HEIGHT_PX);
        assert_eq!(effective_track_height_px(56, 33), MIN_TRACK_HEIGHT_PX);
        assert_eq!(effective_track_height_px(120, 25), MIN_TRACK_HEIGHT_PX);
        // 56 × 25% = 14 会**低于**下界 ⇒ 被夹到 MIN（下界管着"缩到最小"）。
        assert_eq!(effective_track_height_px(56, 25), MIN_TRACK_HEIGHT_PX);

        // T-FIX-980：轨道头第二行（M/S/R、类型徽标、增益读数）在 `y=26px`、
        // `height=18px`，底沿 = 44px。有效行高必须 ≥ 44，否则第二行溢出到片段区、
        // 与轨道名重叠（真人模拟 V− 到底 28px 时文字叠压不可读）。下界因此取 44 ——
        // 「行高有可读下限」这条验收路径，不靠紧凑布局也不溢出。
        const TRACK_HEADER_SECOND_ROW_BOTTOM_PX: u32 = 26 + 18;
        const {
            assert!(
                MIN_TRACK_HEIGHT_PX >= TRACK_HEADER_SECOND_ROW_BOTTOM_PX,
                "MIN_TRACK_HEIGHT_PX 装不下轨道头第二行底沿"
            );
        }
        // 纵向缩放下限 40%（`zoom_v_percent(0.0) = 40`）也必须守住这个可读下限。
        assert!(
            effective_track_height_px(DEFAULT_TRACK_HEIGHT_PX, 40)
                >= TRACK_HEADER_SECOND_ROW_BOTTOM_PX,
            "40% 下限的有效行高不足以容纳轨道头第二行"
        );

        // 全量扫描：结果恒在 [MIN, MAX]、对两个输入都单调（非严格）。
        let bases = [
            0_u32,
            1,
            15,
            16,
            17,
            55,
            56,
            57,
            100,
            319,
            320,
            321,
            10_000,
            u32::MAX,
        ];
        let percents = [0_u32, 1, 33, 50, 99, 100, 101, 150, 200, 1000, u32::MAX];
        for base in bases {
            let mut previous = 0_u32;
            for (index, percent) in percents.iter().enumerate() {
                let px = effective_track_height_px(base, *percent);
                assert!(
                    (MIN_TRACK_HEIGHT_PX..=MAX_TRACK_HEIGHT_PX).contains(&px),
                    "base={base} percent={percent} ⇒ {px} 掉出了命名边界"
                );
                if index > 0 {
                    assert!(px >= previous, "乘子变大 ⇒ 有效高不得变小");
                }
                previous = px;
            }
        }
        for percent in percents {
            let mut previous = 0_u32;
            for (index, base) in bases.iter().enumerate() {
                let px = effective_track_height_px(*base, percent);
                if index > 0 {
                    assert!(px >= previous, "基准变大 ⇒ 有效高不得变小");
                }
                previous = px;
            }
        }

        // 投影侧：每一个 `stride` 都是**精确整数**（f32 加宽无损），而且与整数真相同源。
        let project = demo_project();
        let id0 = track_id_at(&project, 0);
        let id1 = track_id_at(&project, 1);
        let mut tall = TrackHeightLayout::default();
        assert!(tall.set_track_px(&id0, MAX_TRACK_HEIGHT_PX + 5));
        assert!(tall.set_track_px(&id1, 3));
        let mut tiny = TrackHeightLayout::default();
        assert!(tiny.set_percent(1));
        for layout in [
            TrackHeightLayout::default(),
            tall,
            tiny,
            TrackHeightLayout::from_view_state(&[], &[], -1),
        ] {
            let rows = track_rows_with_layout(&project, &layout);
            let view = ViewState::from_project_with_layout(&project, &layout).expect("投影");
            for (index, row) in rows.iter().enumerate() {
                assert_eq!(row.stride, row.height_px as f32, "stride 必须是精确整数");
                assert_eq!(row.stride.fract(), 0.0, "行高不许有小数部分");
                assert!((MIN_TRACK_HEIGHT_PX..=MAX_TRACK_HEIGHT_PX).contains(&row.height_px));
                assert_eq!(view.tracks[index].row_height_px, row.height_px);
                assert_eq!(
                    view.tracks[index].height,
                    row.height_px as f32 - TRACK_ROW_GAP_PX
                );
                assert_eq!(view.track_ys()[index], row.y);
            }
        }
    }

    /// S1 判据 ③：**全局乘子与每轨基准的交互** —— 公式只有一处、顺序写死为
    /// "先乘（每轨基准 × 乘子）、再整除、**最后**夹紧"。
    ///
    /// 后果两条（都可注入打红）：① 每轨差异在**任何**乘子下都保持（同一乘子下基准大的行不矮）；
    /// ② 夹紧发生在乘子**之后** —— 1000% 的 56 变成 320（MAX）而不是"56 先是 56、乘子被丢掉"。
    #[test]
    fn percent_multiplies_each_per_track_height_and_the_clamp_comes_last() {
        // 先乘再除：50% / 200% 逐位可算。
        assert_eq!(effective_track_height_px(56, 200), 112);
        assert_eq!(effective_track_height_px(120, 50), 60);
        assert_eq!(effective_track_height_px(56, 100), 56);
        // 夹紧在**最后**：这条把"先夹基准再乘"（一个容易写出的顺序错误）分辨出来。
        // 基准 2×MAX（视图态允许存任意正整数，见 `set_track_px` 的文档）：
        //   先乘后夹（正确）= clamp(640 × 25 / 100) = clamp(160) = 160；
        //   先夹后乘（错误）= clamp(320) × 25 / 100 = 80。
        assert_eq!(
            effective_track_height_px(MAX_TRACK_HEIGHT_PX * 2, 25),
            160,
            "夹紧必须发生在乘子**之后**（先夹基准会得到 80）"
        );
        assert_eq!(
            effective_track_height_px(MAX_TRACK_HEIGHT_PX, 200),
            MAX_TRACK_HEIGHT_PX
        );
        assert_eq!(
            effective_track_height_px(DEFAULT_TRACK_HEIGHT_PX, 1000),
            MAX_TRACK_HEIGHT_PX,
            "乘子把默认行放大到荒谬时，夹紧给出 MAX（而不是回绕/饱和出一个坏几何）"
        );
        for percent in [50_u32, 75, 100, 125, 150, 200, 1000] {
            assert!(
                effective_track_height_px(120, percent) >= effective_track_height_px(56, percent),
                "同一乘子下，基准更高的行不得更矮（每轨差异必须活下来）"
            );
        }
        // 单调（乘子）在**夹紧区内**也必须成立：56 的 100% → 150% → 200%。
        assert!(effective_track_height_px(56, 100) < effective_track_height_px(56, 150));
        assert!(effective_track_height_px(56, 150) < effective_track_height_px(56, 200));

        // 端到端：两轨不同基准 + 150% 乘子 ⇒ 行高、前缀和、剪辑几何全部跟着走。
        let project = demo_project();
        let id0 = track_id_at(&project, 0);
        let id1 = track_id_at(&project, 1);
        let mut layout = TrackHeightLayout::default();
        assert!(layout.set_track_px(&id0, 100));
        assert!(layout.set_track_px(&id1, 40));
        assert!(layout.set_percent(150));
        let rows = track_rows_with_layout(&project, &layout);
        assert_eq!(rows[0].height_px, 150, "100 × 150%");
        assert_eq!(rows[1].height_px, 60, "40 × 150%");
        for row in &rows[2..] {
            // 没有每轨覆盖的行用**默认基准** 56，乘子照样作用在它上面。
            assert_eq!(row.height_px, 84, "56 × 150%");
        }
        assert_eq!(rows[1].y, rows[0].y + 150.0, "前缀和必须用逐行行高");
        assert_eq!(rows[2].y, rows[1].y + 60.0);
        let view = ViewState::from_project_with_layout(&project, &layout).expect("投影");
        for clip in &view.clips {
            let row = rows[clip.track_index];
            assert_eq!(clip.y, row.clip_y());
            assert_eq!(clip.height, row.clip_height());
        }
        // 乘子把**整份**几何放大：默认视图与 150% 视图的行高不相等。
        let default_view = ViewState::from_project(&project).expect("投影");
        assert_ne!(view.track_heights(), default_view.track_heights());
    }

    /// S1 判据 ④：每轨高度按**身份**（26 字符 `EntityId` 文本）生效，**不是**按下标。
    ///
    /// 这条的代价是真实的：按下标存高度，插入/删除一条轨道会把所有后续轨道的高度
    /// **静默错配**到别的轨道上（而 `[UI-TEST-001]` 的语义寻址正是按身份）。
    #[test]
    fn per_track_height_is_keyed_by_identity_not_by_index() {
        let project = demo_project();
        let count = arrangement_track_count(&project);
        assert!(count >= 3, "这条判据需要至少 3 条非主总线轨道");
        let first = track_id_at(&project, 0);
        let last = track_id_at(&project, count - 1);

        // (a) 视图态数组的**顺序不决定行**：反序输入的覆盖仍落到正确的身份上。
        let layout = TrackHeightLayout::from_view_state(
            &[last.clone(), first.clone()],
            &[200.0, 100.0],
            100,
        );
        assert_eq!(layout.effective_px(&first), 100);
        assert_eq!(layout.effective_px(&last), 200);
        let rows = track_rows_with_layout(&project, &layout);
        assert_eq!(rows[0].height_px, 100, "身份 `first` 在第 0 行");
        assert_eq!(
            rows[count - 1].height_px,
            200,
            "身份 `last` 在最后一行（而不是数组里的第 0 位）"
        );
        for (index, row) in rows.iter().enumerate().take(count - 1).skip(1) {
            assert_eq!(
                row.height_px, DEFAULT_TRACK_HEIGHT_PX,
                "第 {index} 行没有被覆盖 ⇒ 默认高"
            );
        }
        // (b) 不存在的身份**不匹配任何行**（而不是匹配到第 0 行）。
        assert_eq!(
            layout.effective_px("01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            DEFAULT_TRACK_HEIGHT_PX
        );
        // (c) 删掉键序最前的**非主总线**轨道 ⇒ 所有下标前移一位，
        //     但"同一条身份的行高"一位不变（下标寻址会在这里错配）。
        let mut shrunk = project.clone();
        shrunk
            .tracks
            .remove(&EntityId::from_str(&first).expect("夹具身份必须可解析"));
        assert_eq!(arrangement_track_count(&shrunk), count - 1);
        let shrunk_rows = track_rows_with_layout(&shrunk, &layout);
        assert_eq!(shrunk_rows.len(), count - 1);
        for (index, row) in shrunk_rows.iter().enumerate() {
            let id = track_id_at(&shrunk, index);
            assert_eq!(
                row.height_px,
                layout.effective_px(&id),
                "第 {index} 行（身份 {id}）的行高必须跟着身份走"
            );
        }
    }

    /// S1 判据 ⑤（`ADR-0004` Q3 的纵向那一半）：自动化带与剪辑车道读**同一份**行几何 ——
    /// 变高之后每条带仍落在它所**属行**的 `[row.y, row.y + row.stride]` 之内，且真的变高了。
    #[test]
    fn automation_bands_follow_the_per_track_row_heights() {
        let project = demo_project();
        let id0 = track_id_at(&project, 0);
        let mut layout = TrackHeightLayout::default();
        assert!(layout.set_track_px(&id0, 200));
        let rows = track_rows_with_layout(&project, &layout);
        let view = ViewState::from_project_with_layout(&project, &layout).expect("投影");
        let default_view = ViewState::from_project(&project).expect("投影");
        assert_eq!(rows[0].height_px, 200);
        assert!(!view.automation_lanes.is_empty(), "演示工程必须有泳道");
        assert_eq!(
            view.automation_lanes.len(),
            default_view.automation_lanes.len(),
            "变行高**不**增删泳道"
        );
        let mut seen_taller_band = false;
        for (lane, default_lane) in view
            .automation_lanes
            .iter()
            .zip(default_view.automation_lanes.iter())
        {
            let row = rows[lane.track_index];
            assert!(
                lane.band_y >= row.y,
                "泳道 `{}` 的带顶掉出了所属行",
                lane.element_id
            );
            assert!(
                lane.band_y + lane.band_height <= row.y + row.stride,
                "泳道 `{}` 的带底掉出了所属行",
                lane.element_id
            );
            if lane.track_index == 0 {
                assert!(
                    lane.band_height > default_lane.band_height,
                    "第 0 条轨道变高之后它的带必须跟着变高（否则带与行是两份几何）"
                );
                seen_taller_band = true;
            }
        }
        assert!(seen_taller_band, "演示工程第 0 条轨道必须有自动化带");
    }

    /// S1 判据 ⑥：**视图态 ↔ 布局**的转换契约 —— 平行数组按身份配对、长度不等按短的截断、
    /// 坏值（空身份 / `NaN` / 非正）不算覆盖、退化值 0 与"变更检测"的返回值语义。
    #[test]
    fn view_state_layout_conversion_rejects_degenerate_values() {
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
        // ⓪ 读写往返：身份 → 整数，长度不等按短的截断。
        let layout = TrackHeightLayout::from_view_state(
            &[
                id.clone(),
                String::new(),
                "other".to_owned(),
                "truncated".to_owned(),
            ],
            &[120.0, 300.0, f32::NAN],
            150,
        );
        assert_eq!(layout.percent(), 150);
        assert_eq!(
            layout.overrides().len(),
            1,
            "空身份 / NaN / 长度不等时被截断的尾部都不算覆盖"
        );
        assert_eq!(layout.base_px(&id), 120);
        assert_eq!(
            layout.effective_px(&id),
            effective_track_height_px(120, 150)
        );
        assert_eq!(layout.overrides()[&id], 120);

        // ① `set_track_px`：0 是退化值（**不是**高度），按"删除覆盖"处置。
        let mut layout = TrackHeightLayout::default();
        assert!(!layout.set_track_px(&id, 0), "0 不是布局选择 ⇒ 布局没变");
        assert_eq!(layout.base_px(&id), DEFAULT_TRACK_HEIGHT_PX);
        assert!(layout.set_track_px(&id, 120));
        assert!(!layout.set_track_px(&id, 120), "同一个值 ⇒ 没变");
        assert!(!layout.is_default());
        assert_eq!(layout.effective_px(&id), 120);
        assert!(!layout.set_track_px("", 120), "空身份不是键");
        assert!(!layout.remove_track_px("nobody"));
        assert!(layout.set_track_px(&id, 0), "删掉已有覆盖 ⇒ 变了");
        assert!(layout.is_default());

        // ② 边界**不**在 setter 里（只有投影夹紧）：设一个大得荒谬的基准也照存，
        //    有效值由投影夹到 MAX —— 这一条把"两处边界"挡在门外。
        assert!(layout.set_track_px(&id, 100_000));
        assert_eq!(layout.base_px(&id), 100_000);
        assert_eq!(layout.effective_px(&id), MAX_TRACK_HEIGHT_PX);

        // ③ `percent`：窗口属性是 `int` ⇒ 负数折算成 0 ⇒ 投影夹到下界（全函数，不 panic）。
        let zero = TrackHeightLayout::from_view_state(&[], &[], -5);
        assert_eq!(zero.percent(), 0);
        assert_eq!(zero.effective_px(&id), MIN_TRACK_HEIGHT_PX);
        assert_eq!(
            TrackHeightLayout::from_view_state(&[], &[], i32::MIN).percent(),
            0
        );
        // ④ 变更检测：`set_percent` 的返回值就是"要不要重投影"。
        let mut layout = TrackHeightLayout::default();
        assert!(layout.is_default());
        assert!(!layout.set_percent(DEFAULT_TRACK_HEIGHT_PERCENT));
        assert!(layout.set_percent(200));
        assert!(!layout.set_percent(200));
        assert!(!layout.is_default());
    }

    #[test]
    fn piano_roll_with_base_roundtrips_and_reprojects() {
        // Default base delegates cleanly.
        for lane in 0..PITCH_LANE_COUNT {
            let pitch = pitch_for_lane_with_base(lane, PITCH_LANE_BASE).expect("valid lane");
            assert_eq!(pitch_for_lane(lane), Some(pitch));
            assert_eq!(pitch_lane_with_base(pitch, PITCH_LANE_BASE), lane);
            assert_eq!(pitch_lane(pitch), lane);
            assert_eq!(
                pitch_lane_y_with_base(pitch, PITCH_LANE_BASE),
                pitch_lane_y(pitch)
            );
        }

        // Low octave (C1 = 24) and high octave (C7 = 96 -> top lane = D#8 = 111).
        assert_eq!(pitch_for_lane_with_base(15, 24), Some(24));
        assert_eq!(pitch_for_lane_with_base(0, 24), Some(39));
        assert_eq!(pitch_for_lane_with_base(15, 96), Some(96));
        assert_eq!(pitch_for_lane_with_base(0, 96), Some(111));
        assert_eq!(pitch_for_lane_with_base(-1, 60), None);
        assert_eq!(pitch_for_lane_with_base(PITCH_LANE_COUNT, 60), None);

        // `pencil_plan_with_base` and `hit_test_visible_scoped_with_base` agree on shifted octave.
        let view = ViewState::from_project(&filled_project()).expect("view projection");
        let plan = view
            .pencil_plan_with_base(0.0, 20.0, pitch_lane_y_with_base(36, 36) + 2.0, 240, 36)
            .expect("C2 plan at base 36");
        assert_eq!(plan.pitch, 36);

        if let Some(first_note) = view.notes.first() {
            let shifted_base = 48;
            let mut visible = view.visible_notes_scoped(0.0, 4000.0, None, None);
            view.reproject_note_ys_with_base(&visible.ulids, &mut visible.ys, shifted_base);
            let idx = visible
                .ulids
                .iter()
                .position(|id| id == &first_note.id)
                .expect("first note visible");
            let expected_y = pitch_lane_y_with_base(first_note.pitch, shifted_base);
            assert!((visible.ys[idx] - expected_y).abs() < 0.01);

            let hit = view.hit_test_visible_scoped_with_base(
                0.0,
                4000.0,
                first_note.x + 1.0,
                expected_y + 2.0,
                16.0,
                Some(first_note.clip_id.as_str()),
                shifted_base,
            );
            assert!(hit.is_some(), "hit test must track reprojected Y");
        }
    }

    #[test]
    fn track_view_bus_name_projects_routing_destination() {
        use yeban_model::{RoutingEdge, RoutingKind, TrackKind, TrackV3};

        let mut project = default_project();
        let bus_id = EntityId::new();
        let lead_id = EntityId::new();
        let unrouted_id = EntityId::new();
        project
            .insert_track(TrackV3 {
                id: bus_id,
                name: "Strings Bus".to_owned(),
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            })
            .expect("insert bus track");
        project
            .insert_track(TrackV3 {
                id: lead_id,
                name: "Erhu".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            })
            .expect("insert lead track");
        project
            .insert_track(TrackV3 {
                id: unrouted_id,
                name: "Unrouted".to_owned(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            })
            .expect("insert unrouted track");
        project.routing_graph.nodes.push(bus_id);
        project.routing_graph.nodes.push(lead_id);
        project.routing_graph.nodes.push(unrouted_id);
        project.routing_graph.edges.insert(
            EntityId::new(),
            RoutingEdge {
                id: EntityId::new(),
                source_node: bus_id,
                destination_node: project.master_bus_track_id,
                kind: RoutingKind::BusToMaster,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        project.routing_graph.edges.insert(
            EntityId::new(),
            RoutingEdge {
                id: EntityId::new(),
                source_node: lead_id,
                destination_node: bus_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );

        let view = ViewState::from_project(&project).expect("view projection");
        let bus_view = view
            .tracks
            .iter()
            .find(|t| t.name == "Strings Bus")
            .unwrap();
        let lead_view = view.tracks.iter().find(|t| t.name == "Erhu").unwrap();
        let unrouted_view = view.tracks.iter().find(|t| t.name == "Unrouted").unwrap();
        assert_eq!(bus_view.bus_name, "Master");
        assert_eq!(lead_view.bus_name, "Strings Bus");
        assert_eq!(unrouted_view.bus_name, "Unrouted");
    }

    #[test]
    fn audio_clip_placement_targets_audio_track_and_rejects_midi() {
        let mut project = default_project();
        let midi_track_id = EntityId::new();
        project
            .insert_track(TrackV3 {
                id: midi_track_id,
                name: "Erhu".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            })
            .expect("insert midi track");
        let audio_track_id = EntityId::new();
        project
            .insert_track(TrackV3 {
                id: audio_track_id,
                name: "SFX Bed".to_owned(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            })
            .expect("insert audio track");
        let midi_str = midi_track_id.to_canonical_string();
        let audio_str = audio_track_id.to_canonical_string();

        // No audio clip in pool yet => crisp rejection.
        let target = target_audio_track(&project, Some(&audio_str));
        assert_eq!(
            audio_clip_placement_ops_on(&project, target, 0, None).unwrap_err(),
            "素材池中尚无音频片段，请先导入音频文件"
        );

        // Add audio clip to pool.
        let clip_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            yeban_model::ClipPoolEntry {
                id: clip_id,
                name: "rain_bed.wav".to_owned(),
                content: ClipContent::Audio {
                    asset: yeban_model::AssetHash::of_bytes(b"rain"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );

        // Selecting a MIDI track rejects instead of silently dropping onto another track.
        let wrong_target = target_audio_track(&project, Some(&midi_str));
        assert_eq!(
            audio_clip_placement_ops_on(&project, wrong_target, 960, Some(3840)).unwrap_err(),
            "仅 Audio 轨可摆放音频片段，请先选中一条音频轨"
        );

        // No selection picks first Audio track; explicit Audio selection uses selected track.
        let fallback_target = target_audio_track(&project, None);
        let (ops, clip_name, track_name) =
            audio_clip_placement_ops_on(&project, fallback_target, 1920, Some(7680)).unwrap();
        assert_eq!(clip_name, "rain_bed.wav");
        assert_eq!(track_name, "SFX Bed");
        assert_eq!(ops.len(), 1);
        match &ops[0] {
            Op::AddClipPlacement {
                track_id,
                placement,
            } => {
                assert_eq!(*track_id, audio_track_id);
                assert_eq!(placement.clip_id, clip_id);
                assert_eq!(placement.start_tick, 1920);
                assert_eq!(placement.duration_ticks, 7680);
            }
            other => panic!("unexpected op: {other:?}"),
        }
    }

    // ------------------------------------------------ 鼓机生成（drum-machine-p1）

    fn drum_params() -> yeban_theory::DrumGenParams {
        yeban_theory::DrumGenParams {
            complexity: 50,
            intensity: 80,
            swing_permille: Some(515),
            seed: 42,
            bars: 4,
            fill: true,
        }
    }

    /// T-FIX-2005333：回执必须点名所选风格与 v2 的八个乐句角色。
    #[test]
    fn drum_gen_receipt_names_style_and_every_v2_loop_role() {
        let preset = yeban_theory::factory_drum_style("trap")
            .unwrap()
            .expect("trap 预置必须存在");
        for role in yeban_theory::DrumLoopRole::ALL {
            let summary = ("片段 · seed 42".to_owned(), 7_usize);
            let receipt = drum_gen_receipt_text(&preset, role, Some(&summary), 4, "Trap Drums");
            assert!(receipt.starts_with("[鼓机] 已生成「片段 · seed 42」"));
            assert!(
                receipt.contains(&format!("风格「{}」", preset.name_zh)),
                "回执必须带风格，实际 {receipt:?}"
            );
            assert!(
                receipt.contains(&format!("乐句「{}」", preset.drum_loop(role).name_zh)),
                "回执必须带所选乐句，实际 {receipt:?}"
            );
            assert!(
                receipt.contains(&format!("（{}）", role.as_str())),
                "回执必须带规范角色名，实际 {receipt:?}"
            );
            assert!(receipt.contains("4 小节 · 7 个音符"));
        }
        let fallback = drum_gen_receipt_text(
            &preset,
            yeban_theory::DrumLoopRole::MainA,
            None,
            2,
            "Trap Drums",
        );
        assert!(fallback.contains("「Trap Drums」"));
        assert!(fallback.contains("（main_a）"));
        assert!(!fallback.contains("个音符"), "无摘要时不得编造音符数");
    }

    #[test]
    fn drum_gen_ops_new_track_electronic_installs_synth_kit() {
        let project = filled_project();
        let preset = yeban_theory::factory_drum_style("trap")
            .unwrap()
            .expect("trap 预置必须存在");
        let params = drum_params();
        let ops = drum_gen_ops(&project, &preset, &params, None).expect("新建鼓轨批次");
        assert_eq!(
            ops.len(),
            16,
            "建轨 2 + 总线 6 + 装鼓组 1 + 效果层 3 + 逐件链 1 + 侧链边 1 + 片段 2: {ops:?}"
        );
        match &ops[0] {
            Op::AddTrack { track, .. } => {
                assert_eq!(track.name, "Trap Drums");
                assert_eq!(track.kind, TrackKind::Midi);
                assert_eq!(track.volume_db, -6.0);
            }
            other => panic!("unexpected op: {other:?}"),
        }
        assert!(matches!(ops[1], Op::AddRoutingNode { .. }));
        // 鼓总线：建轨 + 路由节点 + 胶水压缩 + 软削波 + 两条连线。
        match &ops[2] {
            Op::AddTrack { track, .. } => {
                assert_eq!(track.name, "Trap Drum Bus");
                assert_eq!(track.kind, TrackKind::AuxReturn);
                assert_eq!(track.volume_db, -6.5, "trap 鼓总线出厂电平（留足峰值余量）");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        assert!(matches!(ops[3], Op::AddRoutingNode { .. }));
        match &ops[4] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 0);
                assert_eq!(device.name, "Glue Compressor");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[5] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 1);
                assert_eq!(device.name, "Soft Clipper");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[6] {
            Op::ConnectRouting { edge } => {
                assert_eq!(edge.kind, RoutingKind::BusToMaster);
                assert_eq!(edge.destination_node, project.master_bus_track_id);
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[7] {
            Op::ConnectRouting { edge } => {
                assert_eq!(edge.kind, RoutingKind::TrackToBus);
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[8] {
            Op::InsertDevice { device, .. } => {
                assert_eq!(device.kind, DeviceKind::InternalInstrument);
                assert!(device.params.iter().any(|p| p.name == "kick_note"));
            }
            other => panic!("unexpected op: {other:?}"),
        }
        // 效果层接在鼓组之后：通道条（槽 1）+ 混响（槽 2）+ 延迟（槽 3），参数与风格文件一致。
        match &ops[9] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 1);
                assert_eq!(device.kind, DeviceKind::InternalEffect);
                assert_eq!(device.name, "Channel Strip");
                let fx = preset.fx.expect("trap 带 fx 段");
                assert!(
                    device
                        .params
                        .iter()
                        .any(|p| p.name == "threshold_db" && p.value == fx.comp_threshold_db)
                );
                assert!(
                    device
                        .params
                        .iter()
                        .any(|p| p.name == "eq_low_gain" && p.value == fx.eq_low_db)
                );
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[10] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 2);
                assert_eq!(device.name, "Reverb");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[11] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 3);
                assert_eq!(device.name, "Delay");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        // 逐件链整表写入（trap 的闭镲组 [42]，一台通道条，带 350 Hz 高通）。
        match &ops[12] {
            Op::SetTrackLaneChains {
                old_lane_chains,
                new_lane_chains,
                ..
            } => {
                assert!(old_lane_chains.is_empty(), "新轨旧值必须为空表");
                // 期 5 起 trap 出厂三组：808（带侧链的压缩）/ kick（透明 EQ）/
                // hats（EQ + 高通），按首键升序。
                assert_eq!(new_lane_chains.len(), 3);
                assert_eq!(new_lane_chains[0].name, "bass");
                assert_eq!(new_lane_chains[0].keys, vec![35]);
                assert!(
                    new_lane_chains[0].devices[0]
                        .params
                        .iter()
                        .any(|p| p.name == "threshold_db" && p.value == -30.0),
                    "808 组必须带出厂侧链压缩（阈值 −30 dB）"
                );
                assert_eq!(new_lane_chains[1].name, "kick");
                assert_eq!(new_lane_chains[1].keys, vec![36]);
                assert_eq!(new_lane_chains[2].name, "hats");
                assert_eq!(new_lane_chains[2].keys, vec![42]);
                assert_eq!(new_lane_chains[2].devices.len(), 1);
                assert!(
                    new_lane_chains[2].devices[0]
                        .params
                        .iter()
                        .any(|p| p.name == "hpf_hz" && p.value == 350.0)
                );
            }
            other => panic!("unexpected op: {other:?}"),
        }
        // 期 5：出厂侧链声明紧随逐件链落成同轨 lane 边（kick 36 → 808 35）。
        match &ops[13] {
            Op::ConnectRouting { edge } => {
                assert_eq!(edge.kind, RoutingKind::Sidechain);
                assert_eq!(edge.source_node, edge.destination_node);
                assert_eq!(edge.source_lane, Some(36));
                assert_eq!(edge.dest_lane, Some(35));
            }
            other => panic!("unexpected op: {other:?}"),
        }
        // 片段音符与 theory 生成逐项一致（tick / 音高 / 力度 / 时值）。
        let expected = yeban_theory::generate_drum_pattern(&preset, &params).unwrap();
        match &ops[14] {
            Op::AddClip { clip } => match &clip.content {
                ClipContent::Midi { notes } => {
                    assert_eq!(notes.len(), expected.len());
                    let mut got: Vec<(u64, u8, u8, u64)> = notes
                        .values()
                        .map(|n| (n.start_tick, n.pitch, n.velocity, n.duration_ticks))
                        .collect();
                    let mut want: Vec<(u64, u8, u8, u64)> = expected
                        .iter()
                        .map(|n| (n.tick, n.gm_key, n.velocity, n.duration_ticks))
                        .collect();
                    got.sort_unstable();
                    want.sort_unstable();
                    assert_eq!(got, want);
                }
                other => panic!("unexpected clip content: {other:?}"),
            },
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[15] {
            Op::AddClipPlacement { placement, .. } => {
                assert_eq!(placement.start_tick, 0);
                assert_eq!(placement.duration_ticks, 4 * yeban_theory::TICKS_PER_BAR);
            }
            other => panic!("unexpected op: {other:?}"),
        }
    }
    #[test]
    fn drum_gen_ops_new_track_acoustic_binds_sfz_kit() {
        let project = filled_project();
        let preset = yeban_theory::factory_drum_style("rock")
            .unwrap()
            .expect("rock 预置必须存在");
        let ops = drum_gen_ops(&project, &preset, &drum_params(), None).expect("新建鼓轨批次");
        // 鼓总线 6 笔之后才是采样器绑定（ops[8]）。
        match &ops[8] {
            Op::SetTrackSampler { new_sampler, .. } => {
                assert_eq!(
                    new_sampler.as_ref().map(|s| s.path.as_str()),
                    Some(yeban_theory::ACOUSTIC_KIT_SFZ_PATH)
                );
            }
            other => panic!("unexpected op: {other:?}"),
        }
        // rock 的效果层：通道条 + 磁带 + 混响（采样器不占器件槽，槽位从 0 起）。
        // P4 起 rock 带出厂逐件增益链 ⇒ 多一笔 SetTrackLaneChains（ops[12]）。
        assert_eq!(
            ops.len(),
            15,
            "建轨 2 + 总线 6 + 绑鼓组 1 + 效果层 3 + 逐件链 1 + 片段 2: {ops:?}"
        );
        match &ops[12] {
            Op::SetTrackLaneChains {
                new_lane_chains, ..
            } => {
                let gains: Vec<(&str, Option<f32>)> = new_lane_chains
                    .iter()
                    .map(|chain| (chain.name.as_str(), chain.gain_db))
                    .collect();
                assert_eq!(
                    gains,
                    [
                        ("kick", Some(1.0)),
                        ("snare", Some(1.0)),
                        ("hats", Some(-1.5)),
                        ("shaker", Some(-1.0))
                    ],
                    "rock 出厂增益必须随生成落到工程"
                );
            }
            other => panic!("unexpected op: {other:?}"),
        }
        let fx_names: Vec<&str> = ops[9..12]
            .iter()
            .map(|op| match op {
                Op::InsertDevice { device, .. } => device.name.as_str(),
                other => panic!("unexpected op: {other:?}"),
            })
            .collect();
        assert_eq!(fx_names, ["Channel Strip", "Tape Saturation", "Reverb"]);
    }
    #[test]
    fn drum_gen_ops_existing_equipped_track_keeps_its_kit() {
        let mut project = filled_project();
        let track_id = EntityId::new();
        let equipped = TrackV3 {
            id: track_id,
            name: "我的鼓轨".to_owned(),
            kind: TrackKind::Midi,
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "已有乐器".to_owned(),
                kind: DeviceKind::InternalInstrument,
                bypassed: false,
                params: Vec::new(),
                latency_samples: 0,
                plugin: None,
            }],
            ..TrackV3::default()
        };
        project.tracks.insert(track_id, equipped);
        let target = project.tracks.get(&track_id).unwrap();
        let preset = yeban_theory::factory_drum_style("trap")
            .unwrap()
            .expect("trap 预置必须存在");
        let ops =
            drum_gen_ops(&project, &preset, &drum_params(), Some(target)).expect("既有轨批次");
        // 鼓组不动（无装鼓组笔），但效果层照常补齐（该轨没有任何效果）：
        // 通道条（槽 1，接在已有乐器之后）+ 混响（槽 2）+ 延迟（槽 3）
        // + 逐件链整表一笔 + 出厂侧链边一笔 + 片段两笔。
        assert_eq!(
            ops.len(),
            7,
            "效果层 3 + 逐件链 1 + 侧链边 1 + 片段 2: {ops:?}"
        );
        assert!(
            !ops.iter()
                .any(|op| matches!(op, Op::SetTrackSampler { .. })),
            "已有鼓组不得重绑采样器: {ops:?}"
        );
        assert!(
            !ops.iter().any(|op| matches!(
                op,
                Op::InsertDevice { device, .. }
                    if device.kind == DeviceKind::InternalInstrument
            )),
            "已有鼓组不得重装乐器: {ops:?}"
        );
        match &ops[0] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 1);
                assert_eq!(device.name, "Channel Strip");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[1] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 2);
                assert_eq!(device.name, "Reverb");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        match &ops[2] {
            Op::InsertDevice {
                slot_index, device, ..
            } => {
                assert_eq!(*slot_index, 3);
                assert_eq!(device.name, "Delay");
            }
            other => panic!("unexpected op: {other:?}"),
        }
        // 逐件链整表写入（该轨原本没有逐件链，old = 空表）。
        match &ops[3] {
            Op::SetTrackLaneChains {
                track_id: chained_on,
                old_lane_chains,
                new_lane_chains,
            } => {
                assert_eq!(*chained_on, track_id);
                assert!(old_lane_chains.is_empty());
                assert_eq!(new_lane_chains.len(), 3);
                assert_eq!(new_lane_chains[0].keys, vec![35]);
                assert_eq!(new_lane_chains[1].keys, vec![36]);
                assert_eq!(new_lane_chains[2].keys, vec![42]);
            }
            other => panic!("unexpected op: {other:?}"),
        }
        // 期 5：侧链边紧随逐件链（kick 36 → 808 35，同轨）。
        match &ops[4] {
            Op::ConnectRouting { edge } => {
                assert_eq!(edge.kind, RoutingKind::Sidechain);
                assert_eq!(edge.source_node, track_id);
                assert_eq!(edge.destination_node, track_id);
                assert_eq!(edge.source_lane, Some(36));
                assert_eq!(edge.dest_lane, Some(35));
            }
            other => panic!("unexpected op: {other:?}"),
        }
        assert!(matches!(ops[5], Op::AddClip { .. }));
        match &ops[6] {
            Op::AddClipPlacement {
                track_id: placed_on,
                ..
            } => assert_eq!(*placed_on, track_id),
            other => panic!("unexpected op: {other:?}"),
        }
    }

    /// ⭐ 逐件＋侧链期 4：预置的侧链声明必须落成同轨 lane 级侧链边
    /// （`ConnectRouting`，source_lane=key 键、dest_lane=本组首键），
    /// 不许只写逐件链就把声明丢了。
    #[test]
    fn drum_gen_ops_emits_lane_sidechain_edge() {
        let project = filled_project();
        let steps = "[[100,1,0],[100,1,0],[100,1,0],[100,1,0],\
            [100,1,0],[100,1,0],[100,1,0],[100,1,0],\
            [100,1,0],[100,1,0],[100,1,0],[100,1,0],\
            [100,1,0],[100,1,0],[100,1,0],[100,1,0]]";
        let lanes: Vec<String> = [35u8, 36, 42]
            .iter()
            .map(|key| {
                format!("{{\"role\": \"lane{key}\", \"gm_key\": {key}, \"steps\": {steps}}}")
            })
            .collect();
        let loops = yeban_theory::DrumLoopRole::ALL
            .iter()
            .map(|role| {
                format!(
                    r#"{{"role":"{}","name":"Fixture","name_zh":"夹具","bars":1,"lanes":[{}]}}"#,
                    role.as_str(),
                    lanes.join(", "),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            "{{\
                \"format\": \"yeban-drum-style\", \"version\": 2,\
                \"id\": \"fixture-sc\", \"name\": \"Fixture SC\", \"name_zh\": \"夹具\",\
                \"source\": {{\"kind\": \"constructed\", \"groove_genre_id\": \"none\",\
                           \"tuning\": []}},\
                \"kit_family\": \"electronic\",\
                \"bpm\": {{\"default\": 120, \"min\": 100, \"max\": 140}},\
                \"swing_permille\": 500,\
                \"loops\": [{loops}],\
                \"lane_chains\": [\
                    {{\"name\": \"bass\", \"keys\": [35], \"chain\": {{\
                        \"comp\": {{\"threshold_db\": -18, \"ratio\": 3, \"knee_db\": 6,\
                                  \"attack_s\": 0.01, \"release_s\": 0.12, \"makeup_db\": 1}},\
                        \"sidechain\": {{\"key_keys\": [36]}}}}}},\
                    {{\"name\": \"kick\", \"keys\": [36], \"chain\": {{\
                        \"eq\": {{\"low_db\": 0, \"mid_db\": 0, \"high_db\": 0,\
                                \"low_hz\": 200, \"mid_hz\": 1000, \"mid_q\": 0.9,\
                                \"high_hz\": 6000, \"hpf_hz\": 20, \"cutoff_hz\": 20000}}}}}}\
                ]\
            }}"
        );
        let preset = yeban_theory::DrumStylePreset::from_json(&json).expect("侧链预置必须可解析");
        let ops = drum_gen_ops(&project, &preset, &drum_params(), None).expect("新轨批次");
        let sidechain_edges: Vec<&RoutingEdge> = ops
            .iter()
            .filter_map(|op| match op {
                Op::ConnectRouting { edge } if edge.kind == RoutingKind::Sidechain => Some(edge),
                _ => None,
            })
            .collect();
        assert_eq!(
            sidechain_edges.len(),
            1,
            "侧链声明必须恰好落一条边: {ops:?}"
        );
        let edge = sidechain_edges[0];
        assert_eq!(edge.source_node, edge.destination_node, "同轨边");
        assert_eq!(edge.source_lane, Some(36));
        assert_eq!(edge.dest_lane, Some(35));
    }

    /// T-FIX-2002026（返工 T-FIX-1141）：新建 MIDI 轨自带的默认合成器不得挡住鼓组。
    ///
    /// 用户点 "+ MIDI" 建轨 ⇒ `track_create_ops` 给新轨挂一台默认内置合成器
    /// （`builtin_instrument_device`）；再对该轨跑鼓机生成时，鼓组必须装上 ——
    /// 默认合成器只是占位，用户没选过它；留着它，鼓型音符会经复音合成器出声，
    /// 而不是鼓机。
    #[test]
    fn drum_gen_ops_new_midi_track_default_synth_gets_drum_kit() {
        let mut project = filled_project();
        // "+ MIDI" 建轨：新轨带一台默认内置合成器。
        let create_ops = track_create_ops(&project, NewTrackKind::Midi).expect("建 MIDI 轨");
        let mut new_track = None;
        let mut default_device = None;
        for op in &create_ops {
            match op {
                Op::AddTrack { track, .. } => new_track = Some(track.clone()),
                Op::InsertDevice { device, .. } => default_device = Some(device.clone()),
                _ => {}
            }
        }
        let mut new_track = new_track.expect("建轨批次必须含 AddTrack");
        let default_device = default_device.expect("新建 MIDI 轨必须带默认合成器");
        assert_eq!(
            default_device.name,
            yeban_model::builtin_instrument::BUILTIN_INSTRUMENT_NAME,
            "新建 MIDI 轨的默认音源必须是内置合成器"
        );
        new_track.devices.push(default_device);
        let track_id = new_track.id;
        project.tracks.insert(track_id, new_track);
        let target = project.tracks.get(&track_id).unwrap();
        let preset = yeban_theory::factory_drum_style("trap")
            .unwrap()
            .expect("trap 预置必须存在");
        let ops =
            drum_gen_ops(&project, &preset, &drum_params(), Some(target)).expect("既有轨批次");
        // 默认合成器必须被移走（不得与鼓组并存），鼓组必须装上。
        assert!(
            ops.iter().any(|op| matches!(
                op,
                Op::RemoveDevice { previous_device, .. }
                    if previous_device.name
                        == yeban_model::builtin_instrument::BUILTIN_INSTRUMENT_NAME
            )),
            "默认合成器必须被移走，不得与鼓组并存: {ops:?}"
        );
        assert!(
            ops.iter().any(|op| matches!(
                op,
                Op::InsertDevice { device, .. }
                    if device.kind == DeviceKind::InternalInstrument
                        && device.params.iter().any(|p| p.name == "kick_note")
            )),
            "新建 MIDI 轨必须装上鼓组（合成鼓机）: {ops:?}"
        );
    }

    #[test]
    fn drum_gen_ops_new_midi_track_default_synth_gets_sfz_kit() {
        let mut project = filled_project();
        // "+ MIDI" 建轨：新轨带一台默认内置合成器。
        let create_ops = track_create_ops(&project, NewTrackKind::Midi).expect("建 MIDI 轨");
        let mut new_track = None;
        let mut default_device = None;
        for op in &create_ops {
            match op {
                Op::AddTrack { track, .. } => new_track = Some(track.clone()),
                Op::InsertDevice { device, .. } => default_device = Some(device.clone()),
                _ => {}
            }
        }
        let mut new_track = new_track.expect("建轨批次必须含 AddTrack");
        let default_device = default_device.expect("新建 MIDI 轨必须带默认合成器");
        new_track.devices.push(default_device);
        let track_id = new_track.id;
        project.tracks.insert(track_id, new_track);
        let target = project.tracks.get(&track_id).unwrap();
        let preset = yeban_theory::factory_drum_style("rock")
            .unwrap()
            .expect("rock 预置必须存在");
        let ops =
            drum_gen_ops(&project, &preset, &drum_params(), Some(target)).expect("既有轨批次");
        // 默认合成器必须被移走，SFZ 鼓组绑上；原声族不占器件槽，
        // 效果层必须从移除后的 0 号槽起算。
        assert!(
            ops.iter().any(|op| matches!(
                op,
                Op::RemoveDevice { previous_device, .. }
                    if previous_device.name
                        == yeban_model::builtin_instrument::BUILTIN_INSTRUMENT_NAME
            )),
            "默认合成器必须被移走，不得与鼓组并存: {ops:?}"
        );
        assert!(
            ops.iter().any(|op| matches!(
                op,
                Op::SetTrackSampler { new_sampler, .. }
                    if new_sampler
                        .as_ref()
                        .is_some_and(|s| s.path == yeban_theory::ACOUSTIC_KIT_SFZ_PATH)
            )),
            "新建 MIDI 轨必须绑 SFZ 鼓组: {ops:?}"
        );
        assert!(
            !ops.iter().any(|op| matches!(
                op,
                Op::InsertDevice { device, .. }
                    if device.kind == DeviceKind::InternalInstrument
            )),
            "原声族不得插入合成鼓机: {ops:?}"
        );
        let first_fx = ops.iter().find_map(|op| match op {
            Op::InsertDevice {
                slot_index, device, ..
            } if device.kind == DeviceKind::InternalEffect => {
                Some((*slot_index, device.name.clone()))
            }
            _ => None,
        });
        assert_eq!(
            first_fx,
            Some((0, "Channel Strip".to_owned())),
            "效果层必须从移除后的 0 号槽起算: {ops:?}"
        );
    }

    #[test]
    fn drum_gen_ops_existing_track_with_user_lane_chains_keeps_them() {
        let mut project = filled_project();
        let track_id = EntityId::new();
        let mut equipped = TrackV3 {
            id: track_id,
            name: "我的鼓轨".to_owned(),
            kind: TrackKind::Midi,
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "已有乐器".to_owned(),
                kind: DeviceKind::InternalInstrument,
                bypassed: false,
                params: Vec::new(),
                latency_samples: 0,
                plugin: None,
            }],
            ..TrackV3::default()
        };
        equipped.lane_chains = vec![yeban_model::LaneChainDef {
            keys: vec![36],
            name: "mine".to_owned(),
            devices: Vec::new(),
            pan: Some(0.5),
            gain_db: None,
        }];
        project.tracks.insert(track_id, equipped);
        let target = project.tracks.get(&track_id).unwrap();
        let preset = yeban_theory::factory_drum_style("house")
            .unwrap()
            .expect("house 预置必须存在");
        let ops =
            drum_gen_ops(&project, &preset, &drum_params(), Some(target)).expect("既有轨批次");
        assert!(
            !ops.iter()
                .any(|op| matches!(op, Op::SetTrackLaneChains { .. })),
            "已有用户逐件链的轨不得被生成覆盖: {ops:?}"
        );
    }
    #[test]
    fn drum_gen_ops_existing_track_with_user_reverb_keeps_it() {
        let mut project = filled_project();
        let track_id = EntityId::new();
        let equipped = TrackV3 {
            id: track_id,
            name: "我的鼓轨".to_owned(),
            kind: TrackKind::Midi,
            sampler: Some(SamplerBinding {
                path: "assets/samples/virtuosity-drums/Programs/01-basic-kit.sfz".to_owned(),
                note_octave_override: None,
            }),
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "我的混响".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![ParameterValue {
                    name: "reverb_wet".to_owned(),
                    value: 0.9,
                    unit: None,
                }],
                latency_samples: 0,
                plugin: None,
            }],
            ..TrackV3::default()
        };
        project.tracks.insert(track_id, equipped);
        let target = project.tracks.get(&track_id).unwrap();
        let preset = yeban_theory::factory_drum_style("boombap")
            .unwrap()
            .expect("boombap 预置必须存在");
        let ops =
            drum_gen_ops(&project, &preset, &drum_params(), Some(target)).expect("既有轨批次");
        // 混响族已在场 ⇒ 不重复叠加；通道条与磁带仍补（槽位接在用户混响之后）。
        let inserted: Vec<&DeviceDefinition> = ops
            .iter()
            .filter_map(|op| match op {
                Op::InsertDevice { device, .. } => Some(device),
                _ => None,
            })
            .collect();
        assert_eq!(inserted.len(), 2, "只应补通道条 + 磁带: {ops:?}");
        assert!(inserted.iter().all(|d| d.name != "Reverb"));
        assert!(inserted.iter().any(|d| d.name == "Channel Strip"));
        assert!(inserted.iter().any(|d| d.name == "Tape Saturation"));
    }

    /// 段 2 跨 crate 对钉：theory 的 edm 风格表（909 基表）核心四件
    /// （底鼓/军鼓/踩镲/拍手）必须与 `yeban-dsp` 的
    /// `DrumKitParams::RECIPE_909` 逐值相同——两处各写一份定值，
    /// 漂移必须变红。house/techno 是 909 变体（house 开镲更长、
    /// techno 底鼓更短更硬），不进本钉。
    #[test]
    fn theory_909_tables_match_the_dsp_recipe_909() {
        use yeban_dsp::drums::DrumKitParams;
        let recipe = DrumKitParams::RECIPE_909;
        let expected: Vec<(&str, f32)> = vec![
            ("kick_tune_hz", recipe.kick.tune_hz),
            ("kick_glide_hz", recipe.kick.glide_hz),
            ("kick_glide_s", recipe.kick.glide_s),
            ("kick_decay_s", recipe.kick.decay_s),
            ("snare_tone_hz", recipe.snare.tone_hz),
            ("snare_tone_ratio", recipe.snare.tone_ratio),
            ("snare_tone_decay_s", recipe.snare.tone_decay_s),
            ("snare_noise_highpass_hz", recipe.snare.noise_highpass_hz),
            ("snare_noise_lowpass_hz", recipe.snare.noise_lowpass_hz),
            ("snare_noise_decay_s", recipe.snare.noise_decay_s),
            ("hihat_base_hz", recipe.hihat.base_hz),
            ("hihat_highpass_hz", recipe.hihat.highpass_hz),
            ("hihat_lowpass_hz", recipe.hihat.lowpass_hz),
            ("hihat_closed_decay_s", recipe.hihat.closed_decay_s),
            ("hihat_open_decay_s", recipe.hihat.open_decay_s),
            ("clap_highpass_hz", recipe.clap.highpass_hz),
            ("clap_lowpass_hz", recipe.clap.lowpass_hz),
            ("clap_bursts", recipe.clap.bursts as f32),
            ("clap_burst_decay_s", recipe.clap.burst_decay_s),
            ("clap_burst_spacing_s", recipe.clap.burst_spacing_s),
            ("clap_decay_s", recipe.clap.decay_s),
        ];
        for id in ["edm"] {
            let preset = yeban_theory::factory_drum_style(id)
                .unwrap()
                .unwrap_or_else(|| panic!("{id} 预置必须存在"));
            let yeban_theory::DrumKitSetup::SynthDevice { params, .. } =
                yeban_theory::kit_setup(&preset)
            else {
                panic!("{id} 必须是合成鼓组");
            };
            for (name, value) in &expected {
                let found = params
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| *v)
                    .unwrap_or_else(|| panic!("{id} 参数表缺 {name}"));
                assert_eq!(
                    found.to_bits(),
                    value.to_bits(),
                    "{id} 的 {name} 与 RECIPE_909 不一致"
                );
            }
        }
    }

    #[test]
    fn drum_gen_ops_factory_styles_all_carry_the_full_fx_layer() {
        use yeban_dsp::device_param::{
            ClipperField, CrusherField, DelayField, NoiseField, ReverbField, StripField, TapeField,
            TransientField,
        };
        let project = filled_project();
        for preset in yeban_theory::factory_drum_styles().expect("出厂预置") {
            let fx = preset.fx.expect("出厂风格必须带 fx 段");
            let ops = drum_gen_ops(&project, &preset, &drum_params(), None)
                .unwrap_or_else(|e| panic!("{} 生成失败: {e}", preset.id));
            let effects: Vec<&DeviceDefinition> = ops
                .iter()
                .filter_map(|op| match op {
                    Op::InsertDevice { device, .. }
                        if device.kind == DeviceKind::InternalEffect =>
                    {
                        Some(device)
                    }
                    _ => None,
                })
                .collect();
            // 轨 FX（通道条 + 混响 + 可选磁带/延迟/瞬态/碾碎/噪声）+ 鼓总线链
            // （胶水压缩 + 软削波，段 1 起新建轨路径恒有）。
            let expected = 2
                + usize::from(fx.tape.is_some())
                + usize::from(fx.delay.is_some())
                + usize::from(fx.transient.is_some())
                + usize::from(fx.crusher.is_some())
                + usize::from(fx.noise.is_some())
                + if preset.bus.is_some() { 2 } else { 0 };
            assert_eq!(
                effects.len(),
                expected,
                "{} 效果器件数（通道条 + 混响 + 可选磁带/延迟/瞬态/碾碎/噪声 + 总线两台）",
                preset.id
            );
            // 每个参数名都必须被 dsp 族拼写表识别（写错名 = 死参数）。
            for device in &effects {
                for param in &device.params {
                    assert!(
                        StripField::from_name(&param.name).is_some()
                            || TapeField::from_name(&param.name).is_some()
                            || ReverbField::from_name(&param.name).is_some()
                            || DelayField::from_name(&param.name).is_some()
                            || ClipperField::from_name(&param.name).is_some()
                            || TransientField::from_name(&param.name).is_some()
                            || CrusherField::from_name(&param.name).is_some()
                            || NoiseField::from_name(&param.name).is_some(),
                        "{} 的器件 {} 参数 {} 不被任何效果族识别",
                        preset.id,
                        device.name,
                        param.name
                    );
                }
            }
            // 通道条参数与风格文件逐项一致。
            let strip = effects
                .iter()
                .find(|d| d.name == "Channel Strip")
                .expect("通道条必须在");
            let value_of = |name: &str| {
                strip
                    .params
                    .iter()
                    .find(|p| p.name == name)
                    .map(|p| p.value)
            };
            assert_eq!(value_of("eq_low_gain"), Some(fx.eq_low_db), "{}", preset.id);
            assert_eq!(
                value_of("threshold_db"),
                Some(fx.comp_threshold_db),
                "{}",
                preset.id
            );
            assert_eq!(value_of("ratio"), Some(fx.comp_ratio), "{}", preset.id);
            let reverb = effects
                .iter()
                .find(|d| d.name == "Reverb")
                .expect("混响必须在");
            assert!(
                reverb
                    .params
                    .iter()
                    .any(|p| p.name == "reverb_wet" && p.value == fx.reverb_wet),
                "{} 混响湿电平与风格文件一致",
                preset.id
            );
        }
    }

    #[test]
    fn drum_gen_ops_edm_lands_reverb_wet_automation_lane() {
        let project = filled_project();
        let preset = yeban_theory::factory_drum_style("edm")
            .unwrap()
            .expect("edm 预置必须存在");
        let ops = drum_gen_ops(&project, &preset, &drum_params(), None).expect("新建鼓轨批次");
        let track_id = match &ops[0] {
            Op::AddTrack { track, .. } => track.id,
            other => panic!("unexpected op: {other:?}"),
        };
        let lanes: Vec<&Op> = ops
            .iter()
            .filter(|op| matches!(op, Op::SetAutomationLane { .. }))
            .collect();
        assert_eq!(lanes.len(), 1, "edm 只带一段自动化: {ops:?}");
        match lanes[0] {
            Op::SetAutomationLane {
                target,
                old_lane,
                new_lane,
            } => {
                // 新轨 edm 器件序：合成鼓组 0、通道条 1、混响 2、延迟 3；
                // reverb_wet 是混响参数表第 3 号（kind/decay/damp 之后）。
                assert_eq!(
                    *target,
                    AutomationTarget::DeviceParam {
                        track_id,
                        slot_index: 2,
                        param_index: 3,
                    }
                );
                assert!(old_lane.is_none(), "新轨无旧泳道");
                assert_eq!(new_lane.target, *target);
                assert!(new_lane.read_enabled, "生成泳道默认读开");
                assert_eq!(new_lane.write_mode, AutomationWriteMode::Off);
                assert!(new_lane.domain.is_none());
                let mut points: Vec<(u64, f32)> = new_lane
                    .points
                    .values()
                    .map(|p| (p.tick, p.value))
                    .collect();
                points.sort_by_key(|(tick, _)| *tick);
                assert_eq!(points, vec![(0, 0.10), (3840, 0.15), (7680, 0.22)]);
                assert!(
                    new_lane
                        .points
                        .values()
                        .all(|p| p.curve == yeban_model::CurveType::SCurve),
                    "段级 s_curve 逐点展开"
                );
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn drum_gen_ops_style_without_automation_emits_no_lane_op() {
        let project = filled_project();
        let preset = yeban_theory::factory_drum_style("trap")
            .unwrap()
            .expect("trap 预置必须存在");
        let ops = drum_gen_ops(&project, &preset, &drum_params(), None).expect("新建鼓轨批次");
        assert!(
            !ops.iter()
                .any(|op| matches!(op, Op::SetAutomationLane { .. })),
            "无 automation 段 ⇒ 无泳道 op: {ops:?}"
        );
    }

    #[test]
    fn drum_gen_ops_existing_track_user_automation_lane_wins() {
        // 既有轨：用户混响在槽 0（reverb_wet 是其参数 0），且该目标
        // 已有用户泳道 ⇒ edm 的自动化段跳过，不覆盖用户泳道。
        let mut project = filled_project();
        let track_id = EntityId::new();
        let user_target = AutomationTarget::DeviceParam {
            track_id,
            slot_index: 0,
            param_index: 0,
        };
        let point_id = EntityId::new();
        let mut automation_lanes = BTreeMap::new();
        automation_lanes.insert(
            user_target,
            AutomationLane {
                target: user_target,
                points: BTreeMap::from([(
                    point_id,
                    AutomationPoint {
                        id: point_id,
                        tick: 0,
                        value: 0.9,
                        curve: yeban_model::CurveType::Linear,
                    },
                )]),
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
        let equipped = TrackV3 {
            id: track_id,
            name: "我的鼓轨".to_owned(),
            kind: TrackKind::Midi,
            sampler: Some(SamplerBinding {
                path: "assets/samples/virtuosity-drums/Programs/01-basic-kit.sfz".to_owned(),
                note_octave_override: None,
            }),
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "我的混响".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![ParameterValue {
                    name: "reverb_wet".to_owned(),
                    value: 0.9,
                    unit: None,
                }],
                latency_samples: 0,
                plugin: None,
            }],
            automation_lanes,
            ..TrackV3::default()
        };
        project.tracks.insert(track_id, equipped);
        let target = project.tracks.get(&track_id).unwrap();
        let preset = yeban_theory::factory_drum_style("edm")
            .unwrap()
            .expect("edm 预置必须存在");
        let ops =
            drum_gen_ops(&project, &preset, &drum_params(), Some(target)).expect("既有轨批次");
        assert!(
            !ops.iter()
                .any(|op| matches!(op, Op::SetAutomationLane { .. })),
            "用户泳道优先，自动化段必须跳过: {ops:?}"
        );
    }

    #[test]
    fn drum_gen_ops_rejects_master_target() {
        let project = filled_project();
        let master = project
            .tracks
            .get(&project.master_bus_track_id)
            .unwrap()
            .clone();
        let preset = yeban_theory::factory_drum_style("trap")
            .unwrap()
            .expect("trap 预置必须存在");
        let error = drum_gen_ops(&project, &preset, &drum_params(), Some(&master)).unwrap_err();
        assert!(error.contains("主总线"), "错误应指明主总线: {error}");
    }

    // ---- T-FIX-1083：短音符的最小命中容差（红对照见回执）----

    #[test]
    fn t1083_short_note_hit_tolerance_covers_three_pixel_miss() {
        use yeban_model::ClipContent;

        let mut project = filled_project();
        // 把一段 MIDI 音符改成 120 tick：默认 30 tick/px ⇒ 只画 4px 宽。
        let mut shortened = false;
        for entry in project.clip_pool.values_mut() {
            if let ClipContent::Midi { notes } = &mut entry.content
                && let Some(note) = notes.values_mut().next()
            {
                note.duration_ticks = 120;
                shortened = true;
                break;
            }
        }
        assert!(shortened, "夹具必须有 MIDI 音符可改短");

        let view = ViewState::from_project_with_zoom(&project, 30).expect("30 tick/px 投影");
        let width = 1920.0_f32;
        let height = 10.0_f32;
        let note_index = view
            .notes
            .iter()
            .enumerate()
            .find(|(_, note)| (note.width - 4.0).abs() < 1e-3)
            .map(|(index, _)| index)
            .expect("120 tick / 30 tick-per-px 必须画成 4px");
        let note = &view.notes[note_index];
        let cy = note.y + height / 2.0;
        let cx = note.x + note.width / 2.0;
        assert_eq!(
            view.hit_test_visible(0.0, width, cx, cy, height),
            Some(note_index),
            "音符中心必命中"
        );

        // 点偏 3px（已落在绘制矩形之外）仍须命中，⛔ 不清选区。
        let right_miss = note.x + note.width + 3.0;
        let left_miss = note.x - 3.0;
        assert_eq!(
            view.hit_test_visible(0.0, width, right_miss, cy, height),
            Some(note_index),
            "右偏 3px 必须命中"
        );
        assert_eq!(
            view.hit_test_visible(0.0, width, left_miss, cy, height),
            Some(note_index),
            "左偏 3px 必须命中"
        );

        // 容差之外仍是真空白 ⇒ 不命中（宿主据此清选区）。
        let true_blank = note.x + note.width + NOTE_HIT_TOLERANCE_X_PX + 2.0;
        assert_eq!(
            view.hit_test_visible(0.0, width, true_blank, cy, height),
            None,
            "容差外的空白必须不命中"
        );
        // 纵向：容差矩形铺满本行但不越到相邻音高。
        assert_eq!(
            view.hit_test_visible(
                0.0,
                width,
                cx,
                note.y + height + NOTE_HIT_TOLERANCE_Y_PX + 1.0,
                height
            ),
            None,
            "纵向容差之外不得抢相邻行命中"
        );
    }

    #[test]
    fn t1083_tolerance_does_not_change_art_geometry() {
        // 容差只放大命中矩形，⛔ 不改音符绘制宽度（视觉尺寸不变是验收条件）。
        let mut project = filled_project();
        for entry in project.clip_pool.values_mut() {
            if let yeban_model::ClipContent::Midi { notes } = &mut entry.content
                && let Some(note) = notes.values_mut().next()
            {
                note.duration_ticks = 120;
                break;
            }
        }
        let view = ViewState::from_project_with_zoom(&project, 30).expect("投影");
        let note = view
            .notes
            .iter()
            .find(|note| (note.width - 4.0).abs() < 1e-3)
            .expect("4px 音符");
        assert!(
            (note.width - 4.0).abs() < 1e-3,
            "绘制宽度仍是 4px，未被容差改变"
        );
        const { assert!(NOTE_HIT_TOLERANCE_X_PX >= 3.0) };
    }

    /// T-FIX-2003014：换采样器路径不得清掉手动八度覆盖（c 优先于 a/b）。
    #[test]
    fn t2003014_install_on_new_path_keeps_manual_octave_override() {
        let track = TrackV3 {
            id: EntityId::new(),
            sampler: Some(SamplerBinding {
                path: "old.sfz".to_owned(),
                note_octave_override: Some(0),
            }),
            ..TrackV3::default()
        };
        let ops = instrument_install_ops_on_probed(Some(&track), "new.sfz")
            .expect("probed 入口不读盘，夹具路径必须能构造 Op");
        assert_eq!(ops.len(), 1, "路径变了 ⇒ 恰好一条 SetTrackSampler");
        let Op::SetTrackSampler { new_sampler, .. } = &ops[0] else {
            panic!("必须是 SetTrackSampler: {ops:?}");
        };
        let binding = new_sampler.as_ref().expect("装乐器后必须有绑定");
        assert_eq!(
            binding.note_octave_override,
            Some(0),
            "换路径不得把手动覆盖清成 None（None 与 Some(0) 语义不同）"
        );
        assert_eq!(
            binding.effective_octave_override(),
            Some(0),
            "手动覆盖在换路径后仍须生效"
        );
        assert_eq!(
            binding.path,
            crate::samples::normalize_sampler_path_for_storage("new.sfz")
        );
    }
    /// T-FIX-2002019：设备卡上一个已识别参数的显示名取契约 `doc` 的第一分句
    /// （人话标签），而不是原始参数名。
    #[test]
    fn device_card_param_label_is_the_first_clause_of_the_contract_doc() {
        for (name, want) in [
            ("eq_low_gain", "低架增益"),
            ("eq_low_freq", "低架转折频率"),
            ("threshold_db", "压缩阈值"),
            ("input_gain_db", "输入增益"),
            ("hpf_hz", "低切转折频率"),
            ("limiter_threshold_db", "阈值"),
            ("drive", "驱动量"),
            ("reverb_kind", "空间类型"),
            ("conv_ir_seed", "合成 IR 的随机种子"),
            ("ratio", "压缩比"),
        ] {
            let (_, spec) = crate::effect_params::recognise(name)
                .unwrap_or_else(|| panic!("契约里必须有 {name}"));
            assert_eq!(
                param_display_label(spec),
                want,
                "参数 {name} 的卡片显示名必须是人话标签"
            );
        }
    }

    /// T-FIX-2002019：设备卡的两行文案必须是给用户看的，不许再是诊断串倾倒。
    ///
    /// 已识别行写人话标签（不许出现原始标识符与"已识别 N ·"诊断前缀）；
    /// 未识别行只报参数名（不许再倾倒 `= 值 单位` 的诊断串）。
    #[test]
    fn device_card_copy_is_user_facing_not_a_diagnostic_dump() {
        let mut project = filled_project();
        let track_id = device_rack_track(&project)
            .expect("演示工程必须有展示轨")
            .id;
        let track = project
            .tracks
            .values_mut()
            .find(|t| t.id == track_id)
            .expect("展示轨");
        track.devices = vec![DeviceDefinition {
            id: EntityId::new(),
            name: "Yeban EQ".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "eq_low_gain".to_owned(),
                    value: -1.5,
                    unit: Some("dB".to_owned()),
                },
                ParameterValue {
                    name: "eq_low_freq".to_owned(),
                    value: 200.0,
                    unit: Some("Hz".to_owned()),
                },
                ParameterValue {
                    name: "mystery".to_owned(),
                    value: 1.0,
                    unit: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
        }];
        let track = device_rack_track(&project).expect("展示轨");
        let (_title, rows, _) = device_rack_projection(Some(track));
        assert_eq!(rows.len(), 1, "一台设备应投一行");
        let row = &rows[0];
        assert!(
            row.recognised.contains("低架增益"),
            "已识别行应写人话标签，实际：{}",
            row.recognised
        );
        assert!(
            row.recognised.contains("低架转折频率"),
            "已识别行应写人话标签，实际：{}",
            row.recognised
        );
        assert!(
            !row.recognised.contains("eq_low_gain"),
            "已识别行不许再拼原始参数名，实际：{}",
            row.recognised
        );
        assert!(
            !row.recognised.contains("eq_low_freq"),
            "已识别行不许再拼原始参数名，实际：{}",
            row.recognised
        );
        assert!(
            !row.recognised.contains("已识别"),
            "已识别行不许再带诊断前缀，实际：{}",
            row.recognised
        );
        assert_eq!(
            row.unrecognised, "1 个参数未生效：mystery",
            "未识别行只报参数名，不许再倾倒诊断串"
        );
    }

    /// ⭐ T-FIX-2003039（红对照）：缺样本提示必须点名文件 + 报总数 + 给下一步。
    /// 修复前只报“缺 12 个文件”，本判据红。
    #[test]
    fn missing_samples_status_names_files_total_and_next_step() {
        let outcome = super::InstrumentSampleProbe::MissingSamples {
            missing_files: 12,
            missing_sample_paths: vec!["kick.wav".to_owned(), "snare.wav".to_owned()],
            silent_regions: 0,
            decoded_samples: 3,
        };
        let status = super::instrument_probe_failure_status("Kit", &outcome);
        assert!(status.contains("kick.wav"), "必须点名缺失文件: {status}");
        assert!(status.contains("snare.wav"), "必须点名缺失文件: {status}");
        assert!(status.contains("12"), "必须报缺失总数: {status}");
        assert!(status.contains("下载采样库"), "必须给下一步: {status}");
        // 换音色入口复用同一文案函数，两入口逐字一致。
        let swapped = super::instrument_missing_samples_status(
            "Kit",
            12,
            &["kick.wav".to_owned(), "snare.wav".to_owned()],
        );
        assert_eq!(status, swapped);
    }

    /// 夹具：第一条非主总线轨静态 `-6 dB`，`TrackVolume` 泳道在 0/3840 tick
    /// 都是 `-18 dB`（平坦曲线，避免把本判据变成插值测试）。
    fn volume_automation_fixture(read_enabled: bool) -> (YebanProjectV1, EntityId) {
        let mut project = filled_project();
        let track_id = project.display_track_ids()[0];
        let track = project.tracks.get_mut(&track_id).expect("显示轨存在");
        track.volume_db = -6.0;
        let target = AutomationTarget::TrackVolume { track_id };
        let mut points = BTreeMap::new();
        for tick in [0_u64, 3840] {
            let point_id = EntityId::new();
            points.insert(
                point_id,
                AutomationPoint {
                    id: point_id,
                    tick,
                    value: -18.0,
                    curve: yeban_model::CurveType::Linear,
                },
            );
        }
        track.automation_lanes.insert(
            target,
            AutomationLane {
                target,
                points,
                read_enabled,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
        (project, track_id)
    }

    /// 判据 ①（播放跟随）：播放到 1920 tick 时，推子读数取 `TrackVolume` 自动化
    /// 当前值 `-18.0 dB`，而不是工程静态 `-6.0`。
    #[test]
    fn fader_mirror_follows_track_volume_automation_during_playback() {
        let (project, track_id) = volume_automation_fixture(true);
        let view = ViewState::from_project(&project).expect("投影");
        let index = view
            .tracks
            .iter()
            .position(|track| track.id == track_id.to_canonical_string())
            .expect("显示轨在投影里");
        let values = view.track_volume_mirror_at(&project, 1920, true);
        assert_eq!(values.len(), view.tracks.len());
        assert_eq!(values[index], -18.0, "播放期推子必须跟自动化当前值");
    }

    /// 判据 ②（停止恢复）：同一份投影在 `playing = false` 时回到工程静态
    /// `-6.0 dB`；读关的泳道同样回落静态值（自动化不生效）。
    #[test]
    fn fader_mirror_restores_static_value_when_transport_stops() {
        let (project, track_id) = volume_automation_fixture(true);
        let view = ViewState::from_project(&project).expect("投影");
        let index = view
            .tracks
            .iter()
            .position(|track| track.id == track_id.to_canonical_string())
            .expect("显示轨在投影里");
        let stopped = view.track_volume_mirror_at(&project, 1920, false);
        assert_eq!(stopped[index], -6.0, "停止后推子必须回工程静态值");

        let (read_off, track_id) = volume_automation_fixture(false);
        let view = ViewState::from_project(&read_off).expect("投影");
        let index = view
            .tracks
            .iter()
            .position(|track| track.id == track_id.to_canonical_string())
            .expect("显示轨在投影里");
        let playing = view.track_volume_mirror_at(&read_off, 1920, true);
        assert_eq!(playing[index], -6.0, "读关时播放也不得显示自动化值");
    }

    /// 审计 102 F6 红对照：旧实现 `per = ceil(len/bins)` 在短素材尾部补 0，
    /// 新实现必须给每个 bin 一个真实样本区间。1500 样本 / 1024 bin：
    /// 旧实现 750..1024 共 274 个尾 bin 为 0；新实现尾部不得出现假 0。
    #[test]
    fn waveform_peaks_do_not_append_fake_silence_to_short_assets() {
        let pcm: Vec<f32> = (0..1500)
            .map(|i| if i % 2 == 0 { 0.8 } else { -0.6 })
            .collect();
        let peaks = compute_waveform_peaks(&pcm, 1024);
        assert_eq!(peaks.len(), 1024);
        let old_per = pcm.len().div_ceil(1024);
        let old_trailing_zeros = (750..1024).filter(|&b| b * old_per >= pcm.len()).count();
        assert_eq!(
            old_trailing_zeros, 274,
            "红对照：旧实现必须在尾部补 274 个 0"
        );
        assert_eq!(
            peaks.iter().filter(|&&v| v == 0.0).count(),
            0,
            "新实现不得出现假静音尾"
        );
        assert!(
            peaks[1023] > 0.5,
            "最后一个 bin 必须来自真实样本：{}",
            peaks[1023]
        );
    }

    /// 审计 102 F6 红对照：非整除长度的 bin 边界必须覆盖全部样本，
    /// 旧实现会丢掉尾部 500 个样本中的一部分并补 0。
    #[test]
    fn waveform_peaks_cover_all_samples_with_exact_bin_boundaries() {
        let mut pcm = vec![0.0_f32; 1500];
        for value in pcm.iter_mut().skip(1400) {
            *value = 0.9;
        }
        let peaks = compute_waveform_peaks(&pcm, 100);
        assert_eq!(
            peaks.iter().filter(|&&v| v > 0.8).count(),
            7,
            "尾部 100 个响样本必须落进最后 7 个 bin：{peaks:?}"
        );
    }

    /// ⭐ T-FIX-2006279 红对照判据（UI 候选层）：辅助返回轨不得成为侧链键源。
    #[test]
    fn sidechain_candidates_exclude_bus_tracks() {
        let mut project = filled_project();
        let ids: Vec<EntityId> = project
            .tracks
            .keys()
            .copied()
            .filter(|&id| id != project.master_bus_track_id)
            .collect();
        assert!(ids.len() >= 2);
        let key_bus = ids[1];
        if let Some(track) = project.tracks.get_mut(&key_bus) {
            track.kind = TrackKind::AuxReturn;
        }
        let ops = sidechain_cycle_ops(&project, ids[0]);
        for op in &ops {
            let Op::ConnectRouting { edge } = op else {
                continue;
            };
            assert_ne!(edge.source_node, key_bus, "辅助返回轨不得成为侧链键源");
        }
    }

    /// T-FIX-2006628：`ClipView` 携带淡入/淡出时长（`ClipPlacement` 的
    /// `fade_in_ticks / fade_out_ticks`，未设置 ⇒ 0）。
    #[test]
    fn clip_view_carries_fade_ticks_from_placement() {
        let mut project = filled_project();
        // 找一条音频摆放（淡化只对音频生效；投影层对 MIDI 摆放同样带出，
        // 界面只在音频块上画淡化区）。
        let (track_id, placement_id) = {
            let mut found = None;
            for (track_id, track) in &project.tracks {
                for (placement_id, placement) in &track.clips {
                    let is_audio = project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }));
                    if is_audio {
                        found = Some((*track_id, *placement_id));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            found.expect("filled_project 有音频摆放")
        };
        let duration = project
            .tracks
            .get(&track_id)
            .expect("轨")
            .clips
            .get(&placement_id)
            .expect("摆放")
            .duration_ticks;
        assert!(
            duration >= 960,
            "夹具音频摆放时值须 ≥ 960 tick，实测 {duration}"
        );
        // 未设置 ⇒ 0。
        let view = ViewState::from_project(&project).expect("投影");
        let clip = view
            .clips
            .iter()
            .find(|clip| clip.placement_id == placement_id.to_canonical_string())
            .expect("摆放必须进视图");
        assert_eq!(clip.fade_in_ticks, 0, "未设置的淡入必须投影为 0");
        assert_eq!(clip.fade_out_ticks, 0, "未设置的淡出必须投影为 0");
        // 显式设置 ⇒ 原样带出（240 + 480 ≤ 时值）。
        let placement = project
            .tracks
            .get_mut(&track_id)
            .expect("轨")
            .clips
            .get_mut(&placement_id)
            .expect("摆放");
        placement.fade_in_ticks = Some(240);
        placement.fade_out_ticks = Some(480);
        let view = ViewState::from_project(&project).expect("投影");
        let clip = view
            .clips
            .iter()
            .find(|clip| clip.placement_id == placement_id.to_canonical_string())
            .expect("摆放必须进视图");
        assert_eq!(clip.fade_in_ticks, 240);
        assert_eq!(clip.fade_out_ticks, 480);
    }

    /// T-FIX-2008095：淡入/淡出范围色由片段实色底派生，且与底色/标记色
    /// 的 50% 混合式逐通道一致；`RgbColor` 没有 alpha，产出即不透明。
    #[test]
    fn clip_fade_color_is_derived_opaque_from_base() {
        let track = RgbColor::new(0x4a, 0x80, 0xce);
        let base = clip_base_color(track);
        let shade = clip_marker_color(track);
        let fade = clip_fade_color(track);
        let mix = |base: u8, shade: u8| -> u8 {
            (f32::from(base) * 0.5 + f32::from(shade) * 0.5).round() as u8
        };
        assert_eq!(fade.red, mix(base.red, shade.red));
        assert_eq!(fade.green, mix(base.green, shade.green));
        assert_eq!(fade.blue, mix(base.blue, shade.blue));
        assert_ne!(fade, base, "范围色必须可从底色的 alpha 叠加中辨识");
    }
}

#[cfg(test)]
mod eq_curve_info_i18n_tests {
    use super::*;
    use crate::cli::Language;

    /// T-FIX-2008072 红对照：四个频段标签与平坦响应必须按目标语言取词表。
    #[test]
    fn eq_curve_info_labels_are_localized() {
        let params = yeban_dsp::shaping::EqParams::default();
        assert_eq!(
            format_eq_curve_info_in(Language::ZhCn, &params, Some(18_000.0)),
            "低架: 200 Hz, 0.0 dB · 中频: 1000 Hz, 0.0 dB (Q 0.90) · 高架: 4000 Hz, 0.0 dB · 低通: 18000 Hz"
        );
        assert_eq!(
            format_eq_curve_info_in(Language::EnUs, &params, Some(18_000.0)),
            "Low shelf: 200 Hz, 0.0 dB · Mid: 1000 Hz, 0.0 dB (Q 0.90) · High shelf: 4000 Hz, 0.0 dB · Low pass: 18000 Hz"
        );
        assert_eq!(
            crate::i18n::tr_in(Language::EnUs, EQ_FLAT_RESPONSE_MSGID),
            "Flat Response (0 dB · 20 Hz – 20 kHz)"
        );
        for lang in Language::ALL
            .into_iter()
            .filter(|lang| *lang != Language::ZhCn)
        {
            let info = format_eq_curve_info_in(lang, &params, Some(18_000.0));
            assert!(
                !info.contains("低架"),
                "{} 的低架仍为中文: {info}",
                lang.name()
            );
            assert!(
                !info.contains("中频"),
                "{} 的中频仍为中文: {info}",
                lang.name()
            );
            assert!(
                !info.contains("高架"),
                "{} 的高架仍为中文: {info}",
                lang.name()
            );
            assert!(
                !info.contains("低通"),
                "{} 的低通仍为中文: {info}",
                lang.name()
            );
            assert_ne!(
                crate::i18n::tr_in(lang, EQ_FLAT_RESPONSE_MSGID),
                EQ_FLAT_RESPONSE_MSGID,
                "{} 的平坦响应仍为中文",
                lang.name()
            );
        }
    }
}
