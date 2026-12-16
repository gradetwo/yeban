//! SFZ LFO 系统：`LfoDef`、`ModLfoRun`、`LfoVoiceState` 与 `LfoSpan`。

use yeban_sfz::instrument::Region;
use yeban_sfz::lfo::{GenericLfo, V1Lfo};

/// ⭐ **每区域进引擎的 LFO 振荡器上界**（SFZ LFO 片；运行束的**定长**承载）。
pub const LFO_OSC_CAP: usize = 8;

/// ⭐ **一台 LFO 的引擎侧定义**（SFZ LFO 片）：摊平期由
#[derive(Debug, Clone, PartialEq)]
pub enum LfoDef {
    /// `amplfo_*`（深度单位 dB，作用于样本增益）。
    V1Amp(V1Lfo),
    /// `fillfo_*`（深度单位音分偏移，作用于滤波截止）。
    V1Fil(V1Lfo),
    /// `pitchlfo_*`（深度单位音分，作用于位置步进）。
    V1Pitch(V1Lfo),
    /// `lfoN_*`（pitch/cutoff/resonance/volume 四目标）。
    Generic(GenericLfo),
}

impl LfoDef {
    /// 在给定 CC 探针下组装本台的逐块运行束（`hz` ＝ 引擎采样率；
    fn run(&self, cc: Option<&dyn Fn(u8) -> u8>, hz: f32) -> ModLfoRun<'_> {
        let inv_hz = if hz > 0.0 { 1.0 / hz } else { 0.0 };
        match self {
            LfoDef::V1Amp(lfo) => ModLfoRun {
                def: self,
                inv_hz,
                freq: lfo.effective_freq(cc),
                delay: 0.0,
                fade: 0.0,
                phase: 0.0,
                pitch: 0.0,
                fil: 0.0,
                amp: lfo.effective_depth(cc),
                res: 0.0,
            },
            LfoDef::V1Fil(lfo) => ModLfoRun {
                def: self,
                inv_hz,
                freq: lfo.effective_freq(cc),
                delay: 0.0,
                fade: 0.0,
                phase: 0.0,
                pitch: 0.0,
                fil: lfo.effective_depth(cc),
                amp: 0.0,
                res: 0.0,
            },
            LfoDef::V1Pitch(lfo) => ModLfoRun {
                def: self,
                inv_hz,
                freq: lfo.effective_freq(cc),
                delay: 0.0,
                fade: 0.0,
                phase: 0.0,
                pitch: lfo.effective_depth(cc),
                fil: 0.0,
                amp: 0.0,
                res: 0.0,
            },
            LfoDef::Generic(lfo) => {
                let (pitch, fil, res, vol) = lfo.effective_targets(cc);
                ModLfoRun {
                    def: self,
                    inv_hz,
                    freq: lfo.effective_freq(cc),
                    delay: lfo.effective_delay(cc),
                    fade: lfo.effective_fade(cc),
                    phase: lfo.effective_phase(cc),
                    pitch,
                    fil,
                    amp: vol,
                    res,
                }
            }
        }
    }
}

/// ⭐ **一台 LFO 的逐块运行束**（SFZ LFO 片）：freq/delay/fade/phase 与
#[derive(Debug, Clone, Copy)]
pub struct ModLfoRun<'a> {
    /// 定义（波形/count/steps/delay/fade 的静态那一半在里面）。
    def: &'a LfoDef,
    /// `1 / hz`（块首换算，逐样本只乘不除）。
    inv_hz: f32,
    /// 已求值频率（Hz）。
    freq: f32,
    /// 已求值 delay（秒；只有 generic 用，v1 在定义里）。
    delay: f32,
    /// 已求值 fade（秒；只有 generic 用，v1 在定义里）。
    fade: f32,
    /// 已求值 phase（周期数；只有 generic 用）。
    phase: f32,
    /// 音高目标深度（音分）。
    pitch: f32,
    /// 滤波目标深度（音分偏移）。
    fil: f32,
    /// 幅度目标深度（dB；v1 amp 族与 generic volume）。
    amp: f32,
    /// 谐振目标深度（dB；只有 generic resonance）。
    res: f32,
}

impl ModLfoRun<'_> {
    /// 该振荡器的延迟时长（秒）。
    fn delay_seconds(&self) -> f32 {
        match self.def {
            LfoDef::V1Amp(lfo) | LfoDef::V1Fil(lfo) | LfoDef::V1Pitch(lfo) => lfo.delay,
            LfoDef::Generic(_) => self.delay,
        }
    }

    /// 按累计周期数 `cycles` 求值并推进一帧相位，调制频率时保持相位连续不跳变。
    fn step_wave(&self, counter: u32, cycles: &mut f32) -> f32 {
        let t = counter as f32 * self.inv_hz;
        let elapsed = t - self.delay_seconds();
        if elapsed < 0.0 {
            return 0.0;
        }
        let current_cycles = *cycles;
        if self.freq == 0.0 {
            return 0.0;
        }
        *cycles = current_cycles + self.freq * self.inv_hz;
        match self.def {
            LfoDef::V1Amp(lfo) | LfoDef::V1Fil(lfo) | LfoDef::V1Pitch(lfo) => {
                lfo.sample_at_cycles(elapsed, current_cycles)
            }
            LfoDef::Generic(lfo) => {
                lfo.sample_at_cycles(elapsed, current_cycles, self.fade, self.phase)
            }
        }
    }
}

/// ⭐ **逐声部的 LFO 推进状态**（SFZ LFO 片）：同一声部的全部振荡器都
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LfoVoiceState {
    /// 自触发起的帧数（本声部全部振荡器共享）。
    pub counter: u32,
    /// 各振荡器的累计周期数（相位积分器，避免调频时相位跳变）。
    pub cycles: [f32; LFO_OSC_CAP],
    /// fil 上次调谐到的目标截止 Hz（`-1.0` ＝ 未调过）。
    pub last_target: f32,
    /// res 上次调谐到的目标谐振 dB（`f32::MAX` ＝ 未调过）。
    pub last_res_target: f32,
}

impl LfoVoiceState {
    /// 静止态（新声部自此起算；池侧清零/退休都复位到它）。
    pub const INERT: LfoVoiceState = LfoVoiceState {
        counter: 0,
        cycles: [0.0; LFO_OSC_CAP],
        last_target: -1.0,
        last_res_target: f32::MAX,
    };
}

/// ⭐ 一段渲染里全部 LFO 的运行束（[`mix_span_into`] 的入参束；SFZ LFO 片）。
#[derive(Debug, Clone, Copy)]
pub struct LfoSpan<'a> {
    /// 本段的振荡器运行束（定长 [`LFO_OSC_CAP`]；`None` ＝ 空槽）。
    pub runs: [Option<ModLfoRun<'a>>; LFO_OSC_CAP],
    /// 共享帧计数（自触发起；逐样本 +1）。
    pub counter: u32,
    /// 各振荡器的累计周期数（相位积分器）。
    pub cycles: [f32; LFO_OSC_CAP],
    /// fil 上次调谐到的目标截止 Hz（fileg 在场时以 [`ModEgRun`] 的
    pub last_target: f32,
    /// res 上次调谐到的目标谐振 dB。
    pub last_res_target: f32,
    /// fil/res 的基准截止（Hz；`None` ＝ 无静态截止 ⇒ fil/res 整体透明，
    pub base_cutoff_hz: Option<f32>,
    /// res 的基准谐振（dB；目标 ＝ 基准 ＋ LFO 偏移）。
    pub base_resonance_db: f32,
}

impl LfoSpan<'_> {
    /// 全部缺席（无 LFO 的区域走这条 ⇒ 逐位不变）。
    pub const NONE: LfoSpan<'static> = LfoSpan {
        runs: [None; LFO_OSC_CAP],
        counter: 0,
        cycles: [0.0; LFO_OSC_CAP],
        last_target: -1.0,
        last_res_target: f32::MAX,
        base_cutoff_hz: None,
        base_resonance_db: 0.0,
    };

    /// 没有任何振荡器（⇒ `mix_span_into` 整段跳过 LFO 运算）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.iter().all(Option::is_none)
    }

    /// 有音高目标在场（决定位置步进要不要乘 LFO 乘子）。
    #[must_use]
    pub fn has_pitch(&self) -> bool {
        self.runs.iter().flatten().any(|run| run.pitch != 0.0)
    }

    /// 取回跨块延续的状态（池侧写回用）。
    #[must_use]
    pub fn state(&self) -> LfoVoiceState {
        LfoVoiceState {
            counter: self.counter,
            cycles: self.cycles,
            last_target: self.last_target,
            last_res_target: self.last_res_target,
        }
    }

    /// ⭐ **推进一帧**：返回 `(音高乘子, 增益乘子, fil 音分偏移, res dB 偏移)`。
    pub(super) fn advance(&mut self) -> (f32, f32, Option<f32>, Option<f32>) {
        let counter = self.counter;
        self.counter = self.counter.saturating_add(1);
        let mut pitch_cents = 0.0f32;
        let mut amp_db = 0.0f32;
        let mut fil_cents: Option<f32> = None;
        let mut res_db: Option<f32> = None;
        for (slot, run_opt) in self.runs.iter().enumerate() {
            let Some(run) = run_opt else {
                continue;
            };
            let wave = run.step_wave(counter, &mut self.cycles[slot]);
            pitch_cents += wave * run.pitch;
            amp_db += wave * run.amp;
            if run.fil != 0.0 {
                *fil_cents.get_or_insert(0.0) += wave * run.fil;
            }
            if run.res != 0.0 {
                *res_db.get_or_insert(0.0) += wave * run.res;
            }
        }
        (
            if pitch_cents == 0.0 {
                1.0
            } else {
                libm::exp2f(pitch_cents / 1200.0)
            },
            if amp_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, amp_db / 20.0)
            },
            fil_cents,
            res_db,
        )
    }
}

/// ⭐ **一条解析区域的 LFO 定义归约**（离线/摊平两条路共用；SFZ LFO 片）。
pub(super) fn region_lfo_defs(region: &Region<'_>) -> Vec<LfoDef> {
    let mut defs = Vec::new();
    let _ = push_region_lfo_defs(region, &mut defs);
    defs
}

pub(super) fn push_region_lfo_defs(region: &Region<'_>, out: &mut Vec<LfoDef>) -> usize {
    let start = out.len();
    if !region.amplfo.is_transparent() {
        out.push(LfoDef::V1Amp(region.amplfo.clone()));
    }
    if region.cutoff.is_some() && !region.fillfo.is_transparent() {
        out.push(LfoDef::V1Fil(region.fillfo.clone()));
    }
    if !region.pitchlfo.is_transparent() {
        out.push(LfoDef::V1Pitch(region.pitchlfo.clone()));
    }
    for lfo in &region.lfos {
        if !lfo.is_transparent() {
            out.push(LfoDef::Generic(lfo.clone()));
        }
    }
    out.len() - start
}

/// ⭐ 由定义段组装一段渲染的 LFO 运行束（SFZ LFO 片）：超过
pub(super) fn lfo_span_from_defs<'a>(
    defs: &'a [LfoDef],
    cc: Option<&dyn Fn(u8) -> u8>,
    hz: f32,
    base_cutoff_hz: Option<f32>,
    base_resonance_db: f32,
    state: LfoVoiceState,
) -> LfoSpan<'a> {
    let mut span = LfoSpan {
        runs: [None; LFO_OSC_CAP],
        counter: state.counter,
        cycles: state.cycles,
        last_target: state.last_target,
        last_res_target: state.last_res_target,
        base_cutoff_hz,
        base_resonance_db,
    };
    for (slot, def) in span.runs.iter_mut().zip(defs.iter()) {
        *slot = Some(def.run(cc, hz));
    }
    span
}
