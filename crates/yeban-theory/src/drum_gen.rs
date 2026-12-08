//! **鼓机生成层**（一期）：风格预置 + 三旋钮 + 种子 ⇒ 确定性音符列。
//!
//! 生成 = 模板库（[`crate::drum_preset::DrumStylePreset`]）+ 规则变换：
//!
//! - **复杂度**（0..=100）选 tier 层：`<34` 只取核心层（tier 0），
//!   `34..=66` 取核心 + 标准层，`>=67` 全层，且军鼓道按种子哈希补
//!   **鬼音**（邻格有主击的空格、低力度），密度随复杂度增长。
//! - **强度**（0..=100）缩放力度：系数 `0.55 + 0.45 * 强度/100`，
//!   强度 100 = 预置原力度，强度 0 = 压到 55%。
//! - **摇摆**（千分比 500..=1000，缺省取预置定值）按 [`crate::swing`]
//!   的对切分口径推迟每个奇数 16 分格。
//! - **ratchet**（含 hat roll）在事件层展开：一格等分为 ratchet 个
//!   子音，子音力度系数 `0.85 + 0.15 * k / ratchet`（见预置格式
//!   `drum_styles/FORMAT.md` 的约定）。
//! - **分层音色**（P6）：一道可带叠层键，与主道同格同刻触发；逐层
//!   带电平（dB，振幅口径缩放写力度）与力度窗（对**写力度**判定）。
//!   叠层跟随该格的 tier 门与 ratchet 展开；鬼音只作用于主道。
//!   无叠层的道生成结果与引入本功能前逐位一致。
//! - **fill**：请求且预置带 fill 且总小节 ≥ 2 时，最后一小节整段换成
//!   fill 道表（fill 里没有的道在该小节休止）。
//! - **旋律道**（T-DRUM-15）：步进可选第 4 元带逐拍音高（半音偏移，
//!   只许牛铃 / 808 道，解析期钉死）；生成原样搬运到
//!   [`GeneratedDrumNote::pitch_semitones`]，ratchet 子音同值、
//!   叠层与鬼音恒不带音高。无音高步的生成结果与引入本功能前
//!   逐项一致（偏移恒 0）。
//!
//! 确定性契约：同预置 + 同参数 ⇒ 输出逐项一致（逐字节可复现的判据
//! 在 MCP 层以片段字节对账）。唯一的随机源是鬼音判定，它是
//! `(seed, gm_key, 全局步)` 的纯哈希，不依赖迭代顺序与全局状态。
//! 本模块不读时钟、不做 I/O。

use thiserror::Error;

use crate::TheoryError;
use crate::drum_preset::{DrumLanePreset, DrumLoopRole, DrumStylePreset, STEPS_PER_BAR};
use crate::swing::swung_onset_offset;

/// 一小节的 tick 数（PPQ 960 × 4 拍）。
pub const TICKS_PER_BAR: u64 = crate::progression::PPQ * 4;

/// 一个 16 分步的 tick 数。
pub const STEP_TICKS: u64 = TICKS_PER_BAR / STEPS_PER_BAR as u64;

/// 复杂度旋钮的合法上限（含）。
pub const KNOB_MAX: u8 = 100;

/// 生成参数（三旋钮 + 种子 + 小节数 + fill 开关）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrumGenParams {
    /// 复杂度 0..=100（密度/鬼音）。
    pub complexity: u8,
    /// 强度 0..=100（力度层级）。
    pub intensity: u8,
    /// 摇摆千分比 500..=1000；`None` = 用预置定值。
    pub swing_permille: Option<u16>,
    /// 种子（鬼音哈希的盐；同种子同参数逐字节可复现）。
    pub seed: u64,
    /// 生成小节数 1..=16（预置 pattern 循环取用）。
    pub bars: u32,
    /// 是否在结尾以过门乐句替换最后的段落（保留至少一小节主乐句）。
    pub fill: bool,
}

impl Default for DrumGenParams {
    fn default() -> Self {
        Self {
            complexity: 50,
            intensity: 80,
            swing_permille: None,
            seed: 0,
            bars: 4,
            fill: true,
        }
    }
}

/// 生成出的一个鼓音符（绝对 tick，工程内时间轴）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeneratedDrumNote {
    /// 起始 tick（自片段/工程起点计，由调用方再加片段偏移）。
    pub tick: u64,
    /// GM 打击乐键号。
    pub gm_key: u8,
    /// 力度 1..=127。
    pub velocity: u8,
    /// 时值（tick）。
    pub duration_ticks: u64,
    /// 逐拍音高：相对 `gm_key` 的半音偏移（来自步进的第 4 元）；
    /// 0 = 不带音高。落片段时由调用方换算成音符的恒定弯音曲线
    /// （`pitch_bend_curve`，半音 × 100 音分），引擎触发牛铃 /
    /// 808 时按此缩放基频；本层只搬运、不解释。
    pub pitch_semitones: i8,
}

/// 生成失败。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DrumGenError {
    /// 旋钮越界（响亮报错，不静默钳制，与 `swing` 模块同一口径）。
    #[error("drum gen knob `{field}` value {value} out of range")]
    KnobOutOfRange {
        /// 出错字段名。
        field: &'static str,
        /// 实际收到的值。
        value: u32,
    },
    /// 摇摆越界（来自 [`crate::swing`] 的校验）。
    #[error(transparent)]
    Swing(#[from] TheoryError),
    /// 鼓组风格预设自身步长或小节数非法（例如手动构造的 `bars == 0` 或道步数不足）。
    #[error("invalid drum preset: {message}")]
    InvalidPreset {
        /// 失败原因。
        message: &'static str,
    },
}

/// 音符时值口径：短促件 120 tick；开镲 480；crash 960。
fn duration_for(gm_key: u8) -> u64 {
    match gm_key {
        46 => 480,
        49 => 960,
        _ => 120,
    }
}

/// 复杂度允许的最高 tier。
fn max_tier(complexity: u8) -> u8 {
    match complexity {
        0..=33 => 0,
        34..=66 => 1,
        _ => 2,
    }
}

/// 鬼音判定哈希：SplitMix64 终混（与 `lib.rs` 的种子口径同族）。
fn ghost_hash(seed: u64, gm_key: u8, global_step: u64) -> u64 {
    let mut z = seed ^ (u64::from(gm_key) << 32) ^ global_step.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// 生成音符列。输出按 `(tick, gm_key)` 升序、同 tick 同键至多一项
/// （ratchet 子音 tick 互不相同；跨道同键在预置层已合并，叠层键与
/// 全表发声键的唯一性在预置解析期钉死）。
///
/// # Errors
///
/// 旋钮越界返回 [`DrumGenError::KnobOutOfRange`]；摇摆越界返回
/// [`DrumGenError::Swing`]。
pub fn generate_drum_pattern(
    preset: &DrumStylePreset,
    params: &DrumGenParams,
) -> Result<Vec<GeneratedDrumNote>, DrumGenError> {
    generate_drum_pattern_for_role(preset, params, DrumLoopRole::MainA)
}

/// 生成指定乐句，按目标长度循环。选中过门时直接播放它的道表。
///
/// # Errors
///
/// 旋钮或预置无效时返回 [DrumGenError]。
pub fn generate_drum_pattern_for_role(
    preset: &DrumStylePreset,
    params: &DrumGenParams,
    role: DrumLoopRole,
) -> Result<Vec<GeneratedDrumNote>, DrumGenError> {
    if params.complexity > KNOB_MAX {
        return Err(DrumGenError::KnobOutOfRange {
            field: "complexity",
            value: u32::from(params.complexity),
        });
    }
    if params.intensity > KNOB_MAX {
        return Err(DrumGenError::KnobOutOfRange {
            field: "intensity",
            value: u32::from(params.intensity),
        });
    }
    if params.bars == 0 || params.bars > 16 {
        return Err(DrumGenError::KnobOutOfRange {
            field: "bars",
            value: params.bars,
        });
    }
    let swing = params.swing_permille.unwrap_or(preset.swing_permille);
    crate::swing::validate_swing_permille(swing)?;
    // 一对 16 分（480 tick）内后半的推迟量；平直时为 0。
    let odd_delay = swung_onset_offset(STEP_TICKS * 2, swing)?.max(0) as u64;

    let tier_cap = max_tier(params.complexity);
    let velocity_factor = 0.55 + 0.45 * (f64::from(params.intensity) / 100.0);
    let total_steps = params.bars as usize * STEPS_PER_BAR;
    let phrase = preset.drum_loop(role);
    let fill = preset.drum_loop(DrumLoopRole::FillPhrase);
    let fill_bars = if params.fill && role != DrumLoopRole::FillPhrase {
        fill.bars.min(params.bars - 1)
    } else {
        0
    };
    for source in std::iter::once(phrase).chain((fill_bars > 0).then_some(fill)) {
        let expected_steps = source.bars as usize * STEPS_PER_BAR;
        if expected_steps == 0
            || source
                .lanes
                .iter()
                .any(|lane| lane.steps.len() != expected_steps)
        {
            return Err(DrumGenError::InvalidPreset {
                message: "loop bars and lane step counts must agree",
            });
        }
    }
    let fill_start = total_steps - fill_bars as usize * STEPS_PER_BAR;
    let mut notes: Vec<GeneratedDrumNote> = Vec::new();
    for global_step in 0..total_steps {
        let from_fill = global_step >= fill_start;
        let (source, source_step) = if from_fill {
            (fill, global_step - fill_start)
        } else {
            (phrase, global_step)
        };
        let source_steps = source.bars as usize * STEPS_PER_BAR;
        let step_in_bar = global_step % STEPS_PER_BAR;
        for lane in &source.lanes {
            let step = lane.steps[source_step % source_steps];
            let base_tick = global_step as u64 * STEP_TICKS;
            let swing_delay = if step_in_bar % 2 == 1 { odd_delay } else { 0 };
            if step.is_hit() {
                if step.tier > tier_cap {
                    continue;
                }
                emit_step(
                    &mut notes,
                    base_tick + swing_delay,
                    lane.gm_key,
                    f64::from(step.velocity),
                    step.ratchet,
                    velocity_factor,
                    step.pitch.unwrap_or(0),
                );
                // 叠层（P6）：同格同刻触发；力度窗对写力度判定，
                // 电平按 dB 缩放写力度后走同一条 emit 变换（含
                // ratchet 展开与时值口径，时值按叠层键取）。叠层
                // 是另一件鼓件，⛔ 不跟随主道的逐拍音高（恒 0）。
                for layer in &lane.layers {
                    if layer.fires_on(step.velocity) {
                        let gain = 10f64.powf(f64::from(layer.level_db) / 20.0);
                        emit_step(
                            &mut notes,
                            base_tick + swing_delay,
                            layer.gm_key,
                            f64::from(step.velocity) * gain,
                            step.ratchet,
                            velocity_factor,
                            0,
                        );
                    }
                }
            } else if !from_fill
                && params.complexity >= 67
                && lane.gm_key == 38
                && has_hit_neighbor(lane, global_step, source_steps)
            {
                // 鬼音：军鼓空格、邻格有主击时按哈希补一击。
                let h = ghost_hash(params.seed, lane.gm_key, global_step as u64);
                if h % 100 < u64::from(params.complexity - 66) {
                    let velocity = 24 + (h / 100 % 16) as u8;
                    emit_step(
                        &mut notes,
                        base_tick + swing_delay,
                        lane.gm_key,
                        f64::from(velocity),
                        1,
                        velocity_factor,
                        0,
                    );
                }
            }
        }
    }
    notes.sort_by_key(|n| (n.tick, n.gm_key));
    Ok(notes)
}

/// 邻格（同道前后一格，跨 pattern 循环边界）是否有主击。
fn has_hit_neighbor(lane: &DrumLanePreset, global_step: usize, source_steps: usize) -> bool {
    let src = global_step % source_steps;
    let prev = lane.steps[(src + source_steps - 1) % source_steps];
    let next = lane.steps[(src + 1) % source_steps];
    prev.is_hit() || next.is_hit()
}

/// 把一格展开为 1..=ratchet 个子音并套力度变换。`velocity` 是变换
/// 前的力度（主道 = 写力度；叠层 = 写力度 × 电平增益，仍是浮点，
/// 只在最终落点舍入一次——主键路径与整数力度时代逐位一致）。
/// `pitch_semitones` 是该格的逐拍音高，ratchet 子音全员同值
/// （与力度 shaping 同口径：一格一个音高）。
fn emit_step(
    notes: &mut Vec<GeneratedDrumNote>,
    tick: u64,
    gm_key: u8,
    velocity: f64,
    ratchet: u8,
    velocity_factor: f64,
    pitch_semitones: i8,
) {
    let r = u64::from(ratchet.max(1));
    let sub_ticks = STEP_TICKS / r;
    for k in 0..r {
        let ratchet_factor = 0.85 + 0.15 * (k as f64 / r as f64);
        let scaled = (velocity * velocity_factor * ratchet_factor).round();
        let v = scaled.clamp(1.0, 127.0) as u8;
        notes.push(GeneratedDrumNote {
            tick: tick + k * sub_ticks,
            gm_key,
            velocity: v,
            duration_ticks: duration_for(gm_key),
            pitch_semitones,
        });
    }
}
