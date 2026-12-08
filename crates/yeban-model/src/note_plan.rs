//! `[UI-NOTE-003]` "在吸附网格处画一个音符"的**领域表示**与它到 `Op` 的映射。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// `[UI-NOTE-003]` 一次"画音符"的**领域计划**（起点 / 音高 / 时值）。
pub struct NotePlan {
    /// 起始 tick（已按吸附网格对齐）。
    pub start_tick: u64,
    /// 音高（由点击所在泳道反推）。
    pub pitch: u8,
    /// 时值：规范规定"默认 1 拍" ⇒ 取工程的 `ppq`。
    pub duration_ticks: u64,
}

/// 把 [`NotePlan`] 变成一个**可撤销的**领域操作（`Op::AddNote`，自包含逆操作）。
pub fn plan_to_add_note(
    plan: NotePlan,
    track_id: crate::ids::EntityId,
    clip_id: crate::ids::EntityId,
    note_id: crate::ids::EntityId,
) -> crate::ops::Op {
    crate::ops::Op::AddNote {
        track_id,
        clip_id,
        note: crate::music::MidiNote::new(
            note_id,
            plan.start_tick,
            plan.pitch,
            plan.duration_ticks,
        ),
    }
}
