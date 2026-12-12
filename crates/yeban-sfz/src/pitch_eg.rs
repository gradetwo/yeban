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

const EG_PITCH_140: [[&str; 2]; 6] = [
    ["eg1_pitch_oncc140", "eg01_pitch_oncc140"],
    ["eg2_pitch_oncc140", "eg02_pitch_oncc140"],
    ["eg3_pitch_oncc140", "eg03_pitch_oncc140"],
    ["eg4_pitch_oncc140", "eg04_pitch_oncc140"],
    ["eg5_pitch_oncc140", "eg05_pitch_oncc140"],
    ["eg6_pitch_oncc140", "eg06_pitch_oncc140"],
];

const EG_PITCH_141: [[&str; 2]; 6] = [
    ["eg1_pitch_oncc141", "eg01_pitch_oncc141"],
    ["eg2_pitch_oncc141", "eg02_pitch_oncc141"],
    ["eg3_pitch_oncc141", "eg03_pitch_oncc141"],
    ["eg4_pitch_oncc141", "eg04_pitch_oncc141"],
    ["eg5_pitch_oncc141", "eg05_pitch_oncc141"],
    ["eg6_pitch_oncc141", "eg06_pitch_oncc141"],
];

const EG_LEVEL0: [[&str; 2]; 6] = [
    ["eg1_level0", "eg01_level0"],
    ["eg2_level0", "eg02_level0"],
    ["eg3_level0", "eg03_level0"],
    ["eg4_level0", "eg04_level0"],
    ["eg5_level0", "eg05_level0"],
    ["eg6_level0", "eg06_level0"],
];

const EG_LEVEL1: [[&str; 2]; 6] = [
    ["eg1_level1", "eg01_level1"],
    ["eg2_level1", "eg02_level1"],
    ["eg3_level1", "eg03_level1"],
    ["eg4_level1", "eg04_level1"],
    ["eg5_level1", "eg05_level1"],
    ["eg6_level1", "eg06_level1"],
];

const EG_TIME1: [[&str; 2]; 6] = [
    ["eg1_time1", "eg01_time1"],
    ["eg2_time1", "eg02_time1"],
    ["eg3_time1", "eg03_time1"],
    ["eg4_time1", "eg04_time1"],
    ["eg5_time1", "eg05_time1"],
    ["eg6_time1", "eg06_time1"],
];

const EG_TIME1_ONCC_PREFIX: [[&str; 2]; 6] = [
    ["eg1_time1_oncc", "eg01_time1_oncc"],
    ["eg2_time1_oncc", "eg02_time1_oncc"],
    ["eg3_time1_oncc", "eg03_time1_oncc"],
    ["eg4_time1_oncc", "eg04_time1_oncc"],
    ["eg5_time1_oncc", "eg05_time1_oncc"],
    ["eg6_time1_oncc", "eg06_time1_oncc"],
];

/// 解析 `egN_*` 里**带 `pitch_oncc140|141`** 的那一条；返回 `None` ＝ 该区域没有 pitch 包络。
pub(crate) fn read_pitch_eg<'a>(
    scopes: &crate::instrument::Scopes<'_, 'a>,
    warnings: &mut Vec<Warning>,
) -> Result<Option<PitchEg>, SfzError> {
    if !scopes.combined_mask.has_eg() {
        return Ok(None);
    }
    for slot in 0..usize::from(PitchEg::MAX_INDEX) {
        let (source, depth_value, opcode) = match scope_value_any(scopes, &EG_PITCH_140[slot]) {
            Some((value, name)) => (PitchEgSource::KeyDelta, value, name),
            None => match scope_value_any(scopes, &EG_PITCH_141[slot]) {
                Some((value, name)) => (PitchEgSource::KeyDeltaAbsolute, value, name),
                None => continue,
            },
        };
        let depth = read_depth_value(depth_value, opcode, scopes.line, warnings)?;
        let level0 = read_f32_any(scopes, &EG_LEVEL0[slot], -1.0, 1.0)?.unwrap_or(0.0);
        let level1 = read_f32_any(scopes, &EG_LEVEL1[slot], -1.0, 1.0)?.unwrap_or(0.0);
        let time1 =
            read_f32_any(scopes, &EG_TIME1[slot], 0.0, PitchEg::MAX_TIME_SECONDS)?.unwrap_or(0.0);
        let time1_ccs = read_time1_ccs(scopes, slot)?;
        return Ok(Some(
            PitchEg::new(level0, level1, time1, depth, source).with_time1_ccs(time1_ccs),
        ));
    }
    Ok(None)
}

/// 归约 `egN_time1_onccY`（两种拼写）：按 CC 号升序，同一 CC 高作用域/规范拼写胜出。
fn read_time1_ccs(
    scopes: &crate::instrument::Scopes<'_, '_>,
    slot: usize,
) -> Result<Vec<PitchEgTimeCc>, SfzError> {
    let [canonical_prefix, padded_prefix] = EG_TIME1_ONCC_PREFIX[slot];
    let mut winners: [Option<(&str, &str)>; 128] = [None; 128];
    let mut any_winner = false;
    for (map, mask) in [
        (scopes.global, &scopes.global_mask),
        (scopes.master, &scopes.master_mask),
        (scopes.group, &scopes.group_mask),
        (scopes.region, &scopes.region_mask),
    ] {
        if !mask.has_eg() {
            continue;
        }
        // 先扫补零拼写 `eg0N_`，再扫规范拼写 `egN_`，使同作用域内规范拼写胜出（与原 `names[0]` 优先一致）。
        for prefix in [padded_prefix, canonical_prefix] {
            for (name, value) in map.prefix_range(prefix) {
                let name_str = name.as_ref();
                let Some(digits) = name_str.strip_prefix(prefix) else {
                    continue;
                };
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let Ok(cc) = digits.parse::<u8>() else {
                    continue;
                };
                if cc > 127 {
                    continue;
                }
                // 与 `format!("time1_oncc{cc}")` 一致：拒绝前导零（如 `05`），只认规范十进制数字。
                if digits.len() > 1 && digits.starts_with('0') {
                    continue;
                }
                scopes.note_consumed(name_str);
                winners[usize::from(cc)] = Some((name_str, value.as_ref()));
                any_winner = true;
            }
        }
    }
    if !any_winner {
        return Ok(Vec::new());
    }
    let mut ccs = Vec::new();
    for (cc, entry) in winners.into_iter().enumerate() {
        let Some((name, raw)) = entry else {
            continue;
        };
        let parsed = raw.parse::<f32>().map_err(|_| SfzError::InvalidFloat {
            line: scopes.line,
            opcode: name.to_string(),
            value: raw.to_string(),
        })?;
        if !parsed.is_finite()
            || parsed < -PitchEg::MAX_TIME_SECONDS
            || parsed > PitchEg::MAX_TIME_SECONDS
        {
            return Err(SfzError::FloatOutOfRange {
                line: scopes.line,
                opcode: name.to_string(),
                value: parsed,
                min: -PitchEg::MAX_TIME_SECONDS,
                max: PitchEg::MAX_TIME_SECONDS,
            });
        }
        if parsed != 0.0 {
            ccs.push(PitchEgTimeCc {
                cc: cc as u8,
                seconds_per_full_scale: parsed,
            });
        }
    }
    Ok(ccs)
}

/// 在 `region → group → master → global` 里查一个静态拼写对的原始取值。
fn scope_value_any<'m, 'a>(
    scopes: &'m crate::instrument::Scopes<'_, 'a>,
    names: &[&'static str; 2],
) -> Option<(&'m std::borrow::Cow<'a, str>, &'static str)> {
    let m0 = scopes.combined_mask.may_contain_exact(names[0]);
    let m1 = scopes.combined_mask.may_contain_exact(names[1]);
    if !m0 && !m1 {
        return None;
    }
    if m0 {
        scopes.note_consumed_static(names[0]);
    }
    if m1 {
        scopes.note_consumed_static(names[1]);
    }
    for (map, mask) in [
        (scopes.region, &scopes.region_mask),
        (scopes.group, &scopes.group_mask),
        (scopes.master, &scopes.master_mask),
        (scopes.global, &scopes.global_mask),
    ] {
        if !mask.has_eg() {
            continue;
        }
        for &name in names {
            if mask.may_contain_exact(name)
                && let Some(value) = map.get(name)
            {
                return Some((value, name));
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
    names: &[&'static str; 2],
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
