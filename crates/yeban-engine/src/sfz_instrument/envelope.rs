//! SFZ 包络系统：`AmpegRun`、`EgRun`、`ModEgRun`、`EgVoiceState` 与 `EgSpan`。

use yeban_sfz::eg::{EgDef, EgParam};
use yeban_sfz::modulation::{AmpegParam, BakedCcMod, ModTarget, cc_value_with_baked_and_vel2};

/// ✂️ **摊平后的一个区域**：回调侧**只读**（⛔ 无 `Vec`／`Box`／`String`，全部定长）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmpegStage {
    /// ⭐ 延迟段：恒定 `ampeg_start`（时长 ＝ `ampeg_delay`；SFZ 包络族片新增）。
    Delay,
    /// 起音段：线性上升 `0 → 1`（时长 ＝ `ampeg_attack`）。
    Attack,
    /// 保持段：恒定 `1`（时长 ＝ `ampeg_hold`）。
    Hold,
    /// 衰减段：线性下降 `1 → ampeg_sustain`（时长 ＝ `ampeg_decay`）。
    Decay,
    /// 保持段：恒定 `ampeg_sustain`（直到 note-off）。
    Sustain,
    /// 释放段：从释放起点电平线性降到 `0`（时长 ＝ `ampeg_release`）。
    Release,
}

/// 未启用（无包络的区域；`SfzVoice::envelope_stage()` 对它返回 `None`）。
pub(super) const ENV_STAGE_IDLE: u8 = 0;
pub(super) const ENV_STAGE_ATTACK: u8 = 1;
pub(super) const ENV_STAGE_HOLD: u8 = 2;
pub(super) const ENV_STAGE_DECAY: u8 = 3;
pub(super) const ENV_STAGE_SUSTAIN: u8 = 4;
/// ⭐ 延迟段（SFZ 包络族片）：`ampeg_delay` 期，电平恒 ＝ `ampeg_start`。
pub(super) const ENV_STAGE_DELAY: u8 = 5;
/// 「释放中」位：`段位 = ENV_RELEASING | (收到 note-off 时所在的段)`。
pub(super) const ENV_RELEASING: u8 = 0x80;
/// 段位（低 3 位）的掩码。
pub(super) const ENV_STAGE_MASK: u8 = 0x07;

/// 把 `t`（自触发起的帧数）落在哪一段编码成低位段位。
pub(super) fn env_held_stage_byte(run: &AmpegRun, t: u32) -> u8 {
    if t < run.delay_end {
        ENV_STAGE_DELAY
    } else if t < run.attack_end {
        ENV_STAGE_ATTACK
    } else if t < run.hold_end {
        ENV_STAGE_HOLD
    } else if t < run.decay_end {
        ENV_STAGE_DECAY
    } else {
        ENV_STAGE_SUSTAIN
    }
}

/// 段位编码 ⇒ 公开枚举（`0` ＝ 未启用 ⇒ `None`）。
pub(super) const fn env_stage_of(byte: u8) -> Option<AmpegStage> {
    if byte == ENV_STAGE_IDLE {
        return None;
    }
    if byte & ENV_RELEASING != 0 {
        return Some(AmpegStage::Release);
    }
    match byte & ENV_STAGE_MASK {
        ENV_STAGE_DELAY => Some(AmpegStage::Delay),
        ENV_STAGE_ATTACK => Some(AmpegStage::Attack),
        ENV_STAGE_HOLD => Some(AmpegStage::Hold),
        ENV_STAGE_DECAY => Some(AmpegStage::Decay),
        ENV_STAGE_SUSTAIN => Some(AmpegStage::Sustain),
        _ => None,
    }
}

/// ⭐ **引擎帧口径**的分段线性幅度包络（`ampeg_*`；任务单 `#92`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmpegRun {
    /// ⭐ 延迟段终点（帧；＝ 延迟段帧数，段自 0 起；SFZ 包络族片）。
    delay_end: u32,
    /// 起音段终点（帧；＝ 延迟 ＋ 起音）。
    attack_end: u32,
    /// 保持段终点（帧；＝ 起音 ＋ 保持）。
    hold_end: u32,
    /// 衰减段终点（帧；＝ 起音 ＋ 保持 ＋ 衰减）。
    decay_end: u32,
    /// ⭐ 起始电平（0..1 的线性增益；`ampeg_start` 百分比 ÷ 100；SFZ 包络族片）。
    start: f32,
    /// `1 − start`（起音段的落差；预存 ⇒ 逐样本只做乘加）。
    attack_span: f32,
    /// `1 / 起音段帧数`（起音段为 0 帧时不会被读到）。
    attack_inv: f32,
    /// `1 / 衰减段帧数`（零长时不会被读到）。
    decay_inv: f32,
    /// `1 − sustain_level`（衰减段的落差）。
    decay_span: f32,
    /// 保持电平（0..1 的线性增益）。
    sustain: f32,
    /// 释放段帧数（`0` ＝ 零长段 ⇒ 跳到 0）。
    release_frames: u32,
    /// `1 / release_frames`（零长时不会被读到）。
    release_inv: f32,
}

impl AmpegRun {
    /// ⭐ 延迟段帧数（`ampeg_delay × engine_hz`，四舍五入；SFZ 包络族片）。
    #[must_use]
    pub const fn delay_frames(&self) -> u32 {
        self.delay_end
    }

    /// ⭐ 起始电平（0..1 的线性增益；`ampeg_start` 百分比 ÷ 100）。
    #[must_use]
    pub const fn start_level(&self) -> f32 {
        self.start
    }

    /// 起音段帧数（`ampeg_attack × engine_hz`，四舍五入）。
    #[must_use]
    pub const fn attack_frames(&self) -> u32 {
        self.attack_end - self.delay_end
    }

    /// 保持段帧数。
    #[must_use]
    pub const fn hold_frames(&self) -> u32 {
        self.hold_end - self.attack_end
    }

    /// 衰减段帧数。
    #[must_use]
    pub const fn decay_frames(&self) -> u32 {
        self.decay_end - self.hold_end
    }

    /// 保持电平（0..1 的线性增益；规范里的百分比 ÷ 100）。
    #[must_use]
    pub const fn sustain_level(&self) -> f32 {
        self.sustain
    }

    /// 释放段帧数。
    #[must_use]
    pub const fn release_frames(&self) -> u32 {
        self.release_frames
    }

    /// ⭐ **未释放阶段的电平**：给定段位与段内计数（`t` ＝ 自触发起的帧数）。
    pub(super) fn level_at(&self, stage_byte: u8, t: u32) -> f32 {
        match stage_byte & ENV_STAGE_MASK {
            ENV_STAGE_DELAY => self.start,
            ENV_STAGE_ATTACK => {
                self.start + self.attack_span * ((t - self.delay_end) as f32 * self.attack_inv)
            }
            ENV_STAGE_HOLD => 1.0,
            ENV_STAGE_DECAY => {
                let rem = (1.0 - (t - self.hold_end) as f32 * self.decay_inv).clamp(0.0, 1.0);
                self.sustain + self.decay_span * rem * rem
            }
            _ => self.sustain,
        }
    }

    /// ⭐ **释放段的缩放**：`(R − k) / R`（`k` ＝ 释放已走的帧数）。
    pub(super) fn release_scale(&self, k: u64) -> Option<f32> {
        if self.release_frames == 0 || k >= u64::from(self.release_frames) {
            return None;
        }
        let remaining =
            ((self.release_frames - k as u32) as f32 * self.release_inv).clamp(0.0, 1.0);
        Some(remaining * remaining)
    }
}

/// ⭐ **"秒 → 引擎帧"换算的唯一实现**（任务单 `#331` 从 [`ampeg_run_from`] 里提出来）。
#[must_use]
pub fn seconds_to_frames(seconds: f32, engine_hz: f32) -> u32 {
    let raw = f64::from(seconds) * f64::from(engine_hz);
    if !raw.is_finite() || raw <= 0.0 {
        0
    } else if raw >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        raw.round() as u32
    }
}

/// ⭐ **`ampeg_dynamic=0` 的段级形状缓存**（T-FIX-2012515）。
#[derive(Debug, Clone, Copy)]
pub(super) struct AmpegShape {
    pub(super) values: [f32; AmpegParam::COUNT],
    /// 计算该形状时的段位字节；`255` ＝ 尚未计算（哨兵）。
    pub(super) stage: u8,
}

impl AmpegShape {
    pub(super) const EMPTY: Self = Self {
        values: [0.0; AmpegParam::COUNT],
        stage: u8::MAX,
    };
}

/// 七参数 → [`AmpegRun`]（与 [`ampeg_run_from`] 同一份构造）。
pub(super) fn ampeg_run_from_values(
    values: &[f32; AmpegParam::COUNT],
    engine_hz: f32,
) -> Option<AmpegRun> {
    ampeg_run_from(
        values[AmpegParam::Attack.index()],
        values[AmpegParam::Hold.index()],
        values[AmpegParam::Decay.index()],
        values[AmpegParam::Sustain.index()],
        values[AmpegParam::Release.index()],
        values[AmpegParam::Delay.index()],
        values[AmpegParam::Start.index()],
        engine_hz,
    )
}

/// ⭐ **包络归约的唯一实现**（任务单 `#92`）：把 `ampeg_*` 的**秒 / 百分比**
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn ampeg_run_from(
    attack_seconds: f32,
    hold_seconds: f32,
    decay_seconds: f32,
    sustain_percent: f32,
    release_seconds: f32,
    delay_seconds: f32,
    start_percent: f32,
    engine_hz: f32,
) -> Option<AmpegRun> {
    if attack_seconds == 0.0
        && hold_seconds == 0.0
        && decay_seconds == 0.0
        && sustain_percent == 100.0
        && release_seconds == 0.0
        && delay_seconds == 0.0
        && start_percent == 0.0
    {
        return None;
    }
    let delay = seconds_to_frames(delay_seconds, engine_hz);
    let attack = seconds_to_frames(attack_seconds, engine_hz);
    let hold = seconds_to_frames(hold_seconds, engine_hz);
    let decay = seconds_to_frames(decay_seconds, engine_hz);
    let release = seconds_to_frames(release_seconds, engine_hz);
    let sustain = (sustain_percent / 100.0).clamp(0.0, 1.0);
    let start = (start_percent / 100.0).clamp(0.0, 1.0);
    let attack_end = delay.saturating_add(attack);
    let hold_end = attack_end.saturating_add(hold);
    Some(AmpegRun {
        delay_end: delay,
        attack_end,
        hold_end,
        decay_end: hold_end.saturating_add(decay),
        start,
        attack_span: 1.0 - start,
        attack_inv: if attack == 0 {
            0.0
        } else {
            1.0 / attack as f32
        },
        decay_inv: if decay == 0 { 0.0 } else { 1.0 / decay as f32 },
        decay_span: 1.0 - sustain,
        sustain,
        release_frames: release,
        release_inv: if release == 0 {
            0.0
        } else {
            1.0 / release as f32
        },
    })
}

/// ⭐ **引擎帧口径**的调制包络形状（`fileg_*` / `pitcheg_*` 共用；SFZ 包络族片）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EgRun {
    /// 延迟段终点（帧；段自 0 起）。延迟段内电平恒 ＝ [`Self::start`]()。
    delay_end: u32,
    /// 起音段终点（帧；＝ 延迟 ＋ 起音）。
    attack_end: u32,
    /// 保持段终点（帧；＝ 起音段终点 ＋ 保持）。
    hold_end: u32,
    /// 衰减段终点（帧；＝ 保持段终点 ＋ 衰减）。
    decay_end: u32,
    /// 起始／静止电平（0..1；`*_start` 百分比 ÷ 100）。
    start: f32,
    /// `1 − start`（起音段落差）。
    attack_span: f32,
    /// `1 / 起音段帧数`（零长时不会被读到）。
    attack_inv: f32,
    /// `1 / 衰减段帧数`（零长时不会被读到）。
    decay_inv: f32,
    /// `1 − sustain`（衰减段落差）。
    decay_span: f32,
    /// 保持电平（0..1；`*_sustain` 百分比 ÷ 100）。
    sustain: f32,
    /// 释放段帧数（`0` ⇒ note-off 当帧直接落回 [`Self::start`]()）。
    release_frames: u32,
    /// `1 / release_frames`（零长时不会被读到）。
    release_inv: f32,
    /// 调制深度（音分；已按力度折算并钳进 −12000..=12000）。
    depth: f32,
}

impl EgRun {
    /// 全零形状（池侧占位；`depth == 0` ⇒ 永不被推进，见 [`ModEgRun::INERT`]）。
    pub const ZERO: EgRun = EgRun {
        delay_end: 0,
        attack_end: 0,
        hold_end: 0,
        decay_end: 0,
        start: 0.0,
        attack_span: 0.0,
        attack_inv: 0.0,
        decay_inv: 0.0,
        decay_span: 0.0,
        sustain: 0.0,
        release_frames: 0,
        release_inv: 0.0,
        depth: 0.0,
    };

    /// 调制深度（音分）。
    #[must_use]
    pub const fn depth(&self) -> f32 {
        self.depth
    }

    /// 起始／静止电平（0..1）。
    #[must_use]
    pub const fn start_level(&self) -> f32 {
        self.start
    }

    /// **未释放阶段的电平**（唯一求值处；与 [`AmpegRun::level_at`] 同形，
    pub(super) fn level_at(&self, stage_byte: u8, t: u32) -> f32 {
        match stage_byte & ENV_STAGE_MASK {
            ENV_STAGE_DELAY => self.start,
            ENV_STAGE_ATTACK => {
                self.start + self.attack_span * ((t - self.delay_end) as f32 * self.attack_inv)
            }
            ENV_STAGE_HOLD => 1.0,
            ENV_STAGE_DECAY => {
                1.0 - self.decay_span * ((t - self.hold_end) as f32 * self.decay_inv)
            }
            _ => self.sustain,
        }
    }

    /// **释放段的电平**：自 note-off 时刻的电平 `held_level` 线性回到
    fn release_level(&self, held_level: f32, k: u64) -> f32 {
        if self.release_frames == 0 || k >= u64::from(self.release_frames) {
            return self.start;
        }
        let scale = (self.release_frames - k as u32) as f32 * self.release_inv;
        self.start + (held_level - self.start) * scale
    }
}

/// 把 `t` 落在哪一段编码成低位段位（调制包络版；与 [`env_held_stage_byte`] 同梯）。
pub(super) fn eg_held_stage_byte(run: &EgRun, t: u32) -> u8 {
    if t < run.delay_end {
        ENV_STAGE_DELAY
    } else if t < run.attack_end {
        ENV_STAGE_ATTACK
    } else if t < run.hold_end {
        ENV_STAGE_HOLD
    } else if t < run.decay_end {
        ENV_STAGE_DECAY
    } else {
        ENV_STAGE_SUSTAIN
    }
}

/// ⭐ **调制包络归约的唯一实现**（SFZ 包络族片）：把一族 [`EgDef`] 按力度
#[must_use]
pub fn eg_run_from(def: &EgDef, velocity: u8, engine_hz: f32) -> Option<EgRun> {
    let mut values = [0.0f32; EgParam::COUNT];
    for param in EgParam::ALL {
        values[param.index()] = def.value(param, velocity);
    }
    eg_run_from_values(&values, engine_hz)
}

/// ⭐ **"八个有效值 → 帧口径 [`EgRun`]"换算的唯一实现**（T-FIX-281B 从
fn eg_run_from_values(values: &[f32; EgParam::COUNT], engine_hz: f32) -> Option<EgRun> {
    let depth = values[EgParam::Depth.index()].clamp(-12000.0, 12000.0);
    if depth == 0.0 {
        return None;
    }
    let delay = seconds_to_frames(values[EgParam::Delay.index()], engine_hz);
    let attack = seconds_to_frames(values[EgParam::Attack.index()], engine_hz);
    let hold = seconds_to_frames(values[EgParam::Hold.index()], engine_hz);
    let decay = seconds_to_frames(values[EgParam::Decay.index()], engine_hz);
    let release = seconds_to_frames(values[EgParam::Release.index()], engine_hz);
    let start = (values[EgParam::Start.index()] / 100.0).clamp(0.0, 1.0);
    let sustain = (values[EgParam::Sustain.index()] / 100.0).clamp(0.0, 1.0);
    let attack_end = delay.saturating_add(attack);
    let hold_end = attack_end.saturating_add(hold);
    Some(EgRun {
        delay_end: delay,
        attack_end,
        hold_end,
        decay_end: hold_end.saturating_add(decay),
        start,
        attack_span: 1.0 - start,
        attack_inv: if attack == 0 {
            0.0
        } else {
            1.0 / attack as f32
        },
        decay_inv: if decay == 0 { 0.0 } else { 1.0 / decay as f32 },
        decay_span: 1.0 - sustain,
        sustain,
        release_frames: release,
        release_inv: if release == 0 {
            0.0
        } else {
            1.0 / release as f32
        },
        depth,
    })
}

/// ⭐ **调制包络归约 ＋ CC 调制**（T-FIX-281B）：先按 CC 探针与力度求八个参数，
#[must_use]
pub fn eg_run_from_with_cc(
    def: &EgDef,
    velocity: u8,
    engine_hz: f32,
    baked: &[BakedCcMod],
    probe: Option<&dyn Fn(u8) -> u8>,
) -> Option<EgRun> {
    let probe = some_or_return!(probe, eg_run_from(def, velocity, engine_hz));
    let pitcheg = matches!(
        def.cc_mods
            .iter()
            .flatten()
            .next()
            .map(|entry| entry.target),
        Some(ModTarget::Pitcheg(_))
    );
    let mut values = [0.0f32; EgParam::COUNT];
    for param in EgParam::ALL {
        let target = if pitcheg {
            ModTarget::Pitcheg(param)
        } else {
            ModTarget::Fileg(param)
        };
        values[param.index()] = cc_value_with_baked_and_vel2(
            def.params.base(param),
            target,
            baked,
            def.vel2[param.index()],
            velocity,
            Some(probe),
        )
        .0;
    }
    eg_run_from_values(&values, engine_hz)
}

/// ⭐ 一族调制包络在一个声部槽上的**持久状态**（池侧存放；镜像 `EnvRun`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EgVoiceState {
    /// 段位字节（`ENV_STAGE_*` ＋ `ENV_RELEASING` 位）。
    pub stage: u8,
    /// 自触发起的帧计数（释放期冻结）。
    pub counter: u32,
    /// note-off 时刻的电平（释放段起点）。
    pub release_from: f32,
    /// fileg 上次调谐到的目标截止（Hz；`-1.0` ＝ 还没调过 —— 目标恒 > 0
    pub last_target: f32,
}

impl EgVoiceState {
    /// 惰性缺省（新槽/退休槽；推进与否由外层在场标记决定，⛔ 不靠值判断）。
    pub const INERT: EgVoiceState = EgVoiceState {
        stage: ENV_STAGE_IDLE,
        counter: 0,
        release_from: 0.0,
        last_target: -1.0,
    };
}

/// ⭐ 一族调制包络的**逐块运行束**（镜像 [`EnvRun`] 的自有状态形制）。
#[derive(Debug, Clone, Copy)]
pub struct ModEgRun {
    /// 帧口径形状（本块重建，束内不变）。
    run: EgRun,
    /// 段位字节（`ENV_STAGE_*` ＋ `ENV_RELEASING` 位）。
    pub(super) stage: u8,
    /// 自触发起的帧计数（释放期冻结，与 [`EnvRun`] 同款）。
    counter: u32,
    /// note-off 帧或释放 epoch（语义由段位的释放位决定）。
    frame: u64,
    /// 本束的引擎绝对帧基（逐块由调用方给；离线/摊平是本地基）。
    abs_base: u64,
    /// note-off 时刻的电平（释放段的起点；进释放那一帧捕获，之后不变）。
    release_from: f32,
    /// ⭐ fileg 上次实际调谐到的目标截止（Hz；`-1.0` ＝ 还没调过）。
    last_target: f32,
}

impl ModEgRun {
    /// 构造（触发/逐块一次；⛔ 不在逐样本路径上）。全新声部用：
    pub(crate) const fn new(run: EgRun, frame: u64, abs_base: u64) -> Self {
        ModEgRun {
            run,
            stage: ENV_STAGE_IDLE,
            counter: 0,
            frame,
            abs_base,
            release_from: 0.0,
            last_target: -1.0,
        }
    }

    /// 从池侧状态组装本块的运行束（段位/计数/释放起点/调谐点全保留；
    pub(crate) const fn from_state(
        run: EgRun,
        state: EgVoiceState,
        frame: u64,
        abs_base: u64,
    ) -> Self {
        ModEgRun {
            run,
            stage: state.stage,
            counter: state.counter,
            frame,
            abs_base,
            release_from: state.release_from,
            last_target: state.last_target,
        }
    }

    /// 把跨块状态写回池侧（逐块一次；与 [`EnvRun::write_back`] 同形）。
    pub(crate) fn write_back(&self, state: &mut EgVoiceState) {
        state.stage = self.stage;
        state.counter = self.counter;
        state.release_from = self.release_from;
        state.last_target = self.last_target;
    }

    /// 本束的形状（诊断/判据用）。
    #[must_use]
    pub const fn run(&self) -> &EgRun {
        &self.run
    }

    /// 调制深度（音分；逐样本合成偏移时读）。
    #[must_use]
    pub const fn depth(&self) -> f32 {
        self.run.depth
    }

    /// 本束第一帧的引擎绝对帧（逐样本的绝对帧 ＝ 它 ＋ 已写帧数）。
    #[must_use]
    pub const fn abs_base(&self) -> u64 {
        self.abs_base
    }

    /// fileg 上次调谐到的目标截止（`-1.0` ＝ 未调过）。
    #[must_use]
    pub const fn last_target(&self) -> f32 {
        self.last_target
    }

    /// 记下 fileg 本次调谐到的目标截止。
    pub fn set_last_target(&mut self, hz: f32) {
        self.last_target = hz;
    }

    /// ⭐ **推进一帧并给出该帧的电平**（镜像 [`EnvRun::advance`] 的判定次序，
    pub fn advance(&mut self, abs_frame: u64) -> f32 {
        let t = self.counter;
        let mut byte = self.stage;
        if byte == ENV_STAGE_IDLE {
            byte = ENV_STAGE_ATTACK;
        }
        if byte & ENV_RELEASING == 0 {
            byte = eg_held_stage_byte(&self.run, t);
            if abs_frame >= self.frame {
                byte |= ENV_RELEASING;
                self.frame = abs_frame;
                self.release_from = self.run.level_at(byte, t);
            }
        }
        let level = if byte & ENV_RELEASING != 0 {
            self.run
                .release_level(self.release_from, abs_frame.saturating_sub(self.frame))
        } else {
            self.run.level_at(byte, t)
        };
        if byte & ENV_RELEASING == 0 {
            self.counter = t.saturating_add(1);
        }
        self.stage = byte;
        level
    }
}

/// ⭐ 一段渲染里两族调制包络的运行束（[`mix_span_into`] 的入参束）。
#[derive(Debug, Clone, Copy)]
pub struct EgSpan {
    /// 滤波包络运行束。
    pub fil: Option<ModEgRun>,
    /// 音高包络运行束。
    pub pitch: Option<ModEgRun>,
    /// fileg 的基准截止（Hz；`fil` 在场时才有意义）。
    pub base_cutoff_hz: f32,
}

impl EgSpan {
    /// 两族都缺席（无 `fileg_*` / `pitcheg_*` 的区域走这条 ⇒ 逐位不变）。
    pub const NONE: EgSpan = EgSpan {
        fil: None,
        pitch: None,
        base_cutoff_hz: 0.0,
    };
}
