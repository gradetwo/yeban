//! "从零建一个可渲染的工程"—— `yeban_open_project` 的 **`create: true`** 分支

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};
use yeban_model::project::{MAX_BPM, MIN_BPM};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, Op, RoutingEdge,
    RoutingGraph, RoutingKind, TimeSignature, TrackKind, TrackV3, YebanProjectV1,
};

use yeban_model::ids::bounded_echo;

use super::error::{Fault, bounded_echo_text, bounded_value_echo};
use super::ids::deterministic_id;
use super::section_build;

/// 本能力的规范 ID（只用于响应 `data` 与台账的注记，**不新增工具 ID**）。
pub const SPEC_ID: &str = "MCP-TOOL-001";

/// 默认轨道数（1 条 MIDI 轨 + 模板自带的主总线）。
pub const DEFAULT_TRACK_COUNT: u64 = 1;

/// `trackCount` 的上限。
pub const MAX_TRACK_COUNT: u64 = section_build::MAX_PARTS as u64;

/// 默认种子音符：`(音高, 时值 tick)` —— C4 D4 E4 G4，各 1 拍（960 PPQ）。
pub const DEFAULT_SEED_NOTES: [(u8, u64); 4] = [(60, 960), (62, 960), (64, 960), (67, 960)];

/// `create: true` 时的**拍号**实参名（`arguments.timeSignature`，可选；缺省 = `4/4`）。
pub const TIME_SIGNATURE_PARAM: &str = "timeSignature";

/// 文本形拍号的最长合法长度（字符数，T-FIX-2021104）：分子 1..=32、
/// 分母 ∈ {1,2,4,8,16,32}，规范形最长 `"32/32"` = 5。schema 的
/// `maxLength` 与解析前长度门共用这一份定义；超长在解析前响亮拒绝，
/// 错误回显另经 `bounded_echo` 截断，detail 不随入参线性放大。
pub const MAX_TIME_SIGNATURE_TEXT_CHARS: usize = 5;

/// `create: true` 时的**可选最小内容**。
#[derive(Clone, Debug, PartialEq)]
pub struct CreateConfig {
    /// 工程标题（空串 ⇒ 模型默认 `Untitled`）。
    pub title: String,
    /// 速度（BPM）。`None` ⇒ 模型默认 120。
    pub bpm: Option<f64>,
    /// 拍号（缺省 `4/4` = 模型默认）。
    pub time_signature: TimeSignature,
    /// MIDI 轨道数（`0..=MAX_TRACK_COUNT`，默认 1；`0` = 只建 Master 轨的空工程，
    pub track_count: u64,
    /// 第一个片段的名字（默认 `Motif`）。
    pub clip_name: String,
    /// 种子音符 `(音高 0..=127, 时值 tick >= 1)`；缺省 ⇒ 默认四个音，
    pub notes: Vec<(u8, u64)>,
    /// 与 `notes` 等长的可选 `(startTick, velocity)` 覆盖项。
    pub note_overrides: Vec<(Option<u64>, Option<u8>)>,
    /// 种子采样器：SFZ 路径（可选；缺省不绑）。有值 ⇒ **只绑第一条种子轨**（Track 1），
    pub sampler: Option<String>,
    /// Whether created seed tracks start muted (`seed.muted`, default `false`).
    pub muted: bool,
}

impl Default for CreateConfig {
    fn default() -> Self {
        Self {
            title: String::new(),
            bpm: None,
            time_signature: TimeSignature::default(),
            track_count: DEFAULT_TRACK_COUNT,
            clip_name: "Motif".to_owned(),
            notes: DEFAULT_SEED_NOTES.to_vec(),
            note_overrides: Vec::new(),
            sampler: None,
            muted: false,
        }
    }
}

/// 一次建工程的结果（文档 + 它的一份可复算描述）。
#[derive(Clone, Debug, PartialEq)]
pub struct CreatedProject {
    /// 已通过 `validate()` 的工程文档。
    pub project: YebanProjectV1,
    /// 主总线音轨身份（**非 nil**，且在 `routing_graph.nodes` 里）。
    pub master_bus_track_id: EntityId,
    /// 内容改动批次的规范描述（`AddClip` / `AddClipPlacement` / `AddRoutingNode` /
    pub ops: Vec<Op>,
    /// 种子音轨身份（模板建出的内容轨，**不含**主总线），按创建顺序；
    pub seed_track_ids: Vec<EntityId>,
}

/// 解析拍号实参（`arguments.timeSignature` / `ops[].timeSignature`，可选；
pub fn parse_time_signature(value: Option<&Value>) -> Result<TimeSignature, Fault> {
    let Some(value) = value else {
        return Ok(TimeSignature::default());
    };
    let signature = match value {
        Value::String(text) => parse_time_signature_text(text)?,
        Value::Object(object) => parse_time_signature_object(object)?,
        other => {
            return Err(invalid(&format!(
                "`timeSignature` 必须是 \"N/D\" 文本 (例: \"3/4\") 或对象 {{\"numerator\":3,\"denominator\":4}}; 实际 `{}`",
                bounded_value_echo(other)
            )));
        }
    };
    signature
        .validate()
        .map_err(|error| super::error::from_model("拍号校验", &error))?;
    Ok(signature)
}

/// 解析 `"N/D"` 文本形状的拍号。
fn parse_time_signature_text(text: &str) -> Result<TimeSignature, Fault> {
    let actual_length = text.chars().count();
    if actual_length > MAX_TIME_SIGNATURE_TEXT_CHARS {
        return Err(fault_json!(
            invalid_param,
            format!(
                "`timeSignature` 文本形最长 {MAX_TIME_SIGNATURE_TEXT_CHARS} 字符 (例: \"32/32\"), 实际 {actual_length} 字符: `{}`",
                bounded_echo(text)
            ),
            "reason": "timeSignatureTooLong",
            "field": TIME_SIGNATURE_PARAM,
            "maxLength": MAX_TIME_SIGNATURE_TEXT_CHARS,
            "actualLength": actual_length,
            "received": bounded_echo(text),
        ));
    }
    let (numerator, denominator) = text.split_once('/').ok_or_else(|| {
        invalid(&format!(
            "`timeSignature` 必须是 \"N/D\" 文本 (例: \"3/4\") 或对象 {{\"numerator\":3,\"denominator\":4}}, 实际 `{}`",
            bounded_echo(text)
        ))
    })?;
    Ok(TimeSignature {
        numerator: time_signature_part(numerator, "分子")?,
        denominator: time_signature_part(denominator, "分母")?,
    })
}

/// 解析 `{numerator, denominator}` 对象形状的拍号（`yeban_query_project` 的回读形状）。
fn parse_time_signature_object(object: &Map<String, Value>) -> Result<TimeSignature, Fault> {
    const KEYS: [&str; 2] = ["numerator", "denominator"];
    let unknown: Vec<&str> = object
        .keys()
        .filter(|key| !KEYS.contains(&key.as_str()))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(invalid(&format!(
            "`timeSignature` 对象只接受 numerator/denominator, 未知键: {}; 例: {{\"numerator\":3,\"denominator\":4}}",
            bounded_echo_text(&unknown)
        )));
    }
    Ok(TimeSignature {
        numerator: time_signature_object_part(object, "numerator", "分子")?,
        denominator: time_signature_object_part(object, "denominator", "分母")?,
    })
}

/// 对象形状的一半：键必须存在且是装得进 `u8` 的非负整数。
fn time_signature_object_part(
    object: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<u8, Fault> {
    let value = object.get(key).ok_or_else(|| {
        invalid(&format!(
            "`timeSignature` 对象缺少 {key} (例: {{\"numerator\":3,\"denominator\":4}})"
        ))
    })?;
    let raw = value.as_u64().ok_or_else(|| {
        invalid(&format!(
            "`timeSignature` 对象的 {key} 必须是十进制整数 (例: {{\"numerator\":3,\"denominator\":4}}), 实际 `{}`",
            bounded_value_echo(value)
        ))
    })?;
    u8::try_from(raw).map_err(|_| {
        fault_json!(out_of_range, format!("`timeSignature` 的{label}超出 8 位无符号整数范围: {raw}"), "component": label, "value": raw)
    })
}

/// 拍号的一半：十进制整数，且装得进 `u8`。
fn time_signature_part(text: &str, label: &str) -> Result<u8, Fault> {
    // ISS-MXVAXMSZ-E06AF6: reject leading '+' or non-digit bytes that `str::parse::<u64>` accepts.
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(&format!(
            "`timeSignature` 的{label}必须是纯数字十进制整数, 实际 `{}`",
            bounded_echo(text)
        )));
    }
    let raw = text.parse::<u64>().map_err(|_| {
        invalid(&format!(
            "`timeSignature` 的{label}必须是十进制整数, 实际 `{}`",
            bounded_echo(text)
        ))
    })?;
    u8::try_from(raw).map_err(|_| {
        fault_json!(out_of_range, format!("`timeSignature` 的{label}超出 8 位无符号整数范围: {raw}"), "component": label, "value": raw)
    })
}

// 字符口径只定义在 `yeban_model::display_name` 一处（T-FIX-2020681）。
use yeban_model::display_name::{
    has_visible_base, is_invisible_or_control, normalize_display_name,
};

/// 解析 `create: true` 的可选实参。
pub fn parse_config(
    title: Option<&Value>,
    bpm: Option<&Value>,
    time_signature: Option<&Value>,
    track_count: Option<&Value>,
    clip_name: Option<&Value>,
    notes: Option<&Value>,
    sampler: Option<&Value>,
) -> Result<CreateConfig, Fault> {
    let mut config = CreateConfig::default();
    if let Some(value) = title {
        let text = value
            .as_str()
            .ok_or_else(|| invalid("`title` must be a string"))?;
        // T-FIX-2020284：空串 = 模型默认 `Untitled`（保留），但纯空白、含
        // 控制/零宽字符或无可见基字（纯组合标记，T-FIX-2020681）的标题
        // 不得静默落盘（与 seed.clipName 同口径）；落盘取 NFC 规范形。
        if (!text.is_empty() && !has_visible_base(text))
            || text.chars().any(is_invisible_or_control)
        {
            return Err(fault_json!(
                invalid_param,
                "title must not be whitespace-only, contain control/zero-width characters, or consist only of combining marks without a visible base character".to_owned(),
                "reason": "parameterMustBeNonEmpty",
                "field": "title",
            ));
        }
        // T-FIX-2020655：创建标题与 setTitle 共用同一长度守卫（注册表
        // 顶层参数上限之外，领域层不留绕过）。长度按原始输入码点判
        // （T-FIX-2021216），先于 NFC 归一化，与 setTitle 同口径。
        super::notes::reject_name_too_long(text, "title", "title")?;
        config.title = normalize_display_name(text);
    }
    if let Some(value) = clip_name {
        let name = value
            .as_str()
            .ok_or_else(|| invalid("`seed.clipName` 必须是字符串"))?;
        if !has_visible_base(name) || name.chars().any(is_invisible_or_control) {
            return Err(fault_json!(
                invalid_param,
                "seed.clipName must not be empty, whitespace-only, contain control/zero-width characters, or consist only of combining marks without a visible base character".to_owned(),
                "reason": "parameterMustBeNonEmpty",
                "field": "seed.clipName",
            ));
        }
        super::notes::reject_name_too_long(name, "seed.clipName", "clip name")?;
        config.clip_name = normalize_display_name(name);
    }
    if let Some(value) = bpm {
        let bpm = value.as_f64().ok_or_else(|| invalid("`bpm` 必须是数字"))?;
        if !bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(&bpm) {
            return Err(invalid(&format!(
                "`bpm` 必须在 {MIN_BPM}..={MAX_BPM}, 实际 {bpm}"
            )));
        }
        config.bpm = Some(bpm);
    }
    config.time_signature = parse_time_signature(time_signature)?;
    if let Some(value) = track_count {
        let count = value
            .as_u64()
            .ok_or_else(|| invalid("`seed.trackCount` 必须是非负整数"))?;
        if count > MAX_TRACK_COUNT {
            return Err(invalid(&format!(
                "`seed.trackCount` 必须在 0..={MAX_TRACK_COUNT}, 实际 {count}"
            )));
        }
        config.track_count = count;
    }
    if let Some(value) = sampler {
        let text = value
            .as_str()
            .ok_or_else(|| invalid("`seed.sampler` 必须是字符串"))?;
        config.sampler = Some(super::notes::validate_sampler_path(
            "seed.sampler",
            text,
            "trackSamplerMustBeNonEmptyString",
        )?);
    }
    if let Some(value) = notes {
        let array = value
            .as_array()
            .ok_or_else(|| invalid("`seed.notes` 必须是数组"))?;
        if config.track_count == 0 && !array.is_empty() {
            return Err(invalid(
                "seed.notes requires seed.trackCount >= 1 (cannot attach notes with zero tracks)",
            ));
        }
        let mut parsed: Vec<(u8, u64)> = Vec::with_capacity(array.len());
        let mut overrides: Vec<(Option<u64>, Option<u8>)> = Vec::with_capacity(array.len());
        for (index, entry) in array.iter().enumerate() {
            let object = entry
                .as_object()
                .ok_or_else(|| invalid(&format!("`seed.notes[{index}]` 必须是对象")))?;
            let pitch = object
                .get("pitch")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid(&format!("`seed.notes[{index}].pitch` 必须是非负整数")))?;
            if pitch > 127 {
                return Err(invalid(&format!(
                    "`seed.notes[{index}].pitch` 必须在 0..=127, 实际 {pitch}"
                )));
            }
            let duration = match object.get("durationTicks") {
                None => PPQ,
                Some(raw) => {
                    let val = raw.as_u64().ok_or_else(|| {
                        invalid(&format!(
                            "seed.notes[{index}].durationTicks must be a positive integer"
                        ))
                    })?;
                    if val == 0 {
                        return Err(invalid(&format!(
                            "`seed.notes[{index}].durationTicks` 必须 >= 1"
                        )));
                    }
                    val
                }
            };
            let start_tick = match object.get("startTick") {
                None => None,
                Some(raw) => Some(raw.as_u64().ok_or_else(|| {
                    invalid(&format!(
                        "seed.notes[{index}].startTick must be a non-negative integer"
                    ))
                })?),
            };
            let velocity = match object.get("velocity") {
                None => None,
                Some(raw) => {
                    let val = raw.as_u64().ok_or_else(|| {
                        invalid(&format!(
                            "seed.notes[{index}].velocity must be an integer in 1..=127"
                        ))
                    })?;
                    if !(1..=127).contains(&val) {
                        return Err(invalid(&format!(
                            "seed.notes[{index}].velocity must be in 1..=127, got {val}"
                        )));
                    }
                    Some(u8::try_from(val).unwrap_or(100))
                }
            };
            parsed.push((u8::try_from(pitch).unwrap_or(u8::MAX), duration));
            overrides.push((start_tick, velocity));
        }
        config.notes = parsed;
        config.note_overrides = overrides;
    }
    if config.track_count == 0 && config.sampler.is_some() {
        return Err(invalid(
            "`seed.trackCount=0` 时无种子轨可绑：`seed.sampler` 必须与至少一条种子轨同给（trackCount>=1）",
        ));
    }
    Ok(config)
}

/// 一拍（4/4 的一拍）= 一个四分音符 = `PPQ` tick。
const PPQ: u64 = yeban_model::PPQ;

/// ⭐ G6（审计 2026-10-27，`ADR-0026`）：种子 MIDI 轨的出厂电平（dBFS）。
const SEED_TRACK_VOLUME_DB: f32 = -12.0;

/// 从零构造一份"可渲染、可配器"的工程。
pub fn build(config: &CreateConfig, path: &Path) -> Result<CreatedProject, Fault> {
    build_with_clock(config, path, yeban_model::project::now_unix_ms)
}

/// [`build`] 的**可注入时钟**形态：`clock` 只在建模板文档时被读**恰好一次**。
pub fn build_with_clock(
    config: &CreateConfig,
    path: &Path,
    clock: impl FnOnce() -> u64,
) -> Result<CreatedProject, Fault> {
    let label = if config.title.is_empty() {
        path.display().to_string()
    } else {
        config.title.clone()
    };
    let master_id = deterministic_id(&format!("project:{label}:master"));
    let mut project = YebanProjectV1 {
        id: deterministic_id(&format!("project:id:{}:{}", config.title, path.display())),
        ..YebanProjectV1::default()
    };
    project.record_creation_time(clock());
    project.title = if config.title.is_empty() {
        project.title.clone()
    } else {
        config.title.clone()
    };
    if let Some(bpm) = config.bpm {
        project.bpm = bpm;
    }
    project.time_signature = config.time_signature;
    project.master_bus_track_id = master_id;
    project.tracks.insert(
        master_id,
        TrackV3 {
            id: master_id,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph = RoutingGraph {
        nodes: vec![master_id],
        edges: BTreeMap::new(),
    };

    let mut ops: Vec<Op> = Vec::new();
    let bar_ticks = section_build::ticks_per_bar(&project);
    let seed_volume_db = if config.track_count > 1 {
        let trim_db = -20.0 * (config.track_count as f32).log10();
        (((SEED_TRACK_VOLUME_DB + trim_db).max(-18.0)) * 100.0).round() / 100.0
    } else {
        SEED_TRACK_VOLUME_DB
    };
    let mut track_ids: Vec<EntityId> = Vec::new();
    for index in 0..config.track_count {
        let track_id = deterministic_id(&format!("project:{label}:track:{index}"));
        ops.push(Op::AddTrack {
            track: TrackV3 {
                id: track_id,
                name: format!("Track {}", index + 1),
                kind: TrackKind::Midi,
                volume_db: seed_volume_db,
                mute: config.muted,
                ..TrackV3::default()
            },
            index: None,
        });
        ops.push(Op::AddRoutingNode { node: track_id });
        ops.push(Op::ConnectRouting {
            edge: RoutingEdge {
                id: deterministic_id(&format!("project:{label}:edge:{index}")),
                source_node: track_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        });
        track_ids.push(track_id);
    }
    if let (Some(sampler), Some(first)) = (config.sampler.as_ref(), track_ids.first().copied()) {
        ops.push(Op::SetTrackSampler {
            track_id: first,
            old_sampler: None,
            new_sampler: Some(yeban_model::SamplerBinding {
                note_octave_override: None,
                path: yeban_model::sampler_path::normalize_sampler_path_for_storage(
                    &super::sample_roots::library_root(),
                    sampler,
                ),
            }),
        });
    }
    if !config.notes.is_empty() {
        for (track_index, track_id) in track_ids.iter().enumerate() {
            let clip_id = if track_index == 0 {
                deterministic_id(&format!("project:{label}:clip:0"))
            } else {
                deterministic_id(&format!("project:{label}:clip:{track_index}"))
            };
            let notes: BTreeMap<EntityId, MidiNote> = config
                .notes
                .iter()
                .enumerate()
                .map(|(index, (pitch, duration))| {
                    let id = if track_index == 0 {
                        deterministic_id(&format!("project:{label}:note:{index}"))
                    } else {
                        deterministic_id(&format!("project:{label}:note:{track_index}:{index}"))
                    };
                    let (start_override, vel_override) = config
                        .note_overrides
                        .get(index)
                        .copied()
                        .unwrap_or((None, None));
                    let start =
                        start_override.unwrap_or_else(|| (index as u64).saturating_mul(PPQ));
                    let mut note = MidiNote::new(id, start, *pitch, *duration);
                    if let Some(vel) = vel_override {
                        note.velocity = vel;
                    }
                    (id, note)
                })
                .collect();
            ops.push(Op::AddClip {
                clip: ClipPoolEntry {
                    id: clip_id,
                    name: config.clip_name.clone(),
                    content: ClipContent::Midi { notes },
                },
            });
            ops.push(Op::AddClipPlacement {
                track_id: *track_id,
                placement: ClipPlacement {
                    id: if track_index == 0 {
                        deterministic_id(&format!("project:{label}:placement:0"))
                    } else {
                        deterministic_id(&format!("project:{label}:placement:{track_index}"))
                    },
                    clip_id,
                    start_tick: 0,
                    duration_ticks: bar_ticks,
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
    }

    Op::Batch {
        ops: ops.clone(),
        description: format!("create project {label}"),
    }
    .apply(&mut project)
    .map_err(|error| super::error::from_model("新建工程的内容批次", &error))?;
    project
        .validate()
        .map_err(|error| super::error::from_model("新建工程的文档校验", &error))?;
    Ok(CreatedProject {
        project,
        master_bus_track_id: master_id,
        ops,
        seed_track_ids: track_ids,
    })
}

/// 建工程响应的 `data.seed` 载荷（**从文档里数出来的**读数，不是回抄参数）。
pub fn seed_summary(created: &CreatedProject, preflight_ok: bool) -> Result<Value, Fault> {
    let notes = created
        .project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(BTreeMap::len)
        .sum::<usize>();
    let placements = created
        .project
        .tracks
        .values()
        .map(|track| track.clips.len())
        .sum::<usize>();
    let mut seed_pitches: Vec<u8> = created
        .project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values().map(|note| note.pitch))
        .collect();
    seed_pitches.sort_unstable();
    let mut seed_tracks = Vec::with_capacity(created.seed_track_ids.len());
    let mut seed_clips = Vec::new();
    for track_id in &created.seed_track_ids {
        let track = created.project.tracks.get(track_id).ok_or_else(|| {
            Fault::track_not_found_msg(format!("新建工程的回执找不到种子轨 {track_id}"))
        })?;
        let track_id = track_id.to_canonical_string();
        seed_tracks.push(serde_json::json!({
            "trackId": track_id,
            "name": track.name,
        }));
        for placement in track.clips.values() {
            let clip = created
                .project
                .clip_pool
                .get(&placement.clip_id)
                .ok_or_else(|| {
                    Fault::clip_not_found_msg(format!(
                        "新建工程的种子摆放引用了不存在的片段 {}",
                        placement.clip_id
                    ))
                })?;
            seed_clips.push(serde_json::json!({
                "placementId": placement.id.to_canonical_string(),
                "clipId": placement.clip_id.to_canonical_string(),
                "trackId": track_id,
                "name": clip.name,
                "startTick": placement.start_tick,
                "durationTicks": placement.duration_ticks,
                "noteCount": clip.content.notes().map_or(0, BTreeMap::len),
            }));
        }
    }
    Ok(serde_json::json!({
        "template": if created
            .project
            .tracks
            .values()
            .any(|track| track.kind != TrackKind::Master)
        {
            "master-bus + one midi track"
        } else {
            "master-bus only"
        },
        "masterBusTrackId": created.master_bus_track_id.to_canonical_string(),
        "seedTrackIds": created
            .seed_track_ids
            .iter()
            .map(|id| id.to_canonical_string())
            .collect::<Vec<_>>(),
        "seedTracks": seed_tracks,
        "seedClips": seed_clips,
        "masterBusInRoutingGraph": created
            .project
            .routing_graph
            .nodes
            .contains(&created.master_bus_track_id),
        "trackCount": created
            .project
            .tracks
            .values()
            .filter(|track| track.kind != TrackKind::Master)
            .count(),
        "routingNodeCount": created.project.routing_graph.nodes.len(),
        "routingEdgeCount": created.project.routing_graph.edges.len(),
        "clipPoolCount": created.project.clip_pool.len(),
        "noteCount": notes,
        "seedNotes": seed_pitches,
        "placementCount": placements,
        "timeSignature": {
            "numerator": created.project.time_signature.numerator,
            "denominator": created.project.time_signature.denominator,
        },
        "ticksPerBar": section_build::ticks_per_bar(&created.project),
        "opKinds": created.ops.iter().map(Op::name).collect::<Vec<_>>(),
        "renderReady": notes > 0 && preflight_ok,
        "specId": SPEC_ID,
    }))
}

/// `INVALID_PARAMETER_RANGE` 的简写（`ADR-0001` D25 的 20 值联集里的既有码）。
fn invalid(message: &str) -> Fault {
    Fault::invalid_param_msg(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault_parts(fault: Fault) -> (String, Option<Value>) {
        match fault {
            Fault::Domain { message, data, .. } => (message, data),
            Fault::Impl { .. } => panic!("expected domain fault"),
        }
    }

    /// T-FIX-2021104: a huge text-form timeSignature is rejected before
    /// parsing with a bounded echo (the same parse path serves
    /// setTimeSignature, setTimeSignaturePoint and project creation),
    /// while the longest legal form still parses.
    #[test]
    fn huge_time_signature_text_rejected_with_bounded_echo() {
        let huge = "x".repeat(1_000_000);
        let (message, data) =
            fault_parts(parse_time_signature(Some(&Value::String(huge))).unwrap_err());
        assert!(message.len() < 512, "message {} bytes", message.len());
        assert!(message.contains("1000000"), "{message}");
        let data = data.expect("structured data");
        assert_eq!(data["reason"], "timeSignatureTooLong");
        assert_eq!(data["maxLength"], MAX_TIME_SIGNATURE_TEXT_CHARS);
        assert_eq!(data["actualLength"], 1_000_000);
        assert!(data["received"].as_str().expect("received").len() < 128);
        // Just over the cap (excess zero padding) is rejected too.
        assert!(parse_time_signature(Some(&Value::from("0004/0004"))).is_err());
        // Longest legal form and ordinary forms still parse.
        for text in ["32/32", "3/4", "04/04"] {
            assert!(
                parse_time_signature(Some(&Value::from(text))).is_ok(),
                "{text}"
            );
        }
    }

    /// T-FIX-2021104: sibling shapes on the same parse path (huge array,
    /// huge unknown object key, huge object-part value) also echo bounded.
    #[test]
    fn huge_time_signature_sibling_shapes_echo_bounded() {
        let huge = "y".repeat(100_000);
        for value in [
            Value::Array(vec![Value::String(huge.clone())]),
            serde_json::json!({ huge.clone(): 1 }),
            serde_json::json!({ "numerator": huge, "denominator": 4 }),
        ] {
            let (message, _) = fault_parts(parse_time_signature(Some(&value)).unwrap_err());
            assert!(message.len() < 1024, "message {} bytes", message.len());
        }
    }
}
