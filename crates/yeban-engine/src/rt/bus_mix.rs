//! 总线汇流、声相缩放、发送路由与有限值守卫辅助。

use yeban_dsp::smoothing::ParamSmoother;
use yeban_model::EntityId;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::level::MAX_LINEAR_MAGNITUDE;
use crate::param::SEND_SLOTS;
use crate::routing::{RouteTarget, RoutingPlan};
use crate::snapshot::EngineSnapshot;

/// 把一段**立体声**信号以**单位增益**累加进一条总线暂存槽（任务单 `#158`）。
pub(super) fn sum_stereo_into_bus(
    bus: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    left: &[f32],
    right: &[f32],
    frames: usize,
) {
    let (bus_left, bus_right) = bus.stereo_mut();
    let frames = frames.min(bus_left.len()).min(left.len()).min(right.len());
    for frame in 0..frames {
        bus_left[frame] += left[frame];
        bus_right[frame] += right[frame];
    }
}

/// 母线汇流：把一条轨的**单声道、声相之前**渲染结果按声相增益写进左右两声道。
pub(super) fn sum_pair_into_bus(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    left: &[f32],
    right: &[f32],
    gain_l: f32,
    gain_r: f32,
) {
    let (out_l, out_r) = block.stereo_mut();
    for (((l, r), source_l), source_r) in
        out_l.iter_mut().zip(out_r.iter_mut()).zip(left).zip(right)
    {
        *l += *source_l * gain_l;
        *r += *source_r * gain_r;
    }
}

/// ⭐ **stage 10**：把"源侧已分好左右"的一对缓冲按**逐帧平滑的轨声相增益**
pub(super) fn sum_pair_into_bus_smoothed(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    left: &[f32],
    right: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    let (out_l, out_r) = block.stereo_mut();
    for (((l, r), source_l), source_r) in
        out_l.iter_mut().zip(out_r.iter_mut()).zip(left).zip(right)
    {
        *l += *source_l * gain_l.process();
        *r += *source_r * gain_r.process();
    }
}

pub(super) fn sum_into_bus(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    mono: &[f32],
    gain_l: f32,
    gain_r: f32,
) {
    let (left, right) = block.stereo_mut();
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l += *m * gain_l;
        *r += *m * gain_r;
    }
}

/// 与 [`sum_into_bus`] **同形**，但两个增益**逐帧**从各自的平滑器里取
pub(super) fn sum_into_bus_smoothed(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    mono: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    let (left, right) = block.stereo_mut();
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l += *m * gain_l.process();
        *r += *m * gain_r.process();
    }
}

/// ⭐ 把一条轨的**声相之后**立体声写进暂存（**赋值**，不是累加）—— 任务单 `#154`。
pub(super) fn render_panned_pair_into(
    left: &mut [f32],
    right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain_l: f32,
    gain_r: f32,
) {
    for (((l, r), sl), sr) in left
        .iter_mut()
        .zip(right.iter_mut())
        .zip(source_left)
        .zip(source_right)
    {
        *l = *sl * gain_l;
        *r = *sr * gain_r;
    }
}

/// 与 [`render_panned_pair_into`] 同形，但两个增益**逐帧**从平滑器里取
pub(super) fn render_panned_pair_into_smoothed(
    left: &mut [f32],
    right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    for (((l, r), sl), sr) in left
        .iter_mut()
        .zip(right.iter_mut())
        .zip(source_left)
        .zip(source_right)
    {
        *l = *sl * gain_l.process();
        *r = *sr * gain_r.process();
    }
}

/// ⭐ 把一条轨的**声相之后**立体声写进暂存（**赋值**，不是累加）—— 任务单 `#154`。
pub(super) fn render_panned_into(
    left: &mut [f32],
    right: &mut [f32],
    mono: &[f32],
    gain_l: f32,
    gain_r: f32,
) {
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l = *m * gain_l;
        *r = *m * gain_r;
    }
}

/// 与 [`render_panned_into`] 同形，但两个增益**逐帧**从各自的平滑器里取
pub(super) fn render_panned_into_smoothed(
    left: &mut [f32],
    right: &mut [f32],
    mono: &[f32],
    gain_l: &mut ParamSmoother,
    gain_r: &mut ParamSmoother,
) {
    for ((l, r), m) in left.iter_mut().zip(right.iter_mut()).zip(mono) {
        *l = *m * gain_l.process();
        *r = *m * gain_r.process();
    }
}

/// ⭐ 逐边发送量的**实时视图**（任务单 `#261`）。
pub(super) struct SendTable<'a> {
    /// 武装表的键与静态值：`(边身份, 构造期算好的线性边增益)`，前 `slots` 项有效。
    pub(super) edges: &'a [(EntityId, f32)],
    pub(super) slots: usize,
    /// 逐边的绝对增益平滑器（与 `edges` 同下标）。
    pub(super) gains: &'a mut [ParamSmoother; SEND_SLOTS],
    /// 该槽位是否收到过**被接受的** `SendGain` 目标（真 ⇒ 走平滑路径）。
    pub(super) armed: &'a [bool; SEND_SLOTS],
    /// 本量子起点的平滑器副本（同一个量子里**第二次**施加同一条边时重放用）。
    pub(super) replay: &'a [ParamSmoother; SEND_SLOTS],
    /// 本量子已经推进过的槽位（保证每个平滑器每量子只推进一次）。
    pub(super) advanced: &'a mut [bool; SEND_SLOTS],
    /// 覆盖度见证：被**平滑**发送量乘过的帧数（累计）。
    pub(super) frames: &'a mut u64,
    /// ⭐ **只有主线**那次 `render_branch` 为真（裁决 6）。
    pub(super) enabled: bool,
}

impl SendTable<'_> {
    /// 这条边在武装表里的下标（至多 [`SEND_SLOTS`] 项、无分配）。
    pub(super) fn index_of(&self, edge: EntityId) -> Option<usize> {
        self.edges[..self.slots]
            .iter()
            .position(|(id, _)| *id == edge)
    }

    /// 这条出边**真的**走平滑路径吗（三个条件缺一不可）。
    pub(super) fn smoothed_index(&self, route: &RouteTarget) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        let edge = route.edge()?;
        let index = self.index_of(edge)?;
        self.armed[index].then_some(index)
    }

    /// 把一条边的平滑增益加到目的地，返回**真的推进了平滑器**的帧数。
    pub(super) fn apply(
        &mut self,
        index: usize,
        target_left: &mut [f32],
        target_right: &mut [f32],
        source_left: &[f32],
        source_right: &[f32],
    ) -> u64 {
        if self.advanced[index] {
            let mut replay = self.replay[index];
            add_route_smoothed(
                target_left,
                target_right,
                source_left,
                source_right,
                &mut replay,
            );
            0
        } else {
            self.advanced[index] = true;
            add_route_smoothed(
                target_left,
                target_right,
                source_left,
                source_right,
                &mut self.gains[index],
            );
            source_left.len() as u64
        }
    }
}

/// 把一条出边的**静态**增益乘到目的地（`*l += *sl * gain`，逐位与 `#154` 相同）。
pub(super) fn add_route_scaled(
    target_left: &mut [f32],
    target_right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain: f32,
) {
    if gain == 0.0 {
        return;
    }
    if gain == 1.0 {
        for ((l, r), (sl, sr)) in target_left
            .iter_mut()
            .zip(target_right.iter_mut())
            .zip(source_left.iter().zip(source_right))
        {
            *l += *sl;
            *r += *sr;
        }
        return;
    }
    for ((l, r), (sl, sr)) in target_left
        .iter_mut()
        .zip(target_right.iter_mut())
        .zip(source_left.iter().zip(source_right))
    {
        *l += *sl * gain;
        *r += *sr * gain;
    }
}

/// 同 [`add_route_scaled`]，但增益**逐帧**从那条边的平滑器里取（`#261`）。
pub(super) fn add_route_smoothed(
    target_left: &mut [f32],
    target_right: &mut [f32],
    source_left: &[f32],
    source_right: &[f32],
    gain: &mut ParamSmoother,
) {
    for ((l, r), (sl, sr)) in target_left
        .iter_mut()
        .zip(target_right.iter_mut())
        .zip(source_left.iter().zip(source_right))
    {
        let g = gain.process();
        *l += *sl * g;
        *r += *sr * g;
    }
}

/// ⭐ **按边搬运**：把暂存里的立体声按每条出边的增益加到目的地（任务单 `#154`）。
#[allow(clippy::too_many_arguments)]
pub(super) fn route_panned(
    routes: &[RouteTarget],
    routing: &RoutingPlan,
    current: &EngineSnapshot,
    master: EntityId,
    source_left: &[f32],
    source_right: &[f32],
    out: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    buses: &mut [AudioBlock<DEFAULT_BLOCK_FRAMES>],
    sends: &mut SendTable<'_>,
) {
    for route in routes {
        if route.source_lane().is_some() {
            continue;
        }
        if route.destination() != master && current.frozen_audio(&route.destination()).is_some() {
            continue;
        }
        let smoothed = sends.smoothed_index(route);
        if route.destination() == master {
            let (left, right) = out.stereo_mut();
            match smoothed {
                Some(index) => {
                    let counted = sends.apply(index, left, right, source_left, source_right);
                    *sends.frames = (*sends.frames).wrapping_add(counted);
                }
                None => add_route_scaled(left, right, source_left, source_right, route.gain()),
            }
        } else if let Some(bus) = routing.slot_of(&route.destination()) {
            let (left, right) = buses[bus].stereo_mut();
            match smoothed {
                Some(index) => {
                    let counted = sends.apply(index, left, right, source_left, source_right);
                    *sends.frames = (*sends.frames).wrapping_add(counted);
                }
                None => add_route_scaled(left, right, source_left, source_right, route.gain()),
            }
        }
    }
}

/// 主总线推子：把**已汇流**的立体声块按构造期算好的标量缩放（左右各一次乘）。
pub(super) fn scale_bus(block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>, gain: f32) {
    let (left, right) = block.stereo_mut();
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        *l *= gain;
        *r *= gain;
    }
}

/// ⭐ 主总线**输出级声相**（任务单 `#299`）：左右各一次乘，**不是**单声道声相。
pub(super) fn pan_bus(block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>, pan_left: f32, pan_right: f32) {
    let (left, right) = block.stereo_mut();
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        *l *= pan_left;
        *r *= pan_right;
    }
}

/// True-pan 2×2 folding matrix variant of [`pan_bus`] (P1-5).
#[allow(dead_code)]
pub(super) fn pan_bus_true(block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>, pan: f32) {
    if !pan.is_finite() || pan == 0.0 {
        return;
    }
    let (left, right) = block.stereo_mut();
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        let (nl, nr) = yeban_dsp::math::apply_true_pan(*l, *r, pan);
        *l = nl;
        *r = nr;
    }
}

/// ⭐ 主总线**输出级声相的自动化版**（T-FIX-537）：逐帧平滑值，替换静态声相。
pub(super) fn pan_bus_smoothed(
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    pan_left: &mut ParamSmoother,
    pan_right: &mut ParamSmoother,
) {
    let (left, right) = block.stereo_mut();
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        *l *= pan_left.process();
        *r *= pan_right.process();
    }
}

/// 母线**有限值守卫**：把非有限样本收进有限域，**有限样本逐位不变**。
pub(super) fn saturate_bus_to_finite(left: &mut [f32], right: &mut [f32]) {
    for sample in left.iter_mut().chain(right.iter_mut()) {
        if !sample.is_finite() {
            *sample = if sample.is_nan() {
                0.0
            } else {
                MAX_LINEAR_MAGNITUDE.copysign(*sample)
            };
        }
    }
}
