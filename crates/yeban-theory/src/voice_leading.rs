//! 声部连接 (Voice Leading)。

use crate::error::TheoryError;
use crate::pitch::Pitch;
use crate::progression::ChordSpan;

/// 束搜索宽度。固定值，保证同输入同输出。
pub const SEARCH_BEAM: usize = 24;

/// 单个声部的音域（含端点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceRange {
    /// 下界（含）。
    pub lower: Pitch,
    /// 上界（含）。
    pub upper: Pitch,
}

impl VoiceRange {
    /// 构造音域。
    pub const fn new(lower: Pitch, upper: Pitch) -> Result<Self, TheoryError> {
        if lower.value() > upper.value() {
            return Err(TheoryError::VoiceRangeInvalid {
                lower: lower.value(),
                upper: upper.value(),
            });
        }
        Ok(Self { lower, upper })
    }

    /// 该音域内的音高个数。
    #[must_use]
    pub const fn width(&self) -> u8 {
        self.upper.value() - self.lower.value() + 1
    }
}

/// 声部连接的配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoicingConstraints {
    /// 每个声部的音域（长度即声部数）。
    pub ranges: &'static [VoiceRange],
    /// 相邻和弦之间任一单声部允许的最大跳进（半音）。
    pub max_voice_jump: i16,
    /// 允许的总移动量上界（软约束，用于报告"未达标"而不是直接失败）。
    pub max_total_movement: i16,
}

impl VoicingConstraints {
    /// 默认的 3 声部音域（低/中/高各两个八度），跳进上界一个八度。
    pub const THREE_VOICES: Self = Self {
        ranges: &DEFAULT_THREE_VOICES,
        max_voice_jump: 12,
        max_total_movement: 24,
    };

    /// 默认的 4 声部音域（SATB 近似的纯音高区间）。
    pub const FOUR_VOICES: Self = Self {
        ranges: &DEFAULT_FOUR_VOICES,
        max_voice_jump: 12,
        max_total_movement: 32,
    };

    /// 声部数。
    #[must_use]
    pub const fn voice_count(&self) -> usize {
        self.ranges.len()
    }
}

/// 默认 3 声部音域：低音 C3–C5、中音 C4–C6、高音 C5–C7。
const DEFAULT_THREE_VOICES: [VoiceRange; 3] = [
    VoiceRange {
        lower: Pitch::C3,
        upper: Pitch::C5,
    },
    VoiceRange {
        lower: Pitch::C4,
        upper: Pitch::C6,
    },
    VoiceRange {
        lower: Pitch::C5,
        upper: Pitch::C7,
    },
];

/// 默认 4 声部音域：C2–C4 / C3–C5 / C5–C7 / C6–C8。
const DEFAULT_FOUR_VOICES: [VoiceRange; 4] = [
    VoiceRange {
        lower: Pitch::C2,
        upper: Pitch::C4,
    },
    VoiceRange {
        lower: Pitch::C3,
        upper: Pitch::C5,
    },
    VoiceRange {
        lower: Pitch::C5,
        upper: Pitch::C7,
    },
    VoiceRange {
        lower: Pitch::C6,
        upper: Pitch::C8,
    },
];

/// 某和弦在给定音域下的扁平候选声位表（按字典序严格升序、无重复）。
struct CandidateLayer {
    /// 连续存储 `count * voice_count` 个 MIDI 音高字节。
    data: Vec<u8>,
    voice_count: usize,
    /// 按最低声部音高 `v0 ∈ 0..=127` 建立的前缀下标表，用于 O(1) 截断 `max_voice_jump` 范围。
    v0_offsets: [usize; 129],
}

impl CandidateLayer {
    #[inline]
    fn len(&self) -> usize {
        self.data.len() / self.voice_count
    }

    #[inline]
    fn voicing(&self, idx: usize) -> &[u8] {
        let start = idx * self.voice_count;
        &self.data[start..start + self.voice_count]
    }

    #[inline]
    fn spread(&self, idx: usize) -> i64 {
        let v = self.voicing(idx);
        i64::from(v[self.voice_count - 1] - v[0])
    }
}

/// 计算和弦在 `voice_count` 声部下的核心特征音级掩码（优先保留斜杠低音、延伸音、七音、三音/挂留/变化五音与根音，最后省略纯五音）。
fn compute_essential_mask(
    chord: &crate::chord::Chord,
    pc_mask: u16,
    bass_pc: Option<u8>,
    voice_count: usize,
) -> u16 {
    let distinct_pcs = pc_mask.count_ones() as usize;
    if distinct_pcs <= voice_count {
        return pc_mask;
    }
    let root = chord.root.semitones();
    let mut ranked: Vec<(u8, u8)> = Vec::new();
    for &step in chord.kind.intervals() {
        let pc = (root + step) % 12;
        let prio = match step {
            19.. => 100 + step,   // 13th / b13 / #13
            16..=18 => 90 + step, // 11th / #11
            13..=15 => 80 + step, // 9th / b9 / #9
            10 | 11 => 70 + step, // 7th
            9 => 65,              // 6th / dim7
            3 | 4 => 60,          // 3rd
            6 | 8 => 55,          // b5 / #5
            2 | 5 => 50,          // sus2 / sus4
            0 => 40,              // root
            7 => 10,              // perfect 5th (dropped first)
            _ => 30,
        };
        if let Some(existing) = ranked.iter_mut().find(|(_, p)| *p == pc) {
            existing.0 = existing.0.max(prio);
        } else {
            ranked.push((prio, pc));
        }
    }
    if let Some(bass) = bass_pc {
        if let Some(existing) = ranked.iter_mut().find(|(_, p)| *p == bass) {
            existing.0 = 255;
        } else {
            ranked.push((255, bass));
        }
    }
    ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut mask = 0u16;
    for (_, pc) in ranked.into_iter().take(voice_count) {
        mask |= 1u16 << pc;
    }
    mask
}

/// 枚举某个音级掩码在给定音域下的**全部**候选声位（扁平存储、零逐声位堆分配）。
fn build_candidate_layer(
    pc_mask: u16,
    bass_pc: Option<u8>,
    essential_mask: u16,
    ranges: &[VoiceRange],
) -> Result<CandidateLayer, TheoryError> {
    let voice_count = ranges.len();
    if voice_count < 2 {
        return Err(TheoryError::TooFewVoices { count: voice_count });
    }
    let mut tones = [0u8; 128];
    let mut tone_count = 0usize;
    for value in 0..=127u8 {
        if (pc_mask & (1u16 << (value % 12))) != 0 {
            tones[tone_count] = value;
            tone_count += 1;
        }
    }
    if tone_count < voice_count {
        return Err(TheoryError::TooManyVoices { count: voice_count });
    }
    let allowed = &tones[..tone_count];
    let mut data: Vec<u8> = Vec::with_capacity(512 * voice_count);
    let mut stack_buf = [0u8; 16];
    let mut heap_buf: Vec<u8>;
    let current: &mut [u8] = if voice_count <= stack_buf.len() {
        &mut stack_buf[..voice_count]
    } else {
        heap_buf = vec![0u8; voice_count];
        &mut heap_buf
    };
    recurse(0, 0, current, allowed, ranges, &mut data);
    if data.is_empty() {
        return Err(TheoryError::NoFeasibleVoicing);
    }
    // 修复 ISS-MXVLKMFK-A7E272：斜杠和弦（如 C/E、Am/G）存在显式低音时，优先将最低声部约束到指定低音音级。
    if let Some(target_bass) = bass_pc {
        let mut bass_matched: Vec<u8> = Vec::new();
        for chunk in data.chunks_exact(voice_count) {
            if chunk[0] % 12 == target_bass {
                bass_matched.extend_from_slice(chunk);
            }
        }
        if !bass_matched.is_empty() {
            data = bass_matched;
        }
    }
    // 修复 ISS-MXVQ36YE-C68EF0 & ISS-MXXEFL51-D7467D：
    // 1) 若存在完整覆盖核心特征音（essential_mask：延伸音/七音/三音等，优先省略纯五音）的声位，优先采用；
    // 2) 否则回退到至少覆盖 `required_distinct` 个不同音级，避免纯五度/八度空壳声位。
    let distinct_pcs = pc_mask.count_ones() as usize;
    let required_distinct = distinct_pcs.min(voice_count);
    if essential_mask != 0 && required_distinct >= 3 {
        let mut essential: Vec<u8> = Vec::new();
        for chunk in data.chunks_exact(voice_count) {
            let mut used = 0u16;
            for &p in chunk {
                used |= 1u16 << (p % 12);
            }
            if (used & essential_mask) == essential_mask {
                essential.extend_from_slice(chunk);
            }
        }
        if !essential.is_empty() {
            data = essential;
        } else {
            let mut complete: Vec<u8> = Vec::new();
            for chunk in data.chunks_exact(voice_count) {
                let mut used = 0u16;
                for &p in chunk {
                    used |= 1u16 << (p % 12);
                }
                if used.count_ones() as usize >= required_distinct {
                    complete.extend_from_slice(chunk);
                }
            }
            if !complete.is_empty() {
                data = complete;
            }
        }
    } else if required_distinct >= 3 {
        let mut complete: Vec<u8> = Vec::new();
        for chunk in data.chunks_exact(voice_count) {
            let mut used = 0u16;
            for &p in chunk {
                used |= 1u16 << (p % 12);
            }
            if used.count_ones() as usize >= required_distinct {
                complete.extend_from_slice(chunk);
            }
        }
        if !complete.is_empty() {
            data = complete;
        }
    }
    let count = data.len() / voice_count;
    let mut v0_offsets = [0usize; 129];
    let mut cur_v0 = 0usize;
    for idx in 0..count {
        let v0 = usize::from(data[idx * voice_count]);
        while cur_v0 <= v0 {
            v0_offsets[cur_v0] = idx;
            cur_v0 += 1;
        }
    }
    while cur_v0 <= 128 {
        v0_offsets[cur_v0] = count;
        cur_v0 += 1;
    }
    Ok(CandidateLayer {
        data,
        voice_count,
        v0_offsets,
    })
}

/// 逐声部枚举：第 `index` 个声部在自己的音域里取一个比前一个声部更高的和弦音。
/// 由于 `allowed` 严格升序，输出天然按字典序严格升序且无重复。
fn recurse(
    index: usize,
    min_tone_idx: usize,
    current: &mut [u8],
    allowed: &[u8],
    ranges: &[VoiceRange],
    data: &mut Vec<u8>,
) {
    if index == ranges.len() {
        data.extend_from_slice(current);
        return;
    }
    let range = ranges[index];
    let low = range.lower.value();
    let high = range.upper.value();
    let mut pos = min_tone_idx;
    while pos < allowed.len() && allowed[pos] < low {
        pos += 1;
    }
    while pos < allowed.len() {
        let value = allowed[pos];
        if value > high {
            break;
        }
        current[index] = value;
        recurse(index + 1, pos + 1, current, allowed, ranges, data);
        pos += 1;
    }
}

/// 一次声部连接的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceLeadingResult {
    /// 每个和弦对应的声位（外层按和弦顺序，内层按声部由低到高）。
    pub voicings: Vec<Vec<Pitch>>,
    /// 相邻和弦之间每个声部的移动量（绝对值，半音）；长度 = `voicings.len() - 1`。
    pub movements: Vec<Vec<u8>>,
    /// 全部移动量之和。
    pub total_movement: u32,
    /// 是否有相邻和弦的**总**移动量超过了
    pub exceeded_total_target: bool,
}

impl VoiceLeadingResult {
    /// 最大单声部跳进（半音）。无相邻和弦时返回 0。
    #[must_use]
    pub fn max_voice_jump(&self) -> u8 {
        self.movements
            .iter()
            .flat_map(|row| row.iter().copied())
            .max()
            .unwrap_or(0)
    }
}

/// 把和弦序列连接成声部。
pub fn realize(
    spans: &[ChordSpan],
    constraints: &VoicingConstraints,
) -> Result<VoiceLeadingResult, TheoryError> {
    let voice_count = constraints.voice_count();
    if voice_count < 2 {
        return Err(TheoryError::TooFewVoices { count: voice_count });
    }
    if spans.is_empty() {
        return Ok(VoiceLeadingResult {
            voicings: Vec::new(),
            movements: Vec::new(),
            total_movement: 0,
            exceeded_total_target: false,
        });
    }

    type LayerKey = (u16, Option<u8>, u16);
    // 同一音级集合+斜杠低音+特征音掩码的和弦在整首走向中往往重复出现，复用候选声位表。
    let mut layer_pool: Vec<(LayerKey, CandidateLayer)> = Vec::new();
    let mut span_layers: Vec<usize> = Vec::with_capacity(spans.len());
    for span in spans {
        let mut pc_mask = 0u16;
        for pitch_class in span.chord.pitch_classes() {
            pc_mask |= 1u16 << pitch_class.semitones();
        }
        let bass_pc = span.chord.bass.map(|bass| bass.semitones());
        if let Some(bass) = bass_pc {
            pc_mask |= 1u16 << bass;
        }
        let essential_mask = compute_essential_mask(&span.chord, pc_mask, bass_pc, voice_count);
        let key = (pc_mask, bass_pc, essential_mask);
        if let Some(pos) = layer_pool.iter().position(|(k, _)| *k == key) {
            span_layers.push(pos);
        } else {
            let layer =
                build_candidate_layer(pc_mask, bass_pc, essential_mask, constraints.ranges)?;
            let pos = layer_pool.len();
            layer_pool.push((key, layer));
            span_layers.push(pos);
        }
    }

    let first_layer = &layer_pool[span_layers[0]].1;
    let mut beam: Vec<(i64, usize)> = (0..first_layer.len())
        .map(|cand_idx| (first_layer.spread(cand_idx), cand_idx))
        .collect();
    beam.sort_unstable();
    beam.truncate(SEARCH_BEAM);

    // 仅保存每层束内条目的回溯指针 `(cand_idx, parent_beam_idx)`，避免搜索期深拷贝整条路径。
    let mut backpointers: Vec<Vec<(usize, usize)>> = Vec::with_capacity(spans.len());
    backpointers.push(beam.iter().map(|&(_, cand_idx)| (cand_idx, 0)).collect());

    let max_jump = constraints.max_voice_jump;
    let max_jump_u8 = if max_jump >= 0 {
        Some(max_jump.min(255) as u8)
    } else {
        None
    };

    for step in 1..span_layers.len() {
        let Some(jump_limit) = max_jump_u8 else {
            return Err(TheoryError::NoFeasibleVoicing);
        };
        let prev_layer = &layer_pool[span_layers[step - 1]].1;
        let curr_layer = &layer_pool[span_layers[step]].1;
        let mut top = [(i64::MAX, usize::MAX, 0usize); SEARCH_BEAM];
        let mut top_len = 0usize;
        let mut worst_cost = i64::MAX;
        let mut worst_cand = usize::MAX;

        const MOD12: [u8; 128] = {
            let mut lut = [0u8; 128];
            let mut i = 0usize;
            while i < 128 {
                lut[i] = (i % 12) as u8;
                i += 1;
            }
            lut
        };
        for (parent_idx, &(cost, prev_cand_idx)) in beam.iter().enumerate() {
            if top_len == SEARCH_BEAM && cost > worst_cost {
                break;
            }
            let prev = prev_layer.voicing(prev_cand_idx);
            let eff_jump = if top_len == SEARCH_BEAM {
                (worst_cost - cost).max(0).min(i64::from(jump_limit)) as u8
            } else {
                jump_limit
            };
            let lo_v0 = usize::from(prev[0].saturating_sub(eff_jump));
            let hi_v0 = usize::from(prev[0].saturating_add(eff_jump).min(127));
            let last_v = voice_count - 1;
            let prev_v0 = prev[0];
            let prev_v1 = prev[1];
            for v0 in lo_v0..=hi_v0 {
                let bucket_start = curr_layer.v0_offsets[v0];
                let bucket_end = curr_layer.v0_offsets[v0 + 1];
                if bucket_start == bucket_end {
                    continue;
                }
                let d0 = prev_v0.abs_diff(v0 as u8);
                let v1_jump = if top_len == SEARCH_BEAM {
                    let rem_after_v0 = worst_cost - cost - i64::from(d0);
                    if rem_after_v0 < 0 {
                        continue;
                    }
                    jump_limit.min(rem_after_v0.min(255) as u8)
                } else {
                    jump_limit
                };
                let lo_v1 = prev_v1.saturating_sub(v1_jump);
                let hi_v1 = prev_v1.saturating_add(v1_jump).min(127);
                // 同一 v0 桶内 cand[1] 严格非递减，用二分定位下界、超上界立即 break
                let mut lo_idx = bucket_start;
                let mut hi_idx = bucket_end;
                while lo_idx < hi_idx {
                    let mid = lo_idx + ((hi_idx - lo_idx) >> 1);
                    if curr_layer.data[mid * voice_count + 1] < lo_v1 {
                        lo_idx = mid + 1;
                    } else {
                        hi_idx = mid;
                    }
                }
                for cand_idx in lo_idx..bucket_end {
                    let cand = curr_layer.voicing(cand_idx);
                    if cand[1] > hi_v1 {
                        break;
                    }
                    let spread = i64::from(cand[last_v] - cand[0]);
                    let cost_plus_spread = cost + spread;
                    if top_len == SEARCH_BEAM && cost_plus_spread > worst_cost {
                        continue;
                    }
                    let max_delta = if top_len == SEARCH_BEAM {
                        worst_cost - cost_plus_spread
                    } else {
                        i64::MAX
                    };
                    let mut delta = 0i64;
                    let mut ok = true;
                    for v in 0..voice_count {
                        let dist = prev[v].abs_diff(cand[v]);
                        if dist > jump_limit {
                            ok = false;
                            break;
                        }
                        delta += i64::from(dist);
                        if delta > max_delta {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        continue;
                    }
                    let base_cost = cost_plus_spread + delta;
                    if top_len == SEARCH_BEAM
                        && (base_cost > worst_cost
                            || (base_cost == worst_cost && cand_idx >= worst_cand))
                    {
                        continue;
                    }
                    // 传统对位法软惩罚：同向平行五度/八度 (+6) 与跨和弦声部交错 (+4)，
                    // 仅在下界剪枝通过后才评估，并在超出 worst_cost 时提前中止。
                    let mut new_cost = base_cost;
                    let mut pruned = false;
                    for i in 0..voice_count {
                        if i + 1 < voice_count && (cand[i] > prev[i + 1] || cand[i + 1] < prev[i]) {
                            new_cost += 4;
                            if top_len == SEARCH_BEAM && new_cost > worst_cost {
                                pruned = true;
                                break;
                            }
                        }
                        let dir_i = cand[i].cmp(&prev[i]);
                        if dir_i == std::cmp::Ordering::Equal {
                            continue;
                        }
                        for j in (i + 1)..voice_count {
                            if cand[j].cmp(&prev[j]) == dir_i {
                                let prev_iv = MOD12[usize::from(prev[j] - prev[i])];
                                let cand_iv = MOD12[usize::from(cand[j] - cand[i])];
                                if (prev_iv == 0 && cand_iv == 0) || (prev_iv == 7 && cand_iv == 7)
                                {
                                    new_cost += 6;
                                    if top_len == SEARCH_BEAM && new_cost > worst_cost {
                                        pruned = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if pruned {
                            break;
                        }
                    }
                    if pruned {
                        continue;
                    }
                    if top_len == SEARCH_BEAM
                        && (new_cost > worst_cost
                            || (new_cost == worst_cost && cand_idx >= worst_cand))
                    {
                        continue;
                    }
                    let key = (new_cost, cand_idx);
                    let pos = top[..top_len].partition_point(|&(c, idx, _)| (c, idx) < key);
                    if pos < top_len && top[pos].0 == new_cost && top[pos].1 == cand_idx {
                        continue;
                    }
                    let new_len = (top_len + 1).min(SEARCH_BEAM);
                    if pos < new_len {
                        top.copy_within(pos..new_len - 1, pos + 1);
                        top[pos] = (new_cost, cand_idx, parent_idx);
                        top_len = new_len;
                        if top_len == SEARCH_BEAM {
                            worst_cost = top[SEARCH_BEAM - 1].0;
                            worst_cand = top[SEARCH_BEAM - 1].1;
                        }
                    }
                }
            }
        }
        if top_len == 0 {
            return Err(TheoryError::NoFeasibleVoicing);
        }

        beam.clear();
        let mut layer_bp = Vec::with_capacity(top_len);
        for &(cost, cand_idx, parent_idx) in &top[..top_len] {
            beam.push((cost, cand_idx));
            layer_bp.push((cand_idx, parent_idx));
        }
        backpointers.push(layer_bp);
    }

    if beam.is_empty() {
        return Err(TheoryError::NoFeasibleVoicing);
    }
    let mut chosen = vec![0usize; span_layers.len()];
    let mut cursor = 0usize;
    for step in (0..span_layers.len()).rev() {
        let (cand_idx, parent_idx) = backpointers[step][cursor];
        chosen[step] = cand_idx;
        cursor = parent_idx;
    }
    let voicings: Vec<Vec<Pitch>> = chosen
        .into_iter()
        .enumerate()
        .map(|(step, cand_idx)| {
            layer_pool[span_layers[step]]
                .1
                .voicing(cand_idx)
                .iter()
                .map(|&v| Pitch::from_raw(v))
                .collect()
        })
        .collect();

    let mut movements: Vec<Vec<u8>> = Vec::with_capacity(voicings.len().saturating_sub(1));
    let mut total_movement = 0u32;
    let mut exceeded_total_target = false;
    for pair in voicings.windows(2) {
        let row: Vec<u8> = pair[0]
            .iter()
            .zip(pair[1].iter())
            .map(|(from, to)| from.semitone_distance_to(*to).unsigned_abs() as u8)
            .collect();
        let sum: u32 = row.iter().map(|&step| u32::from(step)).sum();
        if sum > u32::from(constraints.max_total_movement.unsigned_abs()) {
            exceeded_total_target = true;
        }
        total_movement += sum;
        movements.push(row);
    }

    Ok(VoiceLeadingResult {
        voicings,
        movements,
        total_movement,
        exceeded_total_target,
    })
}

/// 便捷入口：默认 3 声部。
pub fn realize_three_voices(spans: &[ChordSpan]) -> Result<VoiceLeadingResult, TheoryError> {
    realize(spans, &VoicingConstraints::THREE_VOICES)
}

/// 和声“去土味”色彩与转位风格（借鉴 HEMRecords 爵士/流行/电子编曲审美品控）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HarmonyColorStyle {
    /// 保留原和弦构成，仅做最紧凑声部连接。
    CleanTriad,
    /// 加入大九度色彩音（Add9），消除原位三和弦的僵硬感。
    AddNinth,
    /// 现代流行/爵士七和弦（Maj7 / Min7）。
    ModernSeventh,
    /// 爵士/R&B 壳式声部（Shell Voicing：根音 + 三音 + 七音，省去五音让低中频更通透）。
    ShellVoicing,
    /// Drop-2 开放排列（把次高音下移八度，立刻拓宽织体宽度与高级感）。
    Drop2Spread,
}

/// 把一组柱式和弦音高（升序 MIDI 音高）按指定色彩风格升级为更具空间感与现代审美的声部排列。
#[must_use]
pub fn colorize_chord_pitches(pitches: &[u8], style: HarmonyColorStyle) -> Vec<u8> {
    if pitches.is_empty() {
        return Vec::new();
    }
    let mut out = pitches.to_vec();
    out.sort_unstable();
    out.dedup();
    let root = out[0];
    let is_minor = out.iter().any(|&p| (p.wrapping_sub(root)) % 12 == 3);
    match style {
        HarmonyColorStyle::CleanTriad => out,
        HarmonyColorStyle::AddNinth => {
            let ninth = root.saturating_add(14).min(108);
            if !out.contains(&ninth) {
                out.push(ninth);
            }
            out.sort_unstable();
            out
        }
        HarmonyColorStyle::ModernSeventh => {
            let seventh_interval = if is_minor { 10 } else { 11 };
            let seventh = root.saturating_add(seventh_interval).min(108);
            if !out.contains(&seventh) {
                out.push(seventh);
            }
            out.sort_unstable();
            out
        }
        HarmonyColorStyle::ShellVoicing => {
            let third = root.saturating_add(if is_minor { 3 } else { 4 }).min(108);
            let seventh = root.saturating_add(if is_minor { 10 } else { 11 }).min(108);
            let mut shell = vec![root, third, seventh];
            shell.sort_unstable();
            shell.dedup();
            shell
        }
        HarmonyColorStyle::Drop2Spread => {
            if out.len() < 4 {
                let seventh = root.saturating_add(if is_minor { 10 } else { 11 }).min(108);
                if !out.contains(&seventh) {
                    out.push(seventh);
                    out.sort_unstable();
                }
            }
            if out.len() >= 3 {
                let second_highest_idx = out.len() - 2;
                if out[second_highest_idx] >= 24 {
                    out[second_highest_idx] -= 12;
                }
            }
            out.sort_unstable();
            out.dedup();
            out
        }
    }
}

#[cfg(test)]
mod counterpoint_tests {
    use super::*;
    use crate::pitch::PitchClass;
    use crate::progression::{Degree, Meter, Progression};
    use crate::scale::{Scale, ScaleKind};

    #[test]
    fn realize_avoids_parallel_fifths_when_clean_voicing_exists() {
        let key = Scale::new(PitchClass::C, ScaleKind::Major);
        let prog = Progression::new(
            ["I", "IV", "V", "I"]
                .into_iter()
                .map(|d| Degree::parse(d).expect("degree"))
                .collect(),
            Meter::COMMON,
            4,
        )
        .expect("valid progression");
        let spans = prog.expand(&key).expect("expand spans");
        let res = realize_three_voices(&spans).expect("three-voice realization");
        for pair in res.voicings.windows(2) {
            let prev = &pair[0];
            let curr = &pair[1];
            for i in 0..prev.len() {
                let dir_i = curr[i].value().cmp(&prev[i].value());
                if dir_i == std::cmp::Ordering::Equal {
                    continue;
                }
                for j in (i + 1)..prev.len() {
                    if curr[j].value().cmp(&prev[j].value()) == dir_i {
                        let prev_iv = (prev[j].value() - prev[i].value()) % 12;
                        let curr_iv = (curr[j].value() - curr[i].value()) % 12;
                        assert!(
                            !(prev_iv == 7 && curr_iv == 7),
                            "parallel 5th detected between voices {i} and {j}: {prev:?} -> {curr:?}"
                        );
                        assert!(
                            !(prev_iv == 0 && curr_iv == 0),
                            "parallel octave detected between voices {i} and {j}: {prev:?} -> {curr:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn harmony_color_voicings_upgrade_block_triads() {
        let c_maj = [60u8, 64, 67];
        assert_eq!(
            colorize_chord_pitches(&c_maj, HarmonyColorStyle::AddNinth),
            vec![60, 64, 67, 74]
        );
        assert_eq!(
            colorize_chord_pitches(&c_maj, HarmonyColorStyle::ShellVoicing),
            vec![60, 64, 71]
        );
        assert_eq!(
            colorize_chord_pitches(&c_maj, HarmonyColorStyle::Drop2Spread),
            vec![55, 60, 64, 71]
        );
    }

    #[test]
    fn slash_chords_pin_lowest_voice_to_bass_pitch_class() {
        let spans = crate::progression::expand_chord_symbols("C/E-C/G-Am/G-F/A", Meter::COMMON, 4)
            .expect("expand slash chords");
        let res = realize_three_voices(&spans).expect("three-voice slash realization");
        let bass_pcs: Vec<u8> = res.voicings.iter().map(|v| v[0].value() % 12).collect();
        // E=4, G=7, G=7, A=9
        assert_eq!(bass_pcs, vec![4, 7, 7, 9]);
    }

    #[test]
    fn extended_chords_produce_distinct_pitch_class_sets_in_three_voices() {
        let cases = ["Cmaj7", "Cmaj9", "C7", "C9", "C11", "C13", "Cm7", "Cm9"];
        let mut sets = std::collections::BTreeSet::new();
        for sym in cases {
            let spans = crate::progression::expand_chord_symbols(sym, Meter::COMMON, 1)
                .expect("expand extended chord");
            let res = realize_three_voices(&spans).expect("realize extended chord");
            let mut pcs: Vec<u8> = res.voicings[0].iter().map(|p| p.value() % 12).collect();
            pcs.sort_unstable();
            assert!(
                sets.insert(pcs.clone()),
                "extended chord {sym} collapsed to duplicate pitch-class set {pcs:?}"
            );
        }
    }
}
