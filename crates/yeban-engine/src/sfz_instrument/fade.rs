//! SFZ `off_curve` 折线淡出斜坡与逐样本包络运行态。

use yeban_sfz::voice_pool::STEAL_FADE_FLOOR;

use super::envelope::{
    AmpegRun, ENV_RELEASING, ENV_STAGE_ATTACK, ENV_STAGE_IDLE, env_held_stage_byte,
};
use super::voice_pool::SfzVoice;

/// ⭐ **stage 29**：曲线族折线的**段数**（`off_curve` 的 `0` / `1` / `2` 共用）。
pub const FADE_KNOTS: usize = 12;

/// 折线的一段：`gain(r) = gain + slope · (r − residual)`。
#[derive(Clone, Copy, Debug, PartialEq)]
struct FadeKnot {
    /// 这一段的**下**端点（`r ∈ [0, 1]`；升序 ⇒ 查段是"从高往低走指针"）。
    residual: f32,
    /// `gain(residual)` —— 触发期用闭式解算出的**精确**端点值。
    pub(super) gain: f32,
    /// 这一段在 `r` 方向的斜率（相邻两段在端点处**共用**同一个精确值 ⇒ 折线连续）。
    slope: f32,
}

/// 未使用的段（`FadeRamp::NONE` / 线性 / 静态 / vendor 四族都填这一份）。
const EMPTY_KNOT: FadeKnot = FadeKnot {
    residual: 1.0,
    gain: 1.0,
    slope: 0.0,
};

/// ⭐ **stage 29**：`off_curve` 的三族曲线（`0` / `1` / `2`）。
#[derive(Clone, Copy, Debug, PartialEq)]
enum FadeFamily {
    /// `off_curve=0`：`x^n`，`n` ＝ [`power_exponent`] 映射后的指数。
    Power(f32),
    /// `off_curve=1`：`n^x`，`n` ＝ 底数（见 [`exponential_base`]）。
    Exponential(f32),
    /// `off_curve=2`：对数族，`k` ＝ 曲线系数（见 [`logarithmic_k`]）。
    Logarithmic(f32),
}

impl FadeFamily {
    /// 某个归一化剩余量 `r` 上的**闭式**增益（只在触发期与判据里调用）。
    fn gain_at(self, r: f32) -> f32 {
        let r = r.clamp(0.0, 1.0);
        match self {
            Self::Power(exponent) => {
                let elapsed = 1.0 - r;
                1.0 - libm::pow(f64::from(elapsed), f64::from(exponent)) as f32
            }
            Self::Exponential(base) => {
                if (base - 1.0).abs() < 1e-3 {
                    return r;
                }
                let numerator = libm::pow(f64::from(base), f64::from(r)) as f32 - 1.0;
                numerator / (base - 1.0)
            }
            Self::Logarithmic(k) => {
                if k.abs() < 1e-6 {
                    return r;
                }
                libm::log(1.0 + f64::from(k) * f64::from(r)) as f32
                    / libm::log(1.0 + f64::from(k)) as f32
            }
        }
    }
}

/// `off_shape` → `off_curve=0` 的指数 `n`。
fn power_exponent(off_shape: f32) -> f32 {
    let exponent = if off_shape > 0.0 {
        off_shape
    } else if off_shape < 0.0 {
        1.0 / -off_shape
    } else {
        1.0
    };
    exponent.clamp(1.0 / 64.0, 64.0)
}

/// `off_shape` → `off_curve=1` 的底数 `n`（`n^x` 里的 `n`）。
fn exponential_base(off_shape: f32) -> f32 {
    off_shape.abs().clamp(1e-3, 1000.0)
}

/// `off_shape` → `off_curve=2` 的对数系数 `k`（取绝对值，同上一条理由）。
fn logarithmic_k(off_shape: f32) -> f32 {
    off_shape.abs().clamp(1e-6, 1_000_000.0)
}

/// **把一族曲线采样成折线**（触发期一次；⛔ 实时路径不调用）。
fn build_knots(family: FadeFamily) -> [FadeKnot; FADE_KNOTS] {
    let mut bounds = [0.0f32; FADE_KNOTS + 1];
    bounds[1] = 1.0;
    let mut segments = 1usize;
    while segments < FADE_KNOTS {
        let mut worst = 0usize;
        let mut worst_at = 0.5f32;
        let mut worst_error = -1.0f32;
        for index in 0..segments {
            let low = bounds[index];
            let high = bounds[index + 1];
            let low_gain = family.gain_at(low);
            let span_gain = family.gain_at(high) - low_gain;
            for fraction in [0.25f32, 0.5, 0.75] {
                let at = low + fraction * (high - low);
                let chord = low_gain + fraction * span_gain;
                let error = (family.gain_at(at) - chord).abs();
                if error > worst_error {
                    worst_error = error;
                    worst = index;
                    worst_at = at;
                }
            }
        }
        for index in (worst + 1..=segments).rev() {
            bounds[index + 1] = bounds[index];
        }
        bounds[worst + 1] = worst_at;
        segments += 1;
    }
    let mut knots = [EMPTY_KNOT; FADE_KNOTS];
    for index in 0..FADE_KNOTS {
        let low = bounds[index];
        let high = bounds[index + 1];
        let gain = family.gain_at(low);
        knots[index] = FadeKnot {
            residual: low,
            gain,
            slope: (family.gain_at(high) - gain) / (high - low),
        };
    }
    knots
}

/// ⭐ **窃取淡出的一段斜坡**（逐帧推进；`Copy`、定长、⛔ 无指针）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FadeRamp {
    /// 是否仍在淡出（`false` ⇒ [`Self::NONE`] 语义，逐帧增益恒 `1.0`）。
    pub(super) fading: bool,
    /// 淡出**形状**（见 [`Self::shape`] 的常量表）。
    shape: u8,
    /// 剩余淡出帧数（`fading == true` 时恒 `>= 1`）。
    remaining: u32,
    /// 当前逐帧增益（非淡出恒 `1.0`）。
    pub(super) gain: f32,
    /// vendor 指数族每帧乘的衰减因子 `FLOOR^(1/N)`（触发期算好 ⇒ ⛔ 逐样本无 `powf`）。
    decay: f32,
    /// 线性族每帧减 `1/N`；曲线族由它拿 `r = remaining × (1/N)`。
    step: f32,
    /// 曲线族：当前所在的折线段（**从高往低**走，`r` 单调减）。
    knot: u8,
    /// 曲线族：折线（`FADE_KNOTS` 段，`residual` 升序）。
    knots: [FadeKnot; FADE_KNOTS],
}

/// `FadeRamp::shape` 的取值（⛔ 不是 `off_curve` 原值：那是**族**，这里只是**求值方式**）。
impl FadeRamp {
    /// vendor 指数族（`off_curve = 10` 与其余未列出的值）：既有口径，逐位不变。
    const SHAPE_VENDOR: u8 = 0;
    /// 线性（`off_curve = -1`）。
    const SHAPE_LINEAR: u8 = 1;
    /// 静态（`off_curve = -2`）。
    const SHAPE_STATIC: u8 = 2;
    /// `off_curve = 0` / `1` / `2` 三族（折线求值）。
    const SHAPE_CURVED: u8 = 3;
}

impl FadeRamp {
    /// **不淡出**（`decay == 1.0` ⇒ 逐帧乘法是恒等）。
    pub const NONE: Self = Self {
        fading: false,
        shape: 0,
        remaining: 0,
        gain: 1.0,
        decay: 1.0,
        step: 0.0,
        knot: 0,
        knots: [EMPTY_KNOT; FADE_KNOTS],
    };

    /// 按**帧数**构造一段 3 ms 指数淡出；`frames == 0` ⇒ [`Self::NONE`]（硬窃取）。
    #[must_use]
    pub fn new(frames: u32) -> Self {
        Self::new_shaped(frames, 10, 0.0)
    }

    /// ⭐ **stage 29**：按 `off_curve` **与 `off_shape`** 构造一段 `frames` 长的淡出。
    #[must_use]
    pub fn new_shaped(frames: u32, off_curve: i32, off_shape: f32) -> Self {
        if frames == 0 {
            return Self::NONE;
        }
        let family = match off_curve {
            -1 => None,
            -2 => None,
            0 => Some(FadeFamily::Power(power_exponent(off_shape))),
            1 => Some(FadeFamily::Exponential(exponential_base(off_shape))),
            2 => Some(FadeFamily::Logarithmic(logarithmic_k(off_shape))),
            _ => None,
        };
        match (off_curve, family) {
            (-1, _) => Self {
                fading: true,
                shape: Self::SHAPE_LINEAR,
                remaining: frames,
                gain: 1.0,
                decay: 0.0,
                step: 1.0 / frames as f32,
                knot: 0,
                knots: [EMPTY_KNOT; FADE_KNOTS],
            },
            (-2, _) => Self {
                fading: true,
                shape: Self::SHAPE_STATIC,
                remaining: frames,
                gain: 1.0,
                decay: 0.0,
                step: 0.0,
                knot: 0,
                knots: [EMPTY_KNOT; FADE_KNOTS],
            },
            (_, Some(family)) => {
                let knots = build_knots(family);
                Self {
                    fading: true,
                    shape: Self::SHAPE_CURVED,
                    remaining: frames,
                    gain: 1.0,
                    decay: 0.0,
                    step: 1.0 / frames as f32,
                    knot: (FADE_KNOTS - 1) as u8,
                    knots,
                }
            }
            _ => Self {
                fading: true,
                shape: Self::SHAPE_VENDOR,
                remaining: frames,
                gain: 1.0,
                decay: libm::pow(f64::from(STEAL_FADE_FLOOR), 1.0 / f64::from(frames)) as f32,
                step: 0.0,
                knot: 0,
                knots: [EMPTY_KNOT; FADE_KNOTS],
            },
        }
    }

    /// 是否仍在淡出（`false` ⇒ 未淡出**或**已走完）。
    #[must_use]
    pub const fn is_fading(&self) -> bool {
        self.fading
    }

    /// 当前逐帧增益（非淡出恒 `1.0`；⭐ stage 19 的判据读它）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 剩余淡出帧数（非淡出恒 `0`）。
    #[must_use]
    pub const fn remaining(&self) -> u32 {
        self.remaining
    }

    /// ⭐ **stage 29 判据读它**：当前形状来自哪一族求值方式。
    #[must_use]
    pub const fn shape(&self) -> u8 {
        self.shape
    }

    /// 推进一帧；返回 `false` 表示**淡出已走完**（调用方应交出剩余帧）。
    pub(super) fn advance(&mut self) -> bool {
        self.remaining = self.remaining.saturating_sub(1);
        match self.shape {
            1 => self.gain -= self.step,
            2 => {}
            3 => {
                let residual = self.remaining as f32 * self.step;
                let mut index = usize::from(self.knot);
                while index > 0 && residual < self.knots[index].residual {
                    index -= 1;
                }
                self.knot = index as u8;
                let knot = self.knots[index];
                self.gain = (knot.gain + knot.slope * (residual - knot.residual)).max(0.0);
            }
            _ => self.gain *= self.decay,
        }
        if self.remaining == 0 {
            self.gain = 0.0;
            self.fading = false;
            false
        } else {
            true
        }
    }
}

/// ⭐ **逐样本包络的运行时束**（任务单 `#92`）：把"**每声部**的推进状态"、
pub(crate) struct EnvRun {
    /// 段位（[`ENV_STAGE_IDLE`] / 四个段 / ＋释放位 / ＋等回绕位）。
    stage: u8,
    /// 段内计数：**自触发起的帧数**（进入释放/等回绕后**冻结**在 `t_off`）。
    counter: u32,
    /// 每块由区域求得的帧口径参数。
    run: AmpegRun,
    /// 未进释放 ⇒ note-off 帧；已进释放 ⇒ 释放 epoch（见类型文档）。
    frame: u64,
    /// 本块 `out[0]` 的**引擎绝对帧**（释放进度靠它算）。
    pub(super) abs_base: u64,
    /// 该区域的 note-off 之后是否**继续循环**（`loop_continuous` **且**窗口有效）。
    loop_during_release: bool,
}

impl EnvRun {
    /// ⭐ 构造（逐块一次；⛔ 不在逐样本路径上）。
    pub(crate) const fn new(
        run: AmpegRun,
        stage: u8,
        counter: u32,
        frame: u64,
        abs_base: u64,
        loop_during_release: bool,
    ) -> Self {
        EnvRun {
            stage,
            counter,
            run,
            frame,
            abs_base,
            loop_during_release,
        }
    }

    /// ⭐ **本帧允不允许回绕**（[`mix_span_into`] 回绕闸门的**唯一**判据）。
    pub(super) fn may_wrap(&self, abs_frame: u64) -> bool {
        if self.loop_during_release {
            return true;
        }
        self.stage & ENV_RELEASING == 0 && abs_frame < self.frame
    }

    /// ⭐ **推进一帧并给出该帧的包络增益**；`None` ＝ 包络**已归零**
    pub(super) fn advance(&mut self, abs_frame: u64) -> Option<f32> {
        let t = self.counter;
        let mut byte = self.stage;
        if byte == ENV_STAGE_IDLE {
            byte = ENV_STAGE_ATTACK;
        }
        if byte & ENV_RELEASING == 0 {
            byte = env_held_stage_byte(&self.run, t);
            if abs_frame >= self.frame {
                byte |= ENV_RELEASING;
                self.frame = abs_frame;
            }
        }
        let level = if byte & ENV_RELEASING != 0 {
            match self.run.release_scale(abs_frame.saturating_sub(self.frame)) {
                Some(scale) => self.run.level_at(byte, t) * scale,
                None => 0.0,
            }
        } else {
            self.run.level_at(byte, t)
        };
        if byte & ENV_RELEASING == 0 {
            self.counter = t.saturating_add(1);
        }
        self.stage = byte;
        if level > 0.0 || byte & ENV_RELEASING == 0 {
            Some(level)
        } else {
            None
        }
    }

    /// ⭐ 把推进状态写回声部的三个字段（逐块一次）。
    pub(super) fn write_back(self, voice: &mut SfzVoice) {
        voice.env_stage = self.stage;
        voice.env_counter = self.counter;
        voice.end_sample = self.frame;
    }
}
