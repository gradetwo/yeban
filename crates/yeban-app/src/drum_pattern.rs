//! 鼓机 **步进网格** 的模型侧实现（`T-FIX-2005427`）。
//!
//! 这里**不另造**一份“鼓 pattern 实体”：生成器产出的 loop 已经是一个工程 MIDI
//! 片段（`ClipPoolEntry::content = ClipContent::Midi`），手工编辑直接读写**同一个**
//! 片段的音符集合。因此“生成 loop”与“手工编辑”共享同一份 pattern 数据，编辑提交
//! 为普通 [`Op`]（[`Op::AddNote`] / [`Op::DeleteNote`] / [`Op::SetClipPlacementDuration`]），
//! 天然进入撤销栈。
//!
//! 网格一行 = 预置乐句的一条鼓道（GM 键），一页 = 一小节 16 个十六分音符步。
//! `pattern 长度` = 摆放长度（小节数 1..=16），修改它只改播放窗口；音符本身留在
//! 片段池里，缩短后再拉长可以恢复，这与引擎“音符被裁剪到摆放区间”的既有口径一致。

use std::collections::BTreeMap;

use yeban_model::music::MidiNote;
use yeban_model::{EntityId, Op};

/// 每小节网格列数（十六分音符步）。
pub const GRID_STEPS_PER_BAR: usize = 16;

/// 一小节 tick 数。与 `yeban-theory` 的 `TICKS_PER_BAR` 同口径。
pub const GRID_TICKS_PER_BAR: u64 = yeban_theory::TICKS_PER_BAR;

/// 一个十六分步的 tick 长度。
pub const GRID_STEP_TICKS: u64 = GRID_TICKS_PER_BAR / GRID_STEPS_PER_BAR as u64;

/// 鼓机步进网格的一行（一条鼓道在一小节内的 16 个开关）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrumPatternRow {
    /// GM 打击乐键号。
    pub gm_key: u8,
    /// 行标签（预置里的道角色名）。
    pub label: String,
    /// 16 个步的开关状态。
    pub steps: Vec<bool>,
}

/// 草稿片段在工程里的落点（轨 + 摆放 + 片段池条目）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrumPatternTarget {
    /// 承载摆放的音轨。
    pub track_id: EntityId,
    /// 摆放身份。
    pub placement_id: EntityId,
    /// 片段池条目身份。
    pub clip_id: EntityId,
    /// 摆放当前长度（tick）。
    pub duration_ticks: u64,
}

/// 在工程里按片段身份找落点。
///
/// 草稿可能新建了多条轨（鼓轨 + 总线轨），这里只认**真的挂了该片段摆放**的那条。
/// 找不到时返回可读原因，⛔ 不猜一条轨继续写。
///
/// # Errors
///
/// 片段没有被任何音轨摆放，或同一片段被多条轨摆放（歧义）时返回错误。
pub fn drum_pattern_target(
    project: &yeban_model::YebanProjectV1,
    clip_id: EntityId,
) -> Result<DrumPatternTarget, String> {
    let mut found: Option<DrumPatternTarget> = None;
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if placement.clip_id != clip_id {
                continue;
            }
            if found.is_some() {
                return Err(format!(
                    "片段 {} 被多条轨摆放，步进网格拒绝猜落点",
                    clip_id.to_canonical_string()
                ));
            }
            found = Some(DrumPatternTarget {
                track_id: track.id,
                placement_id: placement.id,
                clip_id,
                duration_ticks: placement.duration_ticks,
            });
        }
    }
    found.ok_or_else(|| {
        format!(
            "片段 {} 不在任何音轨上，无法编辑步进",
            clip_id.to_canonical_string()
        )
    })
}

/// 取片段里的 MIDI 音符。
///
/// # Errors
///
/// 片段不存在或不是 MIDI 内容时返回错误。
pub fn drum_pattern_notes(
    project: &yeban_model::YebanProjectV1,
    clip_id: EntityId,
) -> Result<&BTreeMap<EntityId, MidiNote>, String> {
    match project.clip_pool.get(&clip_id).map(|entry| &entry.content) {
        Some(yeban_model::project::ClipContent::Midi { notes }) => Ok(notes),
        Some(_) => Err("该片段不是 MIDI 内容，步进网格不可用".to_owned()),
        None => Err("片段不在片段池里，步进网格不可用".to_owned()),
    }
}

/// 摆放长度换算成小节数（取整，至少 1）。
#[must_use]
pub fn drum_pattern_bars(duration_ticks: u64) -> u32 {
    let bars = duration_ticks / GRID_TICKS_PER_BAR;
    u32::try_from(bars.max(1)).unwrap_or(16).min(16)
}

/// 投影一小节的步进网格。
///
/// `bar` 从 0 起；超出 `bars` 时钳到最后一小节（UI 的翻页控件也走同一口径）。
///
/// # Errors
///
/// 片段不是 MIDI，或落点不存在时返回错误。
pub fn drum_pattern_rows(
    project: &yeban_model::YebanProjectV1,
    clip_id: EntityId,
    preset: &yeban_theory::DrumStylePreset,
    role: yeban_theory::DrumLoopRole,
    bars: u32,
    bar: u32,
) -> Result<Vec<DrumPatternRow>, String> {
    let notes = drum_pattern_notes(project, clip_id)?;
    let bars = bars.clamp(1, 16);
    let bar = bar.min(bars.saturating_sub(1));
    let page_start = u64::from(bar) * GRID_TICKS_PER_BAR;
    let page_end = page_start + GRID_TICKS_PER_BAR;

    let mut rows = Vec::new();
    for lane in &preset.drum_loop(role).lanes {
        let mut steps = vec![false; GRID_STEPS_PER_BAR];
        for note in notes.values() {
            if note.pitch != lane.gm_key
                || note.start_tick < page_start
                || note.start_tick >= page_end
            {
                continue;
            }
            let offset = note.start_tick - page_start;
            let step = usize::try_from(offset / GRID_STEP_TICKS)
                .unwrap_or(GRID_STEPS_PER_BAR - 1)
                .min(GRID_STEPS_PER_BAR - 1);
            steps[step] = true;
        }
        rows.push(DrumPatternRow {
            gm_key: lane.gm_key,
            label: lane.role.clone(),
            steps,
        });
    }
    Ok(rows)
}

/// 生成“开关某一步”的模型 Op。
///
/// `on = true` 时该步必须本来是空的（加一个十六分音符）；`on = false` 时该步必须
/// 本来有击（删掉该步内的全部同键音符，含 ratchet）。状态已经一致时返回错误，
/// ⛔ 不静默吞掉用户的点击。
///
/// # Errors
///
/// 落点失效、步/小节越界，或该步状态与请求一致时返回错误。
pub fn drum_pattern_toggle_ops(
    project: &yeban_model::YebanProjectV1,
    clip_id: EntityId,
    gm_key: u8,
    bars: u32,
    bar: u32,
    step: usize,
    on: bool,
) -> Result<Vec<Op>, String> {
    if step >= GRID_STEPS_PER_BAR {
        return Err(format!("步下标 {step} 越界（0..16）"));
    }
    if bar >= bars.clamp(1, 16) {
        return Err(format!("小节下标 {bar} 越界"));
    }
    let target = drum_pattern_target(project, clip_id)?;
    let notes = drum_pattern_notes(project, clip_id)?;
    let step_start =
        u64::from(bar) * GRID_TICKS_PER_BAR + u64::try_from(step).unwrap_or(0) * GRID_STEP_TICKS;
    let step_end = step_start + GRID_STEP_TICKS;
    let existing: Vec<&MidiNote> = notes
        .values()
        .filter(|note| {
            note.pitch == gm_key && note.start_tick >= step_start && note.start_tick < step_end
        })
        .collect();

    if on {
        if !existing.is_empty() {
            return Err("该步已经有击，未重复添加".to_owned());
        }
        let note = MidiNote::new(EntityId::new(), step_start, gm_key, GRID_STEP_TICKS);
        return Ok(vec![Op::AddNote {
            track_id: target.track_id,
            clip_id: target.clip_id,
            note,
        }]);
    }

    if existing.is_empty() {
        return Err("该步本来为空，未重复删除".to_owned());
    }
    Ok(existing
        .into_iter()
        .map(|note| Op::DeleteNote {
            track_id: target.track_id,
            clip_id: target.clip_id,
            note_id: note.id,
            previous_note: note.clone(),
        })
        .collect())
}

/// 生成“调整 pattern 长度”的模型 Op（单位：小节，1..=16）。
///
/// # Errors
///
/// 小节数越界、落点失效，或长度没有变化时返回错误。
pub fn drum_pattern_length_op(
    project: &yeban_model::YebanProjectV1,
    clip_id: EntityId,
    new_bars: u32,
) -> Result<Op, String> {
    if !(1..=16).contains(&new_bars) {
        return Err(format!("pattern 长度 {new_bars} 越界（1..=16 小节）"));
    }
    let target = drum_pattern_target(project, clip_id)?;
    let new_duration_ticks = u64::from(new_bars) * GRID_TICKS_PER_BAR;
    if target.duration_ticks == new_duration_ticks {
        return Err("pattern 长度没有变化".to_owned());
    }
    Ok(Op::SetClipPlacementDuration {
        track_id: target.track_id,
        placement_id: target.placement_id,
        old_duration_ticks: target.duration_ticks,
        new_duration_ticks,
    })
}
