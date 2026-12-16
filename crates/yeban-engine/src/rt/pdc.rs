//! 实时逐件并行 PDC 延迟池（ADR-0078 D5）。

use yeban_model::EntityId;

use crate::graph::RearmShortfall;
use crate::snapshot::EngineSnapshot;

/// 实时逐件并行 PDC 延迟池槽位上限（预分配于构造期，实时回调零堆分配；ADR-0078 D5）。
pub(super) const LANE_PDC_SLOTS: usize = 64;
/// 实时逐件并行 PDC 单槽最大延迟帧数（覆盖 2x/4x/8x 过采样磁带/削波/限制器组合）。
pub(super) const LANE_PDC_MAX_FRAMES: usize = 2048;

#[derive(Clone)]
struct LanePdcSlot {
    key: Option<(EntityId, Option<u8>)>,
    delay_frames: usize,
    write: usize,
    left: [f32; LANE_PDC_MAX_FRAMES],
    right: [f32; LANE_PDC_MAX_FRAMES],
}

impl LanePdcSlot {
    fn empty() -> Self {
        Self {
            key: None,
            delay_frames: 0,
            write: 0,
            left: [0.0; LANE_PDC_MAX_FRAMES],
            right: [0.0; LANE_PDC_MAX_FRAMES],
        }
    }

    fn reset(&mut self) {
        self.write = 0;
        self.left.fill(0.0);
        self.right.fill(0.0);
    }
}

/// ⭐ 实时逐件（lane）并行延迟对齐池（ADR-0078 D5）：
/// 将同一条鼓轨内较短的 lane 组与余量源补齐至 `max_lane_latency` 帧，与离线 `LaneSplitSource` 同构。
pub(super) struct LanePdcBank {
    slots: Box<[LanePdcSlot]>,
    active_len: usize,
}

impl LanePdcBank {
    pub(super) fn preallocated() -> Self {
        let mut slots = Vec::with_capacity(LANE_PDC_SLOTS);
        for _ in 0..LANE_PDC_SLOTS {
            slots.push(LanePdcSlot::empty());
        }
        Self {
            slots: slots.into_boxed_slice(),
            active_len: 0,
        }
    }

    pub(super) fn rearm_from_snapshot(&mut self, current: &EngineSnapshot) -> RearmShortfall {
        let pads = current
            .lane_chains()
            .iter()
            .flat_map(|(&track_id, groups)| {
                let max_lat = groups.iter().map(|g| g.latency_frames()).max().unwrap_or(0);
                let group_pads = groups.iter().filter_map(move |group| {
                    let first_key = *group.keys().first()?;
                    let pad = max_lat.saturating_sub(group.latency_frames()) as usize;
                    (pad > 0).then_some((track_id, Some(first_key), pad))
                });
                let remainder = (max_lat > 0).then_some((track_id, None, max_lat as usize));
                group_pads.chain(remainder)
            });
        self.rearm_pads(pads)
    }

    /// 按 `(轨, lane 键, 期望补齐帧数)` 顺序武装槽位，返回未能精确兑现的量
    /// （与节点/逐边池同口径：槽位用尽记未武装且不再记钳制，武装后超容量记钳制帧数）。
    pub(super) fn rearm_pads(
        &mut self,
        pads: impl Iterator<Item = (EntityId, Option<u8>, usize)>,
    ) -> RearmShortfall {
        let mut shortfall = RearmShortfall::default();
        let mut count = 0usize;
        for (track_id, lane_key, wanted) in pads {
            if count >= LANE_PDC_SLOTS {
                shortfall.unarmed_nodes += 1;
                continue;
            }
            let pad = wanted.min(LANE_PDC_MAX_FRAMES);
            if pad != wanted {
                shortfall.clamped_frames += (wanted - pad) as u64;
            }
            let target_key = Some((track_id, lane_key));
            let slot = &mut self.slots[count];
            if slot.key != target_key || slot.delay_frames != pad {
                slot.key = target_key;
                slot.delay_frames = pad;
                slot.reset();
            }
            count += 1;
        }
        for slot in &mut self.slots[count..self.active_len.max(count)] {
            slot.key = None;
            slot.delay_frames = 0;
        }
        self.active_len = count;
        shortfall
    }

    pub(super) fn apply_pair(
        &mut self,
        track: EntityId,
        lane_key: Option<u8>,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let target = Some((track, lane_key));
        let Some(slot) = self.slots[..self.active_len]
            .iter_mut()
            .find(|s| s.key == target && s.delay_frames > 0)
        else {
            return;
        };
        let delay = slot.delay_frames;
        let frames = left.len().min(right.len());
        for frame in 0..frames {
            let in_l = left[frame];
            let in_r = right[frame];
            left[frame] = slot.left[slot.write];
            right[frame] = slot.right[slot.write];
            slot.left[slot.write] = in_l;
            slot.right[slot.write] = in_r;
            slot.write += 1;
            if slot.write == delay {
                slot.write = 0;
            }
        }
    }
}

#[cfg(test)]
mod lane_pdc_tests {
    use super::{EntityId, LANE_PDC_MAX_FRAMES, LANE_PDC_SLOTS, LanePdcBank};

    #[test]
    fn lane_pdc_rearm_counts_groups_beyond_slot_capacity_as_unarmed() {
        let mut bank = LanePdcBank::preallocated();
        let track = EntityId::new();
        let pads = (0..LANE_PDC_SLOTS + 3).map(|i| {
            (
                track,
                u8::try_from(i).ok().filter(|_| i < LANE_PDC_SLOTS),
                16usize,
            )
        });
        let shortfall = bank.rearm_pads(pads);
        assert_eq!(shortfall.unarmed_nodes, 3);
        assert_eq!(shortfall.clamped_frames, 0);
        assert_eq!(bank.active_len, LANE_PDC_SLOTS);
    }

    #[test]
    fn lane_pdc_rearm_counts_pad_beyond_slot_capacity_as_clamped() {
        let mut bank = LanePdcBank::preallocated();
        let track = EntityId::new();
        let shortfall = bank.rearm_pads(
            [
                (track, Some(36), LANE_PDC_MAX_FRAMES + 500),
                (track, None, 31),
            ]
            .into_iter(),
        );
        assert_eq!(shortfall.unarmed_nodes, 0);
        assert_eq!(shortfall.clamped_frames, 500);
        assert_eq!(bank.slots[0].delay_frames, LANE_PDC_MAX_FRAMES);
        assert_eq!(bank.slots[1].delay_frames, 31);
    }

    #[test]
    fn lane_pdc_rearm_within_capacity_is_exact() {
        let mut bank = LanePdcBank::preallocated();
        let track = EntityId::new();
        let shortfall = bank.rearm_pads([(track, Some(38), 31), (track, None, 31)].into_iter());
        assert!(shortfall.is_exact());
        assert_eq!(bank.active_len, 2);
    }
}
