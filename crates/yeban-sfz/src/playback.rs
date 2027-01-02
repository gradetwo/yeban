//! 把一次 note-on 变成**可渲染的采样描述**：`yeban-engine` 接入采样播放的接口。

use crate::instrument::{
    FilterType, Instrument, LoopMode, NotePolyphony, OffMode, PlayDirection, Polyphony, Region,
    RegionQuery, SampleEnd, Trigger,
};

/// 采样率回退值 (Hz)：输入采样率非有限或非正时使用，与
pub const FALLBACK_SAMPLE_RATE: f32 = 48_000.0;

/// 一个八度内的音分数（`transpose` 半音与 `tune` 音分统一到这个单位）。
const CENTS_PER_OCTAVE: f64 = 1200.0;

/// 渲染采样所需的两个采样率 (Hz)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderRates {
    /// 采样文件的原始采样率 (Hz)。
    pub sample_hz: f32,
    /// 工程 / 引擎采样率 (Hz)。
    pub engine_hz: f32,
}

impl RenderRates {
    /// 构造采样率对（不做校验；校验发生在 [`RenderRates::sanitized`]）。
    #[must_use]
    pub fn new(sample_hz: f32, engine_hz: f32) -> Self {
        Self {
            sample_hz,
            engine_hz,
        }
    }

    /// 把非有限 / 非正的采样率换成 [`FALLBACK_SAMPLE_RATE`]。
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            sample_hz: sanitize_rate(self.sample_hz),
            engine_hz: sanitize_rate(self.engine_hz),
        }
    }
}

impl Default for RenderRates {
    /// 采样率与引擎采样率都是 [`FALLBACK_SAMPLE_RATE`]（即不做采样率换算）。
    fn default() -> Self {
        Self {
            sample_hz: FALLBACK_SAMPLE_RATE,
            engine_hz: FALLBACK_SAMPLE_RATE,
        }
    }
}

fn sanitize_rate(hz: f32) -> f32 {
    if hz.is_finite() && hz > 0.0 {
        hz
    } else {
        FALLBACK_SAMPLE_RATE
    }
}

/// 一段有效的循环窗口，单位是**采样点**，半开区间 `[start, end)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopWindow {
    /// 循环起点（含）。
    pub start: u32,
    /// 循环终点（不含）。
    pub end: u32,
}

impl LoopWindow {
    /// 循环长度（采样点）。解析得到的窗口恒 `>= 1`（见 [`Region::loop_window`]）。
    #[must_use]
    pub fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// 是否为空窗口。解析得到的窗口恒为 `false`（见 [`Region::loop_window`]）；
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// 一次 note-on 读取的**源采样区间**，半开区间 `[start, end)`，单位是**源采样点**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleSpan {
    /// 起始采样点（含）。等于 `offset`。
    pub start: u64,
    /// 终点采样点（**不含**）。`None` 表示「到采样末尾」，终点只能由解码器给出。
    pub end: Option<u64>,
}

impl SampleSpan {
    /// 区间长度（采样点）。终点未知（播到采样末尾）时返回 `None`。
    #[must_use]
    pub fn len(self) -> Option<u64> {
        self.end.map(|end| end.saturating_sub(self.start))
    }

    /// 是否为空区间（构造上为 `false`；保留为 `len()` 的配对 API）。
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == Some(0)
    }
}

/// 一次 note-on 的可渲染采样描述。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackSpec {
    /// 触发音符（MIDI 号 0..=127）。
    pub note: u8,
    /// 触发力度 0..=127。**不**折进 [`PlaybackSpec::gain`]：力度的影响单独由
    pub velocity: u8,
    /// 该 region 的根音（`pitch_keycenter`）。
    pub pitch_keycenter: i32,
    /// 该 region 的移调（半音）。
    pub transpose: i32,
    /// 该 region 的微调（音分）。
    pub tune: i32,
    /// 该 region 的 `pitch_keytrack`（音分/键，原样；缺省
    pub pitch_keytrack: i32,
    /// 该 region 的 `bend_up`（音分，原样；缺省 [`crate::BEND_UP_DEFAULT_CENTS`]）。
    pub bend_up: i32,
    /// 该 region 的 `bend_down`（音分，原样；缺省 [`crate::BEND_DOWN_DEFAULT_CENTS`]）。
    pub bend_down: i32,
    /// 音高比：
    pub pitch_ratio: f32,
    /// 步进比：每输出一个采样前进的源采样个数（已含采样率换算）。
    pub rate: f32,
    /// 该 region 的 `volume`（dB，原样；⛔ 不含 `global_volume`／`master_volume`／
    pub volume_db: f32,
    /// `volume` 与层级增益换算出的**线性**增益：
    pub gain: f32,
    /// 该 region 的 `amp_veltrack`（%，原样；缺省
    pub amp_veltrack: f32,
    /// 力度 → **线性振幅**的因子（0.0 = 静音，1.0 = 满幅）。
    pub velocity_gain: f32,
    /// 交叉淡化 → **线性振幅**的因子（0.0 = 静音，1.0 = 满幅）。
    pub crossfade_gain: f32,
    /// 键位跟踪 → **线性振幅**的因子（1.0 = 该键无偏移）。
    pub keytrack_gain: f32,
    /// 该 region 的 `fil_type`（原样；缺省 [`crate::FIL_TYPE_DEFAULT`]）。
    pub fil_type: FilterType,
    /// 该 region 的 `cutoff`（Hz，**原样**；`None` ＝ 源文件未给出）。
    pub cutoff: Option<f32>,
    /// 该 region 的 `resonance`（dB，原样；缺省
    pub resonance: f32,
    /// ⭐ 该 region 的 `fil_gain`（dB，原样；缺省
    pub fil_gain: f32,
    /// 滤波静态族的**有效截止频率**（Hz）：`cutoff` 经 `fil_keytrack` /
    pub filter_cutoff: Option<f32>,
    /// ⭐ 该 region 的**滤波包络**定义（`fileg_*`；原样带出，SFZ 包络族片）。
    pub fileg: crate::eg::EgDef,
    /// ⭐ 该 region 的**音高包络**定义（`pitcheg_*`；原样带出，SFZ 包络族片）。
    pub pitcheg: crate::eg::EgDef,
    /// 该 region 的 `pan`（百分比，原样；声相定律由调用方决定）。
    pub pan: f32,
    /// ⭐ 该 region 的 `position`（百分比，原样；声像族建模补全片）。
    pub position: f32,
    /// ⭐ 该 region 的 `width`（百分比，原样；缺省 100 ＝ 立体声原样）。
    pub width: f32,
    /// 该 region 的 `trigger`（原样）。
    pub trigger: Trigger,
    /// 该 region 的 `off_mode`（原样；缺省 [`OffMode::Fast`]）。
    pub off_mode: OffMode,
    /// 该 region 的 `off_time`（秒，原样；`None` ＝ 源文件未给出）。
    pub off_time: Option<f32>,
    /// 该 region 的 `off_curve`（原样；`None` ＝ 未给出；生效值见
    pub off_curve: Option<i32>,
    /// 该 region 的 `off_shape`（原样；`None` ＝ 未给出；生效值见
    pub off_shape: Option<f32>,
    /// 生效的循环模式（原样，**但** `trigger=release` / `release_key` 强制
    pub loop_mode: LoopMode,
    /// 有效循环窗口；`None` 表示按不循环渲染。
    pub loop_window: Option<LoopWindow>,
    /// ⭐ 生效的 `count`（T-FIX-645：[`Region::effective_count`]）：整段共播的次数；
    pub count: Option<u32>,
    /// 该 region 的 `offset`（采样点，原样）。
    pub offset: u32,
    /// 该 region 的 `end`（原样；`Inclusive` 时**含**端点）。
    pub end: SampleEnd,
    /// 该 region 的 `direction`（原样）。
    pub direction: PlayDirection,
    /// `offset` / `end` 归约出的源采样区间；`None` 表示不产生采样输出
    pub span: Option<SampleSpan>,
    /// 独占组（`group`）。
    pub group: u32,
    /// 被谁关掉（`off_by`）。
    pub off_by: u32,
    /// 同一音高在 polyphony group（[`PlaybackSpec::group`]）内的同时发声数限制
    pub note_polyphony: NotePolyphony,
    /// 同一 polyphony group（[`PlaybackSpec::group`]）内、**跨所有音高**的同时发声数上限
    pub polyphony: Polyphony,
    /// ⭐ region 的**效果发送量**（`effect1..4`，百分比 `0..=100`，原样）。
    pub effect_sends: [f32; 4],
    /// 该 region 的 `<region>` 段头所在行号（1-based，诊断用）。
    pub source_line: usize,
}

impl PlaybackSpec {
    /// `volume`（含 `global_volume`／`master_volume`／`group_volume` 的层级乘子）、
    #[must_use]
    pub fn total_gain(&self) -> f32 {
        self.gain * self.velocity_gain * self.crossfade_gain * self.keytrack_gain
    }

    /// 是否循环（`loop_mode` 要求循环**且**窗口有效）。
    #[must_use]
    pub fn loops(&self) -> bool {
        self.loop_window.is_some()
    }

    /// 是否忽略 note-off（`loop_mode=one_shot`，鼓组常用）。
    #[must_use]
    pub fn ignores_note_off(&self) -> bool {
        self.loop_mode == LoopMode::OneShot
    }

    /// note-off 到达时，声部是否**可以立刻**结束（`off_mode=fast`，规范缺省）。
    #[must_use]
    pub fn cuts_at_note_off(&self) -> bool {
        self.off_mode.cuts_voice_immediately()
    }

    /// 生效的 `off_time`（秒）：源文件给出则原样返回，否则是规范缺省
    #[must_use]
    pub fn effective_off_time(&self) -> f32 {
        self.off_time.unwrap_or(crate::OFF_TIME_DEFAULT_SECONDS)
    }

    /// 生效的淡出曲线族（缺省 `crate::OFF_CURVE_DEFAULT` ＝ `10`）。
    #[must_use]
    pub fn effective_off_curve(&self) -> i32 {
        self.off_curve.unwrap_or(crate::OFF_CURVE_DEFAULT)
    }

    /// 生效的曲线系数（缺省 `crate::OFF_SHAPE_DEFAULT` ＝ `-10.3616`）。
    #[must_use]
    pub fn effective_off_shape(&self) -> f32 {
        self.off_shape.unwrap_or(crate::OFF_SHAPE_DEFAULT)
    }

    /// 是否不产生采样输出（`end=-1`，或显式区间为空）。
    #[must_use]
    pub fn is_silent(&self) -> bool {
        self.span.is_none()
    }

    /// 是否反向播放（`direction=reverse`）。
    #[must_use]
    pub fn plays_reverse(&self) -> bool {
        self.direction == PlayDirection::Reverse
    }
}

/// [`Instrument::playback_for`] 的结果：选中的 region **加**它的可渲染描述。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionPlay<'i, 'a> {
    /// 选中的 region（借用自 [`Instrument`]）。
    pub region: &'i Region<'a>,
    /// 该 region 的可渲染采样描述。
    pub spec: PlaybackSpec,
}

/// `amp_keytrack` 在给定键上的**线性**增益因子：
#[must_use]
pub fn keytrack_gain_factor(amp_keytrack: f32, amp_keycenter: i32, note: u8) -> f32 {
    if amp_keytrack == 0.0 || i32::from(note) == amp_keycenter {
        return 1.0;
    }
    // SFZ `amp_keytrack` is dB per octave (12 semitones).
    let db = f64::from(amp_keytrack) * f64::from(i32::from(note) - amp_keycenter) / 12.0;
    (db * std::f64::consts::LOG2_10 / 20.0).exp2() as f32
}

/// 滤波静态族在给定音符/力度上的**有效截止频率**（Hz）：
#[must_use]
pub fn filter_cutoff_hz(
    cutoff: Option<f32>,
    fil_keytrack: i32,
    fil_keycenter: i32,
    fil_veltrack: i32,
    note: u8,
    velocity: u8,
) -> Option<f32> {
    let cutoff = cutoff?;
    if cutoff <= 0.0 {
        return None;
    }
    let keyed_cents = f64::from(fil_keytrack) * f64::from(i32::from(note) - fil_keycenter);
    let veled_cents = f64::from(fil_veltrack) * (f64::from(velocity) / 127.0);
    let cents = keyed_cents + veled_cents;
    if cents == 0.0 {
        return Some(cutoff);
    }
    Some((f64::from(cutoff) * (cents / CENTS_PER_OCTAVE).exp2()) as f32)
}

/// T-FIX-279：第二级滤波的**有效截止**（Hz），与 [`filter_cutoff_hz`] 同一条
#[must_use]
pub fn filter_cutoff2_hz(
    cutoff2: Option<f32>,
    fil2_keytrack: i32,
    fil2_keycenter: i32,
    fil2_veltrack: i32,
    note: u8,
    velocity: u8,
) -> Option<f32> {
    filter_cutoff_hz(
        cutoff2,
        fil2_keytrack,
        fil2_keycenter,
        fil2_veltrack,
        note,
        velocity,
    )
}

impl<'a> Region<'a> {
    /// 音高比：
    #[must_use]
    pub fn pitch_ratio(&self, note: u8) -> f32 {
        let keyed_cents =
            f64::from(i32::from(note) - self.pitch_keycenter) * f64::from(self.pitch_keytrack);
        let cents = keyed_cents + f64::from(self.transpose) * 100.0 + f64::from(self.tune);
        if cents == 0.0 {
            return 1.0;
        }
        (cents / CENTS_PER_OCTAVE).exp2() as f32
    }

    /// 步进比：`pitch_ratio(note) * (sample_hz / engine_hz)`。
    #[must_use]
    pub fn playback_rate(&self, note: u8, rates: RenderRates) -> f32 {
        let rates = rates.sanitized();
        self.pitch_ratio(note) * (rates.sample_hz / rates.engine_hz)
    }

    /// 弯音轮在 `wheel`（0..=127，中位 [`crate::PITCH_BEND_CENTER`]）处贡献的**音分数**。
    #[must_use]
    pub fn bend_cents(&self, wheel: u8) -> i32 {
        let scaled = |range: i32, steps: u8, total: i32| -> i32 {
            let product = i128::from(range) * i128::from(steps);
            let quotient = product / i128::from(total);
            i32::try_from(quotient).unwrap_or(if quotient > 0 { i32::MAX } else { i32::MIN })
        };
        match wheel.cmp(&crate::PITCH_BEND_CENTER) {
            core::cmp::Ordering::Equal => 0,
            core::cmp::Ordering::Greater => {
                scaled(self.bend_up, wheel - crate::PITCH_BEND_CENTER, 63)
            }
            core::cmp::Ordering::Less => {
                scaled(self.bend_down, crate::PITCH_BEND_CENTER - wheel, 64)
            }
        }
    }

    /// 含弯音的**音高比**：`pitch_ratio(note) * 2 ^ (bend_cents(wheel) / 1200)`。
    #[must_use]
    pub fn bend_ratio(&self, note: u8, wheel: u8) -> f32 {
        if wheel == crate::PITCH_BEND_CENTER {
            return self.pitch_ratio(note);
        }
        let bend = f64::from(self.bend_cents(wheel)) / CENTS_PER_OCTAVE;
        self.pitch_ratio(note) * bend.exp2() as f32
    }

    /// `volume` (dB) 与层级增益 → 线性增益：
    #[must_use]
    pub fn linear_gain(&self) -> f32 {
        if self.volume == 0.0 {
            return self.scope_gain;
        }
        let volume_gain = (f64::from(self.volume) * std::f64::consts::LOG2_10 / 20.0).exp2() as f32;
        volume_gain * self.scope_gain
    }

    /// `amp_keytrack` 在 `note` 处的**线性**增益因子（见
    #[must_use]
    pub fn keytrack_gain(&self, note: u8) -> f32 {
        keytrack_gain_factor(self.amp_keytrack, self.amp_keycenter, note)
    }

    /// 滤波静态族在 `(note, velocity)` 上的**有效截止频率**（见
    #[must_use]
    pub fn filter_cutoff(&self, note: u8, velocity: u8) -> Option<f32> {
        filter_cutoff_hz(
            self.cutoff,
            self.fil_keytrack,
            self.fil_keycenter,
            self.fil_veltrack,
            note,
            velocity,
        )
    }

    /// T-FIX-279：第二级滤波有效截止（`filter_cutoff2_hz` 与 [`Self::filter_cutoff`]
    #[must_use]
    pub fn filter_cutoff2(&self, note: u8, velocity: u8) -> Option<f32> {
        filter_cutoff2_hz(
            self.cutoff2,
            self.fil2_keytrack,
            self.fil2_keycenter,
            self.fil2_veltrack,
            note,
            velocity,
        )
    }

    /// 有效循环窗口。
    #[must_use]
    pub fn loop_window(&self) -> Option<LoopWindow> {
        if !matches!(
            self.effective_loop_mode(),
            LoopMode::LoopContinuous | LoopMode::LoopSustain
        ) {
            return None;
        }
        if self.loop_end > self.loop_start {
            Some(LoopWindow {
                start: self.loop_start,
                end: self.loop_end,
            })
        } else {
            None
        }
    }

    /// 该 region 实际读取的源采样区间（**确定性口径**：随机位移取 `0`）。
    #[must_use]
    pub fn playback_span(&self) -> Option<SampleSpan> {
        self.playback_span_with_rand(0.0)
    }

    /// ⭐ **带上本次触发随机数的源采样区间**（`offset_random`；本片）。
    #[must_use]
    pub fn playback_span_with_rand(&self, rand: f32) -> Option<SampleSpan> {
        let start = u64::from(self.offset).saturating_add(crate::instrument::offset_random_shift(
            self.offset_random,
            rand,
        ));
        match self.end {
            SampleEnd::Silent => None,
            SampleEnd::Unspecified => Some(SampleSpan { start, end: None }),
            SampleEnd::Inclusive(end) => {
                let end = u64::from(end) + 1;
                if end <= start {
                    None
                } else {
                    Some(SampleSpan {
                        start,
                        end: Some(end),
                    })
                }
            }
        }
    }

    /// ⭐ **`amp_random` 的增益乘子**（本片）：[`crate::instrument::amp_random_gain`] 的
    #[must_use]
    pub fn amp_random_gain(&self, rand: f32) -> f32 {
        crate::instrument::amp_random_gain(self.amp_random, rand)
    }

    /// ⭐ **释放采样的按住时长衰减**（`rt_decay`，dB/秒；本片）。
    #[must_use]
    pub fn rt_decay_gain(&self, held_seconds: f32) -> f32 {
        crate::instrument::rt_decay_gain(self.rt_decay, held_seconds)
    }

    /// 生成该 region 的可渲染采样描述。零分配，可在实时路径调用。
    #[must_use]
    pub fn playback_spec(&self, note: u8, velocity: u8, rates: RenderRates) -> PlaybackSpec {
        self.playback_spec_with(&RegionQuery::new(note, velocity), rates)
    }

    /// 生成该 region 的可渲染采样描述，交叉淡化按 `query` 的完整状态求值。
    #[must_use]
    pub fn playback_spec_with(&self, query: &RegionQuery<'_>, rates: RenderRates) -> PlaybackSpec {
        let note = query.note;
        let velocity = query.velocity;
        let rates = rates.sanitized();
        let pitch_ratio = self.pitch_ratio(note);
        let rate = pitch_ratio * (rates.sample_hz / rates.engine_hz);
        PlaybackSpec {
            note,
            velocity,
            pitch_keycenter: self.pitch_keycenter,
            transpose: self.transpose,
            tune: self.tune,
            pitch_keytrack: self.pitch_keytrack,
            bend_up: self.bend_up,
            bend_down: self.bend_down,
            pitch_ratio,
            rate,
            volume_db: self.volume,
            gain: self.linear_gain(),
            amp_veltrack: self.amp_veltrack,
            velocity_gain: self.velocity_gain(velocity),
            crossfade_gain: self.crossfade_gain(query),
            keytrack_gain: self.keytrack_gain(note),
            fil_type: self.fil_type,
            cutoff: self.cutoff,
            resonance: self.resonance,
            fil_gain: self.fil_gain,
            filter_cutoff: self.filter_cutoff(note, velocity),
            effect_sends: self.effect_sends,
            fileg: self.fileg,
            pitcheg: self.pitcheg,
            pan: self.pan,
            position: self.position,
            width: self.width,
            trigger: self.trigger,
            off_mode: self.off_mode,
            off_time: self.off_time,
            off_curve: self.off_curve,
            off_shape: self.off_shape,
            loop_mode: self.effective_loop_mode(),
            loop_window: self.loop_window(),
            count: self.effective_count(),
            offset: self.offset,
            end: self.end,
            direction: self.direction,
            span: self.playback_span(),
            group: self.group,
            off_by: self.off_by,
            note_polyphony: self.note_polyphony,
            polyphony: self.polyphony,
            source_line: self.source_line,
        }
    }
}

impl<'a> Instrument<'a> {
    /// 一次调用完成「选 region → 生成可渲染描述」。
    #[must_use]
    pub fn playback_for(
        &self,
        query: RegionQuery<'_>,
        rates: RenderRates,
    ) -> Option<RegionPlay<'_, 'a>> {
        let region = self.region_for_query(&query)?;
        Some(RegionPlay {
            region,
            spec: region.playback_spec_with(&query, rates),
        })
    }
}
