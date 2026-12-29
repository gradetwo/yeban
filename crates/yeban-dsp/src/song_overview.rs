//! 整曲多层可视化总览图：离线四层分析（设计稿 `yeban-songmap-design.md` Phase 1）。

use crate::loudness::GatedLoudness;
use rayon::prelude::*;
use realfft::RealFftPlanner;
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// 设计稿 schema 版本（§8.2；1.1 起加 `repetition` 与 `arrangement_repetition`；
pub const SONG_OVERVIEW_SCHEMA_VERSION: &str = "1.2";

/// 8 频段边界（Hz），顺序为 Sub → Air（设计稿 §4.1）。
pub const BAND_DEFINITIONS_HZ: [[f32; 2]; 8] = [
    [20.0, 90.0],
    [90.0, 250.0],
    [250.0, 500.0],
    [500.0, 1000.0],
    [1000.0, 2000.0],
    [2000.0, 5000.0],
    [5000.0, 10000.0],
    [10000.0, 20000.0],
];

/// STFT 窗长（点数，设计稿 §4.4）。
pub const STFT_WINDOW: usize = 4096;
/// STFT 步进（点数，50% 重叠，设计稿 §4.4）。
pub const STFT_HOP: usize = 2048;
/// 粉红倾斜补偿斜率（dB/oct，设计稿 §4.3）。
pub const TILT_DB_PER_OCTAVE: f32 = 4.5;
/// 频段能量无读数哨兵（dB）：该频段无可测能量时记此值（与 app 显示下沿
/// `BAND_DB_FLOOR = -36.0` 同名异义，故改名区分）。
pub const BAND_DB_NO_READING: f32 = -120.0;
/// 响度无读数哨兵（LUFS）：窗口未满、静音或无音频时记此值
pub const NO_LOUDNESS_READING_LUFS: f32 = -70.0;

/// 情绪张力权重（设计稿 §3.2）：感知响度。
pub const WEIGHT_LOUDNESS: f32 = 0.30;
/// 情绪张力权重（设计稿 §3.2）：事件密度。
pub const WEIGHT_DENSITY: f32 = 0.20;
/// 情绪张力权重（设计稿 §3.2）：音区高度。
pub const WEIGHT_PITCH: f32 = 0.20;
/// 情绪张力权重（设计稿 §3.2）：和声张力。
pub const WEIGHT_HARMONY: f32 = 0.15;
/// 情绪张力权重（设计稿 §3.2）：配器激活厚度。
pub const WEIGHT_ORCHESTRATION: f32 = 0.15;

/// 曲风预设档（设计稿 §3.6，Phase 2）：三档权重。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TensionProfile {
    /// 均衡流行摇滚（默认）。
    #[default]
    Default,
    /// 管弦 / 原声叙事。
    Orchestral,
    /// 电子 / 律动。
    Electronic,
}

impl TensionProfile {
    /// 档名（进 `song_meta.profile`，与 MCP `profile` 参数同一组词）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Orchestral => "orchestral",
            Self::Electronic => "electronic",
        }
    }

    /// 按档名解析；未知档名返回 `None`（调用方响亮拒绝，不静默回退）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "default" => Some(Self::Default),
            "orchestral" => Some(Self::Orchestral),
            "electronic" => Some(Self::Electronic),
            _ => None,
        }
    }

    /// 本档的五维权重 `[响度, 密度, 音区, 和声, 配器]`，和恒为 1.0。
    #[must_use]
    pub const fn weights(self) -> [f32; 5] {
        match self {
            Self::Default => [
                WEIGHT_LOUDNESS,
                WEIGHT_DENSITY,
                WEIGHT_PITCH,
                WEIGHT_HARMONY,
                WEIGHT_ORCHESTRATION,
            ],
            Self::Orchestral => [0.25, 0.15, 0.30, 0.20, 0.10],
            Self::Electronic => [0.35, 0.30, 0.10, 0.10, 0.15],
        }
    }
}

/// 方差自适应衰减的 σ 门限（设计稿 §3.6）：某特征全曲标准差 ≤ 0.05 时视为
pub const ADAPTIVE_SIGMA_THRESHOLD: f32 = 0.05;
/// 方差自适应衰减的幅度：死特征的权重衰减 50%。
pub const ADAPTIVE_ATTENUATION: f32 = 0.5;

/// 方差自适应权重（设计稿 §3.6）：死特征权重 × 0.5，腾出的权重按比例重分配
#[must_use]
pub fn adaptive_weights(base: [f32; 5], std_devs: [f32; 5]) -> [f32; 5] {
    let mut attenuated = [0.0f32; 5];
    let mut removed = 0.0f32;
    for i in 0..5 {
        if std_devs[i] <= ADAPTIVE_SIGMA_THRESHOLD {
            attenuated[i] = base[i] * ADAPTIVE_ATTENUATION;
            removed += base[i] - attenuated[i];
        } else {
            attenuated[i] = base[i];
        }
    }
    if removed <= 0.0 {
        return base;
    }
    let active_sum: f32 = attenuated
        .iter()
        .zip(std_devs.iter())
        .filter(|(_, sigma)| **sigma > ADAPTIVE_SIGMA_THRESHOLD)
        .map(|(&w, _)| w)
        .sum();
    if active_sum <= 0.0 {
        let sum: f32 = attenuated.iter().sum();
        if sum > 0.0 {
            return attenuated.map(|w| w / sum);
        }
        return base;
    }
    let mut out = attenuated;
    for (i, w) in out.iter_mut().enumerate() {
        if std_devs[i] > ADAPTIVE_SIGMA_THRESHOLD {
            *w += removed * attenuated[i] / active_sum;
        }
    }
    out
}

/// 期望结构包络带的半宽（张力单位，Phase 2 择优值）：期望等级 L（1–5 级）的
pub const ENVELOPE_HALF_WIDTH: f32 = 0.15;
/// 期望带偏离告警阈值（张力单位，Phase 2 择优值）：实际张力超出期望带边界
pub const ENVELOPE_DEVIATION_ALERT: f32 = 0.15;
/// 包络带缺失哨兵：该小节无期望等级时 `envelope_lo` / `envelope_hi` 记此值
pub const NO_ENVELOPE: f32 = -1.0;

/// 期望等级（1–5 级）→ 期望带 `[下沿, 上沿]`（夹到 [0, 1]）；等级越界时
#[must_use]
pub fn envelope_band(level: u8) -> Option<(f32, f32)> {
    if !(1..=5).contains(&level) {
        return None;
    }
    let center = 0.1 + 0.2 * f32::from(level - 1);
    Some((
        (center - ENVELOPE_HALF_WIDTH).max(0.0),
        (center + ENVELOPE_HALF_WIDTH).min(1.0),
    ))
}

/// 实际张力相对期望带的偏离量（≥ 0）：带内为 0，带外为到最近边界的距离。
#[must_use]
pub fn envelope_deviation(tension: f32, band_lo: f32, band_hi: f32) -> f32 {
    if band_lo < 0.0 || band_hi < 0.0 {
        return 0.0;
    }
    (band_lo - tension).max(tension - band_hi).max(0.0)
}

/// 响度归一化锚点下限（LUFS，设计稿 §3.2）：极弱背景。
pub const LOUDNESS_ANCHOR_MIN_LUFS: f32 = -36.0;
/// 响度归一化锚点上限（LUFS，设计稿 §3.2）：母带级满载高潮。
pub const LOUDNESS_ANCHOR_MAX_LUFS: f32 = -8.0;
/// 音区归一化锚点下限（MIDI，设计稿 §3.2）：C2。
pub const PITCH_ANCHOR_MIN_MIDI: f32 = 36.0;
/// 音区归一化锚点上限（MIDI，设计稿 §3.2）：C6。
pub const PITCH_ANCHOR_MAX_MIDI: f32 = 84.0;
/// 密度归一化锚点（音符/秒，设计稿 §3.2）：120 BPM 下双轨十六分音符满铺。
pub const DENSITY_ANCHOR_NOTES_PER_SEC: f32 = 16.0;

/// 双边滤波时间核半径（拍，设计稿 §3.4）。
pub const BILATERAL_RADIUS_BEATS: usize = 2;
/// 双边滤波值域高斯核 σ_v（设计稿 §3.4）。
pub const BILATERAL_SIGMA_V: f32 = 0.18;

/// 柱式和弦聚类窗（秒，设计稿 §6.1）：同一拍内 30 ms 内的齐奏记为 1 次触发。
pub const CLUSTER_WINDOW_SECONDS: f32 = 0.030;

/// 粗糙度未归一化求和的参考锚点（设计稿 §3.3 未定此常数，此处钉死）：
pub const ROUGHNESS_REFERENCE: f64 = 0.5;

/// 低频中段淤积诊断阈值（dB）：Band 3 超过其余 7 频段均值多少即记超标。
pub const LOW_MID_EXCESS_DB: f32 = 4.0;
/// 诊断所需的最短连续小节数。
pub const DIAGNOSTIC_MIN_BARS: usize = 4;

/// 分轨频率打架：可听门限（dBFS，设计稿 §8.2 追加，schema 1.2）：低于满刻度
pub const CLASH_AUDIBILITY_FLOOR_DB: f32 = -60.0;
/// 分轨频率打架：重叠度重档下限（Wang 2026-11-11 13:17 定：输出以频谱重叠度
pub const CLASH_SEVERE_OVERLAP: f32 = 0.5;
/// 分轨频率打架：重叠度中档下限：重叠度 0.25–0.5 为中档（差距 3–6 dB，
pub const CLASH_MODERATE_OVERLAP: f32 = 0.25;
/// 分轨频率打架：每条轨在某拍的某频段参评的前提——该频段能量距该轨当拍最响
pub const CLASH_TRACK_BAND_FLOOR_DB: f32 = 20.0;
/// 分轨频率打架：每曲最多报几条（按重叠度降序截断；截断前的组数进
pub const CLASH_MAX_ENTRIES: usize = 20;

/// 段内自相似度：重复判定阈值（余弦相似度；设计稿 §8.2 追加：重复段检查）。
pub const REPEAT_SIMILARITY: f32 = 0.95;
/// 段内自相似度：成段重复的最短小节数（短于此只算撞分，不报段落）。
pub const MIN_REPEAT_BARS: usize = 4;
/// 段内自相似度：邻居间隔下限（小节）：间隔小于此的对是同质邻居，
pub const NEIGHBOR_GAP_BARS: usize = 4;
/// 段内自相似度：`best_matches` 最多保留几对。
pub const BEST_MATCHES_LIMIT: usize = 5;
/// 段内自相似度：疏密 Onset 率的固定锚点（次/拍）：`DENSITY_ANCHOR_NOTES_PER_SEC`
pub const DENSITY_ONSETS_PER_BEAT_ANCHOR: f32 = 8.0;
/// 压缩压扁诊断阈值：谱面力度在窗口内至少上升这么多（0–1 归一化力度）。
pub const SQUASH_SCORE_RISE: f32 = 0.25;
/// 压缩压扁诊断阈值：渲染 LUFS 在窗口内至多上升这么多（LU）。
pub const SQUASH_LUFS_RISE_MAX: f32 = 0.5;

/// 默认速度（BPM）：谱面未给速度图时用。
pub const DEFAULT_BPM: f32 = 120.0;
/// 默认每小节拍数：谱面未给时用 4/4。
pub const DEFAULT_BEATS_PER_BAR: u32 = 4;

/// 半音名（C = 0），用于 [`SongMeta::key_signature`]。
pub const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// 一个音符事件（谱面输入的最小单位）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteEvent {
    /// 起始拍（≥ 0）。
    pub start_beat: f32,
    /// 时值（拍；≤ 0 的音符只计 Onset，不计发声）。
    pub duration_beats: f32,
    /// MIDI 音高号（0–127）。
    pub midi: u8,
    /// 力度（0–127）。
    pub velocity: u8,
    /// 轨道编号（用于配器厚度统计中的活跃轨道数）。
    pub track: u32,
    /// 是否打击乐轨道（疏密层分轨的依据；打击组只算 Onset 率）。
    pub is_percussion: bool,
}

/// 速度图中的一次变速。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TempoChange {
    /// 变速发生的拍（≥ 0）。
    pub beat: f32,
    /// 新速度（BPM，必须 > 0）。
    pub bpm: f32,
}

/// 段落标记（Marker）：双边滤波的硬切断边界，也是小节 `section` 标签的来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionMarker {
    /// 段落起始小节（1-based）。
    pub bar: u32,
    /// 段落结束小节（1-based，含端；`None` = 延续到下一段或曲终）。
    pub end_bar: Option<u32>,
    /// 段落名（如 "Intro"、"Chorus"）。
    pub label: String,
    /// 期望张力等级（1–5 级；`None` = 未标注）。
    pub expected_level: Option<u8>,
}

/// Phase 2 分析选项（`analyze_song_overview` 的默认选项 = 全默认）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AnalysisOptions {
    /// 曲风预设档（默认 [`TensionProfile::Default`]）。
    pub profile: TensionProfile,
    /// 按段落名给的期望张力等级（段落名 → 1–5 级；越界值忽略）。
    pub expected_levels: std::collections::BTreeMap<String, u8>,
}

impl AnalysisOptions {
    /// 只指定曲风档的选项（无期望等级表）。
    #[must_use]
    pub fn with_profile(profile: TensionProfile) -> Self {
        Self {
            profile,
            expected_levels: std::collections::BTreeMap::new(),
        }
    }
}

/// 把期望等级表写到谱面 Marker 上（按段落名精确匹配；越界等级与无匹配段落
pub fn apply_expected_levels(
    score: &mut ScoreInput,
    levels: &std::collections::BTreeMap<String, u8>,
) {
    for marker in &mut score.markers {
        if let Some(&level) = levels.get(&marker.label)
            && (1..=5).contains(&level)
        {
            marker.expected_level = Some(level);
        }
    }
}

/// 谱面输入：render/model 线把 `YebanProjectV1` 映射到本结构。
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreInput {
    /// 全部音符事件（无序也可，分析内部按需排序）。
    pub notes: Vec<NoteEvent>,
    /// 速度图（可空；空即全曲 [`DEFAULT_BPM`]；条目按拍升序排列，
    pub tempo_map: Vec<TempoChange>,
    /// 每小节拍数（0 即 [`DEFAULT_BEATS_PER_BAR`]）。
    pub beats_per_bar: u32,
    /// 精确每小节四分音符拍数（如 5/8 = `2.5`、7/16 = `1.75`、3/8 = `1.5`、9/8 = `4.5`）。
    /// `None` 时回退到 `beats_per_bar as f32`。
    pub exact_beats_per_bar: Option<f32>,
    /// 拍号变更点（拍位置, 每小节拍数）；空 = 全曲沿用 `beats_per_bar`。
    pub meter_changes: Vec<(f32, f32)>,
    /// 调号主音的音高类别（0 = C，…，11 = B；超出范围时取模）。
    pub key_tonic_pc: u8,
    /// 是否小调（决定效价值色相的冷暖：小调为负、大调为正）。
    pub is_minor: bool,
    /// 段落标记（可空）。
    pub markers: Vec<SectionMarker>,
}

impl Default for ScoreInput {
    fn default() -> Self {
        Self {
            notes: Vec::new(),
            tempo_map: Vec::new(),
            beats_per_bar: DEFAULT_BEATS_PER_BAR,
            exact_beats_per_bar: None,
            meter_changes: Vec::new(),
            key_tonic_pc: 0,
            is_minor: false,
            markers: Vec::new(),
        }
    }
}

impl ScoreInput {
    /// 每小节拍数（0 时回退到 [`DEFAULT_BEATS_PER_BAR`]）。
    #[must_use]
    pub fn beats_per_bar(&self) -> u32 {
        if self.beats_per_bar == 0 {
            DEFAULT_BEATS_PER_BAR
        } else {
            self.beats_per_bar
        }
    }

    /// 精确每小节四分音符拍数（支持 5/8、7/16、3/8、9/8 等非整数倍拍号）。
    #[must_use]
    pub fn beats_per_bar_f32(&self) -> f32 {
        self.exact_beats_per_bar
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or_else(|| self.beats_per_bar() as f32)
    }

    /// 归一化拍号变更表：首项恒为拍 0，同一拍重复变更取最后一条。
    fn normalized_meter_changes(&self) -> Vec<(f32, f32)> {
        let mut changes: Vec<(f32, f32)> = self
            .meter_changes
            .iter()
            .copied()
            .filter(|(beat, bpb)| beat.is_finite() && *beat >= 0.0 && bpb.is_finite() && *bpb > 0.0)
            .collect();
        changes.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f32, f32)> = Vec::new();
        for (beat, bpb) in changes {
            if let Some(last) = merged.last_mut()
                && (last.0 - beat).abs() <= 1e-6
            {
                last.1 = bpb;
                continue;
            }
            merged.push((beat, bpb));
        }
        match merged.first_mut() {
            Some(first) if first.0.abs() <= 1e-6 => first.0 = 0.0,
            _ => merged.insert(0, (0.0, self.beats_per_bar_f32())),
        }
        merged
    }

    /// 覆盖到 `max_beat` 为止的逐小节 `[start_beat, end_beat)` 边界。
    #[must_use]
    pub fn bar_bounds_until(&self, max_beat: f32) -> Vec<(f32, f32)> {
        let mut bars = Vec::new();
        if !max_beat.is_finite() || max_beat <= 1e-4 {
            return bars;
        }
        let changes = self.normalized_meter_changes();
        let mut start = 0.0_f32;
        let mut index = 0usize;
        while start < max_beat - 1e-4 {
            while index + 1 < changes.len() && changes[index + 1].0 <= start + 1e-4 {
                index += 1;
            }
            let bpb = changes[index].1;
            let natural = start + bpb;
            let end = match changes.get(index + 1) {
                Some(&(next_beat, _)) if next_beat > start + 1e-4 && next_beat < natural => {
                    next_beat
                }
                _ => natural,
            };
            let end = end.max(start + 1e-4);
            bars.push((start, end));
            start = end;
        }
        bars
    }

    /// 第 `bar_index` 小节的 `[start_beat, end_beat)`。
    #[must_use]
    pub fn bar_span_at(&self, bar_index: usize) -> (f32, f32) {
        let changes = self.normalized_meter_changes();
        let mut start = 0.0_f32;
        let mut index = 0usize;
        for step in 0..=bar_index {
            while index + 1 < changes.len() && changes[index + 1].0 <= start + 1e-4 {
                index += 1;
            }
            let bpb = changes[index].1;
            let natural = start + bpb;
            let end = match changes.get(index + 1) {
                Some(&(next_beat, _)) if next_beat > start + 1e-4 && next_beat < natural => {
                    next_beat
                }
                _ => natural,
            };
            let end = end.max(start + 1e-4);
            if step == bar_index {
                return (start, end);
            }
            start = end;
        }
        (start, start + self.beats_per_bar_f32())
    }
}

/// 渲染音频输入：交错立体声 `f32` 切片 + 采样率。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioInput<'a> {
    /// 交错立体声采样（L, R, L, R, …）；奇数长度时末尾单个采样忽略。
    pub samples: &'a [f32],
    /// 采样率（Hz；必须 > 0 且有限，否则分析把音频当作缺失处理）。
    pub sample_rate: f32,
}

impl AudioInput<'_> {
    /// 帧数（立体声帧 = 采样数 / 2）。
    #[must_use]
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    /// 时长（秒；采样率非法时为 0）。
    #[must_use]
    pub fn duration_sec(&self) -> f32 {
        if self.sample_rate.is_finite() && self.sample_rate > 0.0 {
            self.frames() as f32 / self.sample_rate
        } else {
            0.0
        }
    }

    /// 是否无音频帧。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames() == 0
    }
}

/// 结构异常（diagnostics）：MCP 工具默认返回的自动提炼摘要，也是 UI 高亮的依据。
#[derive(Debug, Clone, PartialEq)]
pub struct Anomaly {
    /// 异常覆盖的小节区间（闭区间，1-based，如 `[33, 40]`）。
    pub bars: [u32; 2],
    /// 异常类型。
    pub anomaly_type: AnomalyType,
    /// 人类可读描述，含实测数值（如 "Band 3 (250-500Hz) exceeds tilted balance by +5.2 dB"）。
    pub description: String,
}

/// 结构异常的类型（设计稿 §8.2 示例列出的两类；Phase 2 加期望带偏离一类；
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnomalyType {
    /// 低频中段淤积：Band 3（250–500 Hz）持续高于其余频段均值。
    LowMidBuildup,
    /// 总线压缩压扁：谱面力度上升、渲染 LUFS 几乎不动。
    CompressionSquash,
    /// 期望带偏离（Phase 2，设计稿 §3.5）：实际张力超出用户标注的期望带
    EnvelopeDeviation,
    /// 成段重复（schema 1.1，设计稿 §8.2 追加）：连续 ≥ [`MIN_REPEAT_BARS`]
    ArrangementRepetition,
    /// 立体声反相抵消：连续 ≥ [`DIAGNOSTIC_MIN_BARS`] 小节 L-R 相关系数低于 −0.25，单声道回放能量严重塌陷。
    PhaseCancellation,
    /// 直流偏置：连续 ≥ [`DIAGNOSTIC_MIN_BARS`] 小节存在明显 DC 偏置（`|mean| > 0.02`），吞噬动态余量并易致剪辑爆音。
    DcOffset,
    /// 编曲注水 / 缺乏层次变化：连续 ≥ 8 小节张力波动极低且激活配器层数完全静止。
    FlatArrangement,
    /// 超低频淤积（Kick/Bass 打架）：Band 0 (20–90 Hz) 与 Band 1 (90–250 Hz) 持续高出中频均值 +6 dB 以上。
    SubBassMud,
    /// 副歌缺乏爆发反差：整曲 ≥ 16 小节但高潮段相对中位响度抬升不足 1.5 LU 且张力抬升不足 0.08。
    LowChorusContrast,
    /// Drop 冲击力不足（Build-up → Drop 切换缺少能量或超低频释放，对应 HEMRecords《什么是Drop？》）。
    WeakDropImpact,
}

impl AnomalyType {
    /// JSON 里的类型名（设计稿 §8.2 的 `type` 字段）。
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LowMidBuildup => "low_mid_buildup",
            Self::CompressionSquash => "compression_squash",
            Self::EnvelopeDeviation => "envelope_deviation",
            Self::ArrangementRepetition => "arrangement_repetition",
            Self::PhaseCancellation => "phase_cancellation",
            Self::DcOffset => "dc_offset",
            Self::FlatArrangement => "flat_arrangement",
            Self::SubBassMud => "sub_bass_mud",
            Self::LowChorusContrast => "low_chorus_contrast",
            Self::WeakDropImpact => "weak_drop_impact",
        }
    }

    /// 面向制作人的可执行修改建议（HEMe 式定向审听提示）。
    #[must_use]
    pub const fn actionable_hint(&self) -> &'static str {
        match self {
            Self::LowMidBuildup => "在非低音乐器上做 250–500 Hz 窄带衰减或高通，释放中低频清晰度。",
            Self::CompressionSquash => {
                "放宽母线压缩阈值/比率或减慢 Attack，保留瞬态与副歌动态反差。"
            }
            Self::EnvelopeDeviation => {
                "对照目标段落张力曲线，通过增减配器层或滤波自动化收紧/推高能量。"
            }
            Self::ArrangementRepetition => {
                "在重复段第 4/8 小节末端加入鼓花、停顿留白或高音区新动机打破听觉疲劳。"
            }
            Self::PhaseCancellation => {
                "检查立体声扩展器/叠加音色反相，并对 120 Hz 以下低频收束为单声道。"
            }
            Self::DcOffset => "在源轨或母线最前端插入 20–30 Hz 高通滤波器消除直流偏置。",
            Self::FlatArrangement => {
                "连续多小节张力与配器无变化（疑似注水），建议每 4–8 小节切换织体、加滤波扫频或过门。"
            }
            Self::SubBassMud => {
                "超低频与低中频堆积，建议检查 Kick 与 808/Bass 相位对齐、开启侧链避让并清理非低音轨 100 Hz 以下成分。"
            }
            Self::LowChorusContrast => {
                "副歌相对主歌爆发力不足，建议主歌适当收窄频宽/减轨，副歌放开高频空气感与立体声宽度。"
            }
            Self::WeakDropImpact => {
                "Build-up 进入 Drop 缺少冲击反差，建议在 Drop 前半拍留白静音、高通收紧铺垫并在落拍释放单声道 Sub。"
            }
        }
    }
}

/// 歌曲元数据（设计稿 §8.2 `song_meta`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SongMeta {
    /// 总小节数。
    pub total_bars: u32,
    /// 总时长（秒；有音频时取音频时长，否则取谱面按速度图折算的时长）。
    pub duration_sec: f32,
    /// 基准速度（BPM；速度图首条，未给时为 [`DEFAULT_BPM`]）。
    pub base_bpm: f32,
    /// 调号（如 "D minor"、"C major"）。
    pub key_signature: String,
    /// 权重预设档：Phase 2 的 3 档（`default` / `orchestral` / `electronic`，
    pub profile: String,
}

/// 结构摘要（设计稿 §8.2 `structural_summary`）。
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralSummary {
    /// 张力最高的小节（1-based；无小节时为 0）。
    pub climax_bar: u32,
    /// 最高张力（0–1）。
    pub climax_tension: f32,
    /// 动态范围（LU：短时 LUFS 的最大值减最小值；无有效读数时为 0）。
    pub dynamic_range_lu: f32,
    /// 检测到的结构异常（与 [`SongOverview::diagnostics`] 同一份列表）。
    pub detected_anomalies: Vec<Anomaly>,
}

/// 最相似小节对（`repetition.best_matches` 的一条；设计稿 §8.2 追加，schema 1.1）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BestMatch {
    /// 较早的小节（1-based）。
    pub bar_a: u32,
    /// 较晚的小节（1-based；`bar_b - bar_a >= NEIGHBOR_GAP_BARS`）。
    pub bar_b: u32,
    /// 余弦相似度（0–1）。
    pub similarity: f32,
}

/// 成段重复（`repetition.repeated_passages` 的一条）：连续 ≥ [`MIN_REPEAT_BARS`]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RepeatedPassage {
    /// 重复段的小节区间（闭区间，1-based）。
    pub bars: [u32; 2],
    /// 匹配到的源段区间（闭区间，1-based；与 `bars` 同长）。
    pub source_bars: [u32; 2],
    /// 该段逐小节相似度的均值（0–1）。
    pub mean_similarity: f32,
}

/// 段内自相似度摘要（设计稿 §8.2 追加：`SongOverview.repetition`，schema 1.1）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RepetitionSummary {
    /// 相似度最高的前 [`BEST_MATCHES_LIMIT`] 对小节（降序；间隔 ≥ [`NEIGHBOR_GAP_BARS`]）。
    pub best_matches: Vec<BestMatch>,
    /// 机械指数（0–1）：最佳非邻匹配 ≥ [`REPEAT_SIMILARITY`] 的小节占比。
    pub mechanical_index: f32,
    /// 成段重复（连续 ≥ [`MIN_REPEAT_BARS`] 小节、逐小节匹配到前面某段）。
    pub repeated_passages: Vec<RepeatedPassage>,
}

/// 分轨频率打架检测的一条分轨输入（设计稿 §8.2 追加，schema 1.2）：渲染侧
#[derive(Debug, Clone)]
pub struct StemInput<'a> {
    /// 轨 id（`EntityId` 的规范字符串）。
    pub track_id: &'a str,
    /// 轨名（显示用）。
    pub track_name: &'a str,
    /// 该轨 solo 渲染的音频（交错立体声，与混音同采样率、同长度）。
    pub audio: AudioInput<'a>,
}

/// `frequency_clash.entries[]` 里的一条轨引用。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClashTrackRef {
    /// 轨 id。
    pub track_id: String,
    /// 轨名。
    pub track_name: String,
}

/// 分轨频率打架严重度分档（由重叠度划，见 [`severity_band`]；Wang 2026-11-11
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClashSeverity {
    /// 重叠度 > 0.5（差距 < 3 dB）。
    Severe,
    /// 重叠度 0.25–0.5（含 0.25 与 0.5；差距 3–6 dB）。
    Moderate,
    /// 重叠度 < 0.25（差距 > 6 dB）。
    #[default]
    Mild,
}

/// 分轨频率打架的一条（`frequency_clash.entries[]` 的一条；设计稿 §8.2 追加，
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FrequencyClashEntry {
    /// 小节号（1-based）。
    pub bar: u32,
    /// 频段下标（0–7，Sub → Air；Hz 区间见 [`BAND_DEFINITIONS_HZ`]）。
    pub band: u8,
    /// 最响的轨（该组重叠度最大那拍的胜者）。
    pub track_a: ClashTrackRef,
    /// 次响的轨（与 `track_a` 同拍同频段参评）。
    pub track_b: ClashTrackRef,
    /// 该组各拍重叠度的最大值（0–1；1 = 两轨等能）。
    pub overlap: f32,
    /// 该组各拍重叠度的均值（0–1）。
    pub mean_overlap: f32,
    /// 两轨在该组重叠度最大那拍的频段能量差距（dB；只作参考，不定性：
    pub gap_db: f32,
    /// 严重度分档（由 `overlap` 划，见 [`severity_band`]）。
    pub severity: ClashSeverity,
    /// 该小节里这对轨在该频段参评的拍数。
    pub beats: u32,
}

/// 分轨频率打架：某一小节的总体重叠度（`frequency_clash.bar_overlaps[]` 的一条）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BarOverlap {
    /// 小节号（1-based）。
    pub bar: u32,
    /// 该小节全部参评（拍，频段）重叠度的均值（0–1）。
    pub overlap: f32,
    /// 该小节全部参评（拍，频段）重叠度的最大值（0–1）。
    pub max_overlap: f32,
}

/// 分轨频率打架摘要（设计稿 §8.2 追加：`SongOverview.frequency_clash`，schema 1.2；
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FrequencyClashSummary {
    /// 重叠组总数（截断前；`entries.len()` ≤ [`CLASH_MAX_ENTRIES`]）。
    pub total_groups: usize,
    /// 全曲总体重叠度：全部参评（拍，频段）重叠度的均值（0–1；无参评时 0.0）。
    pub overall_overlap: f32,
    /// 每小节总体重叠度（只含至少一处参评的小节，按小节升序）。
    pub bar_overlaps: Vec<BarOverlap>,
    /// 按重叠度降序的前 [`CLASH_MAX_ENTRIES`] 条。
    pub entries: Vec<FrequencyClashEntry>,
}

/// 小节级列式序列（设计稿 §8.2：MCP 默认返回小节级**列式**数组，
#[derive(Debug, Clone, PartialEq)]
pub struct BarSeries {
    /// 小节号（1-based）。
    pub bar: Vec<u32>,
    /// 小节起始时刻（秒）。
    pub time_sec: Vec<f32>,
    /// 段落名（取该小节所属的最近 Marker；无 Marker 时为 `"Untitled"`）。
    pub section: Vec<String>,
    /// 综合情绪张力（0–1，双边滤波后按小节取均值）。
    pub tension: Vec<f32>,
    /// 效价值色相（−1–1：负为冷色小调、暗淡；正为暖色大调、明亮）。
    pub valence_hue: Vec<f32>,
    /// 短时 LUFS（3 s 滑窗；无有效读数时为 [`NO_LOUDNESS_READING_LUFS`]）。
    pub lufs_short: Vec<f32>,
    /// 小节内瞬时 LUFS（400 ms 窗）的最大值；无有效读数时为哨兵值。
    pub lufs_momentary_max: Vec<f32>,
    /// 谱面力度（0–1：本小节起音的平均力度 / 127；无起音时为 0）。
    pub score_dyn: Vec<f32>,
    /// 期望带下沿（Phase 2，设计稿 §3.5）：有期望等级的小节为带下沿，
    pub envelope_lo: Vec<f32>,
    /// 期望带上沿（Phase 2）：有期望等级的小节为带上沿，无等级为哨兵。
    pub envelope_hi: Vec<f32>,
    /// 实际张力相对期望带的偏离量（Phase 2）：带内或无等级时为 0，
    pub target_deviation: Vec<f32>,
    /// 旋律组去重后 Onset 率（次/拍）。
    pub density_pitched_onsets_per_beat: Vec<f32>,
    /// 旋律组发声占空比（0–1）。
    pub density_pitched_duty: Vec<f32>,
    /// 打击组 Onset 率（次/拍）。
    pub density_perc_onsets_per_beat: Vec<f32>,
    /// 8 频段倾斜补偿后能量（dB，顺序 Sub → Air；无音频时全为 [`BAND_DB_NO_READING`]）。
    pub bands_tilted_db: Vec<[f32; 8]>,
}

impl BarSeries {
    /// 列长（= 总小节数）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.bar.len()
    }

    /// 是否无小节。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bar.is_empty()
    }
}

/// 整曲总览分析结果（设计稿 §8.2 的顶层形状）。
#[derive(Debug, Clone, PartialEq)]
pub struct SongOverview {
    /// Schema 版本（恒为 [`SONG_OVERVIEW_SCHEMA_VERSION`]）。
    pub schema_version: &'static str,
    /// 歌曲元数据。
    pub song_meta: SongMeta,
    /// 频段定义（Hz，恒为 [`BAND_DEFINITIONS_HZ`]，Sub → Air）。
    pub band_definitions_hz: [[f32; 2]; 8],
    /// 方差自适应后的实际权重 `[响度, 密度, 音区, 和声, 配器]`（Phase 2，
    pub effective_weights: [f32; 5],
    /// 结构摘要（含高潮小节、动态范围与异常列表）。
    pub structural_summary: StructuralSummary,
    /// 段内自相似度摘要（schema 1.1：最相似小节对、机械指数与成段重复）。
    pub repetition: RepetitionSummary,
    /// 分轨频率打架摘要（schema 1.2：逐拍逐频段最响两轨的频谱重叠度，按小节聚合；
    pub frequency_clash: FrequencyClashSummary,
    /// 小节级列式序列。
    pub bar_series: BarSeries,
}

impl SongOverview {
    /// 诊断异常项（与 `structural_summary.detected_anomalies` 同一份列表）。
    #[must_use]
    pub fn diagnostics(&self) -> &[Anomaly] {
        &self.structural_summary.detected_anomalies
    }
}

/// MIDI 音高转频率（Hz，A4 = 440 Hz）。
#[must_use]
pub fn midi_freq(midi: u8) -> f64 {
    440.0 * libm::pow(2.0, (f64::from(midi) - 69.0) / 12.0)
}

/// 感官粗糙度（Vassilakis / Plomp-Levelt 核，设计稿 §3.3）。
#[must_use]
pub fn sensory_roughness(partials: &[(f64, f64)]) -> f32 {
    let mut sum = 0.0f64;
    for i in 0..partials.len() {
        for j in (i + 1)..partials.len() {
            let (f1, a1) = partials[i];
            let (f2, a2) = partials[j];
            let (f_lo, f_hi) = if f1 < f2 { (f1, f2) } else { (f2, f1) };
            let delta = f_hi - f_lo;
            if delta <= 0.0 {
                continue;
            }
            let s = 0.24 / (0.0207 * f_lo + 18.96);
            let x = s * delta;
            let g = libm::exp(-3.5 * x) - libm::exp(-5.75 * x);
            sum += a1 * a2 * g;
        }
    }
    (sum / ROUGHNESS_REFERENCE).clamp(0.0, 1.0) as f32
}

/// 预计算 128×128 MIDI 音高对的 6 谐波 Plomp-Levelt 粗糙度核矩阵（代数完全等价于
/// 逐谐波展开，将每拍 O(N²·36) 双 `libm::exp()` 降为 O(U²) 查表，U ≤ 128）。
fn midi_roughness_table() -> &'static [[f64; 128]; 128] {
    static TABLE: std::sync::OnceLock<Box<[[f64; 128]; 128]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let freqs: [f64; 128] = core::array::from_fn(|m| midi_freq(m as u8));
        let mut mat = Box::new([[0.0f64; 128]; 128]);
        let pair_g = |f1: f64, f2: f64| -> f64 {
            let (f_lo, f_hi) = if f1 < f2 { (f1, f2) } else { (f2, f1) };
            let delta = f_hi - f_lo;
            if delta <= 0.0 {
                return 0.0;
            }
            let s = 0.24 / (0.0207 * f_lo + 18.96);
            let x = s * delta;
            libm::exp(-3.5 * x) - libm::exp(-5.75 * x)
        };
        for m1 in 0..128usize {
            let f1 = freqs[m1];
            let mut diag = 0.0f64;
            for k1 in 1..=6u8 {
                for k2 in (k1 + 1)..=6u8 {
                    let a1 = 1.0 / f64::from(k1);
                    let a2 = 1.0 / f64::from(k2);
                    diag += a1 * a2 * pair_g(f1 * f64::from(k1), f1 * f64::from(k2));
                }
            }
            mat[m1][m1] = diag;
            for m2 in (m1 + 1)..128usize {
                let f2 = freqs[m2];
                let mut cross = 0.0f64;
                for k1 in 1..=6u8 {
                    let a1 = 1.0 / f64::from(k1);
                    let fk1 = f1 * f64::from(k1);
                    for k2 in 1..=6u8 {
                        let a2 = 1.0 / f64::from(k2);
                        cross += a1 * a2 * pair_g(fk1, f2 * f64::from(k2));
                    }
                }
                mat[m1][m2] = cross;
                mat[m2][m1] = cross;
            }
        }
        mat
    })
}

fn roughness_from_midi_weights(weights: &[f64; 128], active: &[usize]) -> f32 {
    let table = midi_roughness_table();
    let mut sum = 0.0f64;
    for (idx, &m1) in active.iter().enumerate() {
        let w1 = weights[m1];
        sum += w1 * w1 * table[m1][m1];
        let row = &table[m1];
        for &m2 in &active[idx + 1..] {
            sum += w1 * weights[m2] * row[m2];
        }
    }
    (sum / ROUGHNESS_REFERENCE).clamp(0.0, 1.0) as f32
}

/// 一组 MIDI 音高的感官粗糙度（单位力度：每个音符展开为前 6 个谐波，
#[must_use]
pub fn roughness_of_midis(midis: &[u8]) -> f32 {
    if midis.is_empty() {
        return 0.0;
    }
    let mut weights = [0.0f64; 128];
    let mut active = [0usize; 128];
    let mut count = 0usize;
    for &midi in midis {
        let m = usize::from(midi.min(127));
        if weights[m] == 0.0 {
            active[count] = m;
            count += 1;
        }
        weights[m] += 1.0;
    }
    roughness_from_midi_weights(&weights, &active[..count])
}

/// 五度圈质心偏移度（设计稿 §3.3）：12 维音高类别轮廓（按时值 × 力度加权）
#[must_use]
pub fn circle_of_fifths_distance(profile: &[f32; 12], tonic_pc: u8) -> f32 {
    static FIFTHS_LUT: std::sync::OnceLock<[(f32, f32); 12]> = std::sync::OnceLock::new();
    let lut = FIFTHS_LUT.get_or_init(|| {
        core::array::from_fn(|pc| {
            let fifths = (pc * 7) % 12;
            let angle = std::f32::consts::TAU * fifths as f32 / 12.0;
            (libm::cosf(angle), libm::sinf(angle))
        })
    });
    let mut weight_sum = 0.0f32;
    let mut x = 0.0f32;
    let mut y = 0.0f32;
    for (pc, &weight) in profile.iter().enumerate() {
        if weight <= 0.0 {
            continue;
        }
        let (cx, sy) = lut[pc];
        x += weight * cx;
        y += weight * sy;
        weight_sum += weight;
    }
    if weight_sum <= 0.0 {
        return 0.0;
    }
    let inv_w = 1.0 / weight_sum;
    x *= inv_w;
    y *= inv_w;
    let (tx, ty) = lut[usize::from(tonic_pc % 12)];
    let dx = x - tx;
    let dy = y - ty;
    (libm::sqrtf(dx * dx + dy * dy) / 2.0).clamp(0.0, 1.0)
}

/// 一维双边滤波（设计稿 §3.4）：时间核半径 [`BILATERAL_RADIUS_BEATS`] 拍，
#[must_use]
pub fn bilateral_smooth(values: &[f32], boundaries: &[usize]) -> Vec<f32> {
    let mut out = vec![0.0f32; values.len()];
    if values.is_empty() {
        return out;
    }
    let mut points: Vec<usize> = boundaries
        .iter()
        .copied()
        .filter(|&b| b <= values.len())
        .collect();
    points.sort_unstable();
    points.dedup();
    if points.first() != Some(&0) {
        points.insert(0, 0);
    }
    points.push(values.len());
    let neg_inv_sigma_sq_2 =
        -1.0 / (2.0 * f64::from(BILATERAL_SIGMA_V) * f64::from(BILATERAL_SIGMA_V));
    for segment in points.windows(2) {
        let (start, end) = (segment[0], segment[1]);
        for i in start..end {
            let lo = i.saturating_sub(BILATERAL_RADIUS_BEATS).max(start);
            let hi = (i + BILATERAL_RADIUS_BEATS + 1).min(end);
            let raw_vi = values[i];
            let vi = f64::from(raw_vi);
            let mut weight_sum = 1.0_f64;
            let mut acc = vi;
            for (j, &raw_vj) in values.iter().enumerate().take(hi).skip(lo) {
                if j == i {
                    continue;
                }
                if raw_vj == raw_vi {
                    weight_sum += 1.0;
                    acc += vi;
                    continue;
                }
                let vj = f64::from(raw_vj);
                let delta = vi - vj;
                let weight = libm::exp(delta * delta * neg_inv_sigma_sq_2);
                weight_sum += weight;
                acc += weight * vj;
            }
            out[i] = (acc / weight_sum) as f32;
        }
    }
    out
}

/// 音符结束拍（时值 ≤ 0 时等于起始拍）。
fn note_end(note: &NoteEvent) -> f32 {
    (note.start_beat + note.duration_beats).max(note.start_beat)
}

/// 速度图：拍 ↔ 秒的双向换算（分段线性，段内速度恒定）。
struct TempoMap {
    /// (起始拍, 每拍秒数)，按拍升序，第一项恒为 0 拍。
    segments: Vec<(f32, f32)>,
    /// 各段起点的累计秒数（与顺序累加逐位一致），供 `beat_to_sec` / `sec_to_beat` O(log S) 二分查表。
    cum_secs: Vec<f32>,
}

impl TempoMap {
    /// 由谱面速度图构造：非法条目（BPM ≤ 0、非有限、拍 < 0）丢弃；
    fn from_score(score: &ScoreInput) -> Self {
        let mut entries: Vec<(f32, f32)> = score
            .tempo_map
            .iter()
            .filter(|t| t.bpm.is_finite() && t.bpm > 0.0 && t.beat.is_finite() && t.beat >= 0.0)
            .map(|t| (t.beat, 60.0 / t.bpm))
            .collect();
        entries.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
        entries.dedup_by(|b, a| b.0 == a.0);
        if entries.is_empty() || entries[0].0 > 0.0 {
            entries.insert(0, (0.0, 60.0 / DEFAULT_BPM));
        }
        let mut cum_secs = Vec::with_capacity(entries.len());
        let mut acc = 0.0f32;
        cum_secs.push(acc);
        for pair in entries.windows(2) {
            let (b0, spb) = pair[0];
            let (b1, _) = pair[1];
            acc += (b1 - b0) * spb;
            cum_secs.push(acc);
        }
        Self {
            segments: entries,
            cum_secs,
        }
    }

    /// 基准速度（BPM）。
    fn base_bpm(&self) -> f32 {
        60.0 / self.segments[0].1
    }

    /// 拍 → 秒（O(log S)，与逐段线性累加逐位一致）。
    #[inline]
    fn beat_to_sec(&self, beat: f32) -> f32 {
        let beat = beat.max(0.0);
        if self.segments.len() == 1 {
            let (b0, spb) = self.segments[0];
            return (beat - b0) * spb;
        }
        // 找到首个满足 `segments[idx].0 >= beat` 的边界；前一段即为包含 `beat` 的段。
        let idx = self.segments[1..].partition_point(|&(b1, _)| b1 < beat);
        let (b0, spb) = self.segments[idx];
        self.cum_secs[idx] + (beat - b0) * spb
    }

    /// 秒 → 拍（O(log S)，与逐段线性累加逐位一致）。
    #[inline]
    fn sec_to_beat(&self, sec: f32) -> f32 {
        let sec = sec.max(0.0);
        if self.segments.len() == 1 {
            let (b0, spb) = self.segments[0];
            return b0 + sec / spb;
        }
        // 找到首个满足 `cum_secs[idx] >= sec` 的边界；前一段即为包含 `sec` 的段。
        let idx = self.cum_secs[1..].partition_point(|&s1| s1 < sec);
        let (b0, spb) = self.segments[idx];
        b0 + (sec - self.cum_secs[idx]) / spb
    }
}

/// 沿音频每 100 ms 跳结算一次的 M/S 读数序列。
struct LoudnessTrack {
    /// 每次结算后的时刻（秒）。
    times: Vec<f32>,
    /// 瞬时响度（400 ms 窗；窗口未满时为负无穷）。
    momentary: Vec<f32>,
    /// 短时响度（3 s 窗；窗口未满时为负无穷）。
    short_term: Vec<f32>,
}

impl LoudnessTrack {
    /// 取 `time_sec` 时刻之前最近一次结算的读数（无结算时返回哨兵值）。
    fn at(&self, time_sec: f32) -> (f32, f32) {
        let n = self.times.partition_point(|&t| t <= time_sec);
        if n == 0 {
            return (NO_LOUDNESS_READING_LUFS, NO_LOUDNESS_READING_LUFS);
        }
        let i = n - 1;
        (
            sanitize_lufs(self.momentary[i]),
            sanitize_lufs(self.short_term[i]),
        )
    }
}

/// 非有限读数（窗口未满的负无穷）→ 哨兵值；有限读数夹到 [−70, 0]。
fn sanitize_lufs(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(NO_LOUDNESS_READING_LUFS, 0.0)
    } else {
        NO_LOUDNESS_READING_LUFS
    }
}

/// 全曲喂一遍 [`GatedLoudness`]，按跳记录 M/S 读数。
fn build_loudness_track(audio: Option<&AudioInput<'_>>) -> LoudnessTrack {
    let mut track = LoudnessTrack {
        times: Vec::new(),
        momentary: Vec::new(),
        short_term: Vec::new(),
    };
    let Some(audio) = audio else {
        return track;
    };
    let Some(mut meter) = GatedLoudness::for_sample_rate(audio.sample_rate) else {
        return track;
    };
    let hop = meter.hop_samples();
    if hop == 0 {
        return track;
    }
    let frames_total = audio.frames();
    let expected_hops = frames_total.div_ceil(hop);
    track.times.reserve(expected_hops);
    track.momentary.reserve(expected_hops);
    track.short_term.reserve(expected_hops);
    let mut fed = 0usize;
    while fed < frames_total {
        let take = (frames_total - fed).min(hop);
        let slice = &audio.samples[fed * 2..(fed + take) * 2];
        meter.add_interleaved_stereo(slice);
        fed += take;
        track.times.push(fed as f32 / audio.sample_rate);
        track.momentary.push(meter.momentary_lufs());
        track.short_term.push(meter.short_term_lufs());
    }
    track
}

/// 频率（Hz）所属的频段下标；低于 20 Hz 或 ≥ 20 kHz 时无频段。
fn band_index_for_freq(freq_hz: f64) -> Option<usize> {
    BAND_DEFINITIONS_HZ
        .iter()
        .position(|&[lo, hi]| f64::from(lo) <= freq_hz && freq_hz < f64::from(hi))
}

/// 每拍的 8 频段倾斜补偿能量（dB）。
fn band_energies_per_beat(
    audio: Option<&AudioInput<'_>>,
    tempo: &TempoMap,
    total_beats: usize,
) -> Vec<[f32; 8]> {
    let Some(audio) = audio else {
        return vec![[BAND_DB_NO_READING; 8]; total_beats];
    };
    if total_beats == 0 || audio.frames() < STFT_WINDOW {
        return vec![[BAND_DB_NO_READING; 8]; total_beats];
    }
    let (half_window, window_power) = cached_hann_window();
    let bin_ranges = build_bin_ranges(f64::from(audio.sample_rate));
    let frame_beat = build_frame_beat(audio.frames(), audio.sample_rate, tempo);
    band_energies_all_beats_prepared(
        audio,
        total_beats,
        half_window,
        *window_power,
        &bin_ranges,
        &frame_beat,
    )
}

static HANN_WINDOW_CACHE: std::sync::OnceLock<(Vec<f32>, f64)> = std::sync::OnceLock::new();
static STFT_FFT_PLAN: std::sync::OnceLock<std::sync::Arc<dyn realfft::RealToComplex<f32>>> =
    std::sync::OnceLock::new();
static BAND_TILT_CACHE: std::sync::OnceLock<[f64; 8]> = std::sync::OnceLock::new();

/// 缓存预乘 `0.5` 的单精度 Hann 窗与精确双精度窗功率。
fn cached_hann_window() -> &'static (Vec<f32>, f64) {
    HANN_WINDOW_CACHE.get_or_init(|| {
        let mut half_window = vec![0.0f32; STFT_WINDOW];
        let mut window_power = 0.0f64;
        for (n, slot) in half_window.iter_mut().enumerate() {
            let w = 0.5
                * (1.0
                    - libm::cos(
                        2.0 * std::f64::consts::PI * n as f64 / (STFT_WINDOW as f64 - 1.0),
                    ));
            window_power += w * w;
            *slot = (0.5 * w) as f32;
        }
        (half_window, window_power)
    })
}

fn cached_stft_plan() -> &'static std::sync::Arc<dyn realfft::RealToComplex<f32>> {
    STFT_FFT_PLAN.get_or_init(|| {
        let mut planner = RealFftPlanner::<f32>::new();
        planner.plan_fft_forward(STFT_WINDOW)
    })
}

fn cached_band_tilts() -> &'static [f64; 8] {
    BAND_TILT_CACHE.get_or_init(|| {
        let mut tilts = [0.0f64; 8];
        for band in 0..8 {
            let [lo, hi] = BAND_DEFINITIONS_HZ[band];
            let fc = libm::sqrt(f64::from(lo) * f64::from(hi));
            tilts[band] = f64::from(TILT_DB_PER_OCTAVE) * libm::log2(fc / 1000.0);
        }
        tilts
    })
}

/// 预计算 8 个频段在 STFT 频谱中对应的连续 bin 区间 `[lo, hi)`。
fn build_bin_ranges(sample_rate: f64) -> [(usize, usize); 8] {
    let mut ranges = [(0usize, 0usize); 8];
    for k in 1..(STFT_WINDOW / 2) {
        if let Some(band) = band_index_for_freq(k as f64 * sample_rate / STFT_WINDOW as f64) {
            if ranges[band].1 == 0 {
                ranges[band].0 = k;
            }
            ranges[band].1 = k + 1;
        }
    }
    ranges
}

/// 预计算每一 STFT 帧中心所属的拍号。
fn build_frame_beat(frames_total: usize, sample_rate: f32, tempo: &TempoMap) -> Vec<usize> {
    if frames_total < STFT_WINDOW {
        return Vec::new();
    }
    let num_frames = (frames_total - STFT_WINDOW) / STFT_HOP + 1;
    (0..num_frames)
        .map(|frame| {
            let center_sec = (frame * STFT_HOP + STFT_WINDOW / 2) as f32 / sample_rate;
            tempo.sec_to_beat(center_sec) as usize
        })
        .collect()
}

fn compute_stft_rows(
    audio: &AudioInput<'_>,
    num_rows: usize,
    pending_batches: &[(usize, usize)],
    half_window: &[f32],
    window_power: f64,
    bin_ranges: &[(usize, usize); 8],
) -> Vec<[f32; 8]> {
    let mut rows = vec![[BAND_DB_NO_READING; 8]; num_rows];
    if num_rows == 0 || pending_batches.is_empty() {
        return rows;
    }
    let samples = audio.samples;
    let fft_shared = cached_stft_plan();
    #[inline]
    fn split_half(
        stereo: &[f32],
        out_l: &mut [f32; STFT_HOP],
        out_r: &mut [f32; STFT_HOP],
    ) -> (bool, bool) {
        let mut nonzero_bits = 0u32;
        let mut diff_bits = 0u32;
        for ((pair, dst_l), dst_r) in stereo
            .as_chunks::<2>()
            .0
            .iter()
            .zip(out_l.iter_mut())
            .zip(out_r.iter_mut())
        {
            let lb = pair[0].to_bits();
            let rb = pair[1].to_bits();
            nonzero_bits |= lb | rb;
            diff_bits |= lb ^ rb;
            *dst_l = pair[0];
            *dst_r = pair[1];
        }
        ((nonzero_bits & 0x7FFF_FFFF) != 0, diff_bits == 0)
    }

    let (hw_lo, hw_hi) = half_window.split_at(STFT_HOP);
    let chunks: Vec<Vec<(usize, [f64; 8], u32)>> = pending_batches
        .par_chunks(64)
        .map_init(
            || {
                let fft = std::sync::Arc::clone(fft_shared);
                let input = fft.make_input_vec();
                let spectrum = fft.make_output_vec();
                let scratch = fft.make_scratch_vec();
                let prev_l = Box::new([0.0f32; STFT_HOP]);
                let prev_r = Box::new([0.0f32; STFT_HOP]);
                let curr_l = Box::new([0.0f32; STFT_HOP]);
                let curr_r = Box::new([0.0f32; STFT_HOP]);
                (fft, input, spectrum, scratch, prev_l, prev_r, curr_l, curr_r)
            },
            |(fft, input, spectrum, scratch, prev_l, prev_r, curr_l, curr_r), chunk| {
                let mut local: Vec<(usize, [f64; 8], u32)> = Vec::with_capacity(8);
                let mut cached_half_idx = usize::MAX;
                let mut prev_nonzero = false;
                let mut prev_mono = true;
                for &(frame, row) in chunk {
                    // 50% 重叠 STFT（STFT_WINDOW == 2 * STFT_HOP）：分别计算 L/R 功率取均值
                    // (|FFT(L)|^2 + |FFT(R)|^2)/2，避免反相宽立体声在 L+R 下混时互相抵消；
                    // 当 L == R（单声道内容）时自动退化为单次 FFT，零额外开销。
                    if cached_half_idx != frame {
                        let lo_start = frame * STFT_HOP * 2;
                        let (nz, mono) = split_half(
                            &samples[lo_start..lo_start + STFT_HOP * 2],
                            prev_l,
                            prev_r,
                        );
                        prev_nonzero = nz;
                        prev_mono = mono;
                    }
                    let hi_start = (frame + 1) * STFT_HOP * 2;
                    let (curr_nonzero, curr_mono) = split_half(
                        &samples[hi_start..hi_start + STFT_HOP * 2],
                        curr_l,
                        curr_r,
                    );
                    let mut frame_energy = [0.0f64; 8];
                    if prev_nonzero || curr_nonzero {
                        let is_mono = prev_mono && curr_mono;
                        // half_window[n] = 0.5 * w[n]，故单通道 |FFT(x * 0.5 * w)|^2 需乘 4 才等于 |FFT(x * w)|^2；
                        // 双通道均值 0.5 * (|FFT(L*w)|^2 + |FFT(R*w)|^2) 则各自乘 2.0 累加。
                        let scale = if is_mono { 4.0f64 } else { 2.0f64 };
                        let mut accumulate_channel = |prev_ch: &[f32; STFT_HOP],
                                                      curr_ch: &[f32; STFT_HOP]| {
                            let (in_lo, in_hi) = input.split_at_mut(STFT_HOP);
                            for ((&s, &w), dst) in
                                prev_ch.iter().zip(hw_lo.iter()).zip(in_lo.iter_mut())
                            {
                                *dst = s * w;
                            }
                            for ((&s, &w), dst) in
                                curr_ch.iter().zip(hw_hi.iter()).zip(in_hi.iter_mut())
                            {
                                *dst = s * w;
                            }
                            fft.process_with_scratch(input, spectrum, scratch).expect(
                                "realfft 输入/输出/暂存长度由 plan 给出，process_with_scratch 不应失败",
                            );
                            for (band, &(lo, hi)) in bin_ranges.iter().enumerate() {
                                let mut sum = 0.0f32;
                                for bin in &spectrum[lo..hi] {
                                    sum += bin.re * bin.re + bin.im * bin.im;
                                }
                                frame_energy[band] += f64::from(sum) * scale;
                            }
                        };
                        accumulate_channel(prev_l, curr_l);
                        if !is_mono {
                            accumulate_channel(prev_r, curr_r);
                        }
                    }
                    std::mem::swap(prev_l, curr_l);
                    std::mem::swap(prev_r, curr_r);
                    prev_nonzero = curr_nonzero;
                    prev_mono = curr_mono;
                    cached_half_idx = frame + 1;

                    if let Some(last) = local.last_mut()
                        && last.0 == row
                    {
                        for (dst, src) in last.1.iter_mut().zip(frame_energy.iter()) {
                            *dst += src;
                        }
                        last.2 += 1;
                    } else {
                        local.push((row, frame_energy, 1));
                    }
                }
                local
            },
        )
        .collect();
    let mut energy = vec![[0.0f64; 8]; num_rows];
    let mut counts = vec![0u32; num_rows];
    for chunk in chunks {
        for (row, frame_energy, count) in chunk {
            for (dst, src) in energy[row].iter_mut().zip(frame_energy.iter()) {
                *dst += src;
            }
            counts[row] += count;
        }
    }
    let tilts = cached_band_tilts();
    for (index, row) in rows.iter_mut().enumerate() {
        if counts[index] == 0 {
            continue;
        }
        let inv_denom = 2.0 / (STFT_WINDOW as f64 * window_power * f64::from(counts[index]));
        for band in 0..8 {
            let mean_square = energy[index][band] * inv_denom;
            let db = if mean_square > 0.0 {
                10.0 * libm::log10(mean_square) + tilts[band]
            } else {
                f64::from(BAND_DB_NO_READING)
            };
            row[band] = (db as f32).max(BAND_DB_NO_READING);
        }
    }
    rows
}

fn band_energies_all_beats_prepared(
    audio: &AudioInput<'_>,
    total_beats: usize,
    half_window: &[f32],
    window_power: f64,
    bin_ranges: &[(usize, usize); 8],
    frame_beat: &[usize],
) -> Vec<[f32; 8]> {
    if total_beats == 0 || audio.frames() < STFT_WINDOW {
        return vec![[BAND_DB_NO_READING; 8]; total_beats];
    }
    let pending_batches: Vec<(usize, usize)> = frame_beat
        .iter()
        .enumerate()
        .filter_map(|(frame, &b)| (b < total_beats).then_some((frame, b)))
        .collect();
    compute_stft_rows(
        audio,
        total_beats,
        &pending_batches,
        half_window,
        window_power,
        bin_ranges,
    )
}

fn band_energies_for_beats_prepared(
    audio: &AudioInput<'_>,
    beats: &[usize],
    half_window: &[f32],
    window_power: f64,
    bin_ranges: &[(usize, usize); 8],
    frame_beat: &[usize],
) -> Vec<[f32; 8]> {
    if beats.is_empty() || audio.frames() < STFT_WINDOW {
        return vec![[BAND_DB_NO_READING; 8]; beats.len()];
    }
    let max_beat = beats.iter().copied().max().unwrap_or(0);
    let mut beat_to_row = vec![usize::MAX; max_beat.saturating_add(1)];
    for (i, &b) in beats.iter().enumerate() {
        beat_to_row[b] = i;
    }
    let pending_batches: Vec<(usize, usize)> = frame_beat
        .iter()
        .enumerate()
        .filter_map(|(frame, &b)| {
            let row = beat_to_row.get(b).copied().unwrap_or(usize::MAX);
            (row != usize::MAX).then_some((frame, row))
        })
        .collect();
    compute_stft_rows(
        audio,
        beats.len(),
        &pending_batches,
        half_window,
        window_power,
        bin_ranges,
    )
}

/// 夹断到 [0, 1]。
fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// 固定锚点夹断归一化（设计稿 §3.2）：`clamp((x − min) / (max − min), 0, 1)`。
fn anchored(value: f32, min: f32, max: f32) -> f32 {
    clamp01((value - min) / (max - min))
}

/// 预排序后的紧凑音符视图（一次预计算 `end_beat` / `start_sec` / `vel_norm`，供每拍零分配扫描）。
#[derive(Clone, Copy)]
struct PreparedNote {
    start_beat: f32,
    end_beat: f32,
    start_sec: f32,
    vel_norm: f32,
    track: u32,
    midi: u8,
    is_percussion: bool,
}

/// 零堆分配的活跃轨计数集合（0..256 走栈定位图，>= 256 极少情况回退溢出表）。
struct ActiveTrackSet {
    bits: [u64; 4],
    overflow: Vec<u32>,
}

impl ActiveTrackSet {
    #[inline]
    fn new() -> Self {
        Self {
            bits: [0; 4],
            overflow: Vec::new(),
        }
    }

    #[inline]
    fn insert(&mut self, track: u32) {
        if track < 256 {
            let word = (track >> 6) as usize;
            self.bits[word] |= 1u64 << (track & 63);
        } else if !self.overflow.contains(&track) {
            self.overflow.push(track);
        }
    }

    #[inline]
    fn len(&self) -> usize {
        let low: u32 = self.bits.iter().map(|w| w.count_ones()).sum();
        low as usize + self.overflow.len()
    }
}

/// 每拍特征（滤波前）。
struct BeatFeatures {
    /// 综合情绪张力（未平滑；方差自适应权重算出后填，见主入口第二遍）。
    tension: f32,
    /// 五维归一化分量 `[响度, 密度, 音区, 和声, 配器]`（各 0–1；方差自适应
    components: [f32; 5],
    /// 旋律组去重后 Onset 率（次/拍）。
    density_pitched: f32,
    /// 旋律组发声占空比（0–1）。
    duty_pitched: f32,
    /// 打击组 Onset 率（次/拍）。
    density_perc: f32,
}

/// 一拍的特征（滤波前）：窗口以该拍为中心、宽 1 小节。
/// `prepared` 按 `start_beat` 升序排列，`carry_indices` 只含跨越 `win_start` 的延音音符，
/// 使得本函数全程零堆分配、零逐拍排序，结果与逐拍收集排序口径等价。
#[allow(clippy::too_many_arguments)]
fn beat_feature_at(
    beat: usize,
    prepared: &[PreparedNote],
    carry_indices: &[u32],
    tempo: &TempoMap,
    loudness: &LoudnessTrack,
    has_audio: bool,
    total_beats: usize,
    bpb_f: f32,
    tonic: u8,
) -> BeatFeatures {
    let center = beat as f32 + 0.5;
    let win_start = (beat as f32 - bpb_f / 2.0).max(0.0);
    let win_end = (beat as f32 + bpb_f / 2.0).min(total_beats as f32);
    let win_beats = (win_end - win_start).max(0.0);
    let win_seconds = (tempo.beat_to_sec(win_end) - tempo.beat_to_sec(win_start)).max(0.0);

    let onset_lo = prepared.partition_point(|n| n.start_beat < win_start);
    let onset_hi = prepared.partition_point(|n| n.start_beat < win_end);
    let onsets = &prepared[onset_lo..onset_hi];

    // 单趟统计全部 / 旋律组 Onset 聚类计数与打击组 Onset 数（已按 start_sec 升序，无需排序）。
    let mut clustered = 0usize;
    let mut all_anchor: Option<f32> = None;
    let mut clustered_pitched = 0usize;
    let mut pitched_anchor: Option<f32> = None;
    let mut perc_onsets = 0usize;
    for n in onsets {
        let t = n.start_sec;
        match all_anchor {
            Some(start) if t - start <= CLUSTER_WINDOW_SECONDS => {}
            _ => {
                clustered += 1;
                all_anchor = Some(t);
            }
        }
        if n.is_percussion {
            perc_onsets += 1;
        } else {
            match pitched_anchor {
                Some(start) if t - start <= CLUSTER_WINDOW_SECONDS => {}
                _ => {
                    clustered_pitched += 1;
                    pitched_anchor = Some(t);
                }
            }
        }
    }

    // 单趟遍历全部活跃音符（carry 延音 + 窗口内起音且 end_beat > win_start），全程按 start_beat 升序。
    let mut active_count = 0usize;
    let mut sum_sq = 0.0f32;
    let mut pitched_count = 0usize;
    let mut weighted_sum = 0.0f32;
    let mut weight_sum = 0.0f32;
    let mut min_midi = u8::MAX;
    let mut max_midi = 0u8;
    let mut midi_weights = [0.0f64; 128];
    let mut active_midis = [0usize; 128];
    let mut active_midi_count = 0usize;
    let mut profile = [0.0f32; 12];
    let mut tracks = ActiveTrackSet::new();
    let mut duty_covered = 0.0f32;
    let mut duty_current: Option<(f32, f32)> = None;

    let active_iter = carry_indices
        .iter()
        .map(|&i| &prepared[i as usize])
        .chain(onsets.iter().filter(|n| n.end_beat > win_start));

    for n in active_iter {
        active_count += 1;
        tracks.insert(n.track);
        if !has_audio {
            sum_sq += n.vel_norm * n.vel_norm;
        }
        if !n.is_percussion {
            pitched_count += 1;
            weighted_sum += n.vel_norm * f32::from(n.midi);
            weight_sum += n.vel_norm;
            if n.midi < min_midi {
                min_midi = n.midi;
            }
            if n.midi > max_midi {
                max_midi = n.midi;
            }
            if n.start_beat <= center && n.end_beat > center {
                let m = usize::from(n.midi.min(127));
                let amp = f64::from(n.vel_norm);
                if amp > 0.0 {
                    if midi_weights[m] == 0.0 {
                        active_midis[active_midi_count] = m;
                        active_midi_count += 1;
                    }
                    midi_weights[m] += amp;
                }
            }
            let cs = n.start_beat.max(win_start);
            let ce = n.end_beat.min(win_end);
            let overlap = ce - cs;
            if overlap > 0.0 {
                profile[usize::from(n.midi % 12)] += overlap * n.vel_norm;
                match duty_current {
                    Some((cur_s, cur_e)) if cs <= cur_e => {
                        duty_current = Some((cur_s, cur_e.max(ce)));
                    }
                    Some((cur_s, cur_e)) => {
                        duty_covered += cur_e - cur_s;
                        duty_current = Some((cs, ce));
                    }
                    None => duty_current = Some((cs, ce)),
                }
            }
        }
    }
    if let Some((cur_s, cur_e)) = duty_current {
        duty_covered += cur_e - cur_s;
    }

    let lufs = if has_audio {
        let (momentary, short_term) = loudness.at(tempo.beat_to_sec(center));
        if short_term != NO_LOUDNESS_READING_LUFS {
            short_term
        } else {
            momentary
        }
    } else if active_count == 0 {
        LOUDNESS_ANCHOR_MIN_LUFS
    } else {
        let rms = libm::sqrtf(sum_sq).min(1.0);
        if rms <= 0.0 {
            LOUDNESS_ANCHOR_MIN_LUFS
        } else {
            LOUDNESS_ANCHOR_MAX_LUFS + 20.0 * libm::log10f(rms)
        }
    };
    let loudness_norm = anchored(lufs, LOUDNESS_ANCHOR_MIN_LUFS, LOUDNESS_ANCHOR_MAX_LUFS);

    let notes_per_sec = if win_seconds > 0.0 {
        clustered as f32 / win_seconds
    } else {
        0.0
    };
    let density_norm =
        clamp01(libm::logf(1.0 + notes_per_sec) / libm::logf(1.0 + DENSITY_ANCHOR_NOTES_PER_SEC));

    let pitch_norm = if pitched_count == 0 || weight_sum <= 0.0 {
        0.0
    } else {
        anchored(
            weighted_sum / weight_sum,
            PITCH_ANCHOR_MIN_MIDI,
            PITCH_ANCHOR_MAX_MIDI,
        )
    };

    let roughness = roughness_from_midi_weights(&midi_weights, &active_midis[..active_midi_count]);
    let cof = circle_of_fifths_distance(&profile, tonic);
    let harmony = 0.55 * roughness + 0.45 * cof;

    let pitch_span_oct = if pitched_count == 0 {
        0.0
    } else {
        f32::from(max_midi - min_midi) / 12.0
    };
    let orchestration =
        0.5 * (tracks.len() as f32 / 8.0).min(1.0) + 0.5 * (pitch_span_oct / 5.0).min(1.0);

    let tension = 0.0f32; // 第二遍：方差自适应权重算出后点乘填（见循环后）。
    let components = [
        loudness_norm,
        density_norm,
        pitch_norm,
        harmony,
        orchestration,
    ];

    let density_pitched = if win_beats > 0.0 {
        clustered_pitched as f32 / win_beats
    } else {
        0.0
    };
    let duty_pitched = if win_beats > 0.0 {
        (duty_covered / win_beats).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let density_perc = if win_beats > 0.0 {
        perc_onsets as f32 / win_beats
    } else {
        0.0
    };

    BeatFeatures {
        tension,
        components,
        density_pitched,
        duty_pitched,
        density_perc,
    }
}

/// 一小节的 14 维自相似度特征（固定锚点归一化到 0–1，不做全曲 Min-Max 拉伸）：
fn repetition_feature_row(series: &BarSeries, index: usize) -> [f32; 14] {
    let mut row = [0.0f32; 14];
    row[0] = series.tension[index];
    row[1] = anchored(series.lufs_short[index], NO_LOUDNESS_READING_LUFS, 0.0);
    row[2] = series.score_dyn[index];
    row[3] = anchored(
        series.density_pitched_onsets_per_beat[index],
        0.0,
        DENSITY_ONSETS_PER_BEAT_ANCHOR,
    );
    row[4] = series.density_pitched_duty[index];
    row[5] = anchored(
        series.density_perc_onsets_per_beat[index],
        0.0,
        DENSITY_ONSETS_PER_BEAT_ANCHOR,
    );
    for band in 0..8 {
        row[6 + band] = anchored(series.bands_tilted_db[index][band], BAND_DB_NO_READING, 0.0);
    }
    row
}

/// 打架聚合组的值：（最大重叠度，重叠度之和，拍数，最大重叠那拍的差距，
type ClashGroup = (f32, f32, u32, f32, usize);

/// 频谱重叠度换算：两轨频段能量差距 `gap_db`（dB）→ 线性域能量比
fn overlap_from_gap_db(gap_db: f32) -> f32 {
    libm::powf(10.0, -gap_db / 10.0)
}

/// 重叠度 → 严重度分档（Wang 2026-11-11 13:17 定）：> 0.5 重（差距 < 3 dB，
#[must_use]
pub fn severity_band(overlap: f32) -> ClashSeverity {
    if overlap > CLASH_SEVERE_OVERLAP {
        ClashSeverity::Severe
    } else if overlap >= CLASH_MODERATE_OVERLAP {
        ClashSeverity::Moderate
    } else {
        ClashSeverity::Mild
    }
}

/// FNV-1a 的偏移基（64 位）。本节哈希只作**缓存键**（内容寻址的失效判定），
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 的乘子（64 位）。
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 把一个 `u64` 以小端字节喂进 FNV-1a 状态。
fn fnv_mix_u64(state: u64, value: u64) -> u64 {
    let mut hash = state;
    for byte in value.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// 把一个 `f32` 以位模式喂进 FNV-1a 状态（`to_bits`：−0.0 与 0.0 是不同
fn fnv_mix_f32(state: u64, value: f32) -> u64 {
    fnv_mix_u64(state, u64::from(value.to_bits()))
}

/// 一小节的双键哈希（设计稿 §9.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BarHashPair {
    /// 谱面键：本小节谱面内容（见 [`score_bar_hash`]）。
    pub score: u64,
    /// 音频键：本小节音频内容（谱面键 + 前节谱面键 + 速度图 + 发声轨指纹）。
    pub audio: u64,
}

/// 一小节的谱面键（设计稿 §9.3 的 `score_bar_hash`，逐字按设计定义）：
#[must_use]
pub fn score_bar_hash(score: &ScoreInput, bar: usize) -> u64 {
    let (bar_start, bar_end) = score.bar_span_at(bar);
    let mut hash = FNV_OFFSET_BASIS;
    let mut notes: Vec<&NoteEvent> = score
        .notes
        .iter()
        .filter(|note| note.start_beat < bar_end && note_end(note) > bar_start)
        .collect();
    notes.sort_by(|a, b| {
        a.start_beat
            .to_bits()
            .cmp(&b.start_beat.to_bits())
            .then(a.midi.cmp(&b.midi))
            .then(a.track.cmp(&b.track))
            .then(a.duration_beats.to_bits().cmp(&b.duration_beats.to_bits()))
            .then(a.velocity.cmp(&b.velocity))
            .then(a.is_percussion.cmp(&b.is_percussion))
    });
    hash = fnv_mix_u64(hash, notes.len() as u64);
    for note in notes {
        hash = fnv_mix_f32(hash, note.start_beat);
        hash = fnv_mix_f32(hash, note.duration_beats);
        hash = fnv_mix_u64(hash, u64::from(note.midi));
        hash = fnv_mix_u64(hash, u64::from(note.velocity));
        hash = fnv_mix_u64(hash, u64::from(note.track));
        hash = fnv_mix_u64(hash, u64::from(note.is_percussion));
    }
    hash
}

/// 全曲速度图摘要（进每个小节的音频键：BPM 一变，音频全失效）。
fn tempo_digest(score: &ScoreInput) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    hash = fnv_mix_u64(hash, u64::from(score.beats_per_bar()));
    hash = fnv_mix_u64(hash, score.meter_changes.len() as u64);
    for &(beat, bpb) in &score.meter_changes {
        hash = fnv_mix_f32(hash, beat);
        hash = fnv_mix_f32(hash, bpb);
    }
    hash = fnv_mix_u64(hash, score.tempo_map.len() as u64);
    for change in &score.tempo_map {
        hash = fnv_mix_f32(hash, change.beat);
        hash = fnv_mix_f32(hash, change.bpm);
    }
    hash
}

/// 全曲每小节的双键哈希（设计稿 §9.3 的小节级双键哈希表）。
#[must_use]
pub fn bar_hashes(score: &ScoreInput, track_fingerprints: &BTreeMap<u32, u64>) -> Vec<BarHashPair> {
    let score_end_beat = score
        .notes
        .iter()
        .fold(0.0f32, |max, note| max.max(note_end(note)));
    let bounds = score.bar_bounds_until(score_end_beat);
    let total_bars = bounds.len();
    if total_bars == 0 {
        return Vec::new();
    }
    let mut bar_notes: Vec<Vec<&NoteEvent>> = vec![Vec::new(); total_bars];
    let mut bar_tracks: Vec<std::collections::BTreeSet<u32>> =
        vec![std::collections::BTreeSet::new(); total_bars];
    for note in &score.notes {
        let end = note_end(note);
        if end <= 0.0 {
            continue;
        }
        let first_bar = bounds.partition_point(|&(_, bar_end)| bar_end <= note.start_beat);
        for (bar, &(bar_start, bar_end)) in bounds.iter().enumerate().skip(first_bar) {
            if bar_start >= end {
                break;
            }
            if note.start_beat < bar_end && end > bar_start {
                bar_notes[bar].push(note);
                bar_tracks[bar].insert(note.track);
            }
        }
    }
    let score_hashes: Vec<u64> = bar_notes
        .into_iter()
        .map(|mut notes| {
            notes.sort_by(|a, b| {
                a.start_beat
                    .to_bits()
                    .cmp(&b.start_beat.to_bits())
                    .then(a.midi.cmp(&b.midi))
                    .then(a.track.cmp(&b.track))
                    .then(a.duration_beats.to_bits().cmp(&b.duration_beats.to_bits()))
                    .then(a.velocity.cmp(&b.velocity))
                    .then(a.is_percussion.cmp(&b.is_percussion))
            });
            let mut hash = FNV_OFFSET_BASIS;
            hash = fnv_mix_u64(hash, notes.len() as u64);
            for note in notes {
                hash = fnv_mix_f32(hash, note.start_beat);
                hash = fnv_mix_f32(hash, note.duration_beats);
                hash = fnv_mix_u64(hash, u64::from(note.midi));
                hash = fnv_mix_u64(hash, u64::from(note.velocity));
                hash = fnv_mix_u64(hash, u64::from(note.track));
                hash = fnv_mix_u64(hash, u64::from(note.is_percussion));
            }
            hash
        })
        .collect();
    let tempo = tempo_digest(score);
    (0..total_bars)
        .map(|bar| {
            let mut sounding = bar_tracks[bar].clone();
            if bar > 0 {
                sounding.extend(bar_tracks[bar - 1].iter().copied());
            }
            let mut audio = FNV_OFFSET_BASIS;
            audio = fnv_mix_u64(audio, score_hashes[bar]);
            audio = fnv_mix_u64(audio, if bar > 0 { score_hashes[bar - 1] } else { 0 });
            audio = fnv_mix_u64(audio, tempo);
            for track in sounding {
                audio = fnv_mix_u64(audio, u64::from(track));
                audio = fnv_mix_u64(audio, track_fingerprints.get(&track).copied().unwrap_or(0));
            }
            BarHashPair {
                score: score_hashes[bar],
                audio,
            }
        })
        .collect()
}

/// 一条分轨音频的内容指纹（采样逐个按位模式喂入的字级 FNV 变体 + 采样率
#[must_use]
pub fn stem_sample_fingerprint(audio: &AudioInput<'_>) -> u64 {
    let mut hash = FNV_OFFSET_BASIS ^ (audio.samples.len() as u64);
    for &sample in audio.samples {
        hash = (hash ^ u64::from(sample.to_bits())).wrapping_mul(FNV_PRIME);
    }
    fnv_mix_f32(hash, audio.sample_rate)
}

/// 缓存一条：该（轨，小节）的茎音频键 + 该小节各拍的 8 频段能量行。
type StemBandEntry = (u64, Vec<[f32; 8]>);

/// 分轨逐拍频段能量的增量缓存（设计稿 §9.2 的 Stem 块缓存，落点在打架
#[derive(Debug, Clone, Default)]
pub struct StemBandCache {
    entries: BTreeMap<(String, u32), StemBandEntry>,
    reused_beats: u64,
    computed_beats: u64,
}

impl StemBandCache {
    /// 空缓存。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 缓存条目数（轨 × 小节）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否空缓存。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 累计复用的拍数（全部历史调用）。
    #[must_use]
    pub const fn reused_beats(&self) -> u64 {
        self.reused_beats
    }

    /// 累计实算的拍数（全部历史调用）。
    #[must_use]
    pub const fn computed_beats(&self) -> u64 {
        self.computed_beats
    }
}

/// 一次增量打架检测的用量收据：实算了几拍、复用了几拍。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClashCacheStats {
    /// 本次实算（缓存未命中）的（轨，拍）数。
    pub computed_beats: usize,
    /// 本次复用缓存的（轨，拍）数。
    pub reused_beats: usize,
}

/// 分轨频率打架检测（增量版）：与 [`detect_frequency_clash`] 同一摘要、
#[must_use]
pub fn detect_frequency_clash_cached(
    stems: &[StemInput<'_>],
    score: &ScoreInput,
    total_beats: usize,
    _beats_per_bar: u32,
    stem_fingerprints: &[u64],
    cache: &mut StemBandCache,
) -> (FrequencyClashSummary, ClashCacheStats) {
    let mut stats = ClashCacheStats::default();
    if stems.len() < 2 || total_beats == 0 {
        return (FrequencyClashSummary::default(), stats);
    }
    let tempo = TempoMap::from_score(score);
    let bar_bounds = score.bar_bounds_until(total_beats as f32);
    let total_bars = bar_bounds.len();
    let bar_of_beat = beat_to_bar_map(&bar_bounds, total_beats);
    let fingerprints_by_track: BTreeMap<u32, u64> = BTreeMap::new();
    let hashes = bar_hashes(score, &fingerprints_by_track);
    let tempo_hash = tempo_digest(score);
    let empty_bar_hash = fnv_mix_u64(FNV_OFFSET_BASIS, 0);
    let (half_window, window_power) = cached_hann_window();
    let mut cached_sr_bits: Option<u32> = None;
    let mut cached_bin_ranges: Option<[(usize, usize); 8]> = None;
    let mut cached_frame_key: Option<(u32, usize)> = None;
    let mut cached_frame_beat: Vec<usize> = Vec::new();
    let per_stem: Vec<Vec<[f32; 8]>> = stems
        .iter()
        .enumerate()
        .map(|(index, stem)| {
            let fingerprint = stem_fingerprints
                .get(index)
                .copied()
                .unwrap_or_else(|| stem_sample_fingerprint(&stem.audio));
            let mut rows = vec![[BAND_DB_NO_READING; 8]; total_beats];
            let mut missed_bars: Vec<(u32, u64, usize, usize)> = Vec::new();
            let mut missed_beats: Vec<usize> = Vec::new();
            for bar in 0..total_bars {
                let beat_start = (bar_bounds[bar].0.floor() as usize).min(total_beats);
                let beat_end = (bar_bounds[bar].1.ceil() as usize).min(total_beats);
                if beat_start >= beat_end {
                    continue;
                }
                let audio_key = if bar < hashes.len() {
                    hashes[bar].audio
                } else {
                    let prev_score = if bar > 0 && bar - 1 < hashes.len() {
                        hashes[bar - 1].score
                    } else if bar > 0 {
                        empty_bar_hash
                    } else {
                        0
                    };
                    let mut hash = FNV_OFFSET_BASIS;
                    hash = fnv_mix_u64(hash, empty_bar_hash);
                    hash = fnv_mix_u64(hash, prev_score);
                    hash = fnv_mix_u64(hash, tempo_hash);
                    hash
                };
                let key = fnv_mix_u64(audio_key, fingerprint);
                let cache_key = (stem.track_id.to_string(), bar as u32);
                if let Some((stored_key, stored_rows)) = cache.entries.get(&cache_key)
                    && *stored_key == key
                    && stored_rows.len() == beat_end - beat_start
                {
                    rows[beat_start..beat_end].clone_from_slice(stored_rows);
                    stats.reused_beats += beat_end - beat_start;
                    continue;
                }
                missed_bars.push((bar as u32, key, beat_start, beat_end));
                missed_beats.extend(beat_start..beat_end);
            }
            if !missed_beats.is_empty() {
                let sr_bits = stem.audio.sample_rate.to_bits();
                if cached_sr_bits != Some(sr_bits) {
                    cached_bin_ranges = Some(build_bin_ranges(f64::from(stem.audio.sample_rate)));
                    cached_sr_bits = Some(sr_bits);
                }
                let frame_key = (sr_bits, stem.audio.frames());
                if cached_frame_key != Some(frame_key) {
                    cached_frame_beat =
                        build_frame_beat(stem.audio.frames(), stem.audio.sample_rate, &tempo);
                    cached_frame_key = Some(frame_key);
                }
                let computed_all = band_energies_for_beats_prepared(
                    &stem.audio,
                    &missed_beats,
                    half_window,
                    *window_power,
                    cached_bin_ranges.as_ref().expect("bin_ranges initialized"),
                    &cached_frame_beat,
                );
                let mut offset = 0usize;
                for (bar_u32, key, beat_start, beat_end) in missed_bars {
                    let count = beat_end - beat_start;
                    let slice = &computed_all[offset..offset + count];
                    rows[beat_start..beat_end].clone_from_slice(slice);
                    cache
                        .entries
                        .insert((stem.track_id.to_string(), bar_u32), (key, slice.to_vec()));
                    stats.computed_beats += count;
                    offset += count;
                }
            }
            rows
        })
        .collect();
    cache.reused_beats = cache.reused_beats.saturating_add(stats.reused_beats as u64);
    cache.computed_beats = cache
        .computed_beats
        .saturating_add(stats.computed_beats as u64);
    (clash_from_per_stem(&per_stem, stems, &bar_of_beat), stats)
}

/// 分轨频率打架检测（设计稿 §8.2 追加，schema 1.2；Wang 2026-11-11 13:17 定：
#[must_use]
pub fn detect_frequency_clash(
    stems: &[StemInput<'_>],
    score: &ScoreInput,
    total_beats: usize,
    _beats_per_bar: u32,
) -> FrequencyClashSummary {
    if stems.len() < 2 || total_beats == 0 {
        return FrequencyClashSummary::default();
    }
    let tempo = TempoMap::from_score(score);
    let (half_window, window_power) = cached_hann_window();
    let first_sr = stems[0].audio.sample_rate;
    let first_frames = stems[0].audio.frames();
    let same_layout = stems.iter().all(|s| {
        s.audio.sample_rate.to_bits() == first_sr.to_bits() && s.audio.frames() == first_frames
    });
    let per_stem: Vec<Vec<[f32; 8]>> = if same_layout {
        let bin_ranges = build_bin_ranges(f64::from(first_sr));
        let frame_beat = build_frame_beat(first_frames, first_sr, &tempo);
        stems
            .par_iter()
            .map(|stem| {
                band_energies_all_beats_prepared(
                    &stem.audio,
                    total_beats,
                    half_window,
                    *window_power,
                    &bin_ranges,
                    &frame_beat,
                )
            })
            .collect()
    } else {
        stems
            .par_iter()
            .map(|stem| band_energies_per_beat(Some(&stem.audio), &tempo, total_beats))
            .collect()
    };
    let bar_bounds = score.bar_bounds_until(total_beats as f32);
    let bar_of_beat = beat_to_bar_map(&bar_bounds, total_beats);
    clash_from_per_stem(&per_stem, stems, &bar_of_beat)
}

/// 逐拍归属的小节下标（按拍号图边界；单调指针 `O(beats + bars)`）。
fn beat_to_bar_map(bar_bounds: &[(f32, f32)], total_beats: usize) -> Vec<usize> {
    let last = bar_bounds.len().saturating_sub(1);
    let mut bar_idx = 0usize;
    let mut out = Vec::with_capacity(total_beats);
    for beat in 0..total_beats {
        let pos = beat as f32;
        while bar_idx < bar_bounds.len() && bar_bounds[bar_idx].1 <= pos {
            bar_idx += 1;
        }
        if let Some(&(start, end)) = bar_bounds.get(bar_idx)
            && pos >= start
            && pos < end
        {
            out.push(bar_idx);
        } else {
            out.push(last);
        }
    }
    out
}

/// 打架聚合（[`detect_frequency_clash`] 的后半）：逐拍频段能量 → 重叠度
fn clash_from_per_stem(
    per_stem: &[Vec<[f32; 8]>],
    stems: &[StemInput<'_>],
    bar_of_beat: &[usize],
) -> FrequencyClashSummary {
    let total_beats = per_stem.first().map_or(0, Vec::len);
    let peaks: Vec<Vec<f32>> = per_stem
        .iter()
        .map(|bands| {
            bands
                .iter()
                .map(|row| row.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b)))
                .collect()
        })
        .collect();
    let mut groups: BTreeMap<(usize, usize, usize, usize), ClashGroup> = BTreeMap::new();
    let mut song_sum = 0.0f32;
    let mut song_count = 0u32;
    let mut bar_totals: BTreeMap<usize, (f32, u32, f32)> = BTreeMap::new();
    for beat in 0..total_beats {
        for band in 0..8 {
            let mut top: [(usize, f32); 2] = [(usize::MAX, f32::NEG_INFINITY); 2];
            for (index, bands) in per_stem.iter().enumerate() {
                let energy = bands[beat][band];
                if energy <= CLASH_AUDIBILITY_FLOOR_DB {
                    continue;
                }
                if energy < peaks[index][beat] - CLASH_TRACK_BAND_FLOOR_DB {
                    continue;
                }
                if energy > top[0].1 {
                    top[1] = top[0];
                    top[0] = (index, energy);
                } else if energy > top[1].1 {
                    top[1] = (index, energy);
                }
            }
            if top[1].0 == usize::MAX {
                continue;
            }
            let gap = top[0].1 - top[1].1;
            let overlap = overlap_from_gap_db(gap);
            let bar = bar_of_beat.get(beat).copied().unwrap_or(0);
            let (a, b) = if top[0].0 < top[1].0 {
                (top[0].0, top[1].0)
            } else {
                (top[1].0, top[0].0)
            };
            song_sum += overlap;
            song_count += 1;
            let bar_total = bar_totals.entry(bar).or_insert((0.0, 0, 0.0));
            bar_total.0 += overlap;
            bar_total.1 += 1;
            bar_total.2 = bar_total.2.max(overlap);
            let entry =
                groups
                    .entry((bar, band, a, b))
                    .or_insert((0.0, 0.0, 0, f32::INFINITY, top[0].0));
            entry.2 += 1;
            entry.1 += overlap;
            if overlap > entry.0 {
                entry.0 = overlap;
                entry.3 = gap;
                entry.4 = top[0].0;
            }
        }
    }
    let total_groups = groups.len();
    let overall_overlap = if song_count > 0 {
        song_sum / song_count as f32
    } else {
        0.0
    };
    let bar_overlaps: Vec<BarOverlap> = bar_totals
        .into_iter()
        .map(|(bar, (sum, count, max))| BarOverlap {
            bar: (bar as u32) + 1,
            overlap: sum / count as f32,
            max_overlap: max,
        })
        .collect();
    let mut entries: Vec<FrequencyClashEntry> = groups
        .into_iter()
        .map(
            |((bar, band, a, b), (max_overlap, sum, beats, gap, loudest))| {
                let other = if loudest == a { b } else { a };
                FrequencyClashEntry {
                    bar: (bar as u32) + 1,
                    band: band as u8,
                    track_a: ClashTrackRef {
                        track_id: stems[loudest].track_id.to_string(),
                        track_name: stems[loudest].track_name.to_string(),
                    },
                    track_b: ClashTrackRef {
                        track_id: stems[other].track_id.to_string(),
                        track_name: stems[other].track_name.to_string(),
                    },
                    overlap: max_overlap,
                    mean_overlap: sum / beats as f32,
                    gap_db: gap,
                    severity: severity_band(max_overlap),
                    beats,
                }
            },
        )
        .collect();
    entries.sort_by(|left, right| {
        right
            .overlap
            .partial_cmp(&left.overlap)
            .unwrap_or(Ordering::Equal)
            .then(left.bar.cmp(&right.bar))
            .then(left.band.cmp(&right.band))
            .then(left.track_a.track_id.cmp(&right.track_a.track_id))
            .then(left.track_b.track_id.cmp(&right.track_b.track_id))
    });
    entries.truncate(CLASH_MAX_ENTRIES);
    FrequencyClashSummary {
        total_groups,
        overall_overlap,
        bar_overlaps,
        entries,
    }
}

/// 段内自相似度分析（设计稿 §8.2 追加，schema 1.1）：对 [`BarSeries`] 的
#[must_use]
pub fn analyze_repetition(series: &BarSeries) -> RepetitionSummary {
    let n = series.len();
    if n == 0 {
        return RepetitionSummary::default();
    }
    let unit_features: Vec<[f64; 14]> = (0..n)
        .map(|index| {
            let raw = repetition_feature_row(series, index);
            let mut row = [0.0f64; 14];
            let mut norm_sq = 0.0f64;
            for k in 0..14 {
                let v = f64::from(raw[k]);
                row[k] = v;
                norm_sq += v * v;
            }
            if norm_sq > 0.0 {
                let inv = 1.0 / libm::sqrt(norm_sq);
                for v in &mut row {
                    *v *= inv;
                }
            }
            row
        })
        .collect();
    let cmp_pair = |a: &(usize, usize, f32), b: &(usize, usize, f32)| {
        b.2.partial_cmp(&a.2)
            .unwrap_or(Ordering::Equal)
            .then(a.0.cmp(&b.0))
            .then(a.1.cmp(&b.1))
    };
    let mut similarity = vec![0.0f32; n * n];
    let mut top_pairs: [(usize, usize, f32); BEST_MATCHES_LIMIT] =
        [(0, 0, -1.0); BEST_MATCHES_LIMIT];
    let mut top_len = 0usize;
    let mut max_sim = vec![0.0f32; n];
    for i in 0..n {
        let left = &unit_features[i];
        for j in (i + NEIGHBOR_GAP_BARS)..n {
            let right = &unit_features[j];
            let mut dot = 0.0f64;
            for k in 0..14 {
                dot += left[k] * right[k];
            }
            let value = clamp01(dot as f32);
            similarity[i * n + j] = value;
            similarity[j * n + i] = value;
            let cand = (i, j, value);
            if top_len < BEST_MATCHES_LIMIT {
                let mut pos = top_len;
                while pos > 0 && cmp_pair(&cand, &top_pairs[pos - 1]) == Ordering::Less {
                    top_pairs[pos] = top_pairs[pos - 1];
                    pos -= 1;
                }
                top_pairs[pos] = cand;
                top_len += 1;
            } else if cmp_pair(&cand, &top_pairs[BEST_MATCHES_LIMIT - 1]) == Ordering::Less {
                let mut pos = BEST_MATCHES_LIMIT - 1;
                while pos > 0 && cmp_pair(&cand, &top_pairs[pos - 1]) == Ordering::Less {
                    top_pairs[pos] = top_pairs[pos - 1];
                    pos -= 1;
                }
                top_pairs[pos] = cand;
            }
            if value > max_sim[i] {
                max_sim[i] = value;
            }
            if value > max_sim[j] {
                max_sim[j] = value;
            }
        }
    }
    let best_matches: Vec<BestMatch> = top_pairs[..top_len]
        .iter()
        .map(|&(i, j, value)| BestMatch {
            bar_a: (i as u32) + 1,
            bar_b: (j as u32) + 1,
            similarity: value,
        })
        .collect();
    let mechanical = max_sim
        .iter()
        .filter(|&&best| best >= REPEAT_SIMILARITY)
        .count();
    let mechanical_index = mechanical as f32 / n as f32;
    let mut candidates: Vec<RepeatedPassage> = Vec::new();
    for lag in NEIGHBOR_GAP_BARS..n {
        let mut start = lag;
        while start < n {
            if similarity[start * n + (start - lag)] < REPEAT_SIMILARITY {
                start += 1;
                continue;
            }
            let mut end = start;
            while end + 1 < n && similarity[(end + 1) * n + (end + 1 - lag)] >= REPEAT_SIMILARITY {
                end += 1;
            }
            let len = end - start + 1;
            if len >= MIN_REPEAT_BARS {
                let mean = (start..=end)
                    .map(|index| similarity[index * n + (index - lag)])
                    .sum::<f32>()
                    / len as f32;
                candidates.push(RepeatedPassage {
                    bars: [(start as u32) + 1, (end as u32) + 1],
                    source_bars: [((start - lag) as u32) + 1, ((end - lag) as u32) + 1],
                    mean_similarity: mean,
                });
            }
            start = end + 1;
        }
    }
    candidates.sort_by(|a, b| {
        let len_a = a.bars[1] - a.bars[0];
        let len_b = b.bars[1] - b.bars[0];
        let lag_a = a.bars[0] - a.source_bars[0];
        let lag_b = b.bars[0] - b.source_bars[0];
        len_b
            .cmp(&len_a)
            .then(lag_a.cmp(&lag_b))
            .then(a.bars[0].cmp(&b.bars[0]))
    });
    let mut claimed = vec![false; n];
    let mut repeated_passages: Vec<RepeatedPassage> = Vec::new();
    for passage in candidates {
        let start = (passage.bars[0] - 1) as usize;
        let end = (passage.bars[1] - 1) as usize;
        if claimed[start..=end].iter().any(|&taken| taken) {
            continue;
        }
        for taken in &mut claimed[start..=end] {
            *taken = true;
        }
        repeated_passages.push(passage);
    }
    repeated_passages.sort_by_key(|passage| passage.bars[0]);
    RepetitionSummary {
        best_matches,
        mechanical_index,
        repeated_passages,
    }
}

/// 整曲四层离线分析（设计稿 Phase 1）：谱面 + 可选渲染音频 → 小节级总览。
#[must_use]
pub fn analyze_song_overview(score: &ScoreInput, audio: Option<&AudioInput<'_>>) -> SongOverview {
    analyze_song_overview_with_options(score, audio, &AnalysisOptions::default())
}

/// 整曲四层离线分析（设计稿 Phase 2 选项版）：曲风预设档（§3.6）与期望等级
#[must_use]
pub fn analyze_song_overview_with_options(
    score: &ScoreInput,
    audio: Option<&AudioInput<'_>>,
    options: &AnalysisOptions,
) -> SongOverview {
    analyze_song_overview_with_stems(score, audio, &[], options)
}

/// 整曲四层离线分析（分轨版，设计稿 §8.2 追加，schema 1.2）：`stems` 是渲染侧
#[must_use]
pub fn analyze_song_overview_with_stems(
    score: &ScoreInput,
    audio: Option<&AudioInput<'_>>,
    stems: &[StemInput<'_>],
    options: &AnalysisOptions,
) -> SongOverview {
    analyze_impl(score, audio, stems, options, None).0
}

/// 整曲四层离线分析（分轨增量版，follow-ons (b)）：与
#[must_use]
pub fn analyze_song_overview_with_stems_cached(
    score: &ScoreInput,
    audio: Option<&AudioInput<'_>>,
    stems: &[StemInput<'_>],
    options: &AnalysisOptions,
    stem_fingerprints: &[u64],
    stem_cache: &mut StemBandCache,
) -> (SongOverview, ClashCacheStats) {
    analyze_impl(
        score,
        audio,
        stems,
        options,
        Some((stem_cache, stem_fingerprints)),
    )
}

/// 分析主实现：`clash_cache` 为 `Some` 时打架检测走增量缓存。
fn analyze_impl(
    score: &ScoreInput,
    audio: Option<&AudioInput<'_>>,
    stems: &[StemInput<'_>],
    options: &AnalysisOptions,
    clash_cache: Option<(&mut StemBandCache, &[u64])>,
) -> (SongOverview, ClashCacheStats) {
    let markers_owned: Option<Vec<SectionMarker>> = if options.expected_levels.is_empty() {
        None
    } else {
        let mut cloned = score.markers.clone();
        for marker in &mut cloned {
            if let Some(&level) = options.expected_levels.get(&marker.label)
                && (1..=5).contains(&level)
            {
                marker.expected_level = Some(level);
            }
        }
        Some(cloned)
    };
    let markers: &[SectionMarker] = markers_owned.as_deref().unwrap_or(&score.markers);
    let audio = audio.filter(|a| a.sample_rate.is_finite() && a.sample_rate > 0.0 && !a.is_empty());
    let bpb = score.beats_per_bar();
    let bpb_f = score.beats_per_bar_f32();
    let tempo = TempoMap::from_score(score);
    let mut prepared: Vec<PreparedNote> = Vec::with_capacity(score.notes.len());
    let mut score_end_beat = 0.0f32;
    for n in &score.notes {
        let end = note_end(n);
        if end > score_end_beat {
            score_end_beat = end;
        }
        prepared.push(PreparedNote {
            start_beat: n.start_beat,
            end_beat: end,
            start_sec: tempo.beat_to_sec(n.start_beat),
            vel_norm: f32::from(n.velocity) / 127.0,
            track: n.track,
            midi: n.midi,
            is_percussion: n.is_percussion,
        });
    }
    prepared.sort_by(|a, b| {
        a.start_beat
            .partial_cmp(&b.start_beat)
            .unwrap_or(Ordering::Equal)
    });
    let audio_beats = audio.map_or(0.0, |a| tempo.sec_to_beat(a.duration_sec()));
    let max_beats_f = score_end_beat.max(audio_beats);
    let total_beats = max_beats_f.ceil().max(0.0) as usize;
    let bar_bounds = score.bar_bounds_until(max_beats_f);
    let total_bars = bar_bounds.len();

    let duration_sec = audio.map_or_else(
        || tempo.beat_to_sec(score_end_beat),
        AudioInput::duration_sec,
    );
    let tonic = score.key_tonic_pc % 12;
    let key_signature = format!(
        "{} {}",
        NOTE_NAMES[usize::from(tonic)],
        if score.is_minor { "minor" } else { "major" }
    );

    let (loudness, bands_per_beat) = if audio.is_some() {
        rayon::join(
            || build_loudness_track(audio),
            || band_energies_per_beat(audio, &tempo, total_beats),
        )
    } else {
        (
            build_loudness_track(None),
            band_energies_per_beat(None, &tempo, total_beats),
        )
    };

    let half = bpb_f / 2.0;
    let mut carry_by_beat: Vec<Vec<u32>> = vec![Vec::new(); total_beats];
    if total_beats > 0 {
        for (idx, note) in prepared.iter().enumerate() {
            let b_lo = if note.start_beat < 0.0 {
                0usize
            } else {
                (note.start_beat + half).floor().max(0.0) as usize
            };
            let b_hi = ((note.end_beat + half).ceil().max(0.0) as usize).min(total_beats);
            for (b, carry) in carry_by_beat.iter_mut().enumerate().take(b_hi).skip(b_lo) {
                let win_start = (b as f32 - half).max(0.0);
                let win_end = (b as f32 + half).min(total_beats as f32);
                if note.start_beat < win_start
                    && note.start_beat < win_end
                    && note.end_beat > win_start
                {
                    carry.push(idx as u32);
                }
            }
        }
    }
    let has_audio = audio.is_some();
    let mut beat_features: Vec<BeatFeatures> = (0..total_beats)
        .into_par_iter()
        .map(|beat| {
            beat_feature_at(
                beat,
                &prepared,
                &carry_by_beat[beat],
                &tempo,
                &loudness,
                has_audio,
                total_beats,
                bpb_f,
                tonic,
            )
        })
        .collect();

    let mut std_devs = [0.0f32; 5];
    if !beat_features.is_empty() {
        let n = beat_features.len() as f32;
        for (dim, std_dev) in std_devs.iter_mut().enumerate() {
            let mean = beat_features.iter().map(|f| f.components[dim]).sum::<f32>() / n;
            let variance = beat_features
                .iter()
                .map(|f| {
                    let d = f.components[dim] - mean;
                    d * d
                })
                .sum::<f32>()
                / n;
            *std_dev = libm::sqrtf(variance);
        }
    }
    let effective_weights = adaptive_weights(options.profile.weights(), std_devs);
    for features in &mut beat_features {
        features.tension = features
            .components
            .iter()
            .zip(effective_weights.iter())
            .map(|(c, w)| c * w)
            .sum::<f32>()
            .clamp(0.0, 1.0);
    }

    let mut boundaries: Vec<usize> = markers
        .iter()
        .filter_map(|m| m.bar.checked_sub(1))
        .filter_map(|index| bar_bounds.get(index as usize))
        .map(|&(start, _)| start.floor() as usize)
        .filter(|&b| b < total_beats)
        .collect();
    boundaries.sort_unstable();
    boundaries.dedup();
    let raw_tension: Vec<f32> = beat_features.iter().map(|f| f.tension).collect();
    let smooth_tension = bilateral_smooth(&raw_tension, &boundaries);

    let mut series = BarSeries {
        bar: Vec::with_capacity(total_bars),
        time_sec: Vec::with_capacity(total_bars),
        section: Vec::with_capacity(total_bars),
        tension: Vec::with_capacity(total_bars),
        valence_hue: Vec::with_capacity(total_bars),
        lufs_short: Vec::with_capacity(total_bars),
        lufs_momentary_max: Vec::with_capacity(total_bars),
        score_dyn: Vec::with_capacity(total_bars),
        envelope_lo: Vec::with_capacity(total_bars),
        envelope_hi: Vec::with_capacity(total_bars),
        target_deviation: Vec::with_capacity(total_bars),
        density_pitched_onsets_per_beat: Vec::with_capacity(total_bars),
        density_pitched_duty: Vec::with_capacity(total_bars),
        density_perc_onsets_per_beat: Vec::with_capacity(total_bars),
        bands_tilted_db: Vec::with_capacity(total_bars),
    };
    let mut sorted_markers: Vec<&SectionMarker> = markers.iter().collect();
    sorted_markers.sort_by_key(|a| a.bar);
    let mut bar_vel_sum = vec![0.0f32; total_bars];
    let mut bar_vel_count = vec![0u32; total_bars];
    let mut vel_bar_idx = 0usize;
    for note in &prepared {
        if note.start_beat >= 0.0 {
            while vel_bar_idx < bar_bounds.len() && bar_bounds[vel_bar_idx].1 <= note.start_beat {
                vel_bar_idx += 1;
            }
            if vel_bar_idx < total_bars
                && note.start_beat >= bar_bounds[vel_bar_idx].0
                && note.start_beat < bar_bounds[vel_bar_idx].1
            {
                let bar = vel_bar_idx;
                bar_vel_sum[bar] += note.vel_norm;
                bar_vel_count[bar] += 1;
            }
        }
    }
    for bar in 0..total_bars {
        let bar_start_f = bar_bounds[bar].0;
        let bar_end_f = bar_bounds[bar].1.min(total_beats as f32);
        let bar_start_beat = (bar_start_f.floor() as usize).min(total_beats);
        let bar_end_beat = (bar_end_f.ceil() as usize)
            .max(bar_start_beat)
            .min(total_beats);
        let bar_beats = bar_end_beat - bar_start_beat;
        let mean_beat = |pick: &dyn Fn(&BeatFeatures) -> f32| -> f32 {
            if bar_beats == 0 {
                return 0.0;
            }
            let sum: f32 = beat_features[bar_start_beat..bar_end_beat]
                .iter()
                .map(pick)
                .sum();
            sum / bar_beats as f32
        };
        let tension = if bar_beats == 0 {
            0.0
        } else {
            smooth_tension[bar_start_beat..bar_end_beat]
                .iter()
                .sum::<f32>()
                / bar_beats as f32
        };
        let valence_base = if score.is_minor { -0.6 } else { 0.6 };
        let bar_start_sec = tempo.beat_to_sec(bar_start_beat as f32);
        let bar_end_sec = tempo.beat_to_sec(bar_end_beat as f32);
        let bar_center_sec = tempo.beat_to_sec((bar_bounds[bar].0 + bar_bounds[bar].1) / 2.0);
        let (_, short_term) = loudness.at(bar_center_sec);
        let lo_idx = loudness.times.partition_point(|&t| t < bar_start_sec);
        let hi_idx = loudness.times.partition_point(|&t| t < bar_end_sec);
        let momentary_max = loudness.momentary[lo_idx..hi_idx]
            .iter()
            .map(|&m| sanitize_lufs(m))
            .fold(NO_LOUDNESS_READING_LUFS, f32::max);
        let score_dyn = if bar_vel_count[bar] == 0 {
            0.0
        } else {
            bar_vel_sum[bar] / bar_vel_count[bar] as f32
        };
        let bands = if bar_beats == 0 {
            [BAND_DB_NO_READING; 8]
        } else {
            let mut acc = [0.0f32; 8];
            for beat_bands in &bands_per_beat[bar_start_beat..bar_end_beat] {
                for band in 0..8 {
                    acc[band] += beat_bands[band];
                }
            }
            let mut out = [0.0f32; 8];
            for band in 0..8 {
                out[band] = acc[band] / bar_beats as f32;
            }
            out
        };
        let bar_number = (bar as u32) + 1;
        let current_marker = sorted_markers
            .iter()
            .rfind(|m| m.bar <= bar_number && m.end_bar.is_none_or(|end| bar_number <= end));
        let section = current_marker.map_or_else(|| "Untitled".to_string(), |m| m.label.clone());
        let (env_lo, env_hi) = current_marker
            .and_then(|m| m.expected_level)
            .and_then(envelope_band)
            .unwrap_or((NO_ENVELOPE, NO_ENVELOPE));
        let deviation = envelope_deviation(tension, env_lo, env_hi);

        series.bar.push((bar as u32) + 1);
        series.time_sec.push(bar_start_sec);
        series.section.push(section);
        series.tension.push(tension);
        series
            .valence_hue
            .push(valence_base * (1.0 - 0.25 * tension));
        series.lufs_short.push(short_term);
        series.lufs_momentary_max.push(momentary_max);
        series.score_dyn.push(score_dyn);
        series.envelope_lo.push(env_lo);
        series.envelope_hi.push(env_hi);
        series.target_deviation.push(deviation);
        series
            .density_pitched_onsets_per_beat
            .push(mean_beat(&|f: &BeatFeatures| f.density_pitched));
        series
            .density_pitched_duty
            .push(mean_beat(&|f: &BeatFeatures| f.duty_pitched));
        series
            .density_perc_onsets_per_beat
            .push(mean_beat(&|f: &BeatFeatures| f.density_perc));
        series.bands_tilted_db.push(bands);
    }

    let (climax_bar, climax_tension) = series
        .tension
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(Ordering::Equal))
        .map_or((0, 0.0), |(i, &t)| ((i as u32) + 1, t));
    let readings: Vec<f32> = series
        .lufs_short
        .iter()
        .copied()
        .filter(|&v| v != NO_LOUDNESS_READING_LUFS)
        .collect();
    let dynamic_range_lu = if readings.len() >= 2 {
        let max = readings.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let min = readings.iter().copied().fold(f32::INFINITY, f32::min);
        (max - min).max(0.0)
    } else {
        0.0
    };
    let mut anomalies = Vec::new();
    anomalies.extend(detect_envelope_deviation(
        &series.target_deviation,
        &series.section,
    ));
    anomalies.extend(detect_flat_arrangement(
        &series.tension,
        &series.density_pitched_duty,
    ));
    if let Some(audio_in) = audio {
        anomalies.extend(detect_low_mid_buildup(&series.bands_tilted_db));
        anomalies.extend(detect_sub_bass_mud(&series.bands_tilted_db));
        anomalies.extend(detect_compression_squash(
            &series.score_dyn,
            &series.lufs_short,
        ));
        anomalies.extend(detect_low_chorus_contrast(
            &series.lufs_short,
            &series.tension,
        ));
        anomalies.extend(detect_weak_drop_impact(
            &series.section,
            &series.lufs_short,
            &series.bands_tilted_db,
        ));
        anomalies.extend(detect_stereo_phase_and_dc(audio_in, &tempo, &bar_bounds));
    }
    let repetition = analyze_repetition(&series);
    let (frequency_clash, clash_stats) = match clash_cache {
        Some((cache, fingerprints)) => {
            detect_frequency_clash_cached(stems, score, total_beats, bpb, fingerprints, cache)
        }
        None => (
            detect_frequency_clash(stems, score, total_beats, bpb),
            ClashCacheStats::default(),
        ),
    };
    for passage in &repetition.repeated_passages {
        anomalies.push(Anomaly {
            bars: passage.bars,
            anomaly_type: AnomalyType::ArrangementRepetition,
            description: format!(
                "Bars {}-{} repeat bars {}-{} (mean similarity {:.2})",
                passage.bars[0],
                passage.bars[1],
                passage.source_bars[0],
                passage.source_bars[1],
                passage.mean_similarity
            ),
        });
    }

    let overview = SongOverview {
        schema_version: SONG_OVERVIEW_SCHEMA_VERSION,
        song_meta: SongMeta {
            total_bars: total_bars as u32,
            duration_sec,
            base_bpm: tempo.base_bpm(),
            key_signature,
            profile: options.profile.as_str().to_string(),
        },
        band_definitions_hz: BAND_DEFINITIONS_HZ,
        effective_weights,
        structural_summary: StructuralSummary {
            climax_bar,
            climax_tension,
            dynamic_range_lu,
            detected_anomalies: anomalies,
        },
        repetition,
        frequency_clash,
        bar_series: series,
    };
    (overview, clash_stats)
}

/// 期望带偏离（设计稿 §3.5）：偏离量超过 [`ENVELOPE_DEVIATION_ALERT`] 的
fn detect_envelope_deviation(deviation: &[f32], sections: &[String]) -> Vec<Anomaly> {
    let mut anomalies = Vec::new();
    let mut i = 0usize;
    while i < deviation.len() {
        if deviation[i] <= ENVELOPE_DEVIATION_ALERT {
            i += 1;
            continue;
        }
        let start = i;
        let section = sections
            .get(start)
            .cloned()
            .unwrap_or_else(|| "Untitled".to_string());
        let mut peak = deviation[i];
        // 异常分组不得跨段落边界：同一段连续过载到下一段时拆成两条，
        // 否则会把后一段的峰值错误归因给前一段（ISS-MXVP5SE3）。
        while i < deviation.len()
            && deviation[i] > ENVELOPE_DEVIATION_ALERT
            && sections
                .get(i)
                .is_none_or(|name| name.as_str() == section.as_str())
        {
            peak = peak.max(deviation[i]);
            i += 1;
        }
        let end = i - 1;
        anomalies.push(Anomaly {
            bars: [(start as u32) + 1, (end as u32) + 1],
            anomaly_type: AnomalyType::EnvelopeDeviation,
            description: format!(
                "Tension deviates from the {section} target envelope by up to {peak:.2} over bars {}-{}",
                start + 1,
                end + 1
            ),
        });
    }
    anomalies
}

/// 低频中段淤积（设计稿 §8.2）：Band 3（250–500 Hz）超过其余 7 频段均值
fn detect_low_mid_buildup(bands: &[[f32; 8]]) -> Vec<Anomaly> {
    let excess: Vec<f32> = bands
        .iter()
        .map(|bar| {
            // 极低音量或静音小节不误报淤积。
            if bar[2] <= CLASH_AUDIBILITY_FLOOR_DB {
                return 0.0;
            }
            // 仅在至少 2 个其余频段可听时比较，避免纯音/窄带恒定信号与 -120 dB 本底相减误报淤积。
            let mut audible_sum = 0.0_f32;
            let mut audible_count = 0usize;
            for (i, &v) in bar.iter().enumerate() {
                if i != 2 && v > CLASH_AUDIBILITY_FLOOR_DB {
                    audible_sum += v;
                    audible_count += 1;
                }
            }
            if audible_count < 2 {
                return 0.0;
            }
            let others = audible_sum / audible_count as f32;
            bar[2] - others
        })
        .collect();
    runs_to_anomalies(
        &excess,
        LOW_MID_EXCESS_DB,
        AnomalyType::LowMidBuildup,
        |start, end, peak| {
            format!(
                "Band 3 (250-500Hz) exceeds tilted balance by +{peak:.1} dB over bars {}-{}",
                start + 1,
                end + 1
            )
        },
    )
}

/// 编曲注水检测：连续 ≥ 8 小节张力波动极小（极差 < 0.06）且配器活跃度几乎静止。
fn detect_flat_arrangement(tension: &[f32], orchestration: &[f32]) -> Vec<Anomaly> {
    const MIN_FLAT_BARS: usize = 8;
    let n = tension.len().min(orchestration.len());
    if n < MIN_FLAT_BARS {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start + MIN_FLAT_BARS <= n {
        // 跳过静音/空白段
        if orchestration[start] <= 0.01 || !tension[start].is_finite() {
            start += 1;
            continue;
        }
        let mut t_min = tension[start];
        let mut t_max = tension[start];
        let mut o_min = orchestration[start];
        let mut o_max = orchestration[start];
        let mut end = start;
        while end + 1 < n {
            let nt = tension[end + 1];
            let no = orchestration[end + 1];
            if no <= 0.01 || !nt.is_finite() {
                break;
            }
            let cand_t_min = t_min.min(nt);
            let cand_t_max = t_max.max(nt);
            let cand_o_min = o_min.min(no);
            let cand_o_max = o_max.max(no);
            if cand_t_max - cand_t_min < 0.06 && cand_o_max - cand_o_min < 0.02 {
                t_min = cand_t_min;
                t_max = cand_t_max;
                o_min = cand_o_min;
                o_max = cand_o_max;
                end += 1;
            } else {
                break;
            }
        }
        let run_len = end - start + 1;
        if run_len >= MIN_FLAT_BARS {
            out.push(Anomaly {
                bars: [(start + 1) as u32, (end + 1) as u32],
                anomaly_type: AnomalyType::FlatArrangement,
                description: format!(
                    "Bars {}-{} show flat arrangement ({run_len} bars, tension span {:.3}, static orchestration)",
                    start + 1,
                    end + 1,
                    t_max - t_min
                ),
            });
            start = end + 1;
        } else {
            start += 1;
        }
    }
    out
}

/// 超低频/低中频淤积检测：Band 0 (20–90 Hz) + Band 1 (90–250 Hz) 均值连续 ≥ 4 小节高出中高频均值 > +6.0 dB。
fn detect_sub_bass_mud(bands_tilted_db: &[[f32; 8]]) -> Vec<Anomaly> {
    const MIN_BARS: usize = 4;
    const EXCESS_DB_THRESHOLD: f32 = 6.0;
    let mut out = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut peak_excess = 0.0f32;
    for (idx, b) in bands_tilted_db.iter().enumerate() {
        let low_valid = b[0] > BAND_DB_NO_READING + 1.0 && b[1] > BAND_DB_NO_READING + 1.0;
        let mut mid_sum = 0.0f32;
        let mut mid_count = 0u32;
        for &v in &b[3..7] {
            if v > BAND_DB_NO_READING + 1.0 {
                mid_sum += v;
                mid_count += 1;
            }
        }
        let excess = if low_valid && mid_count > 0 {
            let low_mean = 0.5 * (b[0] + b[1]);
            let mid_mean = mid_sum / (mid_count as f32);
            low_mean - mid_mean
        } else {
            f32::NEG_INFINITY
        };
        if excess > EXCESS_DB_THRESHOLD {
            if run_start.is_none() {
                run_start = Some(idx);
                peak_excess = excess;
            } else {
                peak_excess = peak_excess.max(excess);
            }
        } else if let Some(s) = run_start.take()
            && idx - s >= MIN_BARS
        {
            out.push(Anomaly {
                bars: [(s + 1) as u32, idx as u32],
                anomaly_type: AnomalyType::SubBassMud,
                description: format!(
                    "Sub/Bass (20-250Hz) exceeds mid/presence average by +{peak_excess:.1} dB over bars {}-{}",
                    s + 1,
                    idx
                ),
            });
        }
    }
    if let Some(s) = run_start {
        let end = bands_tilted_db.len();
        if end - s >= MIN_BARS {
            out.push(Anomaly {
                bars: [(s + 1) as u32, end as u32],
                anomaly_type: AnomalyType::SubBassMud,
                description: format!(
                    "Sub/Bass (20-250Hz) exceeds mid/presence average by +{peak_excess:.1} dB over bars {}-{}",
                    s + 1,
                    end
                ),
            });
        }
    }
    out
}

/// 副歌爆发反差不足检测：整曲有效音频 ≥ 16 小节，但最响 4 小节窗口相对中位响度抬升 < 1.5 LU 且张力抬升 < 0.08。
fn detect_low_chorus_contrast(lufs_short: &[f32], tension: &[f32]) -> Vec<Anomaly> {
    const MIN_SONG_BARS: usize = 16;
    const WIN: usize = 4;
    let n = lufs_short.len().min(tension.len());
    if n < MIN_SONG_BARS {
        return Vec::new();
    }
    let mut valid_lufs: Vec<f32> = lufs_short
        .iter()
        .copied()
        .filter(|v| *v > NO_LOUDNESS_READING_LUFS + 1.0 && v.is_finite())
        .collect();
    if valid_lufs.len() < MIN_SONG_BARS {
        return Vec::new();
    }
    let mid_l = valid_lufs.len() / 2;
    let (_, median_lufs_ref, _) = valid_lufs.select_nth_unstable_by(mid_l, |a, b| a.total_cmp(b));
    let median_lufs = *median_lufs_ref;

    let mut valid_t: Vec<f32> = tension.iter().copied().filter(|v| v.is_finite()).collect();
    if valid_t.len() < MIN_SONG_BARS {
        return Vec::new();
    }
    let mid_t = valid_t.len() / 2;
    let (_, median_t_ref, _) = valid_t.select_nth_unstable_by(mid_t, |a, b| a.total_cmp(b));
    let median_t = *median_t_ref;

    let mut best_lufs = f32::NEG_INFINITY;
    let mut best_t = f32::NEG_INFINITY;
    for w in 0..=(n - WIN) {
        let slice_l = &lufs_short[w..w + WIN];
        if slice_l
            .iter()
            .all(|v| *v > NO_LOUDNESS_READING_LUFS + 1.0 && v.is_finite())
        {
            let mean_l = slice_l.iter().sum::<f32>() / WIN as f32;
            best_lufs = best_lufs.max(mean_l);
        }
        let slice_t = &tension[w..w + WIN];
        if slice_t.iter().all(|v| v.is_finite()) {
            let mean_t = slice_t.iter().sum::<f32>() / WIN as f32;
            best_t = best_t.max(mean_t);
        }
    }
    let lufs_lift = best_lufs - median_lufs;
    let tension_lift = best_t - median_t;
    if lufs_lift.is_finite() && tension_lift.is_finite() && lufs_lift < 1.5 && tension_lift < 0.08 {
        vec![Anomaly {
            bars: [1, n as u32],
            anomaly_type: AnomalyType::LowChorusContrast,
            description: format!(
                "Peak 4-bar lift over median is only +{lufs_lift:.1} LU and +{tension_lift:.2} tension across {n} bars"
            ),
        }]
    } else {
        Vec::new()
    }
}

/// 总线压缩压扁（设计稿 §8.2）：连续 [`DIAGNOSTIC_MIN_BARS`] 小节窗口内谱面力度
fn detect_compression_squash(score_dyn: &[f32], lufs_short: &[f32]) -> Vec<Anomaly> {
    if score_dyn.len() < DIAGNOSTIC_MIN_BARS {
        return Vec::new();
    }
    let mut flagged = vec![false; score_dyn.len()];
    for start in 0..=(score_dyn.len() - DIAGNOSTIC_MIN_BARS) {
        let end = start + DIAGNOSTIC_MIN_BARS - 1;
        let lufs_start = lufs_short[start];
        let lufs_end = lufs_short[end];
        if lufs_start == NO_LOUDNESS_READING_LUFS || lufs_end == NO_LOUDNESS_READING_LUFS {
            continue;
        }
        let score_rise = score_dyn[end] - score_dyn[start];
        let lufs_rise = lufs_end - lufs_start;
        if score_rise >= SQUASH_SCORE_RISE && lufs_rise <= SQUASH_LUFS_RISE_MAX {
            for flag in flagged.iter_mut().take(end + 1).skip(start) {
                *flag = true;
            }
        }
    }
    let mut anomalies = Vec::new();
    let mut i = 0usize;
    while i < flagged.len() {
        if !flagged[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < flagged.len() && flagged[i] {
            i += 1;
        }
        let end = i - 1;
        let score_rise = score_dyn[end] - score_dyn[start];
        let lufs_rise = lufs_short[end] - lufs_short[start];
        anomalies.push(Anomaly {
            bars: [(start as u32) + 1, (end as u32) + 1],
            anomaly_type: AnomalyType::CompressionSquash,
            description: format!(
                "Score velocity rises +{:.0}% but rendered LUFS changes only {:+.1} LU over bars {}-{}",
                score_rise * 100.0,
                lufs_rise,
                start + 1,
                end + 1
            ),
        });
    }
    anomalies
}

/// 超标连续段 → 异常：`values` 中连续 ≥ [`DIAGNOSTIC_MIN_BARS`] 项超过 `threshold`
fn runs_to_anomalies(
    values: &[f32],
    threshold: f32,
    anomaly_type: AnomalyType,
    describe: impl Fn(usize, usize, f32) -> String,
) -> Vec<Anomaly> {
    let mut anomalies = Vec::new();
    let mut i = 0usize;
    while i < values.len() {
        if values[i] <= threshold {
            i += 1;
            continue;
        }
        let start = i;
        let mut peak = values[i];
        while i < values.len() && values[i] > threshold {
            peak = peak.max(values[i]);
            i += 1;
        }
        let end = i - 1;
        if end - start + 1 >= DIAGNOSTIC_MIN_BARS {
            anomalies.push(Anomaly {
                bars: [(start as u32) + 1, (end as u32) + 1],
                anomaly_type,
                description: describe(start, end, peak),
            });
        }
    }
    anomalies
}

/// 立体声反相抵消与直流偏置诊断：按小节统计 L-R 相关系数与平均 DC 偏移，
/// 连续 ≥ [`DIAGNOSTIC_MIN_BARS`] 小节越限时输出异常（单声道/正常 AC 信号零误报）。
fn detect_stereo_phase_and_dc(
    audio: &AudioInput<'_>,
    tempo: &TempoMap,
    bar_bounds: &[(f32, f32)],
) -> Vec<Anomaly> {
    const AUDIBLE_ENERGY_FLOOR: f64 = 1e-6; // ≈ -60 dBFS 均方能量
    const NEGATIVE_CORR_THRESHOLD: f32 = 0.25; // 对应 correlation < -0.25
    const DC_OFFSET_THRESHOLD: f32 = 0.02; // ≈ -34 dBFS 直流偏置

    let total_bars = bar_bounds.len();
    if total_bars < DIAGNOSTIC_MIN_BARS || audio.frames() == 0 {
        return Vec::new();
    }
    let total_frames = audio.frames();
    let sr = f64::from(audio.sample_rate);
    let stats: Vec<(f32, f32)> = bar_bounds
        .par_iter()
        .map(|&(bar_start, bar_end)| {
            let start_sec = f64::from(tempo.beat_to_sec(bar_start));
            let end_sec = f64::from(tempo.beat_to_sec(bar_end));
            let start_frame = ((start_sec * sr).round() as usize).min(total_frames);
            let end_frame = ((end_sec * sr).round() as usize).min(total_frames);
            if end_frame <= start_frame {
                return (0.0_f32, 0.0_f32);
            }
            let count = (end_frame - start_frame) as f64;
            let slice = &audio.samples[start_frame * 2..end_frame * 2];
            let mut sum_l = 0.0_f64;
            let mut sum_r = 0.0_f64;
            let mut energy_l = 0.0_f64;
            let mut energy_r = 0.0_f64;
            let mut cross = 0.0_f64;
            // 每 256 立体声帧先在 f32 4 路展开累加（便于 AVX/SSE 自动向量化），再汇总到 f64 防精度漂移。
            for blk in slice.chunks(512) {
                let mut sl0 = 0.0_f32;
                let mut sr0 = 0.0_f32;
                let mut el0 = 0.0_f32;
                let mut er0 = 0.0_f32;
                let mut cr0 = 0.0_f32;
                let mut sl1 = 0.0_f32;
                let mut sr1 = 0.0_f32;
                let mut el1 = 0.0_f32;
                let mut er1 = 0.0_f32;
                let mut cr1 = 0.0_f32;
                let (quads, rem) = blk.as_chunks::<4>();
                for q in quads {
                    let (l0, r0, l1, r1) = (q[0], q[1], q[2], q[3]);
                    sl0 += l0;
                    sr0 += r0;
                    el0 += l0 * l0;
                    er0 += r0 * r0;
                    cr0 += l0 * r0;
                    sl1 += l1;
                    sr1 += r1;
                    el1 += l1 * l1;
                    er1 += r1 * r1;
                    cr1 += l1 * r1;
                }
                for pair in rem.as_chunks::<2>().0 {
                    let (l, r) = (pair[0], pair[1]);
                    sl0 += l;
                    sr0 += r;
                    el0 += l * l;
                    er0 += r * r;
                    cr0 += l * r;
                }
                sum_l += f64::from(sl0) + f64::from(sl1);
                sum_r += f64::from(sr0) + f64::from(sr1);
                energy_l += f64::from(el0) + f64::from(el1);
                energy_r += f64::from(er0) + f64::from(er1);
                cross += f64::from(cr0) + f64::from(cr1);
            }
            let mean_l = sum_l / count;
            let mean_r = sum_r / count;
            let mean_energy = 0.5 * (energy_l + energy_r) / count;
            if mean_energy < AUDIBLE_ENERGY_FLOOR {
                return (0.0_f32, 0.0_f32);
            }
            let dc = mean_l.abs().max(mean_r.abs()) as f32;
            // 去均值后算 L-R 互相关，避免 DC 偏置干扰相位相关性估计
            let var_l = (energy_l - count * mean_l * mean_l).max(0.0);
            let var_r = (energy_r - count * mean_r * mean_r).max(0.0);
            let cov = cross - count * mean_l * mean_r;
            let denom = (var_l * var_r).sqrt();
            let neg = if denom > AUDIBLE_ENERGY_FLOOR * count {
                let corr = (cov / denom).clamp(-1.0, 1.0) as f32;
                if corr < 0.0 { -corr } else { 0.0 }
            } else {
                0.0
            };
            (neg, dc)
        })
        .collect();

    let mut neg_corr = Vec::with_capacity(total_bars);
    let mut dc_mag = Vec::with_capacity(total_bars);
    for (neg, dc) in stats {
        neg_corr.push(neg);
        dc_mag.push(dc);
    }

    let mut anomalies = runs_to_anomalies(
        &neg_corr,
        NEGATIVE_CORR_THRESHOLD,
        AnomalyType::PhaseCancellation,
        |start, end, peak| {
            format!(
                "Stereo L-R phase correlation drops to -{peak:.2} over bars {}-{} (mono fold-down cancellation risk)",
                start + 1,
                end + 1
            )
        },
    );
    anomalies.extend(runs_to_anomalies(
        &dc_mag,
        DC_OFFSET_THRESHOLD,
        AnomalyType::DcOffset,
        |start, end, peak| {
            format!(
                "DC offset reaches {peak:.3} over bars {}-{} (reduces headroom and risks edit clicks)",
                start + 1,
                end + 1
            )
        },
    ));
    anomalies
}

#[cfg(test)]
mod envelope_section_boundary_tests {
    use super::*;

    #[test]
    fn envelope_deviation_does_not_merge_across_sections() {
        let deviation = vec![0.9, 0.95, 0.91];
        let sections: Vec<String> = vec!["Verse", "Verse", "Chorus"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let anomalies = detect_envelope_deviation(&deviation, &sections);
        assert_eq!(
            anomalies.len(),
            2,
            "run must split at section boundary: {anomalies:?}"
        );
        assert_eq!(anomalies[0].bars, [1, 2]);
        assert!(anomalies[0].description.contains("Verse"));
        assert_eq!(anomalies[1].bars, [3, 3]);
        assert!(
            anomalies[1].description.contains("Chorus"),
            "{}",
            anomalies[1].description
        );
    }

    #[test]
    fn hem_style_flat_arrangement_sub_mud_and_chorus_contrast_detectors() {
        let flat_t = vec![0.42f32; 10];
        let flat_o = vec![0.5f32; 10];
        let flat = detect_flat_arrangement(&flat_t, &flat_o);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].anomaly_type, AnomalyType::FlatArrangement);
        assert_eq!(flat[0].bars, [1, 10]);
        assert!(!flat[0].anomaly_type.actionable_hint().is_empty());

        let mut bands = vec![[-20.0f32; 8]; 6];
        for b in &mut bands {
            b[0] = -8.0;
            b[1] = -9.0;
        }
        let mud = detect_sub_bass_mud(&bands);
        assert_eq!(mud.len(), 1);
        assert_eq!(mud[0].anomaly_type, AnomalyType::SubBassMud);

        let lufs = vec![-11.0f32; 18];
        let tens = vec![0.50f32; 18];
        let contrast = detect_low_chorus_contrast(&lufs, &tens);
        assert_eq!(contrast.len(), 1);
        assert_eq!(contrast[0].anomaly_type, AnomalyType::LowChorusContrast);
    }
}

/// Drop 冲击力不足检测：进入标注含 `drop` 的段落时，对比前 2 小节 Build-up 与 Drop 首 4 小节，
/// 若响度抬升 < 2.0 LU 且超低频（Band 0: 20–90 Hz）抬升 < 2.5 dB，则提示冲击力偏弱。
fn detect_weak_drop_impact(
    sections: &[String],
    lufs_short: &[f32],
    bands_db: &[[f32; 8]],
) -> Vec<Anomaly> {
    let n = sections.len().min(lufs_short.len()).min(bands_db.len());
    if n < 6 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let is_drop_label = |label: &str| -> bool {
        let lower = label.to_ascii_lowercase();
        lower.contains("drop") || label.contains("落拍") || label.contains("爆发")
    };
    let mut i = 2usize;
    while i < n {
        let is_drop = is_drop_label(&sections[i]);
        let prev_is_drop = is_drop_label(&sections[i - 1]);
        if is_drop && !prev_is_drop {
            let pre_start = i.saturating_sub(2);
            let drop_end = (i + 4).min(n);
            let pre_lufs = mean_valid_lufs(&lufs_short[pre_start..i]);
            let drop_lufs = mean_valid_lufs(&lufs_short[i..drop_end]);
            let pre_sub = mean_band0(&bands_db[pre_start..i]);
            let drop_sub = mean_band0(&bands_db[i..drop_end]);
            if let (Some(pl), Some(dl)) = (pre_lufs, drop_lufs) {
                let lufs_lift = dl - pl;
                let sub_lift = match (pre_sub, drop_sub) {
                    (Some(ps), Some(ds)) => ds - ps,
                    _ => 0.0,
                };
                if lufs_lift < 2.0 && sub_lift < 2.5 {
                    out.push(Anomaly {
                        bars: [(i + 1) as u32, drop_end as u32],
                        anomaly_type: AnomalyType::WeakDropImpact,
                        description: format!(
                            "Drop transition at bar {} lifts only {lufs_lift:+.1} LU and {sub_lift:+.1} dB sub-bass",
                            i + 1
                        ),
                    });
                }
            }
            i = drop_end;
        } else {
            i += 1;
        }
    }
    out
}

fn mean_valid_lufs(slice: &[f32]) -> Option<f32> {
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for &v in slice {
        if v.is_finite() && v > NO_LOUDNESS_READING_LUFS + 1.0 {
            sum += v;
            cnt += 1;
        }
    }
    if cnt > 0 {
        Some(sum / cnt as f32)
    } else {
        None
    }
}

fn mean_band0(slice: &[[f32; 8]]) -> Option<f32> {
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for b in slice {
        let v = b[0];
        if v.is_finite() && v > BAND_DB_NO_READING + 1.0 {
            sum += v;
            cnt += 1;
        }
    }
    if cnt > 0 {
        Some(sum / cnt as f32)
    } else {
        None
    }
}

#[cfg(test)]
mod drop_impact_tests {
    use super::*;

    #[test]
    fn detects_weak_drop_and_ignores_strong_drop() {
        let mut sections = vec!["Build".to_owned(); 4];
        sections.extend(vec!["Drop 1".to_owned(); 4]);
        let lufs_weak = vec![-12.0, -11.5, -11.0, -10.5, -10.0, -9.8, -9.7, -9.9];
        let bands_weak = vec![[-10.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]; 8];
        let hits = detect_weak_drop_impact(&sections, &lufs_weak, &bands_weak);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].anomaly_type, AnomalyType::WeakDropImpact);

        let lufs_strong = vec![-15.0, -14.0, -13.0, -12.5, -8.5, -8.0, -8.2, -8.1];
        assert!(detect_weak_drop_impact(&sections, &lufs_strong, &bands_weak).is_empty());
    }
}
