//! **节拍器咔哒声**：构造期算好点击波形与拍栅格，实时侧只做"比对位置 + 乘加"。

use std::collections::BTreeMap;
use std::sync::Arc;

use yeban_model::{BarGrid, PPQ, TimeSignature};

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::transport::Transport;

/// 弱拍咔哒声的基频 (Hz)。
pub const CLICK_HZ: f32 = 1_000.0;

/// 强拍（小节第一拍）咔哒声的基频 (Hz，与弱拍拉开五度清晰区分小节头)。
pub const STRONG_CLICK_HZ: f32 = 1_500.0;

/// 咔哒声时长（毫秒）。
pub const CLICK_MS: u32 = 12;

/// 咔哒声波形的**最大**长度（帧；覆盖 192 kHz × 12 ms = 2,304 帧而不截断）。
pub const MAX_CLICK_FRAMES: usize = 2_400;

/// 强拍（小节第一拍）增益。
pub const STRONG_GAIN: f32 = 0.5;

/// 弱拍增益。
pub const WEAK_GAIN: f32 = 0.25;

/// 单个量子内最多触发的拍数。
pub const MAX_BEATS_PER_QUANTUM: usize = 4;

/// 空闲游标：不小于任何合法 `click_len` ⇒ "当前没有咔哒声在响"。
const IDLE_CURSOR: usize = usize::MAX;

/// 构造期算好的**咔哒声波形**（单声道，峰值归一到 `1.0`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClickWave {
    samples: [f32; MAX_CLICK_FRAMES],
    len: usize,
}

impl ClickWave {
    /// 按采样率构造弱拍波形：`len = sample_rate × CLICK_MS / 1000`（钳到 `1..=MAX_CLICK_FRAMES`）。
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        Self::new_with_hz(sample_rate, CLICK_HZ)
    }

    /// 按采样率与基频构造温润木鱼感咔哒声波形（0.4 ms 柔起振 + 指数衰减 + 轻二次谐波）。
    #[must_use]
    pub fn new_with_hz(sample_rate: u32, hz: f32) -> Self {
        let sample_rate = if sample_rate == 0 {
            yeban_model::DEFAULT_SAMPLE_RATE_HZ
        } else {
            sample_rate
        };
        let len = usize::try_from(u64::from(sample_rate) * u64::from(CLICK_MS) / 1_000)
            .unwrap_or(MAX_CLICK_FRAMES)
            .clamp(1, MAX_CLICK_FRAMES);
        let mut samples = [0.0f32; MAX_CLICK_FRAMES];
        let span = (len - 1).max(1) as f32;
        let inv_span = 1.0 / span;
        let attack_frames = ((sample_rate as f32) * 0.0004).max(1.0);
        let mut peak = 0.0f32;
        let omega = core::f32::consts::TAU * hz / sample_rate as f32;
        let step_cos = libm::cosf(omega);
        let step_sin = libm::sinf(omega);
        let mut cos_p = 1.0f32;
        let mut sin_p = 0.0f32;
        for (index, sample) in samples[..len].iter_mut().enumerate() {
            let norm_t = index as f32 * inv_span;
            let attack = ((index as f32 + 1.0) / attack_frames).min(1.0);
            let decay = libm::expf(-norm_t * 6.0) * (1.0 - norm_t);
            let harm2_decay = libm::expf(-norm_t * 13.0);
            let sin_2p = 2.0 * sin_p * cos_p;
            let raw = (sin_p + 0.22 * sin_2p * harm2_decay) * attack * decay;
            *sample = raw;
            peak = peak.max(raw.abs());
            let next_cos = cos_p * step_cos - sin_p * step_sin;
            let next_sin = sin_p * step_cos + cos_p * step_sin;
            cos_p = next_cos;
            sin_p = next_sin;
        }
        if peak > 0.0 {
            for sample in &mut samples[..len] {
                *sample /= peak;
            }
        }
        Self { samples, len }
    }

    /// 有效样本数（帧）。
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// 波形是否为空（**恒为 `false`**；`len` 被钳到 `≥ 1`）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 有效样本（实时侧只读；长度 = [`Self::len`]）。
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples[..self.len]
    }
}

/// 构造期算好的**节拍器计划**：点击波形 + 拍栅格（tick）。
#[derive(Clone, Debug, PartialEq)]
pub struct MetronomePlan {
    click: ClickWave,
    strong_click: ClickWave,
    ticks_per_beat: u64,
    beats_per_bar: u64,
    /// 逐小节拍号网格；`None` = 无拍号变化（渲染路径与旧实现逐字节相同）。
    bar_grid: Option<Arc<BarGrid>>,
    /// 网格摘要（含顶层拍号）：实时侧用它判断"是不是换了一档网格"。
    grid_digest: u64,
    /// 节拍器音量（0.0..=1.0）。1.0 = 旧工程/未设置时的逐样本行为。
    volume: f32,
}

impl MetronomePlan {
    /// 按采样率与拍号构造。
    #[must_use]
    pub fn new(sample_rate: u32, time_signature: TimeSignature) -> Self {
        Self::with_grid(sample_rate, time_signature, None)
    }

    /// 从工程的顶层拍号 + `time_signature_map` 构造（拍号变化按逐小节网格）。
    #[must_use]
    pub fn from_project(
        sample_rate: u32,
        time_signature: TimeSignature,
        changes: &BTreeMap<u64, TimeSignature>,
    ) -> Option<Self> {
        let grid = if changes.is_empty() {
            None
        } else {
            Some(Arc::new(BarGrid::new(time_signature, changes)?))
        };
        Some(Self::with_grid(sample_rate, time_signature, grid))
    }

    pub(crate) fn with_grid(
        sample_rate: u32,
        time_signature: TimeSignature,
        bar_grid: Option<Arc<BarGrid>>,
    ) -> Self {
        let denominator = u64::from(time_signature.denominator.max(1));
        let ticks_per_beat = (PPQ * 4 / denominator).max(1);
        let beats_per_bar = u64::from(time_signature.numerator.max(1));
        let grid_digest = bar_grid.as_deref().map_or_else(
            || {
                let mut hash = 0xcbf2_9ce4_8422_2325_u64;
                for value in [
                    u64::from(time_signature.numerator),
                    u64::from(time_signature.denominator),
                    ticks_per_beat,
                    beats_per_bar,
                ] {
                    hash ^= value;
                    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
                hash
            },
            BarGrid::digest,
        );
        Self {
            click: ClickWave::new(sample_rate),
            strong_click: ClickWave::new_with_hz(sample_rate, STRONG_CLICK_HZ),
            ticks_per_beat,
            beats_per_bar,
            bar_grid,
            grid_digest,
            volume: 1.0,
        }
    }

    /// 设置节拍器音量（0..=1）；越界值夹到区间内，NaN 视为静音。
    #[must_use]
    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = if volume.is_nan() {
            0.0
        } else {
            volume.clamp(0.0, 1.0)
        };
        self
    }

    /// 当前节拍器音量（0..=1）。
    #[must_use]
    pub const fn volume(&self) -> f32 {
        self.volume
    }

    /// 逐小节网格；`None` = 恒速 / 单拍号工程（旧路径）。
    #[must_use]
    pub fn bar_grid(&self) -> Option<&BarGrid> {
        self.bar_grid.as_deref()
    }

    /// 网格摘要（含顶层拍号）。换档 ⇒ 实时侧重对齐一次。
    #[must_use]
    pub const fn grid_digest(&self) -> u64 {
        self.grid_digest
    }

    /// `tick` 之后（含）的第一拍：有网格走逐小节，否则走固定 `ticks_per_beat`。
    #[must_use]
    pub fn first_beat_at_or_after(&self, tick: u64) -> u64 {
        match &self.bar_grid {
            Some(grid) => grid.first_beat_at_or_after(tick),
            None => next_beat_at_or_after(tick, self.ticks_per_beat),
        }
    }

    /// `tick` 之后（**严格**）的第一拍。
    #[must_use]
    pub fn next_beat_after(&self, tick: u64) -> u64 {
        match &self.bar_grid {
            Some(grid) => grid.next_beat_after(tick),
            None => tick.saturating_add(self.ticks_per_beat),
        }
    }

    /// 该拍是强拍还是弱拍。
    #[must_use]
    pub fn accent_at(&self, tick: u64) -> f32 {
        match &self.bar_grid {
            Some(grid) => {
                if grid.is_bar_start(tick) {
                    STRONG_GAIN
                } else {
                    WEAK_GAIN
                }
            }
            None => accent_gain(tick, self.ticks_per_beat, self.beats_per_bar),
        }
    }

    /// 弱拍点击波形（构造期算好；实时侧只查表）。
    #[must_use]
    pub const fn click(&self) -> &ClickWave {
        &self.click
    }

    /// 强拍点击波形（高五度木鱼音色，构造期算好；实时侧只查表）。
    #[must_use]
    pub const fn strong_click(&self) -> &ClickWave {
        &self.strong_click
    }

    /// 该拍是否为强拍（小节第一拍）。
    #[must_use]
    pub fn is_strong_at(&self, tick: u64) -> bool {
        match &self.bar_grid {
            Some(grid) => grid.is_bar_start(tick),
            None => {
                self.ticks_per_beat > 0
                    && self.beats_per_bar > 0
                    && (tick / self.ticks_per_beat).is_multiple_of(self.beats_per_bar)
            }
        }
    }

    /// 一拍是多少 tick（`PPQ × 4 / 分母`）。
    #[must_use]
    pub const fn ticks_per_beat(&self) -> u64 {
        self.ticks_per_beat
    }

    /// 一小节多少拍（= 拍号分子）。
    #[must_use]
    pub const fn beats_per_bar(&self) -> u64 {
        self.beats_per_bar
    }
}

/// 实时侧的节拍器状态（**挥发性运行态**：像走带位置一样不进快照）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MetronomeVoice {
    /// 当前咔哒声播放到第几个样本（`IDLE_CURSOR` = 没有在响）。
    cursor: usize,
    /// 当前咔哒声的增益（强/弱拍，触发时决定）。
    gain: f32,
    /// 当前咔哒声是否为强拍（决定选 `strong_click` 还是 `click`）。
    strong: bool,
    /// 下一个要触发的拍（tick；`0` = 从 tick 0 起的下拍）。
    next_beat_tick: u64,
    /// 累计触发过的咔哒声次数（诊断/覆盖度判据用）。
    clicks: u64,
    /// 定位后等下一次 `render_quantum` 用**当前快照的计划**重对齐。
    pending_resync: bool,
    /// 重触发时正在淡出的上一拍游标/增益/强拍标记/剩余淡出帧。
    fade_out_cursor: usize,
    fade_out_gain: f32,
    fade_out_strong: bool,
    fade_out_rem: u16,
}

/// 节拍器重触发时的短防咔哒淡出长度（帧，48 kHz 下 1 ms）。
const METRONOME_RETRIGGER_FADE_FRAMES: u16 = 48;

impl Default for MetronomeVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl MetronomeVoice {
    /// 空闲的开始状态：没有咔哒声在响、下一拍是 tick 0。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cursor: IDLE_CURSOR,
            gain: 0.0,
            strong: false,
            next_beat_tick: 0,
            clicks: 0,
            pending_resync: false,
            fade_out_cursor: IDLE_CURSOR,
            fade_out_gain: 0.0,
            fade_out_strong: false,
            fade_out_rem: 0,
        }
    }

    /// 关掉咔哒声：丢掉正在衰减的尾巴（`clicks` 与 `next_beat_tick` 保留）。
    pub fn silence(&mut self) {
        self.cursor = IDLE_CURSOR;
        self.gain = 0.0;
        self.fade_out_rem = 0;
        self.fade_out_cursor = IDLE_CURSOR;
    }

    /// 把下一拍对齐到 `position_ticks` **之后（含）**的第一个拍点。
    pub fn resync(&mut self, position_ticks: u64, ticks_per_beat: u64) {
        self.next_beat_tick = next_beat_at_or_after(position_ticks, ticks_per_beat);
        self.pending_resync = false;
    }

    /// 定位后的**延迟重对齐**：本刻不知道当前快照有没有逐小节网格，先把标记立起来，
    pub fn request_resync(&mut self, position_ticks: u64) {
        self.next_beat_tick = position_ticks;
        self.pending_resync = true;
    }

    /// 累计触发过的咔哒声次数。
    #[must_use]
    pub const fn clicks(&self) -> u64 {
        self.clicks
    }

    /// 下一个要触发的拍（tick）。
    #[must_use]
    pub const fn next_beat_tick(&self) -> u64 {
        self.next_beat_tick
    }

    /// 当前咔哒声游标是否空闲（诊断用；`true` = 没有在响）。
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        self.cursor == IDLE_CURSOR
    }
}

/// `position_ticks` 之后（含）的第一个拍点 tick。
fn next_beat_at_or_after(position_ticks: u64, ticks_per_beat: u64) -> u64 {
    if ticks_per_beat == 0 {
        return position_ticks;
    }
    position_ticks
        .div_ceil(ticks_per_beat)
        .saturating_mul(ticks_per_beat)
}

/// 该拍是强拍（小节第一拍）还是弱拍。
fn accent_gain(tick: u64, ticks_per_beat: u64, beats_per_bar: u64) -> f32 {
    if ticks_per_beat == 0 || beats_per_bar == 0 {
        return WEAK_GAIN;
    }
    if (tick / ticks_per_beat).is_multiple_of(beats_per_bar) {
        STRONG_GAIN
    } else {
        WEAK_GAIN
    }
}

/// 把一个量子的咔哒声混进**已经汇流**的立体声母线块。
pub fn render_quantum(
    voice: &mut MetronomeVoice,
    plan: &MetronomePlan,
    transport: &Transport,
    block: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    frames: usize,
) {
    if frames == 0 {
        return;
    }
    if !transport.is_playing() {
        voice.silence();
        return;
    }

    let position = transport.position_ticks();
    if voice.pending_resync || voice.next_beat_tick < position {
        voice.next_beat_tick = plan.first_beat_at_or_after(position);
        voice.pending_resync = false;
    }

    let mut starts = [0usize; MAX_BEATS_PER_QUANTUM];
    let mut gains = [0.0f32; MAX_BEATS_PER_QUANTUM];
    let mut strongs = [false; MAX_BEATS_PER_QUANTUM];
    let mut count = 0usize;
    let mut tick = voice.next_beat_tick;
    while count < MAX_BEATS_PER_QUANTUM {
        let offset = transport.frames_until_tick(tick);
        if offset >= frames as u64 {
            break;
        }
        starts[count] = usize::try_from(offset).unwrap_or(usize::MAX);
        gains[count] = plan.accent_at(tick) * plan.volume();
        strongs[count] = plan.is_strong_at(tick);
        count += 1;
        tick = plan.next_beat_after(tick);
    }
    voice.next_beat_tick = tick;

    let weak_click = plan.click().samples();
    let strong_click = plan.strong_click().samples();
    let (left, right) = block.stereo_mut();
    let usable = frames.min(left.len()).min(right.len());
    let mut next_start = 0usize;
    for frame in 0..usable {
        if next_start < count && starts[next_start] == frame {
            let prev_len = if voice.strong {
                strong_click.len()
            } else {
                weak_click.len()
            };
            if voice.cursor < prev_len && voice.gain != 0.0 {
                voice.fade_out_cursor = voice.cursor;
                voice.fade_out_gain = voice.gain;
                voice.fade_out_strong = voice.strong;
                voice.fade_out_rem = METRONOME_RETRIGGER_FADE_FRAMES;
            }
            voice.cursor = 0;
            voice.gain = gains[next_start];
            voice.strong = strongs[next_start];
            voice.clicks = voice.clicks.wrapping_add(1);
            next_start += 1;
        }
        let mut sample = 0.0_f32;
        if voice.fade_out_rem > 0 {
            let prev_click = if voice.fade_out_strong {
                strong_click
            } else {
                weak_click
            };
            if voice.fade_out_cursor < prev_click.len() {
                let w = f32::from(voice.fade_out_rem) / f32::from(METRONOME_RETRIGGER_FADE_FRAMES);
                sample += prev_click[voice.fade_out_cursor] * voice.fade_out_gain * w;
                voice.fade_out_cursor += 1;
                voice.fade_out_rem -= 1;
            } else {
                voice.fade_out_rem = 0;
            }
        }
        let click = if voice.strong {
            strong_click
        } else {
            weak_click
        };
        if voice.cursor < click.len() {
            sample += click[voice.cursor] * voice.gain;
            voice.cursor += 1;
        }
        if sample != 0.0 {
            left[frame] += sample;
            right[frame] += sample;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_wave_preserves_full_12ms_duration_at_96k_and_192k() {
        assert_eq!(ClickWave::new(48_000).len(), 576);
        assert_eq!(ClickWave::new(96_000).len(), 1_152);
        assert_eq!(ClickWave::new(192_000).len(), 2_304);
        let hi = ClickWave::new_with_hz(192_000, STRONG_CLICK_HZ);
        assert_eq!(hi.len(), 2_304);
        assert!(hi.samples().iter().all(|s| s.is_finite()));
    }
}
