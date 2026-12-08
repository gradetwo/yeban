//! ⭐⭐ **调制包络定义**（`fileg_*` / `pitcheg_*`；SFZ 包络族片，审计 C19／C20）。

use crate::curve::Curve;
use crate::modulation::{
    AMPEG_MOD_CAP, BakedCcMod, BakedCurve, CcMod, ModTarget, ModUnit, cc_value_with_baked_and_vel2,
};

/// ⭐ 调制包络的一个参数（`fileg_*` / `pitcheg_*` 共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EgParam {
    /// `*_delay`（秒）：触发后先停在 `start` 电平的时长。
    Delay,
    /// `*_start`（百分比）：包络的起始／静止电平。
    Start,
    /// `*_attack`（秒）：自 `start` 线性升到 1 的时长。
    Attack,
    /// `*_hold`（秒）：峰值保持时长。
    Hold,
    /// `*_decay`（秒）：自峰值降到 `sustain` 的时长。
    Decay,
    /// `*_sustain`（百分比）：衰减段落点电平（⚠ 规范缺省 **0**）。
    Sustain,
    /// `*_release`（秒）：note-off 后回到 `start` 的时长。
    Release,
    /// `*_depth`（音分，整数）：电平 1.0 对应的总调制量。
    Depth,
}

impl EgParam {
    /// 参数个数（`[T; EgParam::COUNT]` 的下标域 ＝ `0..COUNT`）。
    pub const COUNT: usize = 8;

    /// 全部八个参数（声明序；判据与遍历用）。
    pub const ALL: [Self; 8] = [
        Self::Delay,
        Self::Start,
        Self::Attack,
        Self::Hold,
        Self::Decay,
        Self::Sustain,
        Self::Release,
        Self::Depth,
    ];

    /// 在 [`Self::ALL`] 里的下标（`0..=7`）。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Delay => 0,
            Self::Start => 1,
            Self::Attack => 2,
            Self::Hold => 3,
            Self::Decay => 4,
            Self::Sustain => 5,
            Self::Release => 6,
            Self::Depth => 7,
        }
    }

    /// 不带族前缀的参数名（`fileg_attack` 里的 `attack`；诊断与名字识别用）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Delay => "delay",
            Self::Start => "start",
            Self::Attack => "attack",
            Self::Hold => "hold",
            Self::Decay => "decay",
            Self::Sustain => "sustain",
            Self::Release => "release",
            Self::Depth => "depth",
        }
    }

    /// 按名取参数（名字识别的唯一实现；认不出 ⇒ `None`）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|param| param.name() == name)
    }

    /// 该参数的**单位类别**（后缀政策与之一致，见 [`ModUnit::suffixes`]）。
    #[must_use]
    pub const fn mod_unit(self) -> ModUnit {
        match self {
            Self::Delay | Self::Attack | Self::Hold | Self::Decay | Self::Release => {
                ModUnit::Seconds
            }
            Self::Start | Self::Sustain => ModUnit::Percent,
            Self::Depth => ModUnit::Cents,
        }
    }

    /// `vel2<param>` 调制量的取值域（与主 opcode 的 Modulation 表行同域）。
    #[must_use]
    pub const fn vel2_range(self) -> (f32, f32) {
        match self.mod_unit() {
            ModUnit::Cents => (-12000.0, 12000.0),
            _ => (-100.0, 100.0),
        }
    }
}

/// ⭐ 调制包络的八个**基准值**（解析层的形状；单位见各字段）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EgParams {
    /// `*_delay`（秒；Range 0..=100，Default 0）。
    pub delay: f32,
    /// `*_start`（百分比；Range 0..=100，Default 0）。
    pub start: f32,
    /// `*_attack`（秒；Range 0..=100，Default 0）。
    pub attack: f32,
    /// `*_hold`（秒；Range 0..=100，Default 0）。
    pub hold: f32,
    /// `*_decay`（秒；Range 0..=100，Default 0）。
    pub decay: f32,
    /// `*_sustain`（百分比；Range 0..=100，Default **0**）。
    pub sustain: f32,
    /// `*_release`（秒；Range 0..=100，Default 0）。
    pub release: f32,
    /// `*_depth`（音分；Range −12000..=12000，Default 0；规范 Type ＝ integer，
    pub depth: f32,
}

impl EgParams {
    /// 全缺省（全 0）：没有任何 `fileg_*` / `pitcheg_*` opcode 时的形状。
    pub const TRANSPARENT: Self = Self {
        delay: 0.0,
        start: 0.0,
        attack: 0.0,
        hold: 0.0,
        decay: 0.0,
        sustain: 0.0,
        release: 0.0,
        depth: 0.0,
    };

    /// 取一个参数的基准值（与 [`EgDef::vel2`] 的下标同一套序）。
    #[must_use]
    pub const fn base(&self, param: EgParam) -> f32 {
        match param {
            EgParam::Delay => self.delay,
            EgParam::Start => self.start,
            EgParam::Attack => self.attack,
            EgParam::Hold => self.hold,
            EgParam::Decay => self.decay,
            EgParam::Sustain => self.sustain,
            EgParam::Release => self.release,
            EgParam::Depth => self.depth,
        }
    }
}

/// 一族 CC 调制表的上限（T-FIX-281A）：本表由区域已归约的调制表按族过滤而来，
pub const EG_CC_CAP: usize = AMPEG_MOD_CAP;

/// ⭐ 一族调制包络的完整定义：基准形状 ＋ 力度调制量 ＋ CC 调制表。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EgDef {
    /// 八个基准值。
    pub params: EgParams,
    /// `*_vel2<param>` 的调制量（单位随参数，域见 [`EgParam::vel2_range`]）。
    pub vel2: [Option<f32>; EgParam::COUNT],
    /// 本族的 CC 调制项（[`ModTarget::Fileg`]／[`ModTarget::Pitcheg`]，按
    pub cc_mods: [Option<CcMod>; EG_CC_CAP],
}

impl EgDef {
    /// 空定义（无该族任何 opcode）。
    pub const EMPTY: Self = Self {
        params: EgParams::TRANSPARENT,
        vel2: [None; EgParam::COUNT],
        cc_mods: [None; EG_CC_CAP],
    };

    /// ⭐ **静态透明**：基准全缺省 **且** 力度项一条都没有 **且** CC 项一条都没有
    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.params == EgParams::TRANSPARENT
            && self.vel2.iter().all(Option::is_none)
            && self.cc_mods.iter().all(Option::is_none)
    }

    /// 某参数在给定力度下的**有效值**：`base + vel2 × velocity_scale(velocity)`
    #[must_use]
    pub fn value(&self, param: EgParam, velocity: u8) -> f32 {
        let base = self.params.base(param);
        match self.vel2[param.index()] {
            Some(delta) => base + delta * crate::modulation::velocity_scale(velocity),
            None => base,
        }
    }

    /// 某参数在给定力度 **与 CC 探针** 下的有效值：[`Self::value`] 的 CC 叠加形
    #[must_use]
    pub fn value_with_cc(
        &self,
        param: EgParam,
        velocity: u8,
        probe: &dyn Fn(u8) -> u8,
        mut resolve: impl FnMut(u8) -> Option<Curve>,
    ) -> (f32, usize) {
        let mut baked = [BakedCcMod::EMPTY; EG_CC_CAP];
        let mut count = 0usize;
        let mut target = ModTarget::Fileg(param);
        for entry in self.cc_mods.iter().flatten() {
            let entry_param = match entry.target {
                ModTarget::Fileg(p) | ModTarget::Pitcheg(p) => p,
                _ => continue,
            };
            if entry_param != param {
                continue;
            }
            if count == 0 {
                target = entry.target;
            }
            baked[count] = BakedCcMod {
                target: entry.target,
                cc: entry.cc,
                delta: entry.delta,
                curve: resolve(entry.curve)
                    .map_or(BakedCurve::UNRESOLVED, |curve| BakedCurve::bake(&curve)),
            };
            count += 1;
        }
        cc_value_with_baked_and_vel2(
            self.params.base(param),
            target,
            &baked[..count],
            self.vel2[param.index()],
            velocity,
            Some(probe),
        )
    }
}

impl Default for EgDef {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Default for EgParams {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}
