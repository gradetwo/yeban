//! `yeban_query_project` 的**稀疏视图**与**分页** [MCP-TOOL-004]。

use serde_json::{Map, Value};

use yeban_model::YebanProjectV1;

use super::error::Fault;
use crate::tools::ErrorCode;

/// 允许的字段选择器（白名单；`snake_case` 与 `schemas/project.schema.json` 一致）。
pub const SELECTORS: [&str; 37] = [
    "id",
    "title",
    "author",
    "bpm",
    "schema_version",
    "min_reader_version",
    "writer_version",
    "rng_seed",
    "master_bus_track_id",
    "time_signature",
    "tempo_map",
    "time_signature_map",
    "key_signature",
    "audio_config",
    "transport",
    "metadata",
    "license",
    "attribution",
    "tracks",
    "track_order",
    "take_groups",
    "lyrics",
    "sections",
    "scenes",
    "clip_pool",
    "assets",
    "embedded_samples",
    "routing_graph",
    "tracks.id",
    "tracks.name",
    "tracks.kind",
    "tracks.devices",
    "tracks.sampler",
    "sections.name",
    "sections.timeline",
    "clip_pool.name",
    "clip_pool.full",
];

/// `limit` 缺省值。
pub const DEFAULT_LIMIT: u64 = 100;

/// `limit` 上限（超过则**夹紧**并在 `page.limitClamped` 里如实报告）。
pub const MAX_LIMIT: u64 = 1000;

/// 把 [`SELECTORS`] 转成 JSON 数组（`json!` 的数组字面只覆盖到 32 项）。
#[must_use]
fn selectors_value() -> Value {
    Value::Array(
        SELECTORS
            .iter()
            .map(|selector| Value::from(*selector))
            .collect(),
    )
}

/// `tools/list` 里 `yeban_query_project.fields.items` 的 schema（`#177` 坑⑩）。
#[must_use]
pub fn selector_items() -> Value {
    serde_json::json!({
        "type": "string",
        "enum": selectors_value(),
        "description": "字段选择器白名单 (与解析器的 SELECTORS 同一份常量); 不在枚举里的名字一律 `INVALID_FIELD_SELECTOR`",
    })
}

/// 一次解析并校验过的查询请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    /// 分页大小（已夹紧到 `1..=`[`MAX_LIMIT`]）。
    pub limit: u64,
    /// 分页偏移。
    pub offset: u64,
    /// 字段选择器（去重、保序；空表示"全量顶层视图"）。
    pub fields: Vec<String>,
    /// 调用方给的 `limit` 是否被夹紧。
    pub limit_clamped: bool,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            limit: DEFAULT_LIMIT,
            offset: 0,
            fields: Vec::new(),
            limit_clamped: false,
        }
    }
}

/// 从工具实参解析查询请求。
pub fn parse(arguments: &Map<String, Value>) -> Result<Query, Fault> {
    let mut query = Query::default();
    if let Some(limit) = read_limit(arguments)? {
        if limit > MAX_LIMIT {
            query.limit_clamped = true;
            query.limit = MAX_LIMIT;
        } else {
            query.limit = limit;
        }
    }
    if let Some(offset) = read_u64(arguments, "offset")? {
        query.offset = offset;
    }
    if let Some(value) = arguments.get("fields") {
        query.fields = parse_fields(value)?;
    }
    Ok(query)
}

/// 读 `limit`：下界是 **1**，不是 0。
fn read_limit(arguments: &Map<String, Value>) -> Result<Option<u64>, Fault> {
    const NAME: &str = "limit";
    let Some(value) = arguments.get(NAME) else {
        return Ok(None);
    };
    let expected = format!("1..={MAX_LIMIT}");
    match value.as_u64() {
        Some(number) if number >= 1 => Ok(Some(number)),
        Some(number) => Err(fault_json!(invalid_param, format!(
                "`{NAME}` 必须是 {expected} 的整数（要空结果请用 offset 越界）, 实际收到 {number}"
            ), "parameter": NAME, "expected": expected, "received": number)),
        None => Err(
            fault_json!(invalid_param, format!("`{NAME}` 必须是 {expected} 的整数, 实际收到 {value}"), "parameter": NAME, "expected": expected, "received": value),
        ),
    }
}

/// 读一个非负整数参数（负数与溢出都拒绝，而不是静默当 0）。
fn read_u64(arguments: &Map<String, Value>, name: &str) -> Result<Option<u64>, Fault> {
    let Some(value) = arguments.get(name) else {
        return Ok(None);
    };
    if let Some(number) = value.as_u64() {
        return Ok(Some(number));
    }
    Err(Fault::invalid_param_msg(format!(
        "`{name}` 必须是非负整数, 实际收到 {value}"
    )))
}

/// 校验并归一化字段选择器（去重、保序）。
fn parse_fields(value: &Value) -> Result<Vec<String>, Fault> {
    let Value::Array(items) = value else {
        return Err(
            fault_json!(domain_with_data, ErrorCode::InvalidFieldSelector, "`fields` 必须是字符串数组", "received": value.clone()),
        );
    };
    let mut fields: Vec<String> = Vec::new();
    for item in items {
        let Some(name) = item.as_str() else {
            return Err(
                fault_json!(domain_with_data, ErrorCode::InvalidFieldSelector, format!("`fields` 的元素必须是字符串, 实际收到 {item}"), "availableSelectors": selectors_value()),
            );
        };
        if !SELECTORS.contains(&name) {
            return Err(
                fault_json!(domain_with_data, ErrorCode::InvalidFieldSelector, format!("未知字段选择器 `{name}`"), "unknown": name, "availableSelectors": selectors_value()),
            );
        }
        if !fields.iter().any(|known| known == name) {
            fields.push(name.to_owned());
        }
    }
    Ok(fields)
}

/// `clip_pool` 的默认摘要：每个片段只给身份、名字、类型、音符数与末端 tick。
fn clip_pool_summary(project: &YebanProjectV1) -> Value {
    let mut out = Map::new();
    for (id, entry) in &project.clip_pool {
        let (kind, note_count, end_tick) = match &entry.content {
            yeban_model::project::ClipContent::Midi { notes } => (
                "midi",
                notes.len(),
                notes
                    .values()
                    .map(|note| note.start_tick.saturating_add(note.duration_ticks))
                    .max()
                    .unwrap_or(0),
            ),
            yeban_model::project::ClipContent::Audio { .. } => ("audio", 0, 0),
        };
        out.insert(
            id.to_canonical_string(),
            serde_json::json!({
                "id": id.to_canonical_string(),
                "name": entry.name,
                "kind": kind,
                "noteCount": note_count,
                "endTick": end_tick,
            }),
        );
    }
    Value::Object(out)
}

/// 返回 `data`：`{project, entities, page}`。
pub fn data(project: &YebanProjectV1, query: &Query) -> Result<Value, Fault> {
    let index = entity_index(project);
    let total = index.len();
    let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
    let start = usize::try_from(query.offset)
        .unwrap_or(usize::MAX)
        .min(total);
    let end = start.saturating_add(limit).min(total);
    let page = index
        .get(start..end)
        .map_or_else(Vec::new, <[Value]>::to_vec);

    let mut root = Map::new();
    root.insert("project".to_owned(), project_view(project, &query.fields)?);
    root.insert("entities".to_owned(), Value::Array(page));
    root.insert(
        "page".to_owned(),
        serde_json::json!({
            "limit": query.limit,
            "offset": query.offset,
            "total": total,
            "returned": end.saturating_sub(start),
            "hasMore": end < total,
            "limitClamped": query.limit_clamped,
        }),
    );
    Ok(Value::Object(root))
}

/// 与 `YebanProjectV1` 顶层字段逐字一致但跳过 `clip_pool` 的借用序列化视图：
/// 避免 `yeban_get_project` 在不需要 `clip_pool.full` 时把十万音符整树转成 `serde_json::Value` 再丢弃。
#[derive(serde::Serialize)]
struct ProjectViewShallow<'a> {
    schema_version: u32,
    min_reader_version: u32,
    writer_version: &'a str,
    id: yeban_model::ids::EntityId,
    title: &'a str,
    author: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    license: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: &'a Option<String>,
    bpm: f64,
    tempo_map: &'a std::collections::BTreeMap<u64, f64>,
    time_signature: yeban_model::TimeSignature,
    time_signature_map: &'a std::collections::BTreeMap<u64, yeban_model::TimeSignature>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_signature: &'a Option<yeban_model::KeySignature>,
    audio_config: &'a yeban_model::project::ProjectAudioConfig,
    rng_seed: u64,
    metadata: &'a yeban_model::project::ProjectMetadata,
    transport: &'a yeban_model::project::TransportConfig,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    markers: &'a Vec<yeban_model::project::PlaybackMarker>,
    sections: &'a std::collections::BTreeMap<yeban_model::ids::EntityId, yeban_model::SectionV3>,
    tracks: &'a std::collections::BTreeMap<yeban_model::ids::EntityId, yeban_model::TrackV3>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    track_order: &'a Vec<yeban_model::ids::EntityId>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    take_groups:
        &'a std::collections::BTreeMap<yeban_model::ids::EntityId, yeban_model::project::TakeGroup>,
    master_bus_track_id: yeban_model::ids::EntityId,
    routing_graph: &'a yeban_model::RoutingGraph,
    scenes: &'a std::collections::BTreeMap<yeban_model::ids::EntityId, yeban_model::SceneV3>,
    assets: &'a std::collections::BTreeMap<yeban_model::AssetHash, yeban_model::AssetMetadata>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    embedded_samples: &'a std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lyrics: &'a Vec<yeban_model::lyrics::LyricLine>,
    #[serde(flatten, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    unknown_fields: &'a std::collections::BTreeMap<String, Value>,
}

/// 稀疏视图：`fields` 为空时是工程的**稀疏顶层视图**（`clip_pool` 只给摘要）。
pub fn project_view(project: &YebanProjectV1, fields: &[String]) -> Result<Value, Fault> {
    // 穷举解构 `YebanProjectV1`，确保未来新增字段时编译期强制同步 `ProjectViewShallow`。
    let YebanProjectV1 {
        schema_version,
        min_reader_version,
        writer_version,
        id,
        title,
        author,
        license,
        attribution,
        bpm,
        tempo_map,
        time_signature,
        time_signature_map,
        key_signature,
        audio_config,
        rng_seed,
        metadata,
        transport,
        markers,
        sections,
        tracks,
        track_order,
        take_groups,
        master_bus_track_id,
        routing_graph,
        scenes,
        clip_pool: _,
        assets,
        embedded_samples,
        lyrics,
        unknown_fields,
    } = project;
    let shallow = ProjectViewShallow {
        schema_version: *schema_version,
        min_reader_version: *min_reader_version,
        writer_version,
        id: *id,
        title,
        author,
        license,
        attribution,
        bpm: *bpm,
        tempo_map,
        time_signature: *time_signature,
        time_signature_map,
        key_signature,
        audio_config,
        rng_seed: *rng_seed,
        metadata,
        transport,
        markers,
        sections,
        tracks,
        track_order,
        take_groups,
        master_bus_track_id: *master_bus_track_id,
        routing_graph,
        scenes,
        assets,
        embedded_samples,
        lyrics,
        unknown_fields,
    };
    let mut object = match serde_json::to_value(&shallow)
        .map_err(|error| Fault::io_msg(format!("序列化工程视图失败: {error}")))?
    {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    object.insert(
        "nonMasterTrackCount".to_owned(),
        serde_json::json!(
            project
                .tracks
                .values()
                .filter(|track| track.kind != yeban_model::TrackKind::Master)
                .count()
        ),
    );
    object.insert("clip_pool".to_owned(), clip_pool_summary(project));
    add_placement_id_aliases(&mut object);
    if fields.is_empty() {
        return Ok(Value::Object(object));
    }
    let mut out = Map::new();
    for selector in fields {
        match selector.split_once('.') {
            None => {
                if let Some(value) = object.get(selector) {
                    out.insert(selector.clone(), value.clone());
                } else {
                    out.insert(selector.clone(), Value::Null);
                }
            }
            Some(("clip_pool", "full")) => {
                let full_pool = serde_json::to_value(&project.clip_pool)
                    .map_err(|error| Fault::io_msg(format!("序列化片段池视图失败: {error}")))?;
                out.insert("clip_pool".to_owned(), full_pool);
            }
            Some(("sections", "timeline")) => {
                out.insert(
                    "sections".to_owned(),
                    object.get("sections").cloned().unwrap_or(Value::Null),
                );
                let mut timeline: Vec<Value> = Vec::with_capacity(project.sections.len());
                for section in project.sections.values() {
                    timeline.push(serde_json::to_value(section).map_err(|error| {
                        Fault::io_msg(format!("序列化段落时间轴视图失败: {error}"))
                    })?);
                }
                timeline.sort_by(|left, right| {
                    let key = |entry: &Value| {
                        (
                            entry["start_tick"].as_u64().unwrap_or_default(),
                            entry["id"].as_str().unwrap_or_default().to_owned(),
                        )
                    };
                    key(left).cmp(&key(right))
                });
                out.insert("sectionsTimeline".to_owned(), Value::Array(timeline));
            }
            Some(("tracks", "sampler")) => {
                let mut merged = out
                    .get("tracks")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let Some(Value::Object(collection)) = object.get("tracks") {
                    for (key, entry) in collection {
                        let sampler = entry
                            .as_object()
                            .and_then(|entry| entry.get("sampler"))
                            .cloned()
                            .unwrap_or(Value::Null);
                        let mut record = merged
                            .get(key)
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        record.insert("sampler".to_owned(), sampler);
                        merged.insert(key.clone(), Value::Object(record));
                    }
                }
                out.insert("tracks".to_owned(), Value::Object(merged));
            }
            Some((root, leaf)) => {
                let collected = match object.get(root) {
                    Some(Value::Object(inner)) if inner.contains_key(leaf) => {
                        let mut merged = out
                            .get(root)
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        merged.insert(leaf.to_owned(), inner[leaf].clone());
                        merged
                    }
                    Some(Value::Object(collection)) => {
                        let mut merged = out
                            .get(root)
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        for (key, entry) in collection {
                            let Some(leaf_value) =
                                entry.as_object().and_then(|entry| entry.get(leaf))
                            else {
                                continue;
                            };
                            let mut record = merged
                                .get(key)
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            record.insert(leaf.to_owned(), leaf_value.clone());
                            merged.insert(key.clone(), Value::Object(record));
                        }
                        merged
                    }
                    _ => Map::new(),
                };
                out.insert(root.to_owned(), Value::Object(collected));
            }
        }
    }
    Ok(Value::Object(out))
}

/// 给查询视图里每条摆放对象补 `placement_id`（= `id` 的别名）。
fn add_placement_id_aliases(object: &mut Map<String, Value>) {
    let Some(Value::Object(tracks)) = object.get_mut("tracks") else {
        return;
    };
    for track in tracks.values_mut() {
        let Some(Value::Object(clips)) = track.get_mut("clips") else {
            continue;
        };
        for clip in clips.values_mut() {
            let Some(id) = clip.get("id").cloned() else {
                continue;
            };
            if let Some(clip) = clip.as_object_mut() {
                clip.insert("placement_id".to_owned(), id);
            }
        }
    }
}

/// 实体索引：确定性顺序（`tracks` → `sections` → `scenes` → `clip_pool`，组内按身份升序）。
#[must_use]
pub fn entity_index(project: &YebanProjectV1) -> Vec<Value> {
    let mut index = Vec::with_capacity(
        project.tracks.len()
            + project.sections.len()
            + project.scenes.len()
            + project.clip_pool.len(),
    );
    let mut push = |kind: &str, id: String, name: &str, extra: Option<(&str, Value)>| {
        let mut record = Map::new();
        record.insert("kind".to_owned(), Value::from(kind));
        record.insert("id".to_owned(), Value::from(id));
        record.insert("name".to_owned(), Value::from(name));
        if let Some((key, value)) = extra {
            record.insert(key.to_owned(), value);
        }
        index.push(Value::Object(record));
    };
    for (id, track) in &project.tracks {
        push(
            "track",
            id.to_canonical_string(),
            &track.name,
            Some(("trackKind", Value::from(format!("{:?}", track.kind)))),
        );
    }
    for (id, section) in &project.sections {
        push("section", id.to_canonical_string(), &section.name, None);
    }
    for (id, scene) in &project.scenes {
        push("scene", id.to_canonical_string(), &scene.name, None);
    }
    for (id, clip) in &project.clip_pool {
        push("clip", id.to_canonical_string(), &clip.name, None);
    }
    index
}
