//! SFZ v2 的 `egN_*`（flex envelope）里**只服务 portamento 的那一支**。

use crate::error::SfzError;
use crate::parser::Warning;
use std::sync::Arc;

/// portamento 用哪一路 key-delta 输入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PitchEgSource {
    /// `egN_pitch_oncc140`：CC140 ＝ 当前音 − 上一个音（**有符号**半音差）。
    KeyDelta,
    /// `egN_pitch_oncc141`：CC141 ＝ |当前音 − 上一个音|（上行与下行同向）。
    KeyDeltaAbsolute,
}

/// 一条 `egN_time1_onccY` 调制项：有效 `time1` ＝
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchEgTimeCc {
    /// 调制源 CC 号（0..=127）。
    pub cc: u8,
    /// CC=127 时叠加的秒数；负值可缩短。
    pub seconds_per_full_scale: f32,
}

/// 一条 **pitch 专用**的 flex envelope（`egN_*` 的最小子集）。
#[derive(Debug, Clone, PartialEq)]
pub struct PitchEg {
    /// `egN_level0`：包络**起点**电平（`-1..1`）。
    pub level0: f32,
    /// `egN_level1`：第一段**终点**电平（`-1..1`）。
    pub level1: f32,
    /// `egN_time1`：`level0 → level1` 的时长（**秒**，`0` ＝ 立即到达）。
    pub time1: f32,
    /// `egN_pitch_oncc140|141` 的深度（**cents / 半音**；扩展页原文的 `100`）。
    pub depth: f32,
    /// 用哪一路 key-delta。
    pub source: PitchEgSource,
    /// `egN_time1_onccY` 归约表（空/`None` ＝ 只认静态 `time1`）。
    time1_ccs: Option<Arc<Vec<PitchEgTimeCc>>>,
}

impl PitchEg {
    /// ARIA 的 flex envelope 编号上界（`eg1_*` … `eg6_*`）。
    pub const MAX_INDEX: u8 = 6;

    /// `egN_timeX` 的取值上界（秒）。与 `ampeg_*` 各段的 `0 to 100` 同域。
    pub const MAX_TIME_SECONDS: f32 = 100.0;

    /// 组装一条 pitch envelope（**不做**任何"是否透明"的判断）。
    #[must_use]
    pub const fn new(
        level0: f32,
        level1: f32,
        time1: f32,
        depth: f32,
        source: PitchEgSource,
    ) -> Self {
        Self {
            level0,
            level1,
            time1,
            depth,
            source,
            time1_ccs: None,
        }
    }

    /// 挂上 `egN_time1_onccY` 归约表（`None`/空 ⇒ 只认静态 `time1`）。
    #[must_use]
    fn with_time1_ccs(mut self, ccs: Vec<PitchEgTimeCc>) -> Self {
        if !ccs.is_empty() {
            self.time1_ccs = Some(Arc::new(ccs));
        }
        self
    }

    /// **按当前 CC 求有效 `time1`**（秒）：`time1 + Σ(delta × CC/127)`，夹到
    #[must_use]
    pub fn time1_at(&self, cc: Option<&dyn Fn(u8) -> u8>) -> f32 {
        let mut seconds = self.time1;
        if let Some(probe) = cc
            && let Some(mods) = &self.time1_ccs
        {
            for modulation in mods.iter() {
                seconds +=
                    modulation.seconds_per_full_scale * f32::from(probe(modulation.cc)) / 127.0;
            }
        }
        seconds.clamp(0.0, Self::MAX_TIME_SECONDS)
    }

    /// **包络电平**：自触发起 `seconds` 秒时的输出（`-1..1`）。
    #[must_use]
    pub fn level_at(&self, seconds: f32) -> f32 {
        if self.time1 <= 0.0 {
            return self.level1;
        }
        if seconds.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) {
            return self.level0;
        }
        if seconds >= self.time1 {
            return self.level1;
        }
        self.level0 + (self.level1 - self.level0) * (seconds / self.time1)
    }

    /// **音高偏移**（音分）：`level_at(seconds) × depth × key_delta`。
    #[must_use]
    pub fn cents_at(&self, seconds: f32, key_delta: f32) -> f32 {
        self.level_at(seconds) * self.depth * key_delta
    }

    /// 该包络是否**恒不改变音高**（深度 0 或两段电平都为 0）。
    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.depth == 0.0 || (self.level0 == 0.0 && self.level1 == 0.0)
    }
}

/// 解析 `egN_*` 里**带 `pitch_oncc140|141`** 的那一条；返回 `None` ＝ 该区域没有 pitch 包络。
pub(crate) fn read_pitch_eg<'a>(
    scopes: &crate::instrument::Scopes<'_, 'a>,
    warnings: &mut Vec<Warning>,
) -> Result<Option<PitchEg>, SfzError> {
    for index in 1..=PitchEg::MAX_INDEX {
        let names140 = eg_spellings(index, "pitch_oncc140");
        let names141 = eg_spellings(index, "pitch_oncc141");
        let (source, depth_value, opcode) = match scope_value_any(scopes, &names140) {
            Some((value, name)) => (PitchEgSource::KeyDelta, value, name),
            None => match scope_value_any(scopes, &names141) {
                Some((value, name)) => (PitchEgSource::KeyDeltaAbsolute, value, name),
                None => continue,
            },
        };
        let depth = read_depth_value(depth_value, opcode, scopes.line, warnings)?;
        let level0 =
            read_f32_any(scopes, &eg_spellings(index, "level0"), -1.0, 1.0)?.unwrap_or(0.0);
        let level1 =
            read_f32_any(scopes, &eg_spellings(index, "level1"), -1.0, 1.0)?.unwrap_or(0.0);
        let time1 = read_f32_any(
            scopes,
            &eg_spellings(index, "time1"),
            0.0,
            PitchEg::MAX_TIME_SECONDS,
        )?
        .unwrap_or(0.0);
        let time1_ccs = read_time1_ccs(scopes, index)?;
        return Ok(Some(
            PitchEg::new(level0, level1, time1, depth, source).with_time1_ccs(time1_ccs),
        ));
    }
    Ok(None)
}

/// 归约 `egN_time1_onccY`（两种拼写）：按 CC 号升序，同一 CC 高作用域/后写胜出。
fn read_time1_ccs(
    scopes: &crate::instrument::Scopes<'_, '_>,
    index: u8,
) -> Result<Vec<PitchEgTimeCc>, SfzError> {
    let mut ccs = Vec::new();
    for cc in 0..=127u8 {
        let names = eg_spellings(index, &format!("time1_oncc{cc}"));
        if let Some(seconds) = read_f32_any(
            scopes,
            &names,
            -PitchEg::MAX_TIME_SECONDS,
            PitchEg::MAX_TIME_SECONDS,
        )? && seconds != 0.0
        {
            ccs.push(PitchEgTimeCc {
                cc,
                seconds_per_full_scale: seconds,
            });
        }
    }
    Ok(ccs)
}

/// 同一个 `eg` 编号的两种 ARIA 拼写：`eg6_*`（规范）与 `eg06_*`（两位补零）。
fn eg_spellings(index: u8, suffix: &str) -> [String; 2] {
    [
        format!("eg{index}_{suffix}"),
        format!("eg0{index}_{suffix}"),
    ]
}

/// 在 `region → group → master → global` 里查一个**动态名** opcode 的原始取值。
fn scope_value_any<'m, 'a, 'n>(
    scopes: &'m crate::instrument::Scopes<'_, 'a>,
    names: &'n [String; 2],
) -> Option<(&'m std::borrow::Cow<'a, str>, &'n str)> {
    for name in names {
        scopes.note_consumed(name);
    }
    for map in [scopes.region, scopes.group, scopes.master, scopes.global] {
        for name in names {
            if let Some(value) = map.get(name.as_str()) {
                return Some((value, name.as_str()));
            }
        }
    }
    None
}

/// 读 `egN_pitch_oncc140|141` 的**深度**（已解析原文）：非有限 ⇒
fn read_depth_value(
    value: &str,
    opcode: &str,
    line: usize,
    warnings: &mut Vec<Warning>,
) -> Result<f32, SfzError> {
    let parsed = value.parse::<f32>().map_err(|_| SfzError::InvalidFloat {
        line,
        opcode: opcode.to_string(),
        value: value.to_string(),
    })?;
    if !parsed.is_finite() {
        return Err(SfzError::FloatOutOfRange {
            line,
            opcode: opcode.to_string(),
            value: parsed,
            min: -9600.0,
            max: 9600.0,
        });
    }
    if (-9600.0..=9600.0).contains(&parsed) {
        return Ok(parsed);
    }
    let clamped = parsed.clamp(-9600.0, 9600.0);
    warnings.push(Warning::ClampedModulationDepth {
        line,
        opcode: opcode.to_string(),
        value: format!("{parsed}"),
        clamped: format!("{clamped}"),
    });
    Ok(clamped)
}

/// 读一个浮点 opcode（`None` ＝ 两个拼写、四个作用域都没写）。
fn read_f32_any(
    scopes: &crate::instrument::Scopes<'_, '_>,
    names: &[String; 2],
    min: f32,
    max: f32,
) -> Result<Option<f32>, SfzError> {
    let Some((value, name)) = scope_value_any(scopes, names) else {
        return Ok(None);
    };
    let parsed = value.parse::<f32>().map_err(|_| SfzError::InvalidFloat {
        line: scopes.line,
        opcode: name.to_string(),
        value: value.to_string(),
    })?;
    if !parsed.is_finite() || parsed < min || parsed > max {
        return Err(SfzError::FloatOutOfRange {
            line: scopes.line,
            opcode: name.to_string(),
            value: parsed,
            min,
            max,
        });
    }
    Ok(Some(parsed))
}
