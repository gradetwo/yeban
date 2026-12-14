//! ⭐ **LFO 三族 + 可分配 LFO**（`amplfo_*` / `fillfo_*` / `pitchlfo_*` 与

/// ⭐ **可分配 LFO 的波形**（`lfoN_wave`，SFZ v2 编号）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LfoWave {
    /// 0：三角波。
    Triangle,
    /// 1：正弦波（规范缺省；v1 三族也用它，见模块文档）。
    Sine,
    /// 2：75% 占空比脉冲。
    Pulse75,
    /// 3：方波（50% 占空比）。
    Square,
    /// 4：25% 占空比脉冲。
    Pulse25,
    /// 5：12.5% 占空比脉冲。
    Pulse12_5,
    /// 6：上行锯齿。
    SawUp,
    /// 7：下行锯齿。
    SawDown,
}

impl LfoWave {
    /// 规范缺省（`lfoN_wave` Default = 1 ＝ sine）。
    pub const DEFAULT: Self = Self::Sine;

    /// 按 SFZ v2 编号取波形；编号不在 0..=7 ⇒ `None`（调用方响亮报错）。
    #[must_use]
    pub const fn from_index(index: i64) -> Option<Self> {
        match index {
            0 => Some(Self::Triangle),
            1 => Some(Self::Sine),
            2 => Some(Self::Pulse75),
            3 => Some(Self::Square),
            4 => Some(Self::Pulse25),
            5 => Some(Self::Pulse12_5),
            6 => Some(Self::SawUp),
            7 => Some(Self::SawDown),
            _ => None,
        }
    }

    /// 波形在相位 `phase`（周期单位，任意实数、内部取小数部分）处的
    #[must_use]
    pub fn sample(self, phase: f32) -> f32 {
        let p = phase.rem_euclid(1.0);
        match self {
            Self::Sine => (p * core::f32::consts::TAU).sin(),
            Self::Triangle => {
                if p < 0.25 {
                    4.0 * p
                } else if p < 0.75 {
                    2.0 - 4.0 * p
                } else {
                    4.0 * p - 4.0
                }
            }
            Self::Pulse75 => {
                if p < 0.75 {
                    1.0
                } else {
                    -1.0
                }
            }
            Self::Square => {
                if p < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            Self::Pulse25 => {
                if p < 0.25 {
                    1.0
                } else {
                    -1.0
                }
            }
            Self::Pulse12_5 => {
                if p < 0.125 {
                    1.0
                } else {
                    -1.0
                }
            }
            Self::SawUp => 2.0 * p - 1.0,
            Self::SawDown => 1.0 - 2.0 * p,
        }
    }
}

/// ⭐ **一条 CC 调制项**（LFO 专用形状：`cc` 号 + `delta`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LfoCcMod {
    /// MIDI CC 号（0..=127；解析层按既有调制口径接受 0..=255 的写法域
    pub cc: u8,
    /// 调制量（单位随目标：Hz / 音分 / dB）。
    pub delta: f32,
}

/// CC 调制求和的唯一实现（`cc == None` ⇒ 只回基准值，一项算术都不做）。
fn modulated(base: f32, mods: &[LfoCcMod], cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
    let Some(probe) = cc else {
        return base;
    };
    let mut value = base;
    for item in mods {
        value += item.delta * (f32::from(probe(item.cc)) / 127.0);
    }
    value
}

/// ⭐ **v1 LFO 一族的完整定义**（`amplfo_*` / `fillfo_*` / `pitchlfo_*` 共用形状）。
#[derive(Debug, Clone, PartialEq)]
pub struct V1Lfo {
    /// `*_delay`（秒；0..=100，缺省 0）：触发后先不振荡的时长。
    pub delay: f32,
    /// `*_fade`（秒；0..=100，缺省 0）：delay 之后线性淡入到满深度的时长。
    pub fade: f32,
    /// `*_freq`（Hz；0..=20，缺省 0）。
    pub freq: f32,
    /// `*_depth`（amp = dB、fil/pitch = 音分；缺省 0）。
    pub depth: f32,
    /// `*_depthccN` / `*_depth_onccN` 的调制量（按 cc 升序）。
    pub depth_cc: Vec<LfoCcMod>,
    /// `*_freqccN` 的调制量（Hz；按 cc 升序）。
    pub freq_cc: Vec<LfoCcMod>,
    /// `*_depthchanaft`（已解析未消费，见模块文档）。
    pub depth_chanaft: f32,
    /// `*_depthpolyaft`（已解析未消费，见模块文档）。
    pub depth_polyaft: f32,
    /// `*_freqchanaft`（已解析未消费，见模块文档）。
    pub freq_chanaft: f32,
    /// `*_freqpolyaft`（已解析未消费，见模块文档）。
    pub freq_polyaft: f32,
}

impl V1Lfo {
    /// 空定义（该族一个 opcode 都没出现）。
    pub const EMPTY: Self = Self {
        delay: 0.0,
        fade: 0.0,
        freq: 0.0,
        depth: 0.0,
        depth_cc: Vec::new(),
        freq_cc: Vec::new(),
        depth_chanaft: 0.0,
        depth_polyaft: 0.0,
        freq_chanaft: 0.0,
        freq_polyaft: 0.0,
    };

    /// 该族是否**写了任何** opcode（解析层测试与摊平判定用）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::EMPTY
    }

    /// **CC 可消费意义上的透明**：有效 depth 恒为 0 的静态那一半
    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.depth == 0.0 && self.depth_cc.is_empty()
    }

    /// 给定 CC 探针下的有效 depth（aft 支不消费）。
    #[must_use]
    pub fn effective_depth(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        modulated(self.depth, &self.depth_cc, cc)
    }

    /// 给定 CC 探针下的有效 freq（Hz；负值钳到 0 —— 频率不能为负，
    #[must_use]
    pub fn effective_freq(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        modulated(self.freq, &self.freq_cc, cc).max(0.0)
    }

    /// 在触发后 `t` 秒、给定 CC 探针下的**无量纲输出**（-1..=1 × fade 因子）。
    #[must_use]
    pub fn value_at(&self, t: f32, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.sample_at(t, self.effective_freq(cc))
    }

    /// ⭐ **已求值频率版**的 [`Self::value_at`]（引擎逐样本热路径用：
    #[must_use]
    pub fn sample_at(&self, t: f32, freq: f32) -> f32 {
        let elapsed = t - self.delay;
        if elapsed < 0.0 || freq == 0.0 {
            return 0.0;
        }
        self.sample_at_cycles(elapsed, freq * elapsed)
    }

    /// 按累计周期数 `cycles`（相位积分）求值，调制频率时保持相位连续不跳变。
    #[must_use]
    pub fn sample_at_cycles(&self, elapsed: f32, cycles: f32) -> f32 {
        if elapsed < 0.0 {
            return 0.0;
        }
        let wave = LfoWave::Sine.sample(cycles);
        if self.fade > 0.0 {
            wave * (elapsed / self.fade).min(1.0)
        } else {
            wave
        }
    }
}

impl Default for V1Lfo {
    fn default() -> Self {
        Self::EMPTY.clone()
    }
}

/// ⭐ **一台可分配 LFO**（`lfoN_*`；SFZ v2）。
#[derive(Debug, Clone, PartialEq)]
pub struct GenericLfo {
    /// LFO 编号（`lfo01` ⇒ 1、`lfo3` ⇒ 3；按编号升序归约，确定性）。
    pub index: u32,
    /// `lfoN_wave`（缺省 [`LfoWave::DEFAULT`]）。
    pub wave: LfoWave,
    /// `lfoN_freq`（Hz；缺省 0 —— 规格 Default 是 N/A，0 ⇒ 不振荡，
    pub freq: f32,
    /// `lfoN_delay`（秒；缺省 0）。
    pub delay: f32,
    /// `lfoN_fade`（秒；缺省 0 —— 规格 Default 是 N/A，同 `freq` 口径）。
    pub fade: f32,
    /// `lfoN_phase`（周期；0..=1，缺省 0）。
    pub phase: f32,
    /// `lfoN_count`（重复次数；`None` ＝ 未给出 ⇒ 无限）。
    pub count: Option<u32>,
    /// `lfoN_stepX` 的电平表（百分比 -100..100；下标 ＝ X 的数值序）。
    pub steps: Vec<f32>,
    /// `lfoN_pitch`（音分）。
    pub pitch: f32,
    /// `lfoN_cutoff`（音分偏移；类比依据见模块文档）。
    pub cutoff: f32,
    /// `lfoN_resonance`（dB；类比依据见模块文档）。
    pub resonance: f32,
    /// `lfoN_volume`（dB；类比依据见模块文档）。
    pub volume: f32,
    /// `lfoN_pitch_onccX` 调制量（音分，按 cc 升序）。
    pub pitch_oncc: Vec<LfoCcMod>,
    /// `lfoN_cutoff_onccX` 调制量（按 cc 升序）。
    pub cutoff_oncc: Vec<LfoCcMod>,
    /// `lfoN_resonance_onccX` 调制量（按 cc 升序）。
    pub resonance_oncc: Vec<LfoCcMod>,
    /// `lfoN_volume_onccX` 调制量（按 cc 升序）。
    pub volume_oncc: Vec<LfoCcMod>,
    /// `lfoN_freq_onccX` 调制量（Hz，按 cc 升序）。
    pub freq_oncc: Vec<LfoCcMod>,
    /// `lfoN_delay_onccX` 调制量（秒，按 cc 升序）。
    pub delay_oncc: Vec<LfoCcMod>,
    /// `lfoN_fade_onccX` 调制量（秒，按 cc 升序）。
    pub fade_oncc: Vec<LfoCcMod>,
    /// `lfoN_phase_onccX` 调制量（周期，按 cc 升序）。
    pub phase_oncc: Vec<LfoCcMod>,
}

impl GenericLfo {
    /// 一台只有编号的空 LFO（全缺省、无目标）。
    #[must_use]
    pub fn empty(index: u32) -> Self {
        Self {
            index,
            wave: LfoWave::DEFAULT,
            freq: 0.0,
            delay: 0.0,
            fade: 0.0,
            phase: 0.0,
            count: None,
            steps: Vec::new(),
            pitch: 0.0,
            cutoff: 0.0,
            resonance: 0.0,
            volume: 0.0,
            pitch_oncc: Vec::new(),
            cutoff_oncc: Vec::new(),
            resonance_oncc: Vec::new(),
            volume_oncc: Vec::new(),
            freq_oncc: Vec::new(),
            delay_oncc: Vec::new(),
            fade_oncc: Vec::new(),
            phase_oncc: Vec::new(),
        }
    }

    /// **可消费意义上的透明**：四个目标的基准与 oncc 项全缺席
    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.pitch == 0.0
            && self.cutoff == 0.0
            && self.resonance == 0.0
            && self.volume == 0.0
            && self.pitch_oncc.is_empty()
            && self.cutoff_oncc.is_empty()
            && self.resonance_oncc.is_empty()
            && self.volume_oncc.is_empty()
    }

    /// 给定 CC 探针下的有效 freq（Hz，钳到 ≥ 0，口径同 [`V1Lfo::effective_freq`]）。
    #[must_use]
    pub fn effective_freq(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        modulated(self.freq, &self.freq_oncc, cc).max(0.0)
    }

    /// 给定 CC 探针下的有效 delay（秒，钳到 ≥ 0）。
    #[must_use]
    pub fn effective_delay(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        modulated(self.delay, &self.delay_oncc, cc).max(0.0)
    }

    /// 给定 CC 探针下的有效 fade（秒，钳到 ≥ 0）。
    #[must_use]
    pub fn effective_fade(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        modulated(self.fade, &self.fade_oncc, cc).max(0.0)
    }

    /// 给定 CC 探针下的有效 phase（周期，不钳位 —— 波形求值内部取小数部分）。
    #[must_use]
    pub fn effective_phase(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        modulated(self.phase, &self.phase_oncc, cc)
    }

    /// 四个目标在给定 CC 探针下的有效深度：`(pitch 音分, cutoff 音分, resonance dB, volume dB)`。
    #[must_use]
    pub fn effective_targets(&self, cc: Option<&dyn Fn(u8) -> u8>) -> (f32, f32, f32, f32) {
        (
            modulated(self.pitch, &self.pitch_oncc, cc),
            modulated(self.cutoff, &self.cutoff_oncc, cc),
            modulated(self.resonance, &self.resonance_oncc, cc),
            modulated(self.volume, &self.volume_oncc, cc),
        )
    }

    /// 在触发后 `t` 秒、给定 CC 探针下的**无量纲输出**（-1..=1 × fade 因子）。
    #[must_use]
    pub fn value_at(&self, t: f32, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        self.sample_at(
            t,
            self.effective_freq(cc),
            self.effective_delay(cc),
            self.effective_fade(cc),
            self.effective_phase(cc),
        )
    }

    /// ⭐ **已求值参数版**的 [`Self::value_at`]（引擎逐样本热路径用：
    #[must_use]
    pub fn sample_at(&self, t: f32, freq: f32, delay: f32, fade: f32, phase: f32) -> f32 {
        let elapsed = t - delay;
        if elapsed < 0.0 || freq == 0.0 {
            return 0.0;
        }
        self.sample_at_cycles(elapsed, freq * elapsed, fade, phase)
    }

    /// 按累计周期数 `cycles`（相位积分）求值，调制频率时保持相位连续不跳变。
    #[must_use]
    pub fn sample_at_cycles(&self, elapsed: f32, cycles: f32, fade: f32, phase: f32) -> f32 {
        if elapsed < 0.0 {
            return 0.0;
        }
        if let Some(count) = self.count
            && cycles >= count as f32
        {
            return 0.0;
        }
        let phase = phase + cycles;
        let wave = if self.steps.is_empty() {
            self.wave.sample(phase)
        } else {
            let slot = (phase.rem_euclid(1.0) * self.steps.len() as f32) as usize;
            self.steps[slot.min(self.steps.len() - 1)] / 100.0
        };
        if fade > 0.0 {
            wave * (elapsed / fade).min(1.0)
        } else {
            wave
        }
    }
}
