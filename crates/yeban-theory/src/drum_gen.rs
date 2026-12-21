//! **鼓机生成层**（一期）：风格预置 + 三旋钮 + 种子 ⇒ 确定性音符列。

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
pub fn generate_drum_pattern(
    preset: &DrumStylePreset,
    params: &DrumGenParams,
) -> Result<Vec<GeneratedDrumNote>, DrumGenError> {
    generate_drum_pattern_for_role(preset, params, DrumLoopRole::MainA)
}

/// 生成指定乐句，按目标长度循环。选中过门时直接播放它的道表。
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
    // 延迟封顶到步长减一 tick：1000‰ 时原始延迟恰等于一整步，奇数步击会
    // 落在下一格起点（步 15 甚至窜到下一小节第 0 格），步进网格按 tick
    // 整除投影时便把击显示到下一格、开关原格也删不掉它。封顶后生成
    // tick 仍在自己那一格内，投影与开关范围与生成步一致；与
    // `rhythm::build_weighted_grid` 把第二槽位封顶到 `pair - 1` 同口径。
    let tier_cap = max_tier(params.complexity);
    let velocity_factor = 0.55 + 0.45 * (f64::from(params.intensity) / 100.0);
    let ticks_per_ms = f64::from(preset.bpm_default.max(20)) * 960.0 / 60_000.0;
    let phrase = preset.drum_loop(role);
    let fill = preset.drum_loop(DrumLoopRole::FillPhrase);
    let fill_bars = if params.fill && role != DrumLoopRole::FillPhrase {
        fill.bars.min(params.bars - 1)
    } else {
        0
    };
    let single_bar_tail_fill = params.fill && params.bars == 1 && role != DrumLoopRole::FillPhrase;
    for source in
        std::iter::once(phrase).chain((fill_bars > 0 || single_bar_tail_fill).then_some(fill))
    {
        let spb = usize::from(source.steps_per_bar.max(1));
        let expected_steps = source.bars as usize * spb;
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
    let fill_start_bar = params.bars - fill_bars;
    let precompute_layer_gains = |src: &crate::drum_preset::DrumStyleLoop| -> Vec<Vec<f64>> {
        src.lanes
            .iter()
            .map(|lane| {
                lane.layers
                    .iter()
                    .map(|layer| {
                        if layer.level_db == 0.0 {
                            1.0
                        } else {
                            10f64.powf(f64::from(layer.level_db) / 20.0)
                        }
                    })
                    .collect()
            })
            .collect()
    };
    let phrase_layer_gains = precompute_layer_gains(phrase);
    let fill_layer_gains = if fill_bars > 0 || single_bar_tail_fill {
        precompute_layer_gains(fill)
    } else {
        Vec::new()
    };
    let mut notes: Vec<GeneratedDrumNote> = Vec::new();
    let mut global_step: usize = 0;
    for bar_idx in 0..params.bars {
        let from_fill = bar_idx >= fill_start_bar;
        let (source, layer_gains, local_bar) = if from_fill {
            (fill, &fill_layer_gains, bar_idx - fill_start_bar)
        } else {
            (phrase, &phrase_layer_gains, bar_idx)
        };
        let spb = usize::from(source.steps_per_bar.max(1));
        let step_ticks = TICKS_PER_BAR / spb as u64;
        let odd_delay = (swung_onset_offset(step_ticks * 2, swing)?.max(0) as u64)
            .min(step_ticks.saturating_sub(1));
        let source_steps = source.bars as usize * spb;
        let bar_start_tick = u64::from(bar_idx) * TICKS_PER_BAR;
        let tail_fill_start_step = if single_bar_tail_fill {
            (spb * 3) / 4
        } else {
            usize::MAX
        };
        let fill_spb = usize::from(fill.steps_per_bar.max(1));
        let fill_total_steps = fill.bars as usize * fill_spb;
        for step_in_bar in 0..spb {
            let use_tail_fill = single_bar_tail_fill && step_in_bar >= tail_fill_start_step;
            let (step_source, step_gains, source_step, src_total_steps) = if use_tail_fill {
                let tail_pos = step_in_bar * fill_spb / spb.max(1);
                let fill_step = fill_total_steps.saturating_sub(fill_spb) + tail_pos;
                (fill, &fill_layer_gains, fill_step, fill_total_steps)
            } else {
                (
                    source,
                    layer_gains,
                    local_bar as usize * spb + step_in_bar,
                    source_steps,
                )
            };
            for (lane_idx, lane) in step_source.lanes.iter().enumerate() {
                let step = lane.steps[source_step % src_total_steps];
                let layer_gains = step_gains;
                let base_tick = bar_start_tick + step_in_bar as u64 * step_ticks;
                let swing_delay = if step_in_bar % 2 == 1 { odd_delay } else { 0 };
                if step.is_hit() {
                    if step.tier > tier_cap {
                        continue;
                    }
                    let micro_ticks = if step.offset_permille != 0 {
                        ((f64::from(step.offset_permille) / 1000.0) * step_ticks as f64).round()
                            as i64
                    } else {
                        0
                    };
                    let mut hit_tick = ((base_tick + swing_delay) as i64 + micro_ticks).max(0);
                    let mut hit_vel = f64::from(step.velocity);
                    if lane.pocket_ms != 0.0 || lane.humanize_ms != 0.0 || lane.humanize_vel != 0 {
                        let h =
                            ghost_hash(params.seed ^ 0x5A5A_1234, lane.gm_key, global_step as u64);
                        let pocket_ticks =
                            (f64::from(lane.pocket_ms) * ticks_per_ms).round() as i64;
                        let jitter_ticks = if lane.humanize_ms > 0.0 {
                            let unit = ((h & 0xFFFF) as f64 / 32767.5) - 1.0;
                            (unit * f64::from(lane.humanize_ms) * ticks_per_ms).round() as i64
                        } else {
                            0
                        };
                        hit_tick = (hit_tick + pocket_ticks + jitter_ticks).max(0);
                        if lane.humanize_vel > 0 {
                            let v_unit = (((h >> 16) & 0xFFFF) as f64 / 32767.5) - 1.0;
                            hit_vel =
                                (hit_vel + v_unit * f64::from(lane.humanize_vel)).clamp(1.0, 127.0);
                        }
                    }
                    let final_tick = hit_tick as u64;
                    emit_step(
                        &mut notes,
                        final_tick,
                        step_ticks,
                        lane.gm_key,
                        hit_vel * velocity_factor,
                        step.ratchet,
                        step.pitch.unwrap_or(0),
                    );
                    let lane_gains = &layer_gains[lane_idx];
                    for (layer, &gain) in lane.layers.iter().zip(lane_gains.iter()) {
                        if layer.fires_on(step.velocity) {
                            emit_step(
                                &mut notes,
                                final_tick,
                                step_ticks,
                                layer.gm_key,
                                hit_vel * gain * velocity_factor,
                                step.ratchet,
                                0,
                            );
                        }
                    }
                } else if !from_fill
                    && params.complexity >= 67
                    && lane.gm_key == 38
                    && has_hit_neighbor(lane, source_step, source_steps)
                {
                    let h = ghost_hash(params.seed, lane.gm_key, global_step as u64);
                    if h % 100 < u64::from(params.complexity - 66) {
                        let velocity = 24 + (h / 100 % 16) as u8;
                        emit_step(
                            &mut notes,
                            base_tick + swing_delay,
                            step_ticks,
                            lane.gm_key,
                            f64::from(velocity) * velocity_factor,
                            1,
                            0,
                        );
                    }
                }
            }
            global_step += 1;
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
fn emit_step(
    notes: &mut Vec<GeneratedDrumNote>,
    tick: u64,
    step_ticks: u64,
    gm_key: u8,
    velocity: f64,
    ratchet: u8,
    pitch_semitones: i8,
) {
    let r = u64::from(ratchet.max(1));
    let sub_ticks = step_ticks / r;
    for k in 0..r {
        let ratchet_factor = 0.85 + 0.15 * (k as f64 / r as f64);
        let scaled = (velocity * ratchet_factor).round();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 步进网格投影格位（与 `yeban-app` 的 `drum_pattern_rows` 同口径：
    /// 页内偏移对步长取整除）。`T-FIX-2017072` 回归判据。
    fn projected_cell(tick: u64) -> u64 {
        (tick % TICKS_PER_BAR) / STEP_TICKS
    }

    fn hihat_ticks(swing_permille: u16) -> Vec<u64> {
        let preset = crate::drum_preset::factory_drum_style("trap")
            .expect("factory presets parse")
            .expect("trap preset exists");
        let notes = generate_drum_pattern(
            &preset,
            &DrumGenParams {
                complexity: 100,
                intensity: 80,
                swing_permille: Some(swing_permille),
                seed: 0,
                bars: 1,
                fill: false,
            },
        )
        .expect("swing within 500..=1000 generates");
        notes
            .iter()
            .filter(|note| note.gm_key == 42)
            .map(|note| note.tick)
            .collect()
    }

    /// trap 的踩镲道在奇数步 1 与 15 上有击（tier 2，complexity 100 才出）。
    /// 1000‰ 时奇数步击的生成 tick 必须仍落在自己那一格内，投影回奇数格；
    /// 恰落在下一格起点会让步进网格把击显示到下一格（步 15 甚至窜到
    /// 下一小节第 0 格），且开关该格删不掉它。
    #[test]
    fn swing_1000_odd_step_hits_project_to_their_own_cell() {
        let ticks = hihat_ticks(1000);
        for step in [1_u64, 15] {
            let own_cell: Vec<u64> = ticks
                .iter()
                .copied()
                .filter(|tick| projected_cell(*tick) == step && *tick < TICKS_PER_BAR)
                .collect();
            assert!(
                !own_cell.is_empty(),
                "swing 1000 permille: odd step {step} hit must project to cell {step}, \
                 hihat ticks in bar: {ticks:?}"
            );
            assert!(
                own_cell
                    .iter()
                    .all(|tick| *tick >= step * STEP_TICKS && *tick < (step + 1) * STEP_TICKS),
                "swing 1000 permille: odd step {step} tick must stay inside its own cell, \
                 got {own_cell:?}"
            );
        }
    }

    /// 700‰（GUI 上限）行为不变：奇数步延迟 96 tick，步 1 击落在
    /// tick 336，投影回第 1 格。
    #[test]
    fn swing_700_odd_step_hit_projects_to_its_own_cell() {
        let ticks = hihat_ticks(700);
        assert!(
            ticks.contains(&(STEP_TICKS + 96)),
            "swing 700 permille: step 1 hit expected at tick {}, hihat ticks: {ticks:?}",
            STEP_TICKS + 96
        );
        assert_eq!(projected_cell(STEP_TICKS + 96), 1);
    }

    #[test]
    fn jersey_club_kick_lands_on_exact_half_note_triplets() {
        let preset = crate::drum_preset::factory_drum_style("jersey-club")
            .expect("load")
            .expect("jersey-club");
        let notes = generate_drum_pattern(
            &preset,
            &DrumGenParams {
                complexity: 50,
                intensity: 85,
                swing_permille: Some(500),
                seed: 0,
                bars: 1,
                fill: false,
            },
        )
        .expect("generate");
        let kick_ticks: Vec<u64> = notes
            .iter()
            .filter(|n| n.gm_key == 36)
            .map(|n| n.tick)
            .collect();
        assert_eq!(kick_ticks, vec![0, 960, 1920, 2560, 3200]);
    }

    #[test]
    fn variable_steps_per_bar_supports_12_and_32_step_grids() {
        // Construct a minimal valid 12-step (6/8 or triplet) preset JSON without external deps.
        let step_12 = "[110,1,0,null],[0,1,0,null],[0,1,0,null],[100,1,0,null],[0,1,0,null],[0,1,0,null],[105,1,0,null],[0,1,0,null],[0,1,0,null],[95,1,0,null],[0,1,0,null],[0,1,0,null]";
        let loops_json: String = DrumLoopRole::ALL
            .iter()
            .map(|role| {
                let r = role.as_str();
                format!(
                    r#"{{"role":"{r}","name":"{r}","name_zh":"{r}","bars":1,"steps_per_bar":12,"lanes":[{{"role":"kick","gm_key":36,"steps":[{step_12}]}}]}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{"format":"yeban-drum-style","version":2,"id":"test-12","name":"Test 12","name_zh":"测试12","source":{{"groove_genre_id":"test","tuning":[]}},"kit_family":"electronic","bpm":{{"default":120,"min":80,"max":160}},"swing_permille":500,"loops":[{loops_json}]}}"#
        );
        let parsed = crate::drum_preset::DrumStylePreset::from_json(&json).expect("parse 12-step");
        assert_eq!(parsed.drum_loop(DrumLoopRole::MainA).steps_per_bar, 12);
        let notes = generate_drum_pattern(
            &parsed,
            &DrumGenParams {
                complexity: 50,
                intensity: 85,
                swing_permille: Some(500),
                seed: 0,
                bars: 1,
                fill: false,
            },
        )
        .expect("gen 12-step");
        let ticks: Vec<u64> = notes.iter().map(|n| n.tick).collect();
        assert_eq!(ticks, vec![0, 960, 1920, 2880]);
    }
}
