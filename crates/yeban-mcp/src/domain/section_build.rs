//! `yeban_propose_section` 的**章节配器骨架 + 声部连接**生成器 [MCP-TOOL-005]。

use std::collections::BTreeMap;

use serde_json::{Value, json};

use yeban_model::builtin_instrument::{builtin_instrument_device, is_instrument_source_param};
use yeban_model::drums::{consumes_drum_param, default_drum_device, incomplete_drum_note_map};
use yeban_model::music::{MIDI_PITCH_MAX, MIDI_VELOCITY_MAX};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, DeviceKind, EntityId, LoopConfig, MidiNote,
    ModelError, Op, PPQ, RoutingEdge, RoutingGraph, RoutingKind, SectionV3, TimeSignature,
    TrackKind, TrackV3, YebanProjectV1,
};

use yeban_theory::SWING_PERMILLE_MAX;
use yeban_theory::SWING_PERMILLE_STRAIGHT;
use yeban_theory::TheoryError;
use yeban_theory::cells_per_bar;
use yeban_theory::chord::Chord;
use yeban_theory::drum::{
    Backbeat, DrumPattern, DrumStyle, default_backbeat, swung_styled_drum_pattern,
};
use yeban_theory::felt_beats_per_bar;
use yeban_theory::genre::{GenreLibrary, GenreRule};
use yeban_theory::melody::{
    MELODY_LOWER_BOUND, MELODY_MAX_LEAP, MELODY_UPPER_BOUND, MelodyConstraints, melody_over_chords,
};
use yeban_theory::pitch::{Pitch, PitchClass};
use yeban_theory::progression::{
    ChordSpan, Meter as TheoryMeter, Progression, expand_chord_symbols,
};
use yeban_theory::rhythm::BeatGrouping;
use yeban_theory::scale::{Scale as TheoryScale, ScaleKind};
use yeban_theory::voice_leading::{self, VoiceRange, VoicingConstraints};

use super::ids::deterministic_id;

/// 小节数上限（超过即 `OUT_OF_RANGE`）。
pub const MAX_BARS: u64 = 64;

/// 每种风格预设的声部数上限（用于生成确定性音轨名）。
pub const MAX_PARTS: usize = 8;

/// `voiceSubdivision` 的上界（`ADR-0033` D1）。
pub const MAX_VOICE_SUBDIVISION: u64 = 16;

/// 推导声部数时使用的**参考主音**（C）。
const REFERENCE_TONIC: PitchClass = PitchClass::C;

/// 三声部名（低 → 高）：`Bass / Alto / Soprano`。
const PARTS_THREE: [&str; 3] = ["Bass", "Alto", "Soprano"];

/// 四声部名（低 → 高）：`Bass / Tenor / Alto / Soprano`。
const PARTS_FOUR: [&str; 4] = ["Bass", "Tenor", "Alto", "Soprano"];

/// 理论生成路径在流派没有登记任何典型走向时的兜底走向（`ADR-0016` D1）。
const FALLBACK_PROGRESSION: &str = "I-V-vi-IV";

/// 理论生成路径的固定力度（`ADR-0016` 未决第 3 条：theory 没有力度概念）。
const THEORY_VELOCITY: u8 = 96;

/// 重音／和弦音的力度**缺省值**（`ADR-0017` D1：鼓组重音与旋律和弦音 112，其余 96；
const ACCENT_VELOCITY: u8 = 112;

/// 鼓组声部名（`ADR-0017` D1：`"{section_name} · Drums"`）。
const DRUMS_PART: &str = "Drums";

/// 旋律声部名（`ADR-0017` D1：`"{section_name} · Melody"`）。
const MELODY_PART: &str = "Melody";

/// ⭐ G6（审计 2026-10-27）：**生成时的默认增益分级**。
const VOLUME_MELODY_DB: f32 = -22.0;

/// 见 [`VOLUME_MELODY_DB`]（鼓重音 112 且实测单轨 +9.02 dBFS ⇒ 压得比旋律多 3 dB）。
const VOLUME_DRUMS_DB: f32 = -25.0;

/// 见 [`VOLUME_MELODY_DB`]（低音持续音能量大，与鼓同档）。
const VOLUME_BASS_DB: f32 = -25.0;

/// 见 [`VOLUME_MELODY_DB`]（内声部 Alto/Tenor/Soprano 是铺底，最低档）。
const VOLUME_INNER_DB: f32 = -28.0;

/// 按**声部名**取默认电平（两条材料路径共用同一份口径；`'project'` 路径的
#[must_use]
fn part_volume_db(part: &str) -> f32 {
    match part {
        MELODY_PART => VOLUME_MELODY_DB,
        DRUMS_PART => VOLUME_DRUMS_DB,
        "Bass" => VOLUME_BASS_DB,
        _ => VOLUME_INNER_DB,
    }
}

/// 理论生成鼓组／旋律时每小节的 onset 数（`ADR-0017` D1：16 = 十六分网格）。
const THEORY_ONSETS_PER_BAR: u32 = 16;

/// ⭐ `ADR-0036` D1：缺省的每小节音头数 = **该拍号一小节的 16 分格位数**。
fn grid_onsets_per_bar(rule: &GenreRule, requested: Option<u32>) -> u32 {
    requested.unwrap_or_else(|| {
        cells_per_bar(rule.meter_value())
            .and_then(|cells| u32::try_from(cells).ok())
            .unwrap_or(THEORY_ONSETS_PER_BAR)
    })
}

/// 鼓击点的固定时值：120 tick（960 PPQ ⇒ 1/32 音符，`ADR-0017` D1）。
const DRUM_NOTE_DURATION_TICKS: u64 = 120;

/// 音名表（含等音写法）。
pub const NOTE_NAMES: [&str; 17] = [
    "C", "C#", "DB", "D", "D#", "EB", "E", "F", "F#", "GB", "G", "G#", "AB", "A", "A#", "BB", "B",
];

/// 与 [`NOTE_NAMES`] **逐位对应**的音级（0 = C）。
pub const NOTE_PITCH_CLASSES: [u8; 17] = [0, 1, 1, 2, 3, 3, 4, 5, 6, 6, 7, 8, 8, 9, 10, 10, 11];

/// `yeban-theory` 的**全部** `ScaleKind` 变体 —— 公开调式表的唯一来源。
const MODE_KINDS: [ScaleKind; 16] = [
    ScaleKind::Major,
    ScaleKind::NaturalMinor,
    ScaleKind::HarmonicMinor,
    ScaleKind::MelodicMinor,
    ScaleKind::Dorian,
    ScaleKind::Phrygian,
    ScaleKind::Lydian,
    ScaleKind::Mixolydian,
    ScaleKind::Locrian,
    ScaleKind::PentatonicMajor,
    ScaleKind::PentatonicMinor,
    ScaleKind::Blues,
    ScaleKind::WholeTone,
    ScaleKind::Chromatic,
    ScaleKind::Ionian,
    ScaleKind::Aeolian,
];

/// theory 把哪个变体当作**规范名**。
const fn canonical_kind(kind: ScaleKind) -> ScaleKind {
    match kind {
        ScaleKind::Ionian => ScaleKind::Major,
        ScaleKind::Aeolian => ScaleKind::NaturalMinor,
        ScaleKind::Major
        | ScaleKind::NaturalMinor
        | ScaleKind::HarmonicMinor
        | ScaleKind::MelodicMinor
        | ScaleKind::Dorian
        | ScaleKind::Phrygian
        | ScaleKind::Lydian
        | ScaleKind::Mixolydian
        | ScaleKind::Locrian
        | ScaleKind::PentatonicMajor
        | ScaleKind::PentatonicMinor
        | ScaleKind::Blues
        | ScaleKind::WholeTone
        | ScaleKind::Chromatic => kind,
    }
}

/// 公开调式名（规范名在前，别名在后；全部来自 `ScaleKind::name()`）。
#[must_use]
pub fn mode_names() -> Vec<&'static str> {
    let mut canonical: Vec<&'static str> = Vec::with_capacity(MODE_KINDS.len());
    let mut aliases: Vec<&'static str> = Vec::new();
    for kind in MODE_KINDS {
        if canonical_kind(kind) == kind {
            canonical.push(kind.name());
        } else {
            aliases.push(kind.name());
        }
    }
    canonical.extend(aliases);
    canonical
}

/// 声部音轨的界面色标（确定性；只影响界面表现，不承载音频语义）。
const COLORS: [&str; 6] = [
    "#FF8800", "#33AAFF", "#66DD88", "#DD66CC", "#FFD166", "#8C8CFF",
];

/// 本模块能产出的**领域失败类别**（→ [`super::section`] 映射成契约错误码）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildCode {
    /// 未知风格预设 → `STYLE_NOT_FOUND`。
    StyleNotFound,
    /// 工程现有路由图成环 → `CYCLE_DETECTED`。
    CycleDetected,
    /// `bars` 越界 → `OUT_OF_RANGE`。
    OutOfRange,
    /// `scale` 写法非法 → `INVALID_PARAMETER_RANGE`。
    InvalidParameterRange,
    /// 风格规则自相矛盾：theory 从该流派的规则里推不出可命名的声部数
    Conflict,
    /// `clip_pool` 里没有可用材料 → `CLIP_NOT_FOUND`。
    ClipNotFound,
    /// 工程没有主总线音轨（声部连接没有目标）→ `TRACK_NOT_FOUND`。
    TrackNotFound,
}

impl BuildCode {
    /// 全部类别（`super::section` 的"每个类别都落在契约 enum 里"判据遍历它）。
    pub const ALL: [Self; 7] = [
        Self::StyleNotFound,
        Self::CycleDetected,
        Self::OutOfRange,
        Self::InvalidParameterRange,
        Self::Conflict,
        Self::ClipNotFound,
        Self::TrackNotFound,
    ];
}

/// 领域失败（**只**描述领域侧事实，不含契约错误码）。
#[derive(Debug)]
pub enum BuildFault {
    /// 本模块自己判定的领域失败。
    Domain {
        /// 失败类别。
        code: BuildCode,
        /// 人话信息。
        message: String,
        /// 结构化补充（直接进 `ToolResponse.error.data`）。
        data: Value,
    },
    /// 施加到克隆体上时**模型层**给出的失败（交给 `error::from_model` 映射）。
    Model {
        /// 上下文（出错在哪一步）。
        context: &'static str,
        /// 模型层错误。
        error: ModelError,
    },
}

impl BuildFault {
    /// 领域失败类别（模型层失败返回 `None`）。
    #[must_use]
    pub const fn domain_code(&self) -> Option<BuildCode> {
        match self {
            Self::Domain { code, .. } => Some(*code),
            Self::Model { .. } => None,
        }
    }

    /// 构造一条领域失败。
    fn domain(code: BuildCode, message: impl Into<String>, data: Value) -> Self {
        Self::Domain {
            code,
            message: message.into(),
            data,
        }
    }

    /// 构造一条带结构化负载的领域失败（`ADR-0017` D2 的互斥检查需要 `hint`）。
    fn domain_with_data(code: BuildCode, message: impl Into<String>, data: Value) -> Self {
        Self::domain(code, message, data)
    }
}

/// 一个已校验的章节骨架规划（**只读计算的产物**）。
#[derive(Clone, Debug, PartialEq)]
pub struct SectionPlan {
    /// 段落身份（确定性）。
    pub section_id: EntityId,
    /// 段落起始 tick。
    pub start_tick: u64,
    /// 段落结束 tick。
    pub end_tick: u64,
    /// 每小节 tick 数。
    pub ticks_per_bar: u64,
    /// 生成的声部音轨身份（顺序 = 风格预设的声部顺序）。
    pub part_track_ids: Vec<EntityId>,
    /// 生成的**片段池条目**身份（[`Op::AddClip`] 的产物，与声部一一对应）。
    pub part_clip_ids: Vec<EntityId>,
    /// 生成的**摆放**身份（[`Op::AddClipPlacement`] 的产物，与声部一一对应）。
    pub placement_ids: Vec<EntityId>,
    /// 生成的**路由边**身份（声部 → 主总线，与声部一一对应）。
    pub routing_edge_ids: Vec<EntityId>,
    /// 本批需要新增的路由节点（声部 + 必要时的主总线）。
    pub added_routing_nodes: Vec<EntityId>,
    /// 将要施加的领域操作（顺序即施加顺序）。
    pub ops: Vec<Op>,
    /// 每条声部音轨的**音源说明**（与 [`SectionPlan::ops`] 同一次算出，顺序 = 声部顺序）。
    pub sound_sources: Vec<Value>,
    /// **由 [`SectionPlan::ops`] 推导**的未接线项（不是硬编码的声明）。
    pub unwired: Vec<&'static str>,
    /// theory 路径的**解析回显**（与 [`PlanOptions::progression`] 同一次解析的结果）。
    pub resolved_params: Vec<Value>,
    /// 规划期披露（进响应 `warnings[]`）：如走向和弦音离开请求音阶。
    pub warnings: Vec<Value>,
    /// 已通过模拟与校验的工程副本（供 `propose_draft_impl` 复用，免去二次整库深拷贝与重放）。
    pub(crate) simulated: Option<YebanProjectV1>,
}

/// 一个已校验的调性（`"<音名> <调式>"`，大小写不敏感）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scale {
    /// 主音（theory 的 `PitchClass`）。
    pub tonic: PitchClass,
    /// 调式（theory 的 `ScaleKind`）。
    pub kind: ScaleKind,
    /// 归一化后的音名（大写）。
    pub note: String,
}

impl Scale {
    /// theory 的音阶视图：**音级集合**（`pitch_classes` / `contains` / `degree_of`）
    #[must_use]
    pub fn theory_scale(&self) -> TheoryScale {
        TheoryScale::new(self.tonic, self.kind)
    }

    /// 归一化写法（`"C natural_minor"`；调式名来自 `ScaleKind::name()`）——
    #[must_use]
    pub fn canonical(&self) -> String {
        format!("{} {}", self.note, self.kind.name())
    }
}

/// 全部可用风格预设 = `yeban-theory` 的流派 ID 清单。
#[must_use]
pub fn available_presets() -> Vec<&'static str> {
    GenreLibrary::ids()
}

/// 流派规则 → **声部数**：该流派全部典型走向里"和弦构成音数"的最大值。
fn genre_voice_count(rule: &GenreRule) -> Result<usize, BuildFault> {
    let scale = rule
        .primary_scale(REFERENCE_TONIC)
        .map_err(|error| theory_conflict(rule.id, "primary_scale", error))?;
    let mut max_tones = 0usize;
    for text in rule.typical_progressions {
        let progression = Progression::parse(text)
            .map_err(|error| theory_conflict(rule.id, "Progression::parse", error))?;
        for chord in progression.chords(&scale) {
            max_tones = max_tones.max(chord.pitch_classes().len());
        }
    }
    if max_tones == 0 {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            format!(
                "流派 `{}` 在 theory 里没有任何可用的和弦材料, 推不出声部数",
                rule.id
            ),
            json!({
                "stylePreset": rule.id,
                "typicalProgressions": rule.typical_progressions,
                "why": "声部数由 theory 的和弦构成音数决定; 拿不到和弦就不猜",
            }),
        ));
    }
    Ok(max_tones)
}

/// 声部名（低 → 高），按 theory 推出的声部数选表。
fn part_names(style_preset: &str, count: usize) -> Result<&'static [&'static str], BuildFault> {
    match count {
        3 => Ok(&PARTS_THREE),
        4 => Ok(&PARTS_FOUR),
        other => Err(BuildFault::domain(
            BuildCode::Conflict,
            format!(
                "风格预设 `{style_preset}` 在 theory 里的和弦构成音数是 {other}, \
                 本层没有 {other} 声部的命名规则"
            ),
            json!({
                "stylePreset": style_preset,
                "chordTones": other,
                "namedVoiceCounts": [PARTS_THREE.len(), PARTS_FOUR.len()],
                "maxParts": MAX_PARTS,
                "why": "theory 没有乐器/声部命名规则; 本层按'和弦有几个构成音就分几个声部'\
                        的配器政策命名, 不猜名字",
            }),
        )),
    }
}

/// 常见伞形词 → 可用流派候选（只作**恢复建议**，不改变合法性判定）。
const UMBRELLA_STYLE_SUGGESTIONS: &[(&str, &[&str])] = &[
    (
        "edm",
        &["house", "deep_house", "minimal_techno", "drum_and_bass"],
    ),
    (
        "electronic",
        &["house", "deep_house", "minimal_techno", "drum_and_bass"],
    ),
];

/// 给未知风格预设生成**可执行**的候选：伞形词按别名表取候选，其余为空。
pub(crate) fn suggested_presets(style_preset: &str) -> Vec<&'static str> {
    let needle = style_preset.trim().to_ascii_lowercase();
    let ids = GenreLibrary::ids();
    UMBRELLA_STYLE_SUGGESTIONS
        .iter()
        .find(|(alias, _)| *alias == needle)
        .map(|(_, candidates)| {
            candidates
                .iter()
                .copied()
                .filter(|candidate| ids.contains(candidate))
                .collect()
        })
        .unwrap_or_default()
}

/// 查风格预设的 theory 规则：**存在性由 theory 判定**。
fn genre_rule(style_preset: &str) -> Result<&'static GenreRule, BuildFault> {
    GenreLibrary::get(style_preset).map_err(|_| {
        let suggested = suggested_presets(style_preset);
        BuildFault::domain(
            BuildCode::StyleNotFound,
            format!("未知风格预设 `{style_preset}`"),
            json!({
                "availablePresets": available_presets(),
                "stylePresetSource": "yeban-theory::genre::GenreLibrary::ids",
                "presetCount": GenreLibrary::len(),
                "suggested": suggested,
                "suggestedSource": "umbrella alias filtered by GenreLibrary::ids",
            }),
        )
    })
}

/// 查风格预设：**存在性由 theory 判定**，声部数由 theory 的和弦材料推出。
pub fn preset_parts(style_preset: &str) -> Result<&'static [&'static str], BuildFault> {
    let rule = genre_rule(style_preset)?;
    let count = genre_voice_count(rule)?;
    part_names(style_preset, count)
}

/// theory 的规则在**本层派生**阶段失败（音阶/走向/和弦解析不了）→ `CONFLICT`。
fn theory_conflict(style_preset: &str, step: &str, error: TheoryError) -> BuildFault {
    BuildFault::domain(
        BuildCode::Conflict,
        format!("流派 `{style_preset}` 的规则在 theory 的 {step} 阶段失败: {error}"),
        json!({
            "stylePreset": style_preset,
            "theoryStep": step,
            "theoryError": error.to_string(),
        }),
    )
}

/// 理论**生成**阶段的失败（走向 / 音阶 / 声部连接）→ `INVALID_PARAMETER_RANGE`。
fn theory_invalid(style_preset: &str, step: &str, error: TheoryError) -> BuildFault {
    BuildFault::domain(
        BuildCode::InvalidParameterRange,
        format!("理论生成在 theory 的 {step} 阶段失败: {error}"),
        json!({
            "stylePreset": style_preset,
            "theoryStep": step,
            "theoryError": error.to_string(),
        }),
    )
}

/// ⭐ `ADR-0036` D3：**网格**类失败的上界只有一个来源 —— theory 的
fn theory_grid_invalid(
    style_preset: &str,
    step: &str,
    error: TheoryError,
    rule: &GenreRule,
    onsets_per_bar: u32,
) -> BuildFault {
    if let TheoryError::ProgressionTooDense { slots, .. } = &error {
        let meter = format!("{}/{}", rule.meter.0, rule.meter.1);
        return BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!(
                "`onsetsPerBar` 必须在 1..={slots}, 实际 {onsets_per_bar}（流派 `{style_preset}`（{meter}）一小节的格位数）"
            ),
            json!({
                "field": "onsetsPerBar",
                "range": [1, slots],
                "stylePreset": style_preset,
                "onsetsPerBar": onsets_per_bar,
                "maxOnsetsPerBar": slots,
                "meter": meter,
                "hint": "上界 = 该拍号一小节的 16 分格位数；不给 `onsetsPerBar` 时默认就是它",
            }),
        );
    }
    theory_invalid(style_preset, step, error)
}

/// 校验调式写法（`"<音名> <调式>"`，大小写不敏感）。
pub fn parse_scale(scale: &str) -> Result<Scale, BuildFault> {
    /// [G18] 和弦式后缀表（最长优先；键为小写字面量，映射到 theory 认识的规范名）。
    const MODE_SUFFIX_ALIASES: [(&str, &str); 5] = [
        ("minor", "minor"),
        ("major", "major"),
        ("min", "minor"),
        ("maj", "major"),
        ("m", "minor"),
    ];
    fn known_note(token: &str) -> bool {
        let upper = token.to_ascii_uppercase();
        NOTE_NAMES.iter().any(|name| *name == upper)
    }
    /// 无空格写法的**确定性**归一（返回 `None` ⇒ 没有可用重写，⛔ 不发明）。
    fn normalize_scale_shape(trimmed: &str) -> Option<String> {
        if let Some(idx) = trimmed.find(['_', '-']) {
            let (head, tail) = (&trimmed[..idx], &trimmed[idx + 1..]);
            if !tail.is_empty() && known_note(head) {
                return Some(format!("{} {}", head.to_ascii_uppercase(), tail));
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        for (suffix, canonical) in MODE_SUFFIX_ALIASES {
            match lower.strip_suffix(suffix) {
                Some(head)
                    if !head.is_empty()
                        && known_note(head)
                        && ScaleKind::parse(canonical).is_ok() =>
                {
                    return Some(format!("{} {}", head.to_ascii_uppercase(), canonical));
                }
                _ => {}
            }
        }
        None
    }
    /// 调式段解析：theory 先裁决；theory 不收时**才**查逐字别名表再问一次 theory。
    fn parse_mode(mode: &str) -> Option<ScaleKind> {
        if let Ok(kind) = ScaleKind::parse(mode) {
            return Some(kind);
        }
        let lower = mode.trim().to_ascii_lowercase();
        MODE_SUFFIX_ALIASES
            .iter()
            .find(|(alias, _)| *alias == lower)
            .and_then(|(_, canonical)| ScaleKind::parse(canonical).ok())
    }

    let trimmed = scale.trim();
    let effective: std::borrow::Cow<'_, str> = if trimmed.contains(' ') {
        std::borrow::Cow::Borrowed(trimmed)
    } else {
        match normalize_scale_shape(trimmed) {
            Some(normalized) => std::borrow::Cow::Owned(normalized),
            None => {
                if ScaleKind::parse(trimmed).is_ok() {
                    return Err(BuildFault::domain(
                        BuildCode::InvalidParameterRange,
                        format!(
                            "`scale` 整串 `{trimmed}` 是合法**调式**名, 缺主音；须写形如 \"C minor\""
                        ),
                        json!({
                            "reason": "missingTonic",
                            "mode": trimmed,
                            "example": format!("C {trimmed}"),
                            "noteNames": NOTE_NAMES,
                        }),
                    ));
                }
                if known_note(trimmed) {
                    return Err(BuildFault::domain(
                        BuildCode::InvalidParameterRange,
                        format!(
                            "`scale` 整串 `{trimmed}` 是合法**音名**, 缺调式；须写形如 \"C minor\""
                        ),
                        json!({
                            "reason": "missingMode",
                            "note": trimmed.to_ascii_uppercase(),
                            "example": format!("{} minor", trimmed.to_ascii_uppercase()),
                            "modes": mode_names(),
                        }),
                    ));
                }
                return Err(BuildFault::domain(
                    BuildCode::InvalidParameterRange,
                    format!("`scale` 必须形如 \"C minor\", 实际 `{scale}`"),
                    json!({
                        "reason": "missingSpaceOrMode",
                        "noteNames": NOTE_NAMES,
                        "modes": mode_names(),
                    }),
                ));
            }
        }
    };
    let (note, mode) = effective.split_once(' ').ok_or_else(|| {
        BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!("`scale` 必须形如 \"C minor\", 实际 `{scale}`"),
            json!({ "noteNames": NOTE_NAMES, "modes": mode_names() }),
        )
    })?;
    let note = note.trim().to_ascii_uppercase();
    let mode = mode.trim();
    let position = NOTE_NAMES
        .iter()
        .position(|name| *name == note)
        .ok_or_else(|| {
            BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("未知音名 `{note}`"),
                json!({ "noteNames": NOTE_NAMES }),
            )
        })?;
    let tonic = PitchClass::new(NOTE_PITCH_CLASSES[position]).map_err(|error| {
        BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!("音名 `{note}` 映射不到合法音级: {error}"),
            json!({ "noteNames": NOTE_NAMES, "theoryError": error.to_string() }),
        )
    })?;
    let kind = match parse_mode(mode) {
        Some(kind) => kind,
        None => {
            let theory_error = ScaleKind::parse(mode).err().map_or_else(
                || String::from("别名表也没有这条写法"),
                |error| error.to_string(),
            );
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("未知调式 `{mode}`"),
                json!({
                    "modes": mode_names(),
                    "modeSource": "yeban-theory::scale::ScaleKind::parse",
                    "theoryError": theory_error,
                }),
            ));
        }
    };
    Ok(Scale { tonic, kind, note })
}

/// 把一个音高**收进**目标音阶：已经在音阶里就原样返回，否则移到最近的音阶音。
fn snap_into_scale(pitch: u8, scale: &TheoryScale) -> u8 {
    let pc = pitch % 12;
    match PitchClass::new(pc) {
        Ok(current) if scale.contains(current) => pitch,
        Ok(_) => {
            for distance in 1..=6i16 {
                for offset in [-distance, distance] {
                    let wrapped = (i16::from(pc) + offset).rem_euclid(12);
                    let candidate =
                        ok_or_continue!(PitchClass::new(u8::try_from(wrapped).unwrap_or(pc)));
                    if scale.contains(candidate) {
                        return shift_bytes(pitch, offset);
                    }
                }
            }
            pitch
        }
        Err(_) => pitch,
    }
}

/// 把音高整体移动 `offset` 个半音；越界时做**八度折叠**（音级不丢、音域合法）。
fn shift_bytes(pitch: u8, offset: i16) -> u8 {
    let mut value = i16::from(pitch) + offset;
    while value < 0 {
        value += 12;
    }
    while value > 127 {
        value -= 12;
    }
    u8::try_from(value).unwrap_or(pitch)
}

/// 给定拍号下一小节的 tick 数（`960 PPQ`），复用模型层权威小节长度。
fn ticks_for_signature(signature: TimeSignature) -> u64 {
    yeban_model::bar_grid::bar_length_ticks(signature)
        .unwrap_or(PPQ)
        .max(1)
}

/// 每小节 tick 数（由工程全局拍号算出，`960 PPQ`）。
#[must_use]
pub fn ticks_per_bar(project: &YebanProjectV1) -> u64 {
    ticks_for_signature(project.time_signature)
}

/// DFS 着色判环；返回环上的节点序列（含闭合节点），无环返回 `None`。
#[must_use]
pub fn detect_cycle(graph: &RoutingGraph) -> Option<Vec<EntityId>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Color {
        White,
        Gray,
        Black,
    }
    let mut colors: BTreeMap<EntityId, Color> = graph
        .nodes
        .iter()
        .map(|node| (*node, Color::White))
        .collect();
    let mut stack: Vec<EntityId> = Vec::new();

    for root in &graph.nodes {
        if colors.get(root).copied() != Some(Color::White) {
            continue;
        }
        let mut path: Vec<(EntityId, usize)> = vec![(*root, 0)];
        colors.insert(*root, Color::Gray);
        stack.push(*root);
        while let Some(&(node, cursor)) = path.last() {
            let outgoing: Vec<EntityId> = graph
                .edges
                .values()
                .filter(|edge| edge.source_node == node && edge.kind != RoutingKind::Sidechain)
                .map(|edge| edge.destination_node)
                .collect();
            if cursor >= outgoing.len() {
                colors.insert(node, Color::Black);
                stack.pop();
                path.pop();
                continue;
            }
            let next = outgoing[cursor];
            if let Some(last) = path.last_mut() {
                last.1 += 1;
            }
            match colors.get(&next).copied().unwrap_or(Color::White) {
                Color::Gray => {
                    let start = stack.iter().position(|entry| *entry == next).expect(
                        "⭐ 不变式被破坏（⛔ 不是「输入有没有环」的问题）: 回边目标 next 是 Gray, \
                             按「灰集 == 栈集」它**必然**在 stack 上, 但 position 没找到 —— \
                             请检查 detect_cycle 里的颜色/栈配对（变灰↔入栈、变黑↔出栈）, \
                             ⛔ 不要用 unwrap_or 兜底（那会从栈底截出一个仍然「闭合」的错环）",
                    );
                    let mut cycle: Vec<EntityId> = stack
                        .get(start..)
                        .map_or_else(Vec::new, <[EntityId]>::to_vec);
                    cycle.push(next);
                    return Some(cycle);
                }
                Color::Black => {}
                Color::White => {
                    colors.insert(next, Color::Gray);
                    stack.push(next);
                    path.push((next, 0));
                }
            }
        }
    }
    None
}

/// `yeban_propose_section` 里**未接线**的部分 —— 由**真实 op 名字**推导。
#[must_use]
pub fn unwired_for_section_op_kinds(kinds: &[&str]) -> Vec<&'static str> {
    let mut unwired: Vec<&'static str> = Vec::new();
    if !kinds.contains(&"AddClip") {
        unwired.push("clipPoolEntries");
    }
    if !(kinds.contains(&"AddRoutingNode") && kinds.contains(&"ConnectRouting")) {
        unwired.push("routingEdges");
    }
    unwired
}

/// 一条**可用作配器材料**的片段池条目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Material {
    /// 片段池条目身份。
    id: EntityId,
    /// 该材料最低音的音级（移调锚点）。
    root_pc: u8,
}

/// 工程里全部可用材料（按 `clip_pool` 的 `BTreeMap` 键序 = 确定序）。
///
/// 修复 `ISS-MXWJ4NGH-678DFE`：优先挑选至少有一个可闻未静音摆放或未摆放的片段，
/// 仅当工程里不存在任何可闻/未摆放 MIDI 片段时才退回全静音片段。
fn usable_materials(project: &YebanProjectV1) -> Vec<Material> {
    let mut preferred = Vec::new();
    for entry in project.clip_pool.values() {
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        if notes.is_empty() {
            continue;
        }
        let root = notes
            .values()
            .map(|note| note.pitch)
            .min()
            .expect("非空音符集必有最小音高");
        let mat = Material {
            id: entry.id,
            root_pc: root % 12,
        };
        let mut saw_placement = false;
        let mut saw_audible = false;
        for track in project.tracks.values() {
            let track_audible = project.track_is_audible(track.id);
            for placement in track.clips.values() {
                if placement.clip_id == entry.id {
                    saw_placement = true;
                    if project.placement_is_audible(placement) && track_audible {
                        saw_audible = true;
                    }
                }
            }
        }
        if !saw_placement || saw_audible {
            preferred.push(mat);
        }
    }
    // 仅摆在静音摆放 / mute 轨上的片段不能当配器材料（否则生成出的声部也听不见
    // 且提案语义误导）；没有可闻/未摆放材料时返回空，由调用方响亮报无材料。
    preferred
}

/// 声部连接的目标端点：主总线音轨。
fn master_bus(project: &YebanProjectV1) -> Result<EntityId, BuildFault> {
    let bus = project.master_bus_track_id;
    if bus.is_nil() || !project.tracks.contains_key(&bus) {
        return Err(BuildFault::domain(
            BuildCode::TrackNotFound,
            "工程没有主总线音轨, 声部连接没有目标端点",
            json!({
                "missing": "masterBusTrack",
                "masterBusTrackId": bus.to_canonical_string(),
                "trackCount": project.tracks.len(),
                "requiredBy": "Op::ConnectRouting 的前置条件 (两端都必须在 routing_graph.nodes 里)",
            }),
        ));
    }
    Ok(bus)
}

/// 按等音类把一条材料的音符移调 `delta` 个半音（再按需收进目标音阶），
fn transposed_notes(
    project: &YebanProjectV1,
    source: EntityId,
    clip_id: EntityId,
    delta: u8,
    scale: Option<&TheoryScale>,
) -> BTreeMap<EntityId, MidiNote> {
    let mut out = BTreeMap::new();
    let notes = some_or_return!(
        project
            .clip_pool
            .get(&source)
            .and_then(|entry| entry.content.notes()),
        out
    );
    for (key, note) in notes {
        let moved = shift_bytes(note.pitch, i16::from(delta));
        let pitch = scale.map_or(moved, |scale| snap_into_scale(moved, scale));
        let id = deterministic_id(&format!("note:{clip_id}:{key}"));
        let mut copy = note.clone();
        copy.id = id;
        copy.pitch = pitch;
        out.insert(id, copy);
    }
    out
}

/// `materialSource` 的已接受取值（`ADR-0016` D1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaterialSource {
    /// 从 `clip_pool` 装配（缺省）。
    Project,
    /// 由 `yeban-theory` 的走向展开 + 声部连接生成。
    Theory,
}

impl MaterialSource {
    /// 解析 `materialSource`；未知取值 ⇒ `INVALID_PARAMETER_RANGE`。
    fn parse(raw: Option<&str>) -> Result<Self, BuildFault> {
        match raw {
            None | Some("project") => Ok(Self::Project),
            Some("theory") => Ok(Self::Theory),
            Some(other) => Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("`materialSource` 必须是 \"project\" 或 \"theory\", 实际 `{other}`"),
                json!({
                    "materialSource": other,
                    "accepted": ["project", "theory"],
                }),
            )),
        }
    }
}

/// `drumDensity` 的已接受取值（审计 `G8` / `ADR-0028`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrumDensity {
    /// 保留流派生成的每一个鼓点（缺省；既有语义）。
    Normal,
    /// 只保留**重音**鼓点（`hit.accent`）：底鼓组头 / 军鼓backbeat 留下，
    Sparse,
}

impl DrumDensity {
    /// 解析 `drumDensity`；未知取值 ⇒ `INVALID_PARAMETER_RANGE`。
    fn parse(raw: Option<&str>) -> Result<Self, BuildFault> {
        match raw {
            None | Some("normal") => Ok(Self::Normal),
            Some("sparse") => Ok(Self::Sparse),
            Some(other) => Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("`drumDensity` 必须是 \"normal\" 或 \"sparse\", 实际 `{other}`"),
                json!({
                    "drumDensity": other,
                    "accepted": ["normal", "sparse"],
                }),
            )),
        }
    }
}

/// `plan` 的扩展选项（`ADR-0016` / `ADR-0017`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanOptions<'a> {
    /// 材料来源：`None` / `Some("project")` = 工程材料池；`Some("theory")` = 乐理生成。
    pub material_source: Option<&'a str>,
    /// 自定义罗马数字走向；**只**被 `'theory'` 消费（`'project'` 路径显式给它 ⇒ 响亮拒）。
    pub progression: Option<&'a str>,
    /// 追加鼓组声部（`ADR-0017` D1）；只允许与 `material_source: Some("theory")` 同给。
    pub include_drums: Option<bool>,
    /// 追加旋律声部（`ADR-0017` D1）；两源都可给，`'project'` 源上须同时显式 `scale`
    pub include_melody: Option<bool>,
    /// 鼓点密度档位（`ADR-0028`）；只允许与 `include_drums: Some(true)` 同给。
    pub drum_density: Option<&'a str>,
    /// 和声声部的节奏切分（`ADR-0033`）：每个 `ChordSpan` 均匀切成 N 条同音高音符。
    pub voice_subdivision: Option<u64>,
    /// ⭐ `ADR-0035` D1：**按声部名**给值的切分覆盖表（`{"Bass": 8, "Soprano": 1}`）；
    pub voice_subdivisions: Option<&'a Value>,
    /// ⭐ `ADR-0036` D2：**每小节**音头数（鼓组与旋律两条生成路径共用的网格分辨率）。
    pub onsets_per_bar: Option<u64>,
    /// ⭐ `ADR-0037` D1：既有**两级**力度阶梯的下档 —— 和声声部的全部音符，
    pub velocity_min: Option<u64>,
    /// ⭐ `ADR-0037` D1：阶梯的上档 —— 鼓与旋律里被登记为重音／和弦音的那档。
    pub velocity_max: Option<u64>,
    /// ⭐ `ADR-0038` D1：旋律音高窗口的**下端**（单位 = MIDI 音高值，`0..=127`）。
    pub melody_lower: Option<u64>,
    /// ⭐ `ADR-0038` D1：旋律音高窗口的**上端**。`None` = [`MELODY_UPPER_BOUND`]（84）。
    pub melody_upper: Option<u64>,
    /// ⭐ `ADR-0039` D1：旋律**相邻两音的跳进上界**（单位 = 半音距离，⛔ MIDI 音高值）。
    pub melody_max_leap: Option<u64>,
    /// ⭐ `ADR-0040` D1：**和声声部**相邻两和弦之间的跳进上界（单位 = 半音距离）。
    pub harmony_max_voice_jump: Option<u64>,
    /// ⭐ `ADR-0041` D1：鼓网格的**摇摆比例**（千分比，`500..=1000`，`500` = 平直）。
    pub swing_permille: Option<u64>,
    /// ⭐ `ADR-0043` D1：军鼓落在**第几拍**（单位 = 拍序号，第 0 基；`1` = 每一拍都打）。
    pub drum_backbeat: Option<u64>,
    /// ⭐ `ADR-0044` D1：鼓的**底鼓口径**（单位 = 档位名，⛔ 数字、⛔ 枚举下标）。
    pub drum_style: Option<&'a str>,
    /// ⭐ `ADR-0046` D1：**拍内分组**（单位 = 拍数序列，逐项 = 该组的拍数；⛔ tick、⛔ "每小节打几下"）。
    pub beat_grouping: Option<&'a [u64]>,
    /// ⭐ `ADR-0045` D1：旋律**取音**的种子（单位 = `u64`，界 `0..=u64::MAX`）。
    pub melody_seed: Option<u64>,
    /// ⭐ 审计 `N3`：和声**编排种子**（单位 = `u64`，界 `0..=u64::MAX`）。
    pub harmony_seed: Option<u64>,
    /// ⭐ 审计 `N2`：`'project'` 材料路径的**指名材料表**（片段池条目身份数组，
    pub material_clip_ids: Option<&'a [EntityId]>,
    /// ⭐ 审计 `N9`：**复用既有音轨**（音轨身份数组，第 `i` 项是第 `i` 个声部的
    pub part_tracks: Option<&'a [EntityId]>,
}

/// 一个声部的身份（两条材料路径共用）。
struct PartPlan {
    track_id: EntityId,
    clip_id: EntityId,
    placement_id: EntityId,
    edge_id: EntityId,
    name: String,
    /// 声部名（`Bass` / `Drums` / `Melody` …，进 `soundSources[].part`）。
    part: String,
    /// 是不是鼓声部（决定装默认鼓机还是默认乐器）。
    is_drum: bool,
    color: Option<String>,
    /// ⭐ G6：生成时的默认轨电平（见 [`part_volume_db`]）。
    volume_db: f32,
    /// ⭐ 审计 `N9`：`track_id` 指向**既有**音轨（`partTracks` 指名）⇒ 装配相位
    track_reused: bool,
}

/// 声部身份（低 → 高，顺序 = `parts`）。
fn part_plans(
    section_id: EntityId,
    section_name: &str,
    parts: &[&str],
    bus: EntityId,
    part_tracks: Option<&[EntityId]>,
) -> Vec<PartPlan> {
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let name = format!("{section_name} · {part}");
            PartPlan {
                track_id: part_tracks.map_or_else(
                    || deterministic_id(&format!("part:{section_id}:{index}:{part}")),
                    |ids| ids[index],
                ),
                track_reused: part_tracks.is_some(),
                clip_id: deterministic_id(&format!("clip:{section_id}:{index}:{part}")),
                placement_id: deterministic_id(&format!("placement:{section_id}:{index}:{part}")),
                edge_id: deterministic_id(&format!("edge:{section_id}:{index}:{part}:{bus}")),
                name,
                part: (*part).to_owned(),
                is_drum: *part == DRUMS_PART,
                color: COLORS.get(index % COLORS.len()).map(|c| (*c).to_owned()),
                volume_db: part_volume_db(part),
            }
        })
        .collect()
}

/// ⭐ 审计 `N9`：`partTracks` 指名的既有音轨**逐项校验**（三条失败分开报，
fn resolve_part_tracks(
    project: &YebanProjectV1,
    part_plans_parts: &[&str],
    ids: &[EntityId],
) -> Result<(), BuildFault> {
    if ids.len() != part_plans_parts.len() {
        return Err(BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!(
                "`partTracks` 必须对每个声部各给一条音轨 (需要 {} 条, 实际 {})",
                part_plans_parts.len(),
                ids.len()
            ),
            json!({
                "partTracks": ids.iter().map(EntityId::to_canonical_string).collect::<Vec<_>>(),
                "received": ids.len(),
                "requiredParts": part_plans_parts.len(),
                "parts": part_plans_parts,
            }),
        ));
    }
    for id in ids {
        let track = some_or_return!(
            project.tracks.get(id),
            Err(BuildFault::domain(
                BuildCode::TrackNotFound,
                format!(
                    "`partTracks` 指名的音轨 {} 不存在",
                    id.to_canonical_string()
                ),
                json!({
                    "trackId": id.to_canonical_string(),
                    "trackIds": project
                        .tracks
                        .keys()
                        .map(EntityId::to_canonical_string)
                        .collect::<Vec<_>>(),
                }),
            ))
        );
        if track.kind != TrackKind::Midi {
            return Err(BuildFault::domain(
                BuildCode::TrackNotFound,
                format!(
                    "`partTracks` 指名的音轨 {} ({}) 不是 MIDI 轨 (kind: {:?})",
                    id.to_canonical_string(),
                    track.name,
                    track.kind
                ),
                json!({
                    "trackId": id.to_canonical_string(),
                    "trackName": track.name,
                    "trackKind": format!("{:?}", track.kind),
                    "acceptedKind": "Midi",
                }),
            ));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for id in ids {
        if !seen.insert(*id) {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`partTracks` 不允许重复项 ({} 出现了两次 —— 两个声部共用一轨会产生相同的边身份)",
                    id.to_canonical_string()
                ),
                json!({
                    "trackId": id.to_canonical_string(),
                    "hint": "让每个声部各用一条音轨, 或去掉 partTracks 让装配派生新轨",
                }),
            ));
        }
    }
    Ok(())
}

/// 这条既有音轨**已有的音源**（`None` = 没有可发声的音源）。
fn existing_sound_source(track: &TrackV3) -> Option<(String, Option<EntityId>, Option<String>)> {
    if let Some(binding) = &track.sampler {
        return Some((format!("sampler: {}", binding.path), None, None));
    }
    for device in &track.devices {
        if device.bypassed || device.kind != DeviceKind::InternalInstrument {
            continue;
        }
        let has_drum_key = device
            .params
            .iter()
            .any(|param| consumes_drum_param(&param.name.to_ascii_lowercase()));
        if has_drum_key && incomplete_drum_note_map(device).is_none() {
            return Some((
                format!("drum machine: {}", device.name),
                Some(device.id),
                Some(device.name.clone()),
            ));
        }
        if device
            .params
            .iter()
            .any(|param| is_instrument_source_param(&param.name))
        {
            return Some((
                format!("instrument: {}", device.name),
                Some(device.id),
                Some(device.name.clone()),
            ));
        }
    }
    None
}

/// 一条声部音轨的**音源说明**（进响应 `data.soundSources[]`，与
fn sound_source_record(
    track_id: EntityId,
    kind: &'static str,
    device_id: Option<EntityId>,
    detail: &str,
) -> Value {
    json!({
        "trackId": track_id.to_canonical_string(),
        "kind": kind,
        "deviceId": device_id.map(|id| id.to_canonical_string()),
        "detail": detail,
    })
}

/// `'project'` 路径的材料内容：每个声部轮转取一条真实材料（等于既有行为）。
fn project_contents(
    project: &YebanProjectV1,
    scale: Option<&Scale>,
    theory_scale: Option<&TheoryScale>,
    part_plans: &[PartPlan],
    named: Option<&[EntityId]>,
) -> Result<Vec<BTreeMap<EntityId, MidiNote>>, BuildFault> {
    let materials = match named {
        Some(ids) => {
            if ids.len() != part_plans.len() {
                return Err(BuildFault::domain(
                    BuildCode::InvalidParameterRange,
                    format!(
                        "`materialClipIds` 必须对每个声部各给一条 (需要 {} 条, 实际 {})",
                        part_plans.len(),
                        ids.len()
                    ),
                    json!({
                        "materialClipIds": ids.iter().map(EntityId::to_canonical_string).collect::<Vec<_>>(),
                        "received": ids.len(),
                        "requiredParts": part_plans.len(),
                        "parts": part_plans.iter().map(|part| part.name.clone()).collect::<Vec<_>>(),
                    }),
                ));
            }
            let mut resolved = Vec::with_capacity(ids.len());
            for id in ids {
                let entry = some_or_return!(
                    project.clip_pool.get(id),
                    Err(BuildFault::domain(
                        BuildCode::ClipNotFound,
                        format!(
                            "`materialClipIds` 指名的片段池条目 {} 不存在",
                            id.to_canonical_string()
                        ),
                        json!({
                            "clipId": id.to_canonical_string(),
                            "clipPoolEntries": project
                                .clip_pool
                                .keys()
                                .map(EntityId::to_canonical_string)
                                .collect::<Vec<_>>(),
                        }),
                    ))
                );
                let notes = some_or_return!(
                    entry.content.notes(),
                    Err(BuildFault::domain(
                        BuildCode::ClipNotFound,
                        format!(
                            "`materialClipIds` 指名的片段 {} ({}) 不是 MIDI 材料",
                            id.to_canonical_string(),
                            entry.name
                        ),
                        json!({
                            "clipId": id.to_canonical_string(),
                            "clipName": entry.name,
                            "acceptedContent": "Midi clip with at least one note",
                        }),
                    ))
                );
                let root = some_or_return!(
                    notes.values().map(|note| note.pitch).min(),
                    Err(BuildFault::domain(
                        BuildCode::ClipNotFound,
                        format!(
                            "`materialClipIds` 指名的片段 {} ({}) 一个音符都没有",
                            id.to_canonical_string(),
                            entry.name
                        ),
                        json!({
                            "clipId": id.to_canonical_string(),
                            "clipName": entry.name,
                            "acceptedContent": "Midi clip with at least one note",
                        }),
                    ))
                );
                resolved.push(Material {
                    id: entry.id,
                    root_pc: root % 12,
                });
            }
            resolved
        }
        None => usable_materials(project),
    };
    if materials.is_empty() {
        return Err(BuildFault::domain(
            BuildCode::ClipNotFound,
            "片段池 `clip_pool` 里没有可用作配器材料的条目 (需要 MIDI 且至少一个音符)",
            json!({
                "missing": "usableClipPoolEntries",
                "acceptedContent": "Midi clip with at least one note",
                "clipPoolEntries": project
                    .clip_pool
                    .keys()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>(),
                "clipPoolEntryCount": project.clip_pool.len(),
                "requiredParts": part_plans.len(),
                "why": "配器骨架的每个声部都要一条真实片段池条目; 本线不做'凭空造 id', \
                        也不退回含糊的 unwired",
            }),
        ));
    }
    Ok(part_plans
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let material = materials[index % materials.len()];
            let delta = scale.map_or(0, |scale| {
                (scale.tonic.semitones() + 12 - material.root_pc) % 12
            });
            transposed_notes(project, material.id, part.clip_id, delta, theory_scale)
        })
        .collect())
}

/// `'theory'` 路径在展开前的输入：目标音阶 + 走向文本（都来自 theory）。
struct TheoryInput {
    /// 展开用的音阶（缺省 = 流派 `primary_scale(REFERENCE_TONIC)`）。
    scale: TheoryScale,
    /// 归一化音阶文本（进 `section_id` 种子）。
    scale_label: String,
    /// 走向原文（自定义覆盖 > 流派第 0 条 > 兜底）。
    progression_text: String,
    /// 该流派的规则（鼓组/旋律生成还要读它的拍号、摇摆比例与鼓组口径）。
    rule: &'static GenreRule,
}

impl TheoryInput {
    /// 段落身份的调式/走向后缀。
    fn scale_key(&self) -> String {
        format!("{}:theory:{}", self.scale_label, self.progression_text)
    }
}

/// 选调式与走向（纯函数；失败只可能是 theory 的流派数据自相矛盾）。
fn theory_inputs(
    style_preset: &str,
    scale: Option<&Scale>,
    project_key: Option<yeban_model::KeySignature>,
    progression_override: Option<&str>,
    harmony_seed: Option<u64>,
) -> Result<TheoryInput, BuildFault> {
    let rule = genre_rule(style_preset)?;
    let default_tonic = project_key.map_or(REFERENCE_TONIC, |ks| {
        let raw = if ks.is_minor {
            (i32::from(ks.sharps_flats) * 7 + 9).rem_euclid(12)
        } else {
            (i32::from(ks.sharps_flats) * 7).rem_euclid(12)
        };
        yeban_theory::pitch::PitchClass::new(raw as u8).unwrap_or(REFERENCE_TONIC)
    });
    let theory_scale = match scale {
        Some(scale) => scale.theory_scale(),
        None => match (harmony_seed, project_key) {
            (Some(seed), Some(ks)) => {
                // 修复 ISS-MXWJ4MIK-2EF565：带 harmonySeed 时仍尊重工程调号的明暗极性（大小调），
                // 避免 D 小调工程被 pop/rock 的 typical_scales 刷成 "D major"。
                let is_minor_kind = |k: ScaleKind| {
                    matches!(
                        k,
                        ScaleKind::NaturalMinor
                            | ScaleKind::Aeolian
                            | ScaleKind::HarmonicMinor
                            | ScaleKind::MelodicMinor
                            | ScaleKind::Dorian
                            | ScaleKind::Phrygian
                            | ScaleKind::PentatonicMinor
                            | ScaleKind::Blues
                    )
                };
                let matching: Vec<TheoryScale> = (0..rule.typical_scales.len())
                    .filter_map(|i| rule.scale_at(default_tonic, i).ok())
                    .filter(|s| is_minor_kind(s.kind) == ks.is_minor)
                    .collect();
                if !matching.is_empty() {
                    matching[(seed as usize) % matching.len()]
                } else {
                    TheoryScale::new(
                        default_tonic,
                        if ks.is_minor {
                            ScaleKind::NaturalMinor
                        } else {
                            ScaleKind::Major
                        },
                    )
                }
            }
            (Some(seed), None) => rule
                .scale_for(default_tonic, seed)
                .map_err(|error| theory_invalid(style_preset, "scale_for", error))?,
            (None, Some(ks)) => TheoryScale::new(
                default_tonic,
                if ks.is_minor {
                    ScaleKind::NaturalMinor
                } else {
                    ScaleKind::Major
                },
            ),
            (None, None) => rule
                .primary_scale(REFERENCE_TONIC)
                .map_err(|error| theory_invalid(style_preset, "primary_scale", error))?,
        },
    };
    let scale_label = match scale {
        Some(scale) => scale.canonical(),
        None => format!("{} {}", theory_scale.tonic, theory_scale.kind.name()),
    };
    let progression_text = match progression_override {
        Some(text) => text.to_owned(),
        None => match harmony_seed {
            Some(seed) => rule
                .progression_for(seed)
                .map_err(|error| theory_invalid(style_preset, "progression_for", error))?
                .to_owned(),
            None => rule
                .progression_at(0)
                .unwrap_or(FALLBACK_PROGRESSION)
                .to_owned(),
        },
    };
    Ok(TheoryInput {
        scale: theory_scale,
        scale_label,
        progression_text,
        rule,
    })
}

/// `bars` 转成 theory 的 `u32` 口径；越界 ⇒ [`BuildCode::OutOfRange`]。
fn theory_bars(bars: u64) -> Result<u32, BuildFault> {
    u32::try_from(bars).map_err(|_| {
        BuildFault::domain(
            BuildCode::OutOfRange,
            format!("`bars` 超出 theory 的 u32 范围: {bars}"),
            json!({ "bars": bars }),
        )
    })
}

/// `'theory'` 路径的和弦跨度：走向展开成整数 tick 的 [`ChordSpan`]，
/// 同时返回规范化的走向回显文本（分隔符统一 `-`、记号规范化），
/// 避免 `resolvedParams` 原样回显未规范化的输入（ISS-MY56IJ33-630ADB）。
fn theory_spans(
    style_preset: &str,
    bars: u64,
    theory: &TheoryInput,
    meter: TheoryMeter,
) -> Result<(Vec<ChordSpan>, String), BuildFault> {
    match Progression::parse(&theory.progression_text) {
        Ok(progression) => {
            let canonical = progression.to_string();
            let spans = progression
                .with_meter(meter)
                .with_bars(theory_bars(bars)?)
                .map_err(|error| theory_invalid(style_preset, "Progression::with_bars", error))?
                .expand(&theory.scale)
                .map_err(|error| theory_invalid(style_preset, "Progression::expand", error))?;
            Ok((spans, canonical))
        }
        Err(roman_error) => {
            let spans = expand_chord_symbols(&theory.progression_text, meter, theory_bars(bars)?)
                .map_err(|symbol_error| {
                BuildFault::domain(
                    BuildCode::InvalidParameterRange,
                    format!(
                        "`progression` 既不是合法的罗马数字走向 ({roman_error}) \
                     也不是合法的和弦符号走向 ({symbol_error})"
                    ),
                    json!({
                        "stylePreset": style_preset,
                        "progression": theory.progression_text,
                        "romanError": roman_error.to_string(),
                        "symbolError": symbol_error.to_string(),
                    }),
                )
            })?;
            let canonical =
                yeban_theory::progression::canonical_progression_text(&theory.progression_text)
                    .map_err(|error| {
                        theory_invalid(style_preset, "canonical_progression_text", error)
                    })?;
            Ok((spans, canonical))
        }
    }
}

/// `'theory'` 路径的**解析回显**：调式文本 + 走向原文 + 逐区段的实际和弦。
fn theory_resolved_params(
    theory: &TheoryInput,
    spans: &[ChordSpan],
    ticks_per_bar: u64,
    canonical_progression: &str,
) -> Vec<Value> {
    let chords: Vec<Value> = spans
        .iter()
        .map(|span| {
            let bar = span.start_tick / ticks_per_bar.max(1) + 1;
            json!({
                "bar": bar,
                "startTick": span.start_tick,
                "durationTicks": span.duration_ticks,
                "root": span.chord.root.to_string(),
                "symbol": span.chord.symbol(),
                "degree": span.degree.map(|degree| degree.symbol()),
            })
        })
        .collect();
    vec![
        json!({ "name": "scale", "value": theory.scale_label }),
        json!({ "name": "progression", "value": canonical_progression }),
        json!({ "name": "chords", "value": chords }),
    ]
}

/// T-FIX-2020600: 走向的罗马数字性质（I/vi/IV/V 等）不随请求音阶改写，
/// 异域音阶（whole_tone/harmonic_minor/blues/locrian 等）下和弦构成音会
/// 离开音阶、与音阶内旋律相撞。此前响应 `warnings=[]` 静默放行；现在逐
/// 和弦披露离调音级（同和弦多小节合并，bars 列全），不改生成结果本身。
fn theory_harmony_warnings(
    theory: &TheoryInput,
    spans: &[ChordSpan],
    ticks_per_bar: u64,
) -> Vec<Value> {
    let mut chords: Vec<Value> = Vec::new();
    for span in spans {
        let out_of_scale: Vec<u8> = span
            .chord
            .pitch_classes()
            .into_iter()
            .filter(|pc| !theory.scale.contains(*pc))
            .map(|pc| pc.semitones())
            .collect();
        if out_of_scale.is_empty() {
            continue;
        }
        let bar = span.start_tick / ticks_per_bar.max(1) + 1;
        let symbol = span.chord.symbol();
        if let Some(existing) = chords.iter_mut().find(|chord| {
            chord["symbol"] == symbol && chord["outOfScalePitchClasses"] == json!(out_of_scale)
        }) {
            if let Some(bars) = existing["bars"].as_array_mut() {
                bars.push(json!(bar));
            }
            continue;
        }
        chords.push(json!({
            "bars": [bar],
            "symbol": symbol,
            "degree": span.degree.map(|degree| degree.symbol()),
            "outOfScalePitchClasses": out_of_scale,
        }));
    }
    if chords.is_empty() {
        return Vec::new();
    }
    vec![json!({
        "code": "harmonyOutOfScale",
        "scale": theory.scale_label,
        "progression": theory.progression_text,
        "chords": chords,
        "hint": "progression roman qualities are not rewritten to the requested scale; \
                 the listed chord tones fall outside it and may clash with in-scale melody. \
                 Pass an explicit progression with in-scale chords to avoid this.",
    })]
}

/// `'theory'` 路径的和声内容：声部连接 → 每声部一张确定性音符表。
static SECTION_THREE_VOICES: [VoiceRange; 3] = [
    VoiceRange {
        lower: Pitch::C2,
        upper: Pitch::C3,
    },
    VoiceRange {
        lower: Pitch::G3,
        upper: Pitch::G5,
    },
    VoiceRange {
        lower: Pitch::C5,
        upper: Pitch::C7,
    },
];

/// ⭐ `ADR-0035` D1/D2：把可选的**按声部名**覆盖表展开成与 `parts` 同长的逐声部粒度表。
fn voice_subdivision_table(
    style_preset: &str,
    parts: &[&str],
    uniform: u64,
    overrides: Option<&Value>,
) -> Result<Vec<u64>, BuildFault> {
    let Some(overrides) = overrides else {
        return Ok(vec![uniform; parts.len()]);
    };
    let object = overrides.as_object().ok_or_else(|| {
        BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`voiceSubdivisions` 必须是声部名到整数的对象",
            json!({
                "stylePreset": style_preset,
                "voiceSubdivisions": overrides,
                "hint": "形状例：{\"Bass\": 8, \"Soprano\": 1}（键只能是该流派的和声声部名）",
            }),
        )
    })?;
    let mut table = vec![uniform; parts.len()];
    for (part, value) in object {
        let index = parts
            .iter()
            .position(|name| *name == part.as_str())
            .ok_or_else(|| {
                BuildFault::domain(
                    BuildCode::InvalidParameterRange,
                    format!(
                        "`voiceSubdivisions` 的键 `{part}` 不是风格预设 `{style_preset}` 的声部名"
                    ),
                    json!({
                        "stylePreset": style_preset,
                        "part": part,
                        "allowedParts": parts,
                    }),
                )
            })?;
        let subdivision = value.as_u64().ok_or_else(|| {
            BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`voiceSubdivisions[\"{part}\"]` 必须是 1..={MAX_VOICE_SUBDIVISION} 的整数, 实际收到 {value}"
                ),
                json!({
                    "stylePreset": style_preset,
                    "part": part,
                    "value": value,
                    "range": [1, MAX_VOICE_SUBDIVISION],
                }),
            )
        })?;
        if subdivision == 0 || subdivision > MAX_VOICE_SUBDIVISION {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`voiceSubdivisions[\"{part}\"]` 必须在 1..={MAX_VOICE_SUBDIVISION}, 实际 {subdivision}"
                ),
                json!({
                    "stylePreset": style_preset,
                    "part": part,
                    "value": subdivision,
                    "range": [1, MAX_VOICE_SUBDIVISION],
                }),
            ));
        }
        table[index] = subdivision;
    }
    Ok(table)
}

/// ⭐ `ADR-0037` D1/D3：把两个可选键折成既有**两级**力度阶梯 `(下档, 上档)`。
fn velocity_ladder(min: Option<u64>, max: Option<u64>) -> Result<(u8, u8), BuildFault> {
    /// 单个键的 `0..=127` 校验。`u8::try_from` 挡 `>255`，`filter` 挡 `128..=255` ⇒ 一条表达式覆盖两种越界。
    fn bound(name: &str, raw: u64) -> Result<u8, BuildFault> {
        u8::try_from(raw)
            .ok()
            .filter(|value| *value <= MIDI_VELOCITY_MAX)
            .ok_or_else(|| {
                BuildFault::domain_with_data(
                    BuildCode::InvalidParameterRange,
                    format!("`{name}` 必须在 0..={MIDI_VELOCITY_MAX}, 实际 {raw}"),
                    json!({ "field": name, "value": raw, "range": [0, MIDI_VELOCITY_MAX] }),
                )
            })
    }
    let lower = match min {
        None => THEORY_VELOCITY,
        Some(raw) => bound("velocityMin", raw)?,
    };
    let upper = match max {
        None => ACCENT_VELOCITY,
        Some(raw) => bound("velocityMax", raw)?,
    };
    if lower > upper {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            format!("`velocityMin` ({lower}) 必须 <= `velocityMax` ({upper})"),
            json!({
                "field": "velocityMin",
                "velocityMin": lower,
                "velocityMax": upper,
                "hint": "把 `velocityMin` 调到不大于 `velocityMax`（两档相等是合法的单档力度）；上档比下档轻是反重音（演奏法），⛔ 不是力度范围的语义, 本票不支持",
            }),
        ));
    }
    Ok((lower, upper))
}

/// 单个 `0..=127` 键的校验。`u8::try_from` 挡 `>255`，`filter` 挡 `128..=255` ⇒ 一条表达式覆盖两种越界。
fn midi_pitch_bound(name: &str, raw: u64) -> Result<u8, BuildFault> {
    u8::try_from(raw)
        .ok()
        .filter(|value| *value <= MIDI_PITCH_MAX)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!("`{name}` 必须在 0..={MIDI_PITCH_MAX}, 实际 {raw}"),
                json!({ "field": name, "value": raw, "range": [0, MIDI_PITCH_MAX] }),
            )
        })
}

/// ⭐ `ADR-0038` D1/D3：把两个可选键折成旋律的**音高窗口** `(下端, 上端)`。
fn melody_register(lower: Option<u64>, upper: Option<u64>) -> Result<(u8, u8), BuildFault> {
    let low = match lower {
        None => MELODY_LOWER_BOUND,
        Some(raw) => midi_pitch_bound("melodyLower", raw)?,
    };
    let high = match upper {
        None => MELODY_UPPER_BOUND,
        Some(raw) => midi_pitch_bound("melodyUpper", raw)?,
    };
    if low > high {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            format!("`melodyLower` ({low}) 必须 <= `melodyUpper` ({high})"),
            json!({
                "field": "melodyLower",
                "melodyLower": low,
                "melodyUpper": high,
                "hint": "把 `melodyLower` 调到不大于 `melodyUpper`（两端相等是合法的单音音域）；音高窗口⛔ 没有\"倒着开\"的语义, 本票不支持",
            }),
        ));
    }
    Ok((low, high))
}

/// ⭐ `ADR-0039` D1/D2：把可选键 `melodyMaxLeap` 折成旋律的**跳进上界**（单位 = 半音距离）。
fn melody_leap(raw: Option<u64>) -> Result<u8, BuildFault> {
    match raw {
        None => Ok(MELODY_MAX_LEAP),
        Some(value) => midi_pitch_bound("melodyMaxLeap", value),
    }
}

/// ⭐ `ADR-0040` D1：把可选键 `harmonyMaxVoiceJump` 折成和声声部的**跳进上界**。
fn harmony_leap(raw: Option<u64>) -> Result<Option<i16>, BuildFault> {
    match raw {
        None => Ok(None),
        Some(value) => Ok(Some(i16::from(midi_pitch_bound(
            "harmonyMaxVoiceJump",
            value,
        )?))),
    }
}

/// ⭐ `ADR-0040` D1/D5：把上界盖到一份 `VoicingConstraints` 上；`None` ⇒ **原样返回**，
fn with_harmony_jump(mut constraints: VoicingConstraints, jump: Option<i16>) -> VoicingConstraints {
    if let Some(jump) = jump {
        constraints.max_voice_jump = jump;
    }
    constraints
}

/// ⭐ `ADR-0041` D1/D2：把可选键 `swingPermille` 折成鼓网格的**摇摆比例**（千分比）。
fn swing_permille_bound(raw: Option<u64>) -> Result<Option<u16>, BuildFault> {
    let value = some_or_return!(raw, Ok(None));
    u16::try_from(value)
        .ok()
        .filter(|permille| (SWING_PERMILLE_STRAIGHT..=SWING_PERMILLE_MAX).contains(permille))
        .map(Some)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "`swingPermille` 必须在 {SWING_PERMILLE_STRAIGHT}..={SWING_PERMILLE_MAX}, 实际 {value}"
                ),
                json!({
                    "field": "swingPermille",
                    "value": value,
                    "range": [SWING_PERMILLE_STRAIGHT, SWING_PERMILLE_MAX],
                }),
            )
        })
}

/// ⭐ `ADR-0043` D1/D2：把可选键 `drumBackbeat` 折成鼓组型的**军鼓落点**（拍序号，第 0 基）。
fn backbeat_bound(raw: Option<u64>, meter: TheoryMeter) -> Result<Option<Backbeat>, BuildFault> {
    let value = some_or_return!(raw, Ok(None));
    let beats = felt_beats_per_bar(meter);
    u8::try_from(value)
        .ok()
        .filter(|backbeat| (1..=beats).contains(backbeat))
        .map(Some)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "`drumBackbeat` 必须在 1..={beats}, 实际 {value}（{beats} = 该流派拍号的拍数）"
                ),
                json!({
                    "field": "drumBackbeat",
                    "value": value,
                    "range": [1, beats],
                }),
            )
        })
}

/// ⭐ `ADR-0046` D2：`beatGrouping` 的**类型面**（`u64` → `u8`）。
fn beat_grouping_u8(raw: Option<&[u64]>) -> Result<Option<Vec<u8>>, BuildFault> {
    let raw = some_or_return!(raw, Ok(None));
    let mut groups = Vec::with_capacity(raw.len());
    for value in raw {
        let group = u8::try_from(*value).map_err(|_| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!("`beatGrouping` 的每一项都必须是 1..=255 的拍数, 实际 {value}"),
                json!({
                    "field": "beatGrouping",
                    "value": raw,
                }),
            )
        })?;
        groups.push(group);
    }
    Ok(Some(groups))
}

/// ⭐ `ADR-0046` D2/D7：`BeatGrouping::new` 判不合法时的拒绝 —— 点名本键、回显取值、
fn beat_grouping_reject(value: &[u8], meter: TheoryMeter) -> BuildFault {
    let beats = felt_beats_per_bar(meter);
    BuildFault::domain_with_data(
        BuildCode::InvalidParameterRange,
        format!(
            "`beatGrouping` 必须把该流派拍号的 {beats} 拍恰好分完（逐项 >= 1、总和 = {beats}），实际 {value:?}"
        ),
        json!({
            "field": "beatGrouping",
            "value": value,
            "beatsPerBar": beats,
        }),
    )
}

/// ⭐ `ADR-0044` D2：把 `drumStyle` 的**字符串读数**转成已解析档位；`None` = 不覆盖。
fn drum_style_choice(raw: Option<&str>) -> Result<Option<DrumStyle>, BuildFault> {
    let value = some_or_return!(raw, Ok(None));
    let accepted: Vec<&'static str> = DrumStyle::ALL.iter().map(|style| style.name()).collect();
    let value_list = accepted
        .iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(" 或");
    DrumStyle::ALL
        .iter()
        .copied()
        .find(|style| style.name() == value)
        .map(Some)
        .ok_or_else(|| {
            BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "`drumStyle` 必须是 {value_list}, 实际 `{value}`（候选现场取自 theory 的 `DrumStyle::ALL`）"
                ),
                json!({
                    "field": "drumStyle",
                    "value": value,
                    "accepted": accepted,
                }),
            )
        })
}

/// 960 PPQ 的整数 tick；身份由 `section_id + 声部序 + 和弦序` 派生。
fn theory_contents(
    style_preset: &str,
    section_id: EntityId,
    voice_count: usize,
    spans: &[ChordSpan],
    subdivisions: &[u64],
    ladder: (u8, u8),
    harmony_jump: Option<i16>,
) -> Result<Vec<BTreeMap<EntityId, MidiNote>>, BuildFault> {
    if subdivisions.len() != voice_count {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            "逐声部切分表与和声声部数不一致",
            json!({
                "voiceCount": voice_count,
                "subdivisions": subdivisions,
            }),
        ));
    }
    let voiced = match voice_count {
        3 => voice_leading::realize(
            spans,
            &with_harmony_jump(
                VoicingConstraints {
                    ranges: &SECTION_THREE_VOICES,
                    ..VoicingConstraints::THREE_VOICES
                },
                harmony_jump,
            ),
        ),
        4 => voice_leading::realize(
            spans,
            &with_harmony_jump(VoicingConstraints::FOUR_VOICES, harmony_jump),
        ),
        other => {
            return Err(BuildFault::domain(
                BuildCode::Conflict,
                format!("理论生成只支持 3/4 声部, 实际 {other}"),
                json!({
                    "stylePreset": style_preset,
                    "voiceCount": other,
                    "namedVoiceCounts": [3, 4],
                }),
            ));
        }
    }
    .map_err(|error| theory_invalid(style_preset, "voice_leading::realize", error))?;
    if voiced.voicings.len() != spans.len()
        || voiced
            .voicings
            .iter()
            .any(|voices| voices.len() != voice_count)
    {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            "theory 的声部连接结果与和弦跨度/声部数不一致",
            json!({
                "chordSpans": spans.len(),
                "voicings": voiced.voicings.len(),
                "voiceCount": voice_count,
            }),
        ));
    }
    Ok((0..voice_count)
        .map(|voice| {
            let subdivision = subdivisions[voice];
            let mut notes = BTreeMap::new();
            for (chord, span) in spans.iter().enumerate() {
                let pitch = voiced.voicings[chord][voice].value();
                let step = span.duration_ticks / subdivision;
                let tail = subdivision - 1;
                for part in 0..subdivision {
                    let seed = if subdivision == 1 {
                        format!("theory-note:{section_id}:{voice}:{chord}")
                    } else {
                        format!("theory-note:{section_id}:{voice}:{chord}:{part}")
                    };
                    let id = deterministic_id(&seed);
                    let duration = if part == tail {
                        span.duration_ticks - tail * step
                    } else {
                        step
                    };
                    let note = MidiNote {
                        velocity: ladder.0,
                        ..MidiNote::new(id, span.start_tick + part * step, pitch, duration)
                    };
                    notes.insert(id, note);
                }
            }
            notes
        })
        .collect())
}

/// 鼓组型：流派登记的口径优先；`Ok(None)` 时按 `ADR-0017` D1 的兜底入口
fn theory_drum_pattern(
    rule: &'static GenreRule,
    bars: u32,
    style_preset: &str,
    rulers: DrumRulers<'_>,
) -> Result<DrumPattern, BuildFault> {
    let onsets_per_bar = rulers.onsets_per_bar;
    let backbeat = backbeat_bound(rulers.backbeat, rule.meter_value())?
        .unwrap_or_else(|| default_backbeat(rule.meter_value()));
    let resolved_permille = || match rulers.swing {
        Some(permille) => Ok(Some(permille)),
        None => rule
            .swing_permille()
            .map_err(|error| theory_invalid(style_preset, "GenreRule::swing_permille", error)),
    };
    let resolved_style = rulers.style.unwrap_or(rule.drum_style);
    let groups = beat_grouping_u8(rulers.grouping)?;
    let grouping = match groups.as_deref() {
        None => None,
        Some(raw) => Some(
            BeatGrouping::new(rule.meter_value(), raw)
                .ok_or_else(|| beat_grouping_reject(raw, rule.meter_value()))?,
        ),
    };
    let (asked, step) = match (rulers.swing, rulers.backbeat, rulers.style, rulers.grouping) {
        (None, None, None, None) => (
            rule.drum_pattern(bars, onsets_per_bar),
            "GenreRule::drum_pattern",
        ),
        _ => (
            swung_styled_drum_pattern(
                rule.meter_value(),
                bars,
                onsets_per_bar,
                resolved_permille()?,
                grouping,
                backbeat,
                resolved_style,
            ),
            "swung_styled_drum_pattern",
        ),
    };
    let pattern = asked
        .map_err(|error| theory_grid_invalid(style_preset, step, error, rule, onsets_per_bar))?;
    if let Some(pattern) = pattern {
        return Ok(pattern);
    }
    let permille = resolved_permille()?;
    swung_styled_drum_pattern(
        rule.meter_value(),
        bars,
        onsets_per_bar,
        permille,
        grouping,
        backbeat,
        resolved_style,
    )
    .map_err(|error| {
        theory_grid_invalid(
            style_preset,
            "swung_styled_drum_pattern",
            error,
            rule,
            onsets_per_bar,
        )
    })?
    .ok_or_else(|| {
        BuildFault::domain(
            BuildCode::InvalidParameterRange,
            format!("流派 `{style_preset}` 的拍号推不出可用的鼓组型"),
            json!({
                "stylePreset": style_preset,
                "theoryStep": "GenreRule::drum_pattern",
                "bars": bars,
                "onsetsPerBar": onsets_per_bar,
            }),
        )
    })
}

/// 鼓轨消费的**七把标尺**：筛点档、网格密度、力度两档、摇摆比例、军鼓落点、底鼓口径与拍内分组。
#[derive(Clone, Copy, Debug)]
struct DrumRulers<'a> {
    /// 筛点档（`normal` / `sparse`）—— [`DrumDensity::parse`] 的结果（`ADR-0028`）。
    density: DrumDensity,
    /// 每小节的 onset 数 —— [`grid_onsets_per_bar`] 的结果（`ADR-0036`）。
    onsets_per_bar: u32,
    /// 力度两档 `(下档, 上档)` —— [`velocity_ladder`] 的结果（`ADR-0037`）。
    ladder: (u8, u8),
    /// ⭐ `ADR-0041`：摇摆千分比；`None` = **不覆盖**流派登记的值（D2）。
    swing: Option<u16>,
    /// ⭐ `ADR-0043`：军鼓落点的拍序号（**原始读数**）；`None` = **不覆盖** theory 的派生值
    backbeat: Option<u64>,
    /// ⭐ `ADR-0044` D4：底鼓口径（**已解析**的档位，⛔ `Option<&str>` —— 形状拒绝必须在读参数时
    style: Option<DrumStyle>,
    /// ⭐ `ADR-0046` D4：拍内分组（**原始读数**，逐项 = 该组的拍数）；`None` = **不覆盖**
    grouping: Option<&'a [u64]>,
}

/// ⭐ 审计 `N1`：工程材料 ⇒ 和弦跨度（`includeMelody` on `'project'` 的入口）。
fn material_spans(
    harmony_contents: &[BTreeMap<EntityId, MidiNote>],
    ticks_per_bar: u64,
    bars: u64,
) -> Result<Vec<ChordSpan>, BuildFault> {
    let mut spans: Vec<ChordSpan> = Vec::with_capacity(bars as usize);
    for bar in 0..bars {
        let bar_start = bar.saturating_mul(ticks_per_bar);
        let bar_end = bar_start.saturating_add(ticks_per_bar);
        let mut pitches: Vec<Pitch> = Vec::new();
        for notes in harmony_contents {
            for note in notes.values() {
                let note_end = note.start_tick.saturating_add(note.duration_ticks.max(1));
                if note.start_tick < bar_end
                    && note_end > bar_start
                    && let Ok(pitch) = Pitch::new(i32::from(note.pitch))
                {
                    pitches.push(pitch);
                }
            }
        }
        let chord = if pitches.is_empty() {
            spans.last().map(|span| span.chord)
        } else {
            Chord::from_voicing(&pitches)
        };
        let chord = some_or_return!(
            chord,
            Err(BuildFault::domain_with_data(
                BuildCode::InvalidParameterRange,
                format!(
                    "第 {bar} 小节的材料音高判不出和弦（相交音类须为 3..=5 个），旋律无可依的和声"
                ),
                json!({
                    "bar": bar,
                    "hint": "材料片段每小节需含 3..=5 个音类的和弦 voicing；也可换 materialSource: \"theory\" 由理论生成和声再配旋律",
                }),
            ))
        );
        spans.push(ChordSpan {
            start_tick: bar_start,
            duration_ticks: ticks_per_bar,
            degree: None,
            chord,
        });
    }
    Ok(spans)
}

/// `'theory'` 路径的鼓组内容（`ADR-0017` D1）。
fn drum_contents(
    rule: &'static GenreRule,
    bars: u64,
    style_preset: &str,
    section_id: EntityId,
    rulers: DrumRulers<'_>,
) -> Result<BTreeMap<EntityId, MidiNote>, BuildFault> {
    let pattern = theory_drum_pattern(rule, theory_bars(bars)?, style_preset, rulers)?;
    let mut notes = BTreeMap::new();
    for (hit_index, hit) in pattern.hits().iter().enumerate() {
        if rulers.density == DrumDensity::Sparse && !hit.accent {
            continue;
        }
        let id = deterministic_id(&format!(
            "theory-drum:{section_id}:{hit_index}:{}",
            hit.voice.name()
        ));
        let note = MidiNote {
            velocity: if hit.accent {
                rulers.ladder.1
            } else {
                rulers.ladder.0
            },
            ..MidiNote::new(id, hit.tick, hit.voice.gm_key(), DRUM_NOTE_DURATION_TICKS)
        };
        notes.insert(id, note);
    }
    if notes.is_empty() {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            format!(
                "流派 `{style_preset}` 在 `drumDensity: {:?}` 下生成不出任何鼓点（静默的鼓轨不是产出）",
                if rulers.density == DrumDensity::Sparse {
                    "sparse"
                } else {
                    "normal"
                }
            ),
            json!({
                "stylePreset": style_preset,
                "hint": "换 `drumDensity: \"normal\"`，或换一个登记了重音的流派",
            }),
        ));
    }
    Ok(notes)
}

/// 旋律生成消费的**三把标尺**：力度两档、音高窗口与跳进上界。
#[derive(Clone, Copy, Debug)]
struct MelodyRulers {
    /// 力度两档 `(下档, 上档)` —— [`velocity_ladder`] 的结果（`ADR-0037`）。
    ladder: (u8, u8),
    /// 音高窗口 `(下界, 上界)` —— [`melody_register`] 的结果（`ADR-0038`）。
    register: (u8, u8),
    /// 跳进上界（半音距离）—— [`melody_leap`] 的结果（`ADR-0039`）。
    leap: u8,
    /// 取音种子 —— ⭐ `ADR-0045` D4：存**已解析**的值（`None` 的派生在调用处做完），
    seed: u64,
}

/// `'theory'` 路径的旋律内容（`ADR-0017` D1）。
fn melody_contents(
    theory: &TheoryInput,
    spans: &[ChordSpan],
    bars: u64,
    style_preset: &str,
    section_id: EntityId,
    onsets_per_bar: u32,
    rulers: MelodyRulers,
) -> Result<BTreeMap<EntityId, MidiNote>, BuildFault> {
    let grid = theory
        .rule
        .rhythm_grid(theory_bars(bars)?, onsets_per_bar)
        .map_err(|error| {
            theory_grid_invalid(
                style_preset,
                "GenreRule::rhythm_grid",
                error,
                theory.rule,
                onsets_per_bar,
            )
        })?;
    let melody = melody_over_chords(
        &theory.scale,
        spans,
        &grid,
        MelodyConstraints {
            lower: rulers.register.0,
            upper: rulers.register.1,
            max_leap: rulers.leap,
        },
        rulers.seed,
    )
    .map_err(|error| theory_invalid(style_preset, "melody_over_chords", error))?;
    let mut notes = BTreeMap::new();
    for (note_index, note) in melody.notes().iter().enumerate() {
        let id = deterministic_id(&format!("theory-melody:{section_id}:{note_index}"));
        let midi = MidiNote {
            velocity: if note.chord_tone {
                rulers.ladder.1
            } else {
                rulers.ladder.0
            },
            ..MidiNote::new(id, note.start_tick, note.pitch, note.duration_ticks)
        };
        notes.insert(id, midi);
    }
    Ok(notes)
}

/// 旋律生成的确定性种子（同一 `section_id` ⇒ 同一条旋律：种子由 `section_id` 的
fn section_seed(section_id: EntityId) -> u64 {
    let raw: u128 = section_id.as_ulid().0;
    #[allow(clippy::cast_possible_truncation)]
    let low = raw as u64;
    #[allow(clippy::cast_possible_truncation)]
    let high = (raw >> 64) as u64;
    low ^ high
}

/// 规划一个章节骨架（段落 + 声部音轨 + 片段池条目 + 摆放 + 声部连接）。
pub fn plan(
    project: &YebanProjectV1,
    section_name: &str,
    style_preset: &str,
    bars: u64,
    scale: Option<&str>,
) -> Result<SectionPlan, BuildFault> {
    plan_with_options(
        project,
        section_name,
        style_preset,
        bars,
        scale,
        PlanOptions::default(),
    )
}

/// 规划一个章节骨架（带 [`PlanOptions`]，`ADR-0016`）。
pub fn plan_with_options(
    project: &YebanProjectV1,
    section_name: &str,
    style_preset: &str,
    bars: u64,
    scale: Option<&str>,
    options: PlanOptions<'_>,
) -> Result<SectionPlan, BuildFault> {
    // T-65 (ISS-MY81W06B-18C6D9): companion guards below reject a parameter
    // given without its companion feature, but an explicit value equal to
    // the documented default is treated as omitted (omitted ==
    // explicit-default) and never enables the companion feature. Only
    // non-default values are rejected, with the original message/hint.
    let material_source = MaterialSource::parse(options.material_source)?;
    let include_drums = options.include_drums == Some(true);
    let include_melody = options.include_melody == Some(true);
    if include_melody && material_source == MaterialSource::Project && scale.is_none() {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`includeMelody` 在 materialSource: 'project' 时需要显式 `scale`",
            json!({ "hint": "请同时指定 scale（如 \"C major\"）：音阶无法从工程材料判出；includeDrums 不受此限" }),
        ));
    }
    if options.harmony_seed.is_some() && material_source != MaterialSource::Theory {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`harmonySeed` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（种子换的是已登记的走向/音阶条目）" }),
        ));
    }
    if options.progression.is_some() && material_source != MaterialSource::Theory {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`progression` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（走向只被乐理生成消费），或去掉 progression（工程材料池装配不读走向）" }),
        ));
    }
    if options.harmony_seed.is_some() && options.progression.is_some() {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`harmonySeed` 没有可消费的槽位 (progression 已显式指名，种子抽的走向无处落)",
            json!({ "hint": "去掉 harmonySeed, 或去掉 progression 让种子抽取走向（scale 缺席时音阶也由种子抽取）" }),
        ));
    }
    if options.material_clip_ids.is_some() && material_source != MaterialSource::Project {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`materialClipIds` 仅在 materialSource: 'project'（或缺省）时支持",
            json!({ "hint": "请去掉 materialSource: \"theory\"，或去掉 materialClipIds（指名材料只作用于工程片段池装配）" }),
        ));
    }
    let drum_density = DrumDensity::parse(options.drum_density)?;
    if drum_density != DrumDensity::Normal && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`drumDensity` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（鼓密度只作用于生成的鼓轨）" }),
        ));
    }
    let swing = swing_permille_bound(options.swing_permille)?;
    if matches!(swing, Some(permille) if permille != SWING_PERMILLE_STRAIGHT) && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`swingPermille` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（摇摆比例只作用于生成的鼓轨）" }),
        ));
    }
    if options.drum_backbeat.is_some() && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`drumBackbeat` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（军鼓落点只作用于生成的鼓轨）" }),
        ));
    }
    let drum_style = drum_style_choice(options.drum_style)?;
    if matches!(drum_style, Some(style) if style != DrumStyle::Metric) && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`drumStyle` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（底鼓口径只作用于生成的鼓轨）" }),
        ));
    }
    if options.beat_grouping.is_some() && !include_drums {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`beatGrouping` 仅在 includeDrums: true 时支持",
            json!({ "hint": "请同时指定 includeDrums: true（拍内分组只作用于生成的鼓轨）" }),
        ));
    }
    let voice_subdivision = match options.voice_subdivision {
        None | Some(1) => 1,
        Some(n @ 2..=MAX_VOICE_SUBDIVISION) => n,
        Some(other) => {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!("`voiceSubdivision` 必须在 1..={MAX_VOICE_SUBDIVISION}, 实际 {other}"),
                json!({
                    "voiceSubdivision": other,
                    "range": [1, MAX_VOICE_SUBDIVISION],
                }),
            ));
        }
    };
    if matches!(options.voice_subdivision, Some(n) if n != 1)
        && material_source != MaterialSource::Theory
    {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`voiceSubdivision` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（切分只作用于生成的和声）" }),
        ));
    }
    let subdivisions_are_default = options.voice_subdivisions.is_some_and(|value| {
        value
            .as_object()
            .is_some_and(|object| object.values().all(|entry| entry.as_u64() == Some(1)))
    });
    if options.voice_subdivisions.is_some()
        && !subdivisions_are_default
        && material_source != MaterialSource::Theory
    {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`voiceSubdivisions` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（逐声部切分只作用于生成的和声）" }),
        ));
    }
    let onsets_per_bar = match options.onsets_per_bar {
        None => None,
        Some(0) => {
            return Err(BuildFault::domain(
                BuildCode::InvalidParameterRange,
                "`onsetsPerBar` 至少是 1（每小节一个音头），0 不是\"不设网格\"",
                json!({ "onsetsPerBar": 0, "range": [1, u32::MAX] }),
            ));
        }
        Some(other) => Some(u32::try_from(other).map_err(|_| {
            BuildFault::domain(
                BuildCode::InvalidParameterRange,
                format!(
                    "`onsetsPerBar` 必须在 1..{}（每小节的音头数不会需要更大的数）",
                    u32::MAX
                ),
                json!({ "onsetsPerBar": other, "range": [1, u32::MAX] }),
            )
        })?),
    };
    let onsets_are_genre_default = options.onsets_per_bar.is_some_and(|requested| {
        genre_rule(style_preset)
            .is_ok_and(|rule| u64::from(grid_onsets_per_bar(rule, None)) == requested)
    });
    if options.onsets_per_bar.is_some()
        && !onsets_are_genre_default
        && !include_drums
        && !include_melody
    {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`onsetsPerBar` 需要 includeDrums 或 includeMelody 至少一条为 true",
            json!({ "hint": "请同时指定 includeDrums: true 或 includeMelody: true（网格只作用于这两条生成路径）" }),
        ));
    }
    if (matches!(options.velocity_min, Some(v) if v != u64::from(THEORY_VELOCITY))
        || matches!(options.velocity_max, Some(v) if v != u64::from(ACCENT_VELOCITY)))
        && material_source != MaterialSource::Theory
        && !include_drums
        && !include_melody
    {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`velocityMin` / `velocityMax` 仅在 materialSource: 'theory' 或鼓/旋律生成在场时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"，或同时指定 includeDrums / includeMelody: true（力度阶梯只作用于生成的音符，外部素材的力度由调用方给出）" }),
        ));
    }
    let ladder = velocity_ladder(options.velocity_min, options.velocity_max)?;
    let register_given = matches!(options.melody_lower, Some(v) if v != u64::from(MELODY_LOWER_BOUND))
        || matches!(options.melody_upper, Some(v) if v != u64::from(MELODY_UPPER_BOUND))
        || matches!(options.melody_max_leap, Some(v) if v != u64::from(MELODY_MAX_LEAP))
        || options.melody_seed.is_some();
    if register_given && !include_melody {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`melodyLower` / `melodyUpper` / `melodyMaxLeap` / `melodySeed` 需要 includeMelody 为 true",
            json!({ "hint": "请同时指定 includeMelody: true（音高窗口、跳进上界与取音种子只被旋律声部消费，和声与鼓不受它们影响）" }),
        ));
    }
    let register = melody_register(options.melody_lower, options.melody_upper)?;
    let leap = melody_leap(options.melody_max_leap)?;
    if matches!(options.harmony_max_voice_jump, Some(v) if v != 12)
        && material_source != MaterialSource::Theory
    {
        return Err(BuildFault::domain_with_data(
            BuildCode::InvalidParameterRange,
            "`harmonyMaxVoiceJump` 仅在 materialSource: 'theory' 时支持",
            json!({ "hint": "请指定 materialSource: \"theory\"（声部跳进上界只作用于生成的和声声部，外部素材的音高由调用方给出）" }),
        ));
    }
    let harmony_jump = harmony_leap(options.harmony_max_voice_jump)?;
    let harmony_parts = preset_parts(style_preset)?;
    if harmony_parts.is_empty() || harmony_parts.len() > MAX_PARTS {
        return Err(BuildFault::domain(
            BuildCode::Conflict,
            format!(
                "风格预设 `{style_preset}` 的声部数 {} 不在 1..={MAX_PARTS}",
                harmony_parts.len()
            ),
            json!({ "parts": harmony_parts, "maxParts": MAX_PARTS }),
        ));
    }
    if bars == 0 || bars > MAX_BARS {
        return Err(BuildFault::domain(
            BuildCode::OutOfRange,
            format!("`bars` 必须在 1..={MAX_BARS}, 实际 {bars}"),
            json!({ "bars": bars, "maxBars": MAX_BARS }),
        ));
    }
    let scale = match scale {
        Some(text) => Some(parse_scale(text)?),
        None => None,
    };
    let theory_scale = scale.as_ref().map(Scale::theory_scale);
    if let Some(cycle) = detect_cycle(&project.routing_graph) {
        return Err(BuildFault::domain(
            BuildCode::CycleDetected,
            "工程现有的声部连接存在环路, 拒绝在其上叠加配器骨架",
            json!({
                "cycle": cycle.iter().map(EntityId::to_canonical_string).collect::<Vec<_>>(),
            }),
        ));
    }
    let bus = master_bus(project)?;
    let theory_input = match material_source {
        MaterialSource::Project => None,
        MaterialSource::Theory => Some(theory_inputs(
            style_preset,
            scale.as_ref(),
            project.key_signature,
            options.progression,
            options.harmony_seed,
        )?),
    };

    let mut parts: Vec<&str> = harmony_parts.to_vec();
    if include_drums {
        parts.push(DRUMS_PART);
    }
    if include_melody {
        parts.push(MELODY_PART);
    }

    let harmony_subdivisions = voice_subdivision_table(
        style_preset,
        harmony_parts,
        voice_subdivision,
        options.voice_subdivisions,
    )?;

    let start_tick = project
        .sections
        .values()
        .map(|section| section.end_tick)
        .max()
        .unwrap_or_else(|| {
            // 无既有段落时接在已摆放内容之后，避免在 tick 0 与原内容重叠或把新段落落在远端内容之前。
            project
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .map(|placement| {
                    placement
                        .start_tick
                        .saturating_add(placement.duration_ticks)
                })
                .max()
                .unwrap_or(0)
        });
    // 小节长度按段落起点处 prevailing 的拍号计算（T-FIX-2020820）：
    // time_signature_map 中 <= start_tick 的最近点优先于全局拍号。
    let prevailing_signature = yeban_model::bar_grid::time_signature_at_tick(
        project.time_signature,
        &project.time_signature_map,
        start_tick,
    );
    let ticks_per_bar = ticks_for_signature(prevailing_signature);
    let end_tick = start_tick.saturating_add(ticks_per_bar.saturating_mul(bars));
    let span = end_tick.saturating_sub(start_tick);
    let scale_key = match &theory_input {
        Some(theory) => theory.scale_key(),
        None => scale
            .as_ref()
            .map_or_else(|| "-".to_owned(), Scale::canonical),
    };
    let section_id = deterministic_id(&format!(
        "section:{section_name}:{style_preset}:{bars}:{start_tick}:{scale_key}"
    ));
    let section = SectionV3 {
        id: section_id,
        name: section_name.to_owned(),
        start_tick,
        end_tick,
        color: None,
    };

    if let Some(ids) = options.part_tracks {
        resolve_part_tracks(project, &parts, ids)?;
    }
    let part_plans = part_plans(section_id, section_name, &parts, bus, options.part_tracks);

    let mut resolved_params: Vec<Value> = Vec::new();
    if let Some(ids) = options.part_tracks {
        let mut hot_count = 0usize;
        for &tid in ids {
            if !project.track_is_audible(tid) {
                resolved_params.push(json!({
                    "name": "warning",
                    "value": format!("reused partTrack {} is muted or excluded by solo", tid.to_canonical_string()),
                }));
            }
            if project
                .tracks
                .get(&tid)
                .is_some_and(|track| track.volume_db >= 0.0)
            {
                hot_count += 1;
            }
        }
        if ids.len() > 1 && hot_count > 1 {
            resolved_params.push(json!({
                "name": "warning",
                "value": format!("{hot_count} reused partTracks are at >= 0 dB; consider lowering track levels to avoid clipping"),
            }));
        }
    }
    if material_source == MaterialSource::Project {
        let target_ticks = ticks_per_bar.saturating_mul(bars);
        if let Some(clip_ids) = options.material_clip_ids {
            for &cid in clip_ids {
                if let Some(entry) = project.clip_pool.get(&cid)
                    && let ClipContent::Midi { notes } = &entry.content
                    && let Some(mat_end) = notes
                        .values()
                        .map(|n| n.start_tick.saturating_add(n.duration_ticks))
                        .max()
                    && mat_end != target_ticks
                {
                    resolved_params.push(json!({
                        "name": "warning",
                        "value": format!("material clip {} ends at tick {mat_end}, which differs from section length {target_ticks}", cid.to_canonical_string()),
                    }));
                }
            }
        }
    }
    let mut warnings: Vec<Value> = Vec::new();
    let contents = match &theory_input {
        Some(theory) => {
            let onsets_per_bar = grid_onsets_per_bar(theory.rule, onsets_per_bar);
            let (spans, canonical_progression) = theory_spans(
                style_preset,
                bars,
                theory,
                TheoryMeter {
                    numerator: prevailing_signature.numerator,
                    denominator: prevailing_signature.denominator,
                },
            )?;
            resolved_params.extend(theory_resolved_params(
                theory,
                &spans,
                ticks_per_bar,
                &canonical_progression,
            ));
            warnings.extend(theory_harmony_warnings(theory, &spans, ticks_per_bar));
            let mut contents = theory_contents(
                style_preset,
                section_id,
                harmony_parts.len(),
                &spans,
                &harmony_subdivisions,
                ladder,
                harmony_jump,
            )?;
            if include_drums {
                contents.push(drum_contents(
                    theory.rule,
                    bars,
                    style_preset,
                    section_id,
                    DrumRulers {
                        density: drum_density,
                        onsets_per_bar,
                        ladder,
                        swing,
                        backbeat: options.drum_backbeat,
                        style: drum_style,
                        grouping: options.beat_grouping,
                    },
                )?);
            }
            if include_melody {
                contents.push(melody_contents(
                    theory,
                    &spans,
                    bars,
                    style_preset,
                    section_id,
                    onsets_per_bar,
                    MelodyRulers {
                        ladder,
                        register,
                        leap,
                        seed: options
                            .melody_seed
                            .unwrap_or_else(|| section_seed(section_id)),
                    },
                )?);
            }
            contents
        }
        None => {
            let mut contents = project_contents(
                project,
                scale.as_ref(),
                theory_scale.as_ref(),
                &part_plans[..harmony_parts.len()],
                options.material_clip_ids,
            )?;
            if include_drums || include_melody {
                let rule = genre_rule(style_preset)?;
                let onsets_per_bar = grid_onsets_per_bar(rule, onsets_per_bar);
                let spans = if include_melody {
                    Some(material_spans(
                        &contents[..harmony_parts.len()],
                        ticks_per_bar,
                        bars,
                    )?)
                } else {
                    None
                };
                if include_drums {
                    contents.push(drum_contents(
                        rule,
                        bars,
                        style_preset,
                        section_id,
                        DrumRulers {
                            density: drum_density,
                            onsets_per_bar,
                            ladder,
                            swing,
                            backbeat: options.drum_backbeat,
                            style: drum_style,
                            grouping: options.beat_grouping,
                        },
                    )?);
                }
                if include_melody {
                    let theory = TheoryInput {
                        scale: theory_scale.unwrap_or_else(|| {
                            unreachable!("N1: includeMelody on project 已在前门要求显式 `scale`")
                        }),
                        scale_label: scale
                            .as_ref()
                            .map_or_else(|| "-".to_owned(), Scale::canonical),
                        progression_text: "material".to_owned(),
                        rule,
                    };
                    contents.push(melody_contents(
                        &theory,
                        spans.as_deref().unwrap_or(&[]),
                        bars,
                        style_preset,
                        section_id,
                        onsets_per_bar,
                        MelodyRulers {
                            ladder,
                            register,
                            leap,
                            seed: options
                                .melody_seed
                                .unwrap_or_else(|| section_seed(section_id)),
                        },
                    )?);
                }
            }
            contents
        }
    };

    let mut ops: Vec<Op> = Vec::with_capacity(1 + part_plans.len() * 6);
    ops.push(Op::SetSection {
        section_id,
        old_section: project.sections.get(&section_id).cloned(),
        new_section: section,
    });
    for (part, notes) in part_plans.iter().zip(contents) {
        ops.push(Op::AddClip {
            clip: ClipPoolEntry {
                id: part.clip_id,
                name: part.name.clone(),
                content: ClipContent::Midi { notes },
            },
        });
    }
    for part in &part_plans {
        if part.track_reused {
            continue;
        }
        ops.push(Op::AddTrack {
            track: TrackV3 {
                id: part.track_id,
                name: part.name.clone(),
                kind: TrackKind::Midi,
                volume_db: part.volume_db,
                color: part.color.clone(),
                ..TrackV3::default()
            },
            index: None,
        });
    }
    let mut sound_sources: Vec<Value> = Vec::with_capacity(part_plans.len());
    for (index, part) in part_plans.iter().enumerate() {
        let reused_source = if part.track_reused {
            project
                .tracks
                .get(&part.track_id)
                .and_then(existing_sound_source)
        } else {
            None
        };
        match reused_source {
            Some((detail, device_id, _device_name)) => {
                sound_sources.push(sound_source_record(
                    part.track_id,
                    "existing",
                    device_id,
                    &detail,
                ));
            }
            None => {
                let device_id = deterministic_id(&format!(
                    "section-device:{section_id}:{index}:{}",
                    part.part
                ));
                let device = if part.is_drum {
                    default_drum_device(device_id)
                } else {
                    builtin_instrument_device(device_id)
                };
                let (kind, detail) = if part.is_drum {
                    (
                        "drum-machine",
                        if part.track_reused {
                            "复用轨补默认鼓机（十四键位）"
                        } else {
                            "默认鼓机"
                        },
                    )
                } else {
                    (
                        "default-instrument",
                        if part.track_reused {
                            "复用轨补默认内置乐器"
                        } else {
                            "默认乐器"
                        },
                    )
                };
                ops.push(Op::InsertDevice {
                    track_id: part.track_id,
                    slot_index: 0,
                    device,
                });
                sound_sources.push(sound_source_record(
                    part.track_id,
                    kind,
                    Some(device_id),
                    detail,
                ));
            }
        }
    }
    for part in &part_plans {
        ops.push(Op::AddClipPlacement {
            track_id: part.track_id,
            placement: ClipPlacement {
                id: part.placement_id,
                clip_id: part.clip_id,
                start_tick,
                duration_ticks: span,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        });
    }
    let existing_nodes: std::collections::BTreeSet<EntityId> =
        project.routing_graph.nodes.iter().copied().collect();
    let mut added_routing_nodes: Vec<EntityId> = part_plans
        .iter()
        .map(|part| part.track_id)
        .filter(|id| !existing_nodes.contains(id))
        .collect();
    if !existing_nodes.contains(&bus) {
        added_routing_nodes.push(bus);
    }
    for node in &added_routing_nodes {
        ops.push(Op::AddRoutingNode { node: *node });
    }
    let routed_to_bus: std::collections::BTreeSet<EntityId> = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.destination_node == bus && edge.kind == RoutingKind::TrackToBus)
        .map(|edge| edge.source_node)
        .collect();
    for part in &part_plans {
        if routed_to_bus.contains(&part.track_id) {
            continue;
        }
        ops.push(Op::ConnectRouting {
            edge: RoutingEdge {
                id: part.edge_id,
                source_node: part.track_id,
                destination_node: bus,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        });
    }

    let op_kinds: Vec<&str> = ops.iter().map(Op::name).collect();
    let unwired = unwired_for_section_op_kinds(&op_kinds);

    let mut simulated = project.clone();
    Op::Batch {
        ops: ops.clone(),
        description: format!("propose_section {section_name}"),
    }
    .apply(&mut simulated)
    .map_err(|error| BuildFault::Model {
        context: "章节骨架模拟",
        error,
    })?;
    simulated.validate().map_err(|error| BuildFault::Model {
        context: "章节骨架校验",
        error,
    })?;

    Ok(SectionPlan {
        section_id,
        start_tick,
        end_tick,
        ticks_per_bar,
        part_track_ids: part_plans.iter().map(|part| part.track_id).collect(),
        part_clip_ids: part_plans.iter().map(|part| part.clip_id).collect(),
        placement_ids: part_plans.iter().map(|part| part.placement_id).collect(),
        routing_edge_ids: part_plans.iter().map(|part| part.edge_id).collect(),
        added_routing_nodes,
        ops,
        sound_sources,
        unwired,
        resolved_params,
        warnings,
        simulated: Some(simulated),
    })
}

/// 一组 op 的**派生摘要**（`dryRun` 预览与真调用响应共用同一份形状）。
#[must_use]
pub fn summarize_ops(ops: &[Op]) -> Value {
    let mut sections: Vec<Value> = Vec::new();
    let mut tracks: Vec<Value> = Vec::new();
    let mut clip_pool_entries: Vec<Value> = Vec::new();
    let mut placements: Vec<Value> = Vec::new();
    let mut routing_nodes: Vec<Value> = Vec::new();
    let mut routing_edges: Vec<Value> = Vec::new();
    let mut note_count: usize = 0;
    summarize_into(
        ops,
        &mut sections,
        &mut tracks,
        &mut clip_pool_entries,
        &mut placements,
        &mut routing_nodes,
        &mut routing_edges,
        &mut note_count,
    );
    let mut kinds: Vec<Value> = Vec::new();
    collect_kinds(ops, &mut kinds);
    json!({
        "opCount": ops.len(),
        "opKinds": kinds,
        "noteCount": note_count,
        "sections": sections,
        "tracks": tracks,
        "clipPoolEntries": clip_pool_entries,
        "placements": placements,
        "routingNodes": routing_nodes,
        "routingEdges": routing_edges,
    })
}

/// T-FIX-1737：`Op::Batch` 拆包后逐条汇总，使提案内新建轨身份回到 `willCreate.tracks`。
#[allow(clippy::too_many_arguments)]
fn summarize_into(
    ops: &[Op],
    sections: &mut Vec<Value>,
    tracks: &mut Vec<Value>,
    clip_pool_entries: &mut Vec<Value>,
    placements: &mut Vec<Value>,
    routing_nodes: &mut Vec<Value>,
    routing_edges: &mut Vec<Value>,
    note_count: &mut usize,
) {
    for op in ops {
        match op {
            Op::Batch { ops: inner, .. } => summarize_into(
                inner,
                sections,
                tracks,
                clip_pool_entries,
                placements,
                routing_nodes,
                routing_edges,
                note_count,
            ),
            Op::SetSection {
                old_section: None,
                new_section,
                ..
            } => {
                sections.push(json!({
                    "id": new_section.id.to_canonical_string(),
                    "name": new_section.name,
                    "startTick": new_section.start_tick,
                    "endTick": new_section.end_tick,
                }));
            }
            Op::AddTrack { track, .. } => {
                tracks.push(json!({
                    "id": track.id.to_canonical_string(),
                    "name": track.name,
                    "kind": serde_json::to_value(track.kind).expect("单元枚举序列化不失败"),
                }));
            }
            Op::AddClip { clip } => {
                let notes = clip.content.notes().map_or(0, BTreeMap::len);
                *note_count += notes;
                clip_pool_entries.push(json!({
                    "id": clip.id.to_canonical_string(),
                    "name": clip.name,
                    "notes": notes,
                }));
            }
            Op::AddClipPlacement {
                track_id,
                placement,
            } => {
                placements.push(json!({
                    "id": placement.id.to_canonical_string(),
                    "trackId": track_id.to_canonical_string(),
                    "clipId": placement.clip_id.to_canonical_string(),
                    "startTick": placement.start_tick,
                    "durationTicks": placement.duration_ticks,
                }));
            }
            Op::AddRoutingNode { node } => {
                routing_nodes.push(Value::from(node.to_canonical_string()));
            }
            Op::ConnectRouting { edge } => {
                routing_edges.push(json!({
                    "id": edge.id.to_canonical_string(),
                    "sourceNode": edge.source_node.to_canonical_string(),
                    "destinationNode": edge.destination_node.to_canonical_string(),
                    "kind": serde_json::to_value(edge.kind).expect("单元枚举序列化不失败"),
                    "gainDb": edge.gain_db,
                }));
            }
            Op::AddNote { .. } => {
                *note_count += 1;
            }
            _ => {}
        }
    }
}

/// T-FIX-1737: deduplicated `opKinds` across Batch inner ops (first-seen order).
fn collect_kinds(ops: &[Op], out: &mut Vec<Value>) {
    for op in ops {
        match op {
            Op::Batch { ops: inner, .. } => collect_kinds(inner, out),
            other => {
                let name = other.name();
                if !out.iter().any(|v| v.as_str() == Some(name)) {
                    out.push(Value::from(name));
                }
            }
        }
    }
}
