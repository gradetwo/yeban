//! `yeban_query_project` 的**稀疏视图**与**分页** [MCP-TOOL-004]。

use serde_json::{Map, Value};

use yeban_model::YebanProjectV1;

use super::error::Fault;
use crate::tools::ErrorCode;

/// 允许的字段选择器（白名单；`snake_case` 与 `schemas/project.schema.json` 一致）。
pub const SELECTORS: [&str; 47] = [
    "dirty",
    "activePath",
    "pendingProposals",
    "unreferencedAssets",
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
    "tempo_map_points",
    "time_signature_map",
    "time_signature_map_points",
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
    "markers",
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
    "tracks.mix",
    "placements.loop",
    "sections.name",
    "sections.timeline",
    "clip_pool.name",
    "clip_pool.full",
    "clip_pool.usage",
];

/// `limit` 缺省值。
pub const DEFAULT_LIMIT: u64 = 100;

/// `limit` 上限（超过则**夹紧**并在 `page.limitClamped` 里如实报告）。
pub const MAX_LIMIT: u64 = 1000;

/// `clipLimit` 缺省上限（`clip_pool` 摘要映射缺省也按此窗口化，避免默认视图全量倾倒）。
const DEFAULT_CLIP_LIMIT: usize = 50;
/// `clip_pool.full` 缺省 noteLimit 上限。
const DEFAULT_NOTE_LIMIT: usize = 500;
/// 默认视图内嵌 `routing_graph` 的规模阈值；超过则省略并列入 `omittedFields`。
const DEFAULT_ROUTING_GRAPH_MAX_ELEMENTS: usize = 64;
/// 默认视图内嵌 `assets` 的规模阈值；超过则省略并列入 `omittedFields`。
const DEFAULT_ASSETS_MAX_ENTRIES: usize = 64;
/// 默认视图内嵌 `embedded_samples` 的规模阈值；超过则省略并列入 `omittedFields`。
const DEFAULT_EMBEDDED_SAMPLES_MAX_ENTRIES: usize = 4;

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

/// MCP 列表统一排序面（T-FIX-2020322 / ISS-MY8FV4X3-79D4C4）：
/// `yeban_list_presets` 与 `yeban_query_project` 的 entities[] 共用同一组取值。
/// `created` 按 ULID 身份升序（ULID 时间有序，即创建序）；`default` 是各列表的既有顺序。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListSort {
    /// 既有顺序（entities 组序 / presets 发行表序），缺省。
    #[default]
    Default,
    /// 名称升序（大小写不敏感，同名按 id）。
    Name,
    /// 名称降序（大小写不敏感，同名按 id 升序）。
    NameDesc,
    /// kind 分组序（组内名称升序、同名按 id）。
    Kind,
    /// 创建序（ULID id 升序）。
    Created,
}

impl ListSort {
    /// 合法取值（与工具参数文档同源）。
    pub const ACCEPTED: [&str; 5] = ["default", "name", "nameDesc", "kind", "created"];

    /// 解析排序取值；未知值返回 `None`（调用方响亮拒绝，不静默当缺省）。
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "default" => Some(Self::Default),
            "name" => Some(Self::Name),
            "nameDesc" => Some(Self::NameDesc),
            "kind" => Some(Self::Kind),
            "created" => Some(Self::Created),
            _ => None,
        }
    }

    /// 回读用的规范拼写。
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Name => "name",
            Self::NameDesc => "nameDesc",
            Self::Kind => "kind",
            Self::Created => "created",
        }
    }
}

/// 枚举参数非法值的统一响亮拒绝（带合法集合）。
pub fn invalid_enum_param(name: &str, raw: &str, accepted: &[&str]) -> Fault {
    fault_json!(
        invalid_param,
        format!("`{name}` 只认 {}，实际收到 `{raw}`", accepted.join("/")),
        "field": name,
        "received": raw,
        "accepted": accepted,
    )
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
    /// 调用方给的 `noteLimit` 是否被夹紧到 `MAX_LIMIT`。
    pub note_limit_clamped: bool,
    /// 调用方给的 `clipLimit` 是否被夹紧到 `MAX_LIMIT`。
    pub clip_limit_clamped: bool,
    /// Optional clip filter for `clip_pool.full`.
    pub clip_id: Option<String>,
    /// Optional per-clip note page limit for `clip_pool.full`.
    pub note_limit: Option<u64>,
    /// Optional per-clip note page offset for `clip_pool.full`.
    pub note_offset: u64,
    /// Compact columnar note encoding (`[start, dur, pitch, vel, id]` or 4-tuple when `omit_note_ids`).
    pub compact: bool,
    /// Optional clip offset for `clip_pool.full`.
    pub clip_offset: u64,
    /// Optional clip page limit for `clip_pool.full`.
    pub clip_limit: Option<u64>,
    /// When `compact: true`, omit note ULIDs (`[start, dur, pitch, vel]`).
    pub omit_note_ids: bool,
    /// Optional keyset cursor ULID for `clip_pool.full` notes (strictly after this ID).
    pub note_after_id: Option<yeban_model::EntityId>,
    /// Optional keyset cursor ULID for `clip_pool.full` clips (strictly after this ID).
    pub clip_after_id: Option<yeban_model::EntityId>,
    /// Optional expected `stateRevision` for detecting mid-pagination mutations.
    pub snapshot_revision: Option<u64>,
    /// entities[] 排序（缺省旧组序）。
    pub sort: ListSort,
    /// 名称子串过滤（大小写不敏感；作用于 entities[] 与 tracks/clip_pool 映射）。
    pub name_query: Option<String>,
    /// entities kind 过滤：`track`/`section`/`scene`/`clip`。
    pub entity_kind: Option<String>,
    /// 轨道 kind 过滤：`Midi`/`Audio`/`AuxReturn`/`Master`（entities 只剩该类轨道）。
    pub track_kind: Option<String>,
    /// 片段 kind 过滤：`midi`/`audio`（entities 只剩该类片段）。
    pub clip_kind: Option<String>,
}

impl Query {
    /// 是否带任何列表过滤（决定 entities 是否走过滤路径与 page.total 口径）。
    #[must_use]
    pub fn has_list_filter(&self) -> bool {
        self.name_query.is_some()
            || self.entity_kind.is_some()
            || self.track_kind.is_some()
            || self.clip_kind.is_some()
    }
}

impl Default for Query {
    fn default() -> Self {
        Self {
            limit: DEFAULT_LIMIT,
            offset: 0,
            fields: Vec::new(),
            limit_clamped: false,
            note_limit_clamped: false,
            clip_limit_clamped: false,
            clip_id: None,
            note_limit: None,
            note_offset: 0,
            compact: false,
            clip_offset: 0,
            clip_limit: None,
            omit_note_ids: false,
            note_after_id: None,
            clip_after_id: None,
            snapshot_revision: None,
            sort: ListSort::Default,
            name_query: None,
            entity_kind: None,
            track_kind: None,
            clip_kind: None,
        }
    }
}

/// 从工具实参解析查询请求。
pub fn parse(arguments: &Map<String, Value>) -> Result<Query, Fault> {
    let mut query = Query::default();
    if let Some((limit, clamped)) = read_positive_limit(arguments, "limit")? {
        query.limit = limit;
        query.limit_clamped = clamped;
    }
    if let Some(offset) = read_u64(arguments, "offset")? {
        query.offset = offset;
    }
    if let Some(value) = arguments.get("fields") {
        query.fields = parse_fields(value)?;
    }
    if let Some(value) = arguments.get("clipId") {
        let Some(raw) = value.as_str() else {
            return Err(fault_json!(
                invalid_param,
                "clipId 必须是 26 位 ULID 字符串",
                "field": "clipId",
                "reason": "invalidClipIdType",
            ));
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(fault_json!(
                invalid_param,
                "clipId 不能为空字符串",
                "field": "clipId",
                "reason": "emptyClipId",
            ));
        }
        if trimmed.parse::<yeban_model::EntityId>().is_err() {
            return Err(fault_json!(
                invalid_param,
                format!("clipId `{trimmed}` 不是有效的 26 位 ULID"),
                "field": "clipId",
                "value": trimmed,
                "reason": "invalidClipIdFormat",
            ));
        }
        query.clip_id = Some(trimmed.to_owned());
    }
    if let Some((note_limit, clamped)) = read_positive_limit(arguments, "noteLimit")? {
        query.note_limit = Some(note_limit);
        query.note_limit_clamped = clamped;
    }
    if let Some(note_offset) = read_u64(arguments, "noteOffset")? {
        query.note_offset = note_offset;
    }
    if let Some(compact) = arguments.get("compact").and_then(Value::as_bool) {
        query.compact = compact;
    }
    if let Some(clip_offset) = read_u64(arguments, "clipOffset")? {
        query.clip_offset = clip_offset;
    }
    if let Some((clip_limit, clamped)) = read_positive_limit(arguments, "clipLimit")? {
        query.clip_limit = Some(clip_limit);
        query.clip_limit_clamped = clamped;
    }
    if let Some(omit_note_ids) = arguments.get("omitNoteIds").and_then(Value::as_bool) {
        query.omit_note_ids = omit_note_ids;
    }
    if let Some(raw) = arguments.get("noteAfterId") {
        let s = raw.as_str().ok_or_else(|| {
            fault_json!(invalid_param, "`noteAfterId` must be a 26-char ULID string", "field": "noteAfterId")
        })?;
        let id = s.trim().parse::<yeban_model::EntityId>().map_err(|_| {
            fault_json!(invalid_param, format!("`noteAfterId` `{s}` is not a valid ULID"), "field": "noteAfterId")
        })?;
        query.note_after_id = Some(id);
    }
    if let Some(raw) = arguments.get("clipAfterId") {
        let s = raw.as_str().ok_or_else(|| {
            fault_json!(invalid_param, "`clipAfterId` must be a 26-char ULID string", "field": "clipAfterId")
        })?;
        let id = s.trim().parse::<yeban_model::EntityId>().map_err(|_| {
            fault_json!(invalid_param, format!("`clipAfterId` `{s}` is not a valid ULID"), "field": "clipAfterId")
        })?;
        query.clip_after_id = Some(id);
    }
    if let Some(rev) = read_u64(arguments, "snapshotRevision")? {
        query.snapshot_revision = Some(rev);
    }
    if let Some(raw) = read_optional_string(arguments, "sort")? {
        query.sort = ListSort::parse(raw)
            .ok_or_else(|| invalid_enum_param("sort", raw, &ListSort::ACCEPTED))?;
    }
    if let Some(raw) = read_optional_string(arguments, "nameQuery")? {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            query.name_query = Some(trimmed.to_owned());
        }
    }
    if let Some(raw) = read_optional_string(arguments, "entityKind")? {
        const ACCEPTED: [&str; 4] = ["track", "section", "scene", "clip"];
        if !ACCEPTED.contains(&raw) {
            return Err(invalid_enum_param("entityKind", raw, &ACCEPTED));
        }
        query.entity_kind = Some(raw.to_owned());
    }
    if let Some(raw) = read_optional_string(arguments, "trackKind")? {
        const ACCEPTED: [&str; 4] = ["Midi", "Audio", "AuxReturn", "Master"];
        if !ACCEPTED.contains(&raw) {
            return Err(invalid_enum_param("trackKind", raw, &ACCEPTED));
        }
        query.track_kind = Some(raw.to_owned());
    }
    if let Some(raw) = read_optional_string(arguments, "clipKind")? {
        const ACCEPTED: [&str; 2] = ["midi", "audio"];
        if !ACCEPTED.contains(&raw) {
            return Err(invalid_enum_param("clipKind", raw, &ACCEPTED));
        }
        query.clip_kind = Some(raw.to_owned());
    }
    Ok(query)
}

/// 读可选字符串参数：键在场但类型不是字符串时响亮拒绝，不静默当缺省。
fn read_optional_string<'a>(
    arguments: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, Fault> {
    match arguments.get(name) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(other) => Err(fault_json!(
            invalid_param,
            format!("`{name}` 必须是字符串"),
            "field": name,
            "reason": "parameterMustBeString",
            "received": other.clone(),
        )),
    }
}

/// 读分页上限参数（`limit` / `noteLimit` / `clipLimit`）：下界是 **1**，不是 0；
/// 超过 `MAX_LIMIT` 夹紧到 `MAX_LIMIT` 并返回 `clamped=true`（由调用方回读）。
fn read_positive_limit(
    arguments: &Map<String, Value>,
    name: &str,
) -> Result<Option<(u64, bool)>, Fault> {
    let Some(value) = arguments.get(name) else {
        return Ok(None);
    };
    let expected = format!("1..={MAX_LIMIT}");
    match value.as_u64() {
        Some(number) if number >= 1 => Ok(Some((number.min(MAX_LIMIT), number > MAX_LIMIT))),
        Some(number) => Err(fault_json!(invalid_param, format!(
                "`{name}` 必须是 {expected} 的整数（要空结果请用 offset 越界）, 实际收到 {number}"
            ), "parameter": name, "expected": expected, "received": number)),
        None => Err(
            fault_json!(invalid_param, format!("`{name}` 必须是 {expected} 的整数, 实际收到 {value}"), "parameter": name, "expected": expected, "received": value),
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

/// `fields` 里所有 tracks 映射选择器（`tracks` 或 `tracks.*`）。
fn is_tracks_map_selector(selector: &str) -> bool {
    selector == "tracks" || selector.starts_with("tracks.")
}

/// 轻量 `clip_pool` 映射选择器（不含 `clip_pool.full`）。
fn is_lightweight_clip_selector(selector: &str) -> bool {
    matches!(selector, "clip_pool" | "clip_pool.name" | "clip_pool.usage")
}

fn track_matches_query(track: &yeban_model::TrackV3, needle: Option<&str>, query: &Query) -> bool {
    needle.is_none_or(|needle| name_matches(&track.name, needle))
        && query
            .track_kind
            .as_deref()
            .is_none_or(|want| want == format!("{:?}", track.kind))
}

/// 轻量片段映射的默认窗口上限；显式 `clipLimit` 优先，缺省固定最多 50 条。
fn lightweight_clip_limit(query: &Query) -> (u64, bool) {
    match query.clip_limit {
        Some(limit) => (limit, false),
        None => (DEFAULT_CLIP_LIMIT as u64, true),
    }
}

fn clip_matches_query(
    entry: &yeban_model::project::ClipPoolEntry,
    needle: Option<&str>,
    query: &Query,
) -> bool {
    needle.is_none_or(|needle| name_matches(&entry.name, needle))
        && query
            .clip_kind
            .as_deref()
            .is_none_or(|want| want == clip_kind_str(entry))
}

fn track_filtered_total(project: &YebanProjectV1, query: &Query) -> usize {
    if query.name_query.is_none() && query.track_kind.is_none() {
        return project.tracks.len();
    }
    let needle = query.name_query.as_deref().map(str::to_lowercase);
    project
        .tracks
        .values()
        .filter(|track| track_matches_query(track, needle.as_deref(), query))
        .count()
}

fn clip_filtered_total(project: &YebanProjectV1, query: &Query) -> usize {
    if query.name_query.is_none() && query.clip_kind.is_none() {
        return project.clip_pool.len();
    }
    let needle = query.name_query.as_deref().map(str::to_lowercase);
    project
        .clip_pool
        .values()
        .filter(|entry| clip_matches_query(entry, needle.as_deref(), query))
        .count()
}

fn track_window_entries<'a>(
    project: &'a YebanProjectV1,
    query: &Query,
) -> Vec<(&'a yeban_model::EntityId, &'a yeban_model::TrackV3)> {
    let needle = query.name_query.as_deref().map(str::to_lowercase);
    let skip = usize::try_from(query.offset).unwrap_or(usize::MAX);
    let take = usize::try_from(query.limit).unwrap_or(usize::MAX);
    project
        .tracks
        .iter()
        .filter(|(_, track)| track_matches_query(track, needle.as_deref(), query))
        .skip(skip)
        .take(take)
        .collect()
}

fn clip_filtered_after_total(project: &YebanProjectV1, query: &Query) -> usize {
    if query.name_query.is_none() && query.clip_kind.is_none() && query.clip_after_id.is_none() {
        return project.clip_pool.len();
    }
    let needle = query.name_query.as_deref().map(str::to_lowercase);
    project
        .clip_pool
        .iter()
        .filter(|(id, entry)| {
            clip_matches_query(entry, needle.as_deref(), query)
                && query.clip_after_id.is_none_or(|after| **id > after)
        })
        .count()
}

fn clip_window_entries<'a>(
    project: &'a YebanProjectV1,
    query: &Query,
) -> Vec<(
    &'a yeban_model::EntityId,
    &'a yeban_model::project::ClipPoolEntry,
)> {
    let needle = query.name_query.as_deref().map(str::to_lowercase);
    let (limit, _) = lightweight_clip_limit(query);
    let skip = usize::try_from(query.clip_offset).unwrap_or(usize::MAX);
    let take = usize::try_from(limit).unwrap_or(usize::MAX);
    project
        .clip_pool
        .iter()
        .filter(|(id, entry)| {
            clip_matches_query(entry, needle.as_deref(), query)
                && query.clip_after_id.is_none_or(|after| **id > after)
        })
        .skip(skip)
        .take(take)
        .collect()
}

fn track_window_bounds(project: &YebanProjectV1, query: &Query) -> (usize, usize, usize) {
    let total = track_filtered_total(project, query);
    let start = usize::try_from(query.offset)
        .unwrap_or(usize::MAX)
        .min(total);
    let end = start
        .saturating_add(usize::try_from(query.limit).unwrap_or(usize::MAX))
        .min(total);
    (total, start, end)
}

fn clip_window_bounds(
    project: &YebanProjectV1,
    query: &Query,
) -> (usize, usize, usize, usize, u64) {
    let total = clip_filtered_total(project, query);
    let window_total = clip_filtered_after_total(project, query);
    let (limit, _) = lightweight_clip_limit(query);
    let start = usize::try_from(query.clip_offset)
        .unwrap_or(usize::MAX)
        .min(window_total);
    let end = start
        .saturating_add(usize::try_from(limit).unwrap_or(usize::MAX))
        .min(window_total);
    (total, window_total, start, end, limit)
}

fn selector_window_bounds(total: usize, query: &Query) -> (usize, usize, usize) {
    let start = usize::try_from(query.offset)
        .unwrap_or(usize::MAX)
        .min(total);
    let end = start
        .saturating_add(usize::try_from(query.limit).unwrap_or(usize::MAX))
        .min(total);
    (total, start, end)
}

fn selector_page_value(selector: &str, total: usize, query: &Query) -> Value {
    let (total, start, end) = selector_window_bounds(total, query);
    let returned = end.saturating_sub(start);
    let has_more = end < total;
    serde_json::json!({
        "selector": selector,
        "total": total,
        "offset": query.offset,
        "limit": query.limit,
        "returned": returned,
        "hasMore": has_more,
        "truncated": has_more,
        "nextOffset": has_more.then_some(u64::try_from(end).unwrap_or(u64::MAX)),
        "limitClamped": query.limit_clamped,
        "hint": format!("{selector} 按 limit/offset 窗口化（数值 tick/身份顺序）；用 offset=nextOffset 继续分页"),
    })
}

fn tempo_map_points_windowed(map: &std::collections::BTreeMap<u64, f64>, query: &Query) -> Value {
    let (_, start, end) = selector_window_bounds(map.len(), query);
    Value::Array(
        map.iter()
            .skip(start)
            .take(end.saturating_sub(start))
            .map(|(tick, bpm)| serde_json::json!({ "tick": tick, "bpm": bpm }))
            .collect(),
    )
}

fn time_signature_map_points_windowed(
    map: &std::collections::BTreeMap<u64, yeban_model::TimeSignature>,
    query: &Query,
) -> Value {
    let (_, start, end) = selector_window_bounds(map.len(), query);
    Value::Array(
        map.iter()
            .skip(start)
            .take(end.saturating_sub(start))
            .filter_map(|(tick, signature)| {
                serde_json::to_value(signature)
                    .ok()
                    .map(|value| serde_json::json!({ "tick": tick, "timeSignature": value }))
            })
            .collect(),
    )
}

fn tracks_page_value(project: &YebanProjectV1, query: &Query) -> Value {
    let (total, start, end) = track_window_bounds(project, query);
    let returned = end.saturating_sub(start);
    let has_more = end < total;
    serde_json::json!({
        "total": total,
        "offset": query.offset,
        "limit": query.limit,
        "returned": returned,
        "hasMore": has_more,
        "truncated": has_more,
        "nextOffset": has_more.then_some(u64::try_from(end).unwrap_or(u64::MAX)),
        "limitClamped": query.limit_clamped,
        "hint": "tracks 映射按 limit/offset 窗口化；用 offset=nextOffset 继续分页（或改用 tracks.mix / placements.loop 等轻量选择器）",
    })
}

fn clips_page_light_value(project: &YebanProjectV1, query: &Query) -> Value {
    let (total, window_total, start, end, limit) = clip_window_bounds(project, query);
    let (_, default_cap_applied) = lightweight_clip_limit(query);
    let returned = end.saturating_sub(start);
    let has_more = end < window_total;
    serde_json::json!({
        "total": total,
        "offset": start,
        "limit": limit,
        "returned": returned,
        "hasMore": has_more,
        "truncated": has_more,
        "nextOffset": has_more.then_some(u64::try_from(end).unwrap_or(u64::MAX)),
        "defaultCapApplied": default_cap_applied,
        "limitClamped": query.clip_limit_clamped,
        "hint": "clip_pool 摘要映射按 clipLimit/clipOffset 窗口化；缺省最多 50 条，用 offset=nextOffset 或 clipOffset 继续分页",
    })
}

/// `clip_pool` 摘要单条记录：身份、名字、类型、音符数与末端 tick。
fn clip_summary_record(
    id: &yeban_model::EntityId,
    entry: &yeban_model::project::ClipPoolEntry,
) -> Value {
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
    let mut record = serde_json::json!({
        "id": id.to_canonical_string(),
        "name": entry.name,
        "kind": kind,
        "noteCount": note_count,
        "endTick": end_tick,
    });
    if let yeban_model::project::ClipContent::Audio {
        gain_db,
        stretch_ratio,
        pitch_shift_cents,
        reverse,
        pan,
        send_db,
        ..
    } = &entry.content
        && let Some(object) = record.as_object_mut()
    {
        object.insert("gainDb".to_owned(), Value::from(f64::from(*gain_db)));
        object.insert(
            "stretchRatio".to_owned(),
            Value::from(f64::from(*stretch_ratio)),
        );
        object.insert(
            "pitchShiftCents".to_owned(),
            Value::from(f64::from(*pitch_shift_cents)),
        );
        object.insert("reverse".to_owned(), Value::from(*reverse));
        object.insert("pan".to_owned(), Value::from(f64::from(*pan)));
        object.insert("sendDb".to_owned(), Value::from(f64::from(*send_db)));
    }
    record
}

fn clip_pool_summary_entries(
    entries: &[(&yeban_model::EntityId, &yeban_model::project::ClipPoolEntry)],
) -> Value {
    let mut out = Map::with_capacity(entries.len());
    for &(id, entry) in entries {
        out.insert(id.to_canonical_string(), clip_summary_record(id, entry));
    }
    Value::Object(out)
}

/// `clip_pool` 的默认摘要（非稀疏回退路径：全量池）。
fn clip_pool_summary(project: &YebanProjectV1) -> Value {
    let mut out = Map::new();
    for (id, entry) in &project.clip_pool {
        out.insert(id.to_canonical_string(), clip_summary_record(id, entry));
    }
    Value::Object(out)
}

fn tracks_value_from_entries(
    project: &YebanProjectV1,
    entries: &[(&yeban_model::EntityId, &yeban_model::TrackV3)],
) -> Result<Value, Fault> {
    let mut map = Map::with_capacity(entries.len());
    for &(id, track) in entries {
        map.insert(
            id.to_canonical_string(),
            serialize_view(track, "序列化工程视图失败")?,
        );
    }
    let mut val = Value::Object(map);
    add_placement_id_aliases_on_tracks(&mut val);
    add_placement_cues_on_tracks(&mut val, project);
    sort_automation_points_on_tracks(&mut val);
    Ok(val)
}

/// Filtered, paginated, and optionally compact view of `project.clip_pool`.
fn clip_pool_full_filtered(
    project: &YebanProjectV1,
    query: &Query,
) -> Result<(Value, Option<Value>, Option<Value>), Fault> {
    let mut out = Map::new();
    let mut total_notes = 0usize;
    let mut returned_notes = 0usize;
    let mut has_more_notes = false;
    // compact/omitNoteIds 只编码 [start, duration, pitch, velocity (, id)]；音符的
    // 可选项（弯音、微时值、滑音、歌词等）会被丢弃。逐字段计数并在 notesPage 披露，
    // 避免调用方凭 compact 回读误以为音符没有弯音/表情（ISS-MY7XS8XD-2A4651）。
    let mut omitted_note_fields: Vec<(&'static str, usize)> = Vec::new();
    let mut notes_with_omitted_fields = 0usize;
    let offset = usize::try_from(query.note_offset).unwrap_or(usize::MAX);
    // 显式 noteLimit/clipLimit 与缺省上限相互独立：一侧显式分页不应让另一侧变成无界，
    // 且两页元数据始终回传（客户端不能靠“字段消失”猜是否分页）。
    let note_limit = query.note_limit.unwrap_or(DEFAULT_NOTE_LIMIT as u64);
    let note_limit_usize = usize::try_from(note_limit).unwrap_or(usize::MAX);
    let note_default_cap = query.note_limit.is_none();
    let clip_limit = query.clip_limit.unwrap_or(DEFAULT_CLIP_LIMIT as u64);
    let clip_limit_usize = usize::try_from(clip_limit).unwrap_or(usize::MAX);
    let clip_default_cap = query.clip_limit.is_none();
    let clip_offset = usize::try_from(query.clip_offset).unwrap_or(usize::MAX);
    let clip_filter_id = query
        .clip_id
        .as_deref()
        .and_then(|s| s.parse::<yeban_model::EntityId>().ok());
    let clip_matches = |id: &yeban_model::EntityId| -> bool {
        match (query.clip_id.as_deref(), clip_filter_id) {
            (None, _) => true,
            (Some(_), Some(target)) => *id == target,
            (Some(filter), None) => id.to_canonical_string() == filter,
        }
    };
    let total_clips = if query.clip_id.is_some() {
        project
            .clip_pool
            .keys()
            .filter(|id| clip_matches(id))
            .count()
    } else {
        project.clip_pool.len()
    };
    let after = query.clip_after_id;
    let (matching_clips, has_more_clips): (Vec<_>, bool) = if query.clip_id.is_some() {
        let mut iter = project
            .clip_pool
            .iter()
            .filter(|(id, _)| clip_matches(id) && after.is_none_or(|a| **id > a))
            .skip(clip_offset);
        let page: Vec<_> = iter.by_ref().take(clip_limit_usize).collect();
        let more = iter.next().is_some();
        (page, more)
    } else if let Some(after_id) = after {
        let mut iter = project
            .clip_pool
            .range((
                std::ops::Bound::Excluded(after_id),
                std::ops::Bound::Unbounded,
            ))
            .skip(clip_offset);
        let page: Vec<_> = iter.by_ref().take(clip_limit_usize).collect();
        let more = iter.next().is_some();
        (page, more)
    } else {
        let mut iter = project.clip_pool.iter().skip(clip_offset.min(total_clips));
        let page: Vec<_> = iter.by_ref().take(clip_limit_usize).collect();
        let more = iter.next().is_some();
        (page, more)
    };
    let clip_start = clip_offset.min(total_clips);
    let returned_clips = matching_clips.len();
    let next_clip_after_id = (has_more_clips && returned_clips > 0)
        .then(|| matching_clips[returned_clips - 1].0.to_canonical_string());
    let mut next_note_after_id: Option<String> = None;
    let mut next_note_after_clip_id: Option<String> = None;
    for (id, entry) in &matching_clips {
        let id_str = id.to_canonical_string();
        match &entry.content {
            yeban_model::project::ClipContent::Midi { notes } => {
                let clip_total = notes.len();
                total_notes += clip_total;
                // 游标与 offset 同时出现时两者都生效：先按游标定位，再跳过 offset 条。
                let (slice_vec, clip_has_more): (Vec<_>, bool) = match query.note_after_id {
                    Some(after) => {
                        let mut iter = notes
                            .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
                            .skip(offset);
                        let page: Vec<_> = iter.by_ref().take(note_limit_usize).collect();
                        let more = iter.next().is_some();
                        (page, more)
                    }
                    None => {
                        let start = offset.min(clip_total);
                        let mut iter = notes.iter().skip(start);
                        let page: Vec<_> = iter.by_ref().take(note_limit_usize).collect();
                        let more = iter.next().is_some();
                        (page, more)
                    }
                };
                let take_len = slice_vec.len();
                if clip_has_more {
                    has_more_notes = true;
                    if take_len > 0 && next_note_after_id.is_none() {
                        next_note_after_id = Some(slice_vec[take_len - 1].0.to_canonical_string());
                        next_note_after_clip_id = Some(id_str.clone());
                    }
                }
                returned_notes += take_len;
                if query.compact {
                    for (_, note) in &slice_vec {
                        let fields: [(&'static str, bool); 9] = [
                            ("channel", note.channel.is_some()),
                            ("probability", note.probability.is_some()),
                            ("ratchet", note.ratchet.is_some()),
                            ("microTimingTicks", note.micro_timing_ticks.is_some()),
                            ("slide", note.slide.is_some()),
                            ("pitchBendCurve", !note.pitch_bend_curve.is_empty()),
                            ("syllable", note.syllable.is_some()),
                            ("phonemes", !note.phonemes.is_empty()),
                            ("detuneCents", note.detune_cents.is_some()),
                        ];
                        let mut note_has_omitted = false;
                        for (name, present) in fields {
                            if !present {
                                continue;
                            }
                            note_has_omitted = true;
                            if let Some((_, count)) =
                                omitted_note_fields.iter_mut().find(|(key, _)| *key == name)
                            {
                                *count += 1;
                            } else {
                                omitted_note_fields.push((name, 1));
                            }
                        }
                        if note_has_omitted {
                            notes_with_omitted_fields += 1;
                        }
                    }
                }
                let slice = slice_vec.into_iter();
                let encoded_notes = if query.compact {
                    Value::Array(
                        slice
                            .map(|(nid, n)| {
                                if query.omit_note_ids {
                                    serde_json::json!([
                                        n.start_tick,
                                        n.duration_ticks,
                                        n.pitch,
                                        n.velocity,
                                    ])
                                } else {
                                    serde_json::json!([
                                        n.start_tick,
                                        n.duration_ticks,
                                        n.pitch,
                                        n.velocity,
                                        nid.to_canonical_string(),
                                    ])
                                }
                            })
                            .collect(),
                    )
                } else if query.omit_note_ids {
                    // Strip ULID keys & `id` field when `omitNoteIds: true` without `compact: true`.
                    Value::Array(
                        slice
                            .map(|(_, n)| {
                                let mut obj = serialize_view(n, "serialize clip_pool note failed")?;
                                if let Some(map) = obj.as_object_mut() {
                                    map.remove("id");
                                }
                                Ok(obj)
                            })
                            .collect::<Result<Vec<_>, Fault>>()?,
                    )
                } else {
                    let mut nmap = Map::new();
                    for (nid, n) in slice {
                        nmap.insert(
                            nid.to_canonical_string(),
                            serialize_view(n, "serialize clip_pool note failed")?,
                        );
                    }
                    Value::Object(nmap)
                };
                let content_json = if query.compact || query.omit_note_ids {
                    serde_json::json!({
                        "type": "Midi",
                        "format": if query.compact {
                            if query.omit_note_ids { "compact4" } else { "compact" }
                        } else {
                            "full"
                        },
                        "totalNotes": clip_total,
                        "notes": encoded_notes,
                    })
                } else {
                    // Preserve native serde externally-tagged shape `{"Midi": {"notes": {...}}}`
                    // for callers expecting standard project schema while still capping size.
                    serde_json::json!({
                        "Midi": {
                            "notes": encoded_notes,
                        }
                    })
                };
                out.insert(
                    id_str.clone(),
                    serde_json::json!({
                        "id": id_str,
                        "name": entry.name,
                        "content": content_json,
                    }),
                );
            }
            _ => {
                out.insert(
                    id_str,
                    serialize_view(entry, "serialize clip_pool entry failed")?,
                );
            }
        }
    }
    let omitted_fields_map: Map<String, Value> = omitted_note_fields
        .iter()
        .map(|(name, count)| ((*name).to_owned(), Value::from(*count)))
        .collect();
    let mut notes_page = serde_json::json!({
        "total": total_notes,
        "offset": offset,
        "limit": note_limit,
        "returned": returned_notes,
        "hasMore": has_more_notes,
        "perClip": true,
        "compact": query.compact,
        "omitNoteIds": query.omit_note_ids,
        "defaultCapApplied": note_default_cap,
        "limitClamped": query.note_limit_clamped,
        "nextNoteAfterId": next_note_after_id,
        "nextNoteAfterClipId": next_note_after_clip_id,
    });
    if query.compact
        && notes_with_omitted_fields > 0
        && let Some(object) = notes_page.as_object_mut()
    {
        object.insert(
            "notesWithOmittedFields".to_owned(),
            Value::from(notes_with_omitted_fields),
        );
        object.insert(
            "omittedOptionalFields".to_owned(),
            Value::Object(omitted_fields_map),
        );
        object.insert(
            "omittedOptionalFieldsHint".to_owned(),
            Value::from(
                "compact 音符只编码 [startTick, durationTicks, pitch, velocity(, id)]；以上可选字段未包含在回读中，核对弯音/表情/歌词请用 compact:false 重新查询",
            ),
        );
    }
    let notes_page = Some(notes_page);
    let clips_page = Some(serde_json::json!({
        "total": total_clips,
        "offset": clip_start,
        "limit": clip_limit,
        "returned": returned_clips,
        "hasMore": has_more_clips,
        "defaultCapApplied": clip_default_cap,
        "limitClamped": query.clip_limit_clamped,
        "nextClipAfterId": next_clip_after_id,
    }));
    Ok((Value::Object(out), notes_page, clips_page))
}

/// 返回 `data`：`{project, entities, page}`。
pub fn data(project: &YebanProjectV1, query: &Query) -> Result<Value, Fault> {
    if let Some(ref cid_str) = query.clip_id {
        let cid = cid_str.parse::<yeban_model::EntityId>().map_err(|_| {
            fault_json!(
                invalid_param,
                format!("clipId `{cid_str}` 不是有效的 26 位 ULID"),
                "field": "clipId",
                "value": cid_str,
                "reason": "invalidClipIdFormat",
            )
        })?;
        if !project.clip_pool.contains_key(&cid) {
            let candidates: Vec<String> = project
                .clip_pool
                .keys()
                .take(8)
                .map(yeban_model::EntityId::to_canonical_string)
                .collect();
            return Err(fault_json!(
                clip_not_found,
                format!("片段 `{cid_str}` 不存在于 clip_pool"),
                "field": "clipId",
                "clipId": cid_str,
                "reason": "clipNotFound",
                "availableClipIds": candidates,
            ));
        }
    }
    if let Some(after_id) = query.clip_after_id
        && !project.clip_pool.contains_key(&after_id)
    {
        return Err(fault_json!(
            clip_not_found,
            format!("`clipAfterId` 游标 `{after_id}` 不存在于 clip_pool"),
            "field": "clipAfterId",
            "clipId": after_id.to_canonical_string(),
            "reason": "clipNotFound",
            "hint": "clipAfterId 必须是现存片段的身份（通常取上一页 clipsPage/nextClipAfterId）",
        ));
    }
    let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
    // 无过滤且缺省序时走窗口直构（不分配全索引）；带过滤/排序时先过滤排序再分页，
    // page.total 即过滤后计数。
    let (total, start, end, page) = if !query.has_list_filter() && query.sort == ListSort::Default {
        let total = project.tracks.len()
            + project.sections.len()
            + project.scenes.len()
            + project.clip_pool.len();
        let start = usize::try_from(query.offset)
            .unwrap_or(usize::MAX)
            .min(total);
        let end = start.saturating_add(limit).min(total);
        let page = entity_index_page(project, start, end);
        (total, start, end, page)
    } else {
        let filtered = entity_index_filtered(project, query);
        let total = filtered.len();
        let start = usize::try_from(query.offset)
            .unwrap_or(usize::MAX)
            .min(total);
        let end = start.saturating_add(limit).min(total);
        let page = filtered[start..end].to_vec();
        (total, start, end, page)
    };

    let mut root = Map::new();
    let has_clip_full = query.fields.iter().any(|f| f == "clip_pool.full");
    let default_view = query.fields.is_empty();
    let has_lightweight_clip = query.fields.iter().any(|f| is_lightweight_clip_selector(f));
    // 默认视图也带窗口化的 clip_pool 摘要，因此 clipLimit/clipOffset 在默认视图同样生效。
    let clip_map_effective = has_clip_full || has_lightweight_clip || default_view;
    let filter_clip_pool = has_clip_full;
    if !has_clip_full {
        let mut ignored_params: Vec<&str> = Vec::new();
        if query.clip_id.is_some() {
            ignored_params.push("clipId");
        }
        if query.clip_after_id.is_some() && !clip_map_effective {
            ignored_params.push("clipAfterId");
        }
        if query.note_limit.is_some() {
            ignored_params.push("noteLimit");
        }
        if query.note_offset > 0 {
            ignored_params.push("noteOffset");
        }
        if query.note_after_id.is_some() {
            ignored_params.push("noteAfterId");
        }
        if query.compact {
            ignored_params.push("compact");
        }
        if query.omit_note_ids {
            ignored_params.push("omitNoteIds");
        }
        if !clip_map_effective {
            if query.clip_limit.is_some() {
                ignored_params.push("clipLimit");
            }
            if query.clip_offset > 0 {
                ignored_params.push("clipOffset");
            }
        }
        if !ignored_params.is_empty() {
            root.insert(
                "warnings".to_owned(),
                Value::Array(vec![serde_json::json!({
                    "code": "unusedPaginationParams",
                    "ignoredParams": ignored_params,
                    "hint": "noteLimit/noteOffset/compact/omitNoteIds/noteAfterId/clipId/clipAfterId 仅对 fields 包含 \"clip_pool.full\" 生效；clipLimit/clipOffset 对 clip_pool/clip_pool.name/clip_pool.usage 摘要映射与 clip_pool.full 生效，而不是 fields 只含 tracks 时",
                })]),
            );
        }
    }
    let mut project_val = if filter_clip_pool {
        // Avoid serializing the entire unfiltered clip_pool before overwriting it.
        let without_full: Vec<String> = query
            .fields
            .iter()
            .filter(|f| f.as_str() != "clip_pool.full")
            .cloned()
            .collect();
        if without_full.is_empty() {
            // fields 只有 clip_pool.full 时不得回落到无界默认顶层视图。
            Value::Object(Map::new())
        } else {
            project_view_with_query(project, &without_full, Some(query))?
        }
    } else {
        project_view_with_query(project, &query.fields, Some(query))?
    };
    if filter_clip_pool && let Some(obj) = project_val.as_object_mut() {
        let (mut filtered_pool, notes_page, clips_page) = clip_pool_full_filtered(project, query)?;
        if query.fields.iter().any(|f| f == "clip_pool.usage")
            && let Some(existing) = obj.get("clip_pool")
        {
            merge_clip_usage_counts(&mut filtered_pool, existing);
        }
        obj.insert("clip_pool".to_owned(), filtered_pool);
        if let Some(page) = notes_page {
            root.insert("notesPage".to_owned(), page);
        }
        if let Some(page) = clips_page {
            root.insert("clipsPage".to_owned(), page);
        }
    }
    let mut tracks_truncated = false;
    if project_val
        .get("tracks")
        .and_then(Value::as_object)
        .is_some()
    {
        let page_value = tracks_page_value(project, query);
        tracks_truncated = page_value["hasMore"].as_bool().unwrap_or(false);
        root.insert("tracksPage".to_owned(), page_value);
    }
    let mut clips_truncated = false;
    if !filter_clip_pool
        && project_val
            .get("clip_pool")
            .and_then(Value::as_object)
            .is_some()
    {
        let page_value = clips_page_light_value(project, query);
        clips_truncated = page_value["hasMore"].as_bool().unwrap_or(false);
        root.insert("clipsPage".to_owned(), page_value);
    }
    if default_view {
        let omitted_fields = project_val
            .get("omittedFields")
            .and_then(|value| value.get("fields"))
            .cloned();
        if tracks_truncated || clips_truncated || omitted_fields.is_some() {
            let warning = serde_json::json!({
                "code": "defaultProjectionWindowed",
                "tracksTruncated": tracks_truncated,
                "clipsTruncated": clips_truncated,
                "omittedFields": omitted_fields.unwrap_or_else(|| serde_json::json!([])),
                "hint": "无 fields 默认投影已做有界投影：tracks 按 limit/offset 窗口化（见 tracksPage），clip_pool 摘要默认最多 50 条（见 clipsPage），超大 routing_graph/assets/embedded_samples 会省略并在 project.omittedFields 列出；需要完整数据请显式传 fields（如 tracks.mix / clip_pool.usage / routing_graph）并分页",
            });
            let warnings = root
                .entry("warnings".to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(array) = warnings.as_array_mut() {
                array.push(warning);
            }
        }
    }
    // selector 级分页元数据：scenes / tempo_map(_points) / time_signature_map(_points)
    // 与 tracks 一样按共享 limit/offset 窗口化，顶层报 total/returned/hasMore。
    if !default_view {
        let has = |name: &str| query.fields.iter().any(|f| f == name);
        if has("scenes") {
            root.insert(
                "scenesPage".to_owned(),
                selector_page_value("scenes", project.scenes.len(), query),
            );
        }
        if has("tempo_map") || has("tempo_map_points") {
            let selector = if has("tempo_map_points") {
                "tempo_map_points"
            } else {
                "tempo_map"
            };
            root.insert(
                "tempoMapPage".to_owned(),
                selector_page_value(selector, project.tempo_map.len(), query),
            );
        }
        if has("time_signature_map") || has("time_signature_map_points") {
            let selector = if has("time_signature_map_points") {
                "time_signature_map_points"
            } else {
                "time_signature_map"
            };
            root.insert(
                "timeSignatureMapPage".to_owned(),
                selector_page_value(selector, project.time_signature_map.len(), query),
            );
        }
    }
    // name/kind 过滤同时修剪 tracks/clip_pool 映射（id 键查找面与 entities 同口径）；
    // entityKind 只作用于 entities[]，不删显式请求的字段。
    prune_list_maps(project, query, &mut project_val);
    root.insert("project".to_owned(), project_val);
    root.insert("entities".to_owned(), Value::Array(page));
    let mut page_value = serde_json::json!({
        "limit": query.limit,
        "offset": query.offset,
        "total": total,
        "returned": end.saturating_sub(start),
        "hasMore": end < total,
        "limitClamped": query.limit_clamped,
    });
    // 非缺省排序/过滤在 page 里回读实际口径；缺省调用的 page 形态不变。
    if query.sort != ListSort::Default || query.has_list_filter() {
        let mut filters = Map::new();
        if let Some(value) = &query.name_query {
            filters.insert("nameQuery".to_owned(), Value::from(value.clone()));
        }
        if let Some(value) = &query.entity_kind {
            filters.insert("entityKind".to_owned(), Value::from(value.clone()));
        }
        if let Some(value) = &query.track_kind {
            filters.insert("trackKind".to_owned(), Value::from(value.clone()));
        }
        if let Some(value) = &query.clip_kind {
            filters.insert("clipKind".to_owned(), Value::from(value.clone()));
        }
        if let Some(object) = page_value.as_object_mut() {
            object.insert("sort".to_owned(), Value::from(query.sort.as_str()));
            object.insert("filters".to_owned(), Value::Object(filters));
        }
    }
    root.insert("page".to_owned(), page_value);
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
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    placement_cues: &'a std::collections::BTreeMap<
        yeban_model::ids::EntityId,
        yeban_model::project::PlacementCue,
    >,
    master_bus_track_id: yeban_model::ids::EntityId,
    routing_graph: &'a yeban_model::RoutingGraph,
    scenes: &'a std::collections::BTreeMap<yeban_model::ids::EntityId, yeban_model::SceneV3>,
    assets: &'a std::collections::BTreeMap<yeban_model::AssetHash, yeban_model::AssetMetadata>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    embedded_samples: &'a std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lyrics: &'a Vec<yeban_model::lyrics::LyricLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    chords: &'a Vec<yeban_model::project::ChordMarker>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mod_routes: &'a Vec<yeban_model::project::ModRoute>,
    #[serde(flatten, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    unknown_fields: &'a std::collections::BTreeMap<String, Value>,
}

/// 默认有界视图的标量/小集合头：跳过 `tracks`/`routing_graph`/`assets`/`embedded_samples`，
/// 这些大集合由 [`project_view_default`] 决定窗口化或省略，避免先整树序列化再丢弃。
#[derive(serde::Serialize)]
struct ProjectDefaultHead<'a> {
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    track_order: &'a Vec<yeban_model::ids::EntityId>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    take_groups:
        &'a std::collections::BTreeMap<yeban_model::ids::EntityId, yeban_model::project::TakeGroup>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    placement_cues: &'a std::collections::BTreeMap<
        yeban_model::ids::EntityId,
        yeban_model::project::PlacementCue,
    >,
    master_bus_track_id: yeban_model::ids::EntityId,
    scenes: &'a std::collections::BTreeMap<yeban_model::ids::EntityId, yeban_model::SceneV3>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lyrics: &'a Vec<yeban_model::lyrics::LyricLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    chords: &'a Vec<yeban_model::project::ChordMarker>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mod_routes: &'a Vec<yeban_model::project::ModRoute>,
    #[serde(flatten, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    unknown_fields: &'a std::collections::BTreeMap<String, Value>,
}

fn serialize_view<T: serde::Serialize + ?Sized>(value: &T, label: &str) -> Result<Value, Fault> {
    serde_json::to_value(value).map_err(|error| Fault::io_msg(format!("{label}: {error}")))
}
/// `tempo_map` 的**数值 tick 升序**读数（JSON 对象的键序由序列化器按字符串排，不能当顺序用）。
#[must_use]
pub fn tempo_map_points_value(map: &std::collections::BTreeMap<u64, f64>) -> Value {
    Value::Array(
        map.iter()
            .map(|(tick, bpm)| serde_json::json!({ "tick": tick, "bpm": bpm }))
            .collect(),
    )
}

/// `time_signature_map` 的**数值 tick 升序**读数（与 `tempo_map_points` 同口径）。
#[must_use]
pub fn time_signature_map_points_value(
    map: &std::collections::BTreeMap<u64, yeban_model::TimeSignature>,
) -> Value {
    Value::Array(
        map.iter()
            .filter_map(|(tick, signature)| {
                serde_json::to_value(signature)
                    .ok()
                    .map(|value| serde_json::json!({ "tick": tick, "timeSignature": value }))
            })
            .collect(),
    )
}

/// 稀疏视图：`fields` 为空时是工程的**稀疏顶层视图**（`clip_pool` 只给摘要）；
/// `fields` 非空且全部属于白名单 [`SELECTORS`] 时，直接按需序列化被选字段，跳过无关大对象与全池音符扫描。
pub fn project_view(project: &YebanProjectV1, fields: &[String]) -> Result<Value, Fault> {
    project_view_with_query(project, fields, None)
}

fn project_view_with_query(
    project: &YebanProjectV1,
    fields: &[String],
    query: Option<&Query>,
) -> Result<Value, Fault> {
    let default_query = Query::default();
    let query = query.unwrap_or(&default_query);
    if fields.is_empty() {
        return project_view_default(project, query);
    }
    if fields.iter().all(|s| SELECTORS.contains(&s.as_str())) {
        return project_view_sparse_direct(project, fields, Some(query));
    }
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
        placement_cues,
        master_bus_track_id,
        routing_graph,
        scenes,
        clip_pool: _,
        assets,
        embedded_samples,
        lyrics,
        chords,
        mod_routes,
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
        placement_cues,
        master_bus_track_id: *master_bus_track_id,
        routing_graph,
        scenes,
        assets,
        embedded_samples,
        lyrics,
        chords,
        mod_routes,
        unknown_fields,
    };
    let mut object = match serialize_view(&shallow, "序列化工程视图失败")? {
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
    object.insert(
        "tempo_map_points".to_owned(),
        tempo_map_points_value(&project.tempo_map),
    );
    object.insert(
        "time_signature_map_points".to_owned(),
        time_signature_map_points_value(&project.time_signature_map),
    );
    add_placement_id_aliases(&mut object);
    if let Some(tracks_val) = object.get_mut("tracks") {
        sort_automation_points_on_tracks(tracks_val);
    }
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
                let full_pool = serialize_view(&project.clip_pool, "序列化片段池视图失败")?;
                out.insert("clip_pool".to_owned(), full_pool);
            }
            Some(("sections", "timeline")) => {
                out.insert(
                    "sections".to_owned(),
                    object.get("sections").cloned().unwrap_or(Value::Null),
                );
                let mut timeline: Vec<Value> = Vec::with_capacity(project.sections.len());
                for section in project.sections.values() {
                    timeline.push(serialize_view(section, "序列化段落时间轴视图失败")?);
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

/// 无 `fields` 的默认有界投影：`tracks` 按 `limit/offset` 窗口化，`clip_pool` 摘要按
/// `clipLimit/clipOffset` 窗口化（缺省最多 50 条），超大 `routing_graph`/`assets`/`embedded_samples`
/// 省略并在 `omittedFields` 中响亮列出，避免默认查询随工程规模无界膨胀。
fn project_view_default(project: &YebanProjectV1, query: &Query) -> Result<Value, Fault> {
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
        tracks: _,
        track_order,
        take_groups,
        placement_cues,
        master_bus_track_id,
        routing_graph,
        scenes,
        clip_pool: _,
        assets,
        embedded_samples,
        lyrics,
        chords,
        mod_routes,
        unknown_fields,
    } = project;
    let head = ProjectDefaultHead {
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
        track_order,
        take_groups,
        placement_cues,
        master_bus_track_id: *master_bus_track_id,
        scenes,
        lyrics,
        chords,
        mod_routes,
        unknown_fields,
    };
    let mut object = match serialize_view(&head, "序列化工程视图失败")? {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let tracks_entries = track_window_entries(project, query);
    object.insert(
        "tracks".to_owned(),
        tracks_value_from_entries(project, &tracks_entries)?,
    );
    let clip_entries = clip_window_entries(project, query);
    object.insert(
        "clip_pool".to_owned(),
        clip_pool_summary_entries(&clip_entries),
    );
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
    object.insert(
        "tempo_map_points".to_owned(),
        tempo_map_points_value(tempo_map),
    );
    object.insert(
        "time_signature_map_points".to_owned(),
        time_signature_map_points_value(time_signature_map),
    );
    let mut omitted_fields: Vec<&str> = Vec::new();
    if routing_graph.nodes.len() + routing_graph.edges.len() > DEFAULT_ROUTING_GRAPH_MAX_ELEMENTS {
        omitted_fields.push("routing_graph");
    } else {
        object.insert(
            "routing_graph".to_owned(),
            serialize_view(routing_graph, "序列化工程视图失败")?,
        );
    }
    if assets.len() > DEFAULT_ASSETS_MAX_ENTRIES {
        omitted_fields.push("assets");
    } else {
        object.insert(
            "assets".to_owned(),
            serialize_view(assets, "序列化工程视图失败")?,
        );
    }
    if !embedded_samples.is_empty() {
        if embedded_samples.len() > DEFAULT_EMBEDDED_SAMPLES_MAX_ENTRIES {
            omitted_fields.push("embedded_samples");
        } else {
            object.insert(
                "embedded_samples".to_owned(),
                serialize_view(embedded_samples, "序列化工程视图失败")?,
            );
        }
    }
    if !omitted_fields.is_empty() {
        object.insert(
            "omittedFields".to_owned(),
            serde_json::json!({
                "fields": omitted_fields,
                "reason": "defaultViewSizeCap",
                "hint": "无 fields 默认视图省略超大集合以保持响应有界；需要时请用 fields 显式挑选（如 [\"routing_graph\"]）",
            }),
        );
    }
    Ok(Value::Object(object))
}

/// 白名单选择器的直接按需投影（零整树 `ProjectViewShallow` 序列化、零无关 `clip_pool_summary` 扫描）。
fn project_view_sparse_direct(
    project: &YebanProjectV1,
    fields: &[String],
    query: Option<&Query>,
) -> Result<Value, Fault> {
    const ERR_VIEW: &str = "序列化工程视图失败";
    const ERR_POOL: &str = "序列化片段池视图失败";
    const ERR_TIMELINE: &str = "序列化段落时间轴视图失败";
    fn to_val<T: serde::Serialize + ?Sized>(v: &T) -> Result<Value, Fault> {
        serialize_view(v, ERR_VIEW)
    }
    let default_query = Query::default();
    let page_query = query.unwrap_or(&default_query);
    let track_entries = fields
        .iter()
        .any(|selector| is_tracks_map_selector(selector))
        .then(|| track_window_entries(project, page_query));
    let track_entries_slice = track_entries.as_deref().unwrap_or(&[]);
    let clip_entries = fields
        .iter()
        .any(|selector| is_lightweight_clip_selector(selector))
        .then(|| clip_window_entries(project, page_query));
    let clip_entries_slice = clip_entries.as_deref().unwrap_or(&[]);
    let mut out = Map::with_capacity(fields.len());
    for selector in fields {
        match selector.as_str() {
            "dirty" | "activePath" | "pendingProposals" | "unreferencedAssets" => {
                // 会话态由 plan_query 统一插入（这里不读 project）。
            }
            "id" => {
                out.insert(
                    "id".to_owned(),
                    Value::String(project.id.to_canonical_string()),
                );
            }
            "title" => {
                out.insert("title".to_owned(), Value::String(project.title.clone()));
            }
            "author" => {
                out.insert("author".to_owned(), Value::String(project.author.clone()));
            }
            "bpm" => {
                out.insert("bpm".to_owned(), to_val(&project.bpm)?);
            }
            "schema_version" => {
                out.insert(
                    "schema_version".to_owned(),
                    Value::from(project.schema_version),
                );
            }
            "min_reader_version" => {
                out.insert(
                    "min_reader_version".to_owned(),
                    Value::from(project.min_reader_version),
                );
            }
            "writer_version" => {
                out.insert(
                    "writer_version".to_owned(),
                    Value::String(project.writer_version.clone()),
                );
            }
            "rng_seed" => {
                out.insert("rng_seed".to_owned(), Value::from(project.rng_seed));
            }
            "master_bus_track_id" => {
                out.insert(
                    "master_bus_track_id".to_owned(),
                    Value::String(project.master_bus_track_id.to_canonical_string()),
                );
            }
            "time_signature" => {
                out.insert(
                    "time_signature".to_owned(),
                    to_val(&project.time_signature)?,
                );
            }
            "tempo_map" => {
                let (_, start, end) = selector_window_bounds(project.tempo_map.len(), page_query);
                let mut map = Map::new();
                for (tick, bpm) in project
                    .tempo_map
                    .iter()
                    .skip(start)
                    .take(end.saturating_sub(start))
                {
                    map.insert(tick.to_string(), serde_json::json!(bpm));
                }
                out.insert("tempo_map".to_owned(), Value::Object(map));
            }
            "tempo_map_points" => {
                out.insert(
                    "tempo_map_points".to_owned(),
                    tempo_map_points_windowed(&project.tempo_map, page_query),
                );
            }
            "time_signature_map" => {
                let (_, start, end) =
                    selector_window_bounds(project.time_signature_map.len(), page_query);
                let mut map = Map::new();
                for (tick, signature) in project
                    .time_signature_map
                    .iter()
                    .skip(start)
                    .take(end.saturating_sub(start))
                {
                    map.insert(tick.to_string(), to_val(signature)?);
                }
                out.insert("time_signature_map".to_owned(), Value::Object(map));
            }
            "time_signature_map_points" => {
                out.insert(
                    "time_signature_map_points".to_owned(),
                    time_signature_map_points_windowed(&project.time_signature_map, page_query),
                );
            }
            "key_signature" => {
                out.insert("key_signature".to_owned(), to_val(&project.key_signature)?);
            }
            "audio_config" => {
                out.insert("audio_config".to_owned(), to_val(&project.audio_config)?);
            }
            "transport" => {
                out.insert("transport".to_owned(), to_val(&project.transport)?);
            }
            "metadata" => {
                out.insert("metadata".to_owned(), to_val(&project.metadata)?);
            }
            "license" => {
                out.insert("license".to_owned(), to_val(&project.license)?);
            }
            "attribution" => {
                out.insert("attribution".to_owned(), to_val(&project.attribution)?);
            }
            "tracks" => {
                let incoming = tracks_value_from_entries(project, track_entries_slice)?;
                merge_nested_records(ensure_object_slot(&mut out, "tracks"), incoming);
            }
            "track_order" => {
                // ISS-MXVXE74Q：显式 track_order 为空时显示顺序是 track 身份升序
                // （display_track_ids），旧实现回 null 与错误 hint「用 query 看显示顺序」矛盾。
                out.insert(
                    "track_order".to_owned(),
                    to_val(&project.display_track_ids())?,
                );
            }
            "take_groups" => {
                let val = if project.take_groups.is_empty() {
                    Value::Null
                } else {
                    to_val(&project.take_groups)?
                };
                out.insert("take_groups".to_owned(), val);
            }
            "lyrics" => {
                // ISS-MY14VTI9: paginate lyrics using selector_window_bounds matching scenes.
                let val = if project.lyrics.is_empty() {
                    Value::Null
                } else {
                    let (_, start, end) = selector_window_bounds(project.lyrics.len(), page_query);
                    let mut items = Vec::with_capacity(end.saturating_sub(start));
                    for line in project
                        .lyrics
                        .iter()
                        .skip(start)
                        .take(end.saturating_sub(start))
                    {
                        items.push(to_val(line)?);
                    }
                    Value::Array(items)
                };
                out.insert("lyrics".to_owned(), val);
            }
            "markers" => {
                // ISS-MY73WQG2-6C838E: paginate markers using selector_window_bounds matching scenes.
                let (_, start, end) = selector_window_bounds(project.markers.len(), page_query);
                let mut items = Vec::with_capacity(end.saturating_sub(start));
                for marker in project
                    .markers
                    .iter()
                    .skip(start)
                    .take(end.saturating_sub(start))
                {
                    items.push(to_val(marker)?);
                }
                out.insert("markers".to_owned(), Value::Array(items));
            }
            "sections" => {
                out.insert("sections".to_owned(), to_val(&project.sections)?);
            }
            "scenes" => {
                let (_, start, end) = selector_window_bounds(project.scenes.len(), page_query);
                let mut map = Map::new();
                for (id, scene) in project
                    .scenes
                    .iter()
                    .skip(start)
                    .take(end.saturating_sub(start))
                {
                    map.insert(id.to_canonical_string(), to_val(scene)?);
                }
                out.insert("scenes".to_owned(), Value::Object(map));
            }
            "clip_pool" => {
                let incoming = clip_pool_summary_entries(clip_entries_slice);
                merge_nested_records(ensure_object_slot(&mut out, "clip_pool"), incoming);
            }
            "assets" => {
                out.insert("assets".to_owned(), to_val(&project.assets)?);
            }
            "embedded_samples" => {
                let val = if project.embedded_samples.is_empty() {
                    Value::Null
                } else {
                    to_val(&project.embedded_samples)?
                };
                out.insert("embedded_samples".to_owned(), val);
            }
            "routing_graph" => {
                out.insert("routing_graph".to_owned(), to_val(&project.routing_graph)?);
            }
            "clip_pool.full" => {
                let full_pool = serialize_view(&project.clip_pool, ERR_POOL)?;
                merge_nested_records(ensure_object_slot(&mut out, "clip_pool"), full_pool);
            }
            "clip_pool.name" => {
                let merged = ensure_object_slot(&mut out, "clip_pool");
                for &(id, entry) in clip_entries_slice {
                    let record = ensure_object_slot(merged, &id.to_canonical_string());
                    record.insert("name".to_owned(), Value::String(entry.name.clone()));
                }
            }
            "sections.name" => {
                let merged = ensure_object_slot(&mut out, "sections");
                for (id, section) in &project.sections {
                    let record = ensure_object_slot(merged, &id.to_canonical_string());
                    record.insert("name".to_owned(), Value::String(section.name.clone()));
                }
            }
            "sections.timeline" => {
                out.insert("sections".to_owned(), to_val(&project.sections)?);
                let mut ordered: Vec<_> = project.sections.values().collect();
                ordered.sort_by(|left, right| {
                    left.start_tick.cmp(&right.start_tick).then_with(|| {
                        left.id
                            .to_canonical_string()
                            .cmp(&right.id.to_canonical_string())
                    })
                });
                let mut timeline = Vec::with_capacity(ordered.len());
                for section in ordered {
                    timeline.push(serialize_view(section, ERR_TIMELINE)?);
                }
                out.insert("sectionsTimeline".to_owned(), Value::Array(timeline));
            }
            "tracks.id" => {
                let merged = ensure_object_slot(&mut out, "tracks");
                for &(id, track) in track_entries_slice {
                    let key = id.to_canonical_string();
                    let record = ensure_object_slot(merged, &key);
                    record.insert(
                        "id".to_owned(),
                        Value::String(track.id.to_canonical_string()),
                    );
                }
            }
            "tracks.name" => {
                let merged = ensure_object_slot(&mut out, "tracks");
                for &(id, track) in track_entries_slice {
                    let key = id.to_canonical_string();
                    let record = ensure_object_slot(merged, &key);
                    record.insert("name".to_owned(), Value::String(track.name.clone()));
                }
            }
            "tracks.kind" => {
                let merged = ensure_object_slot(&mut out, "tracks");
                for &(id, track) in track_entries_slice {
                    let key = id.to_canonical_string();
                    let record = ensure_object_slot(merged, &key);
                    record.insert("kind".to_owned(), to_val(&track.kind)?);
                }
            }
            "tracks.devices" => {
                let merged = ensure_object_slot(&mut out, "tracks");
                for &(id, track) in track_entries_slice {
                    let key = id.to_canonical_string();
                    let record = ensure_object_slot(merged, &key);
                    record.insert("devices".to_owned(), to_val(&track.devices)?);
                }
            }
            "tracks.sampler" => {
                let merged = ensure_object_slot(&mut out, "tracks");
                for &(id, track) in track_entries_slice {
                    let key = id.to_canonical_string();
                    let record = ensure_object_slot(merged, &key);
                    record.insert("sampler".to_owned(), to_val(&track.sampler)?);
                }
            }
            "tracks.mix" => {
                // 轻量状态选择器：查 mute/solo/音量/声相/冻结/待录/延迟/调律无需拉全量 tracks。
                let merged = ensure_object_slot(&mut out, "tracks");
                for &(id, track) in track_entries_slice {
                    let key = id.to_canonical_string();
                    let record = ensure_object_slot(merged, &key);
                    record.insert("mute".to_owned(), Value::from(track.mute));
                    record.insert("solo".to_owned(), Value::from(track.solo));
                    record.insert("solo_safe".to_owned(), Value::from(track.solo_safe));
                    record.insert(
                        "volume_db".to_owned(),
                        Value::from(f64::from(track.volume_db)),
                    );
                    record.insert("pan".to_owned(), Value::from(f64::from(track.pan)));
                    record.insert(
                        "invert_polarity".to_owned(),
                        Value::from(track.invert_polarity.unwrap_or(false)),
                    );
                    record.insert("frozen".to_owned(), Value::from(track.is_frozen()));
                    record.insert("armed".to_owned(), Value::from(track.is_armed()));
                    record.insert("inputChannels".to_owned(), to_val(&track.input_channels)?);
                    record.insert("delay_samples".to_owned(), to_val(&track.delay_samples)?);
                    record.insert(
                        "tune_offset_cents".to_owned(),
                        to_val(&track.tune_offset_cents)?,
                    );
                }
            }
            "placements.loop" => {
                // Slim loop-state 读回：每条摆放只给 placementId + loop 三元组，
                // 不再为查 loop 把整个 tracks（含 1024 摆放的完整 clip/placement 树）倾倒出来。
                // limit/offset 在这里窗口化 placements 列表（嵌套 page 列出真实窗口）。
                let mut placements: Vec<&yeban_model::project::ClipPlacement> = Vec::new();
                for track_id in project.display_track_ids() {
                    let Some(track) = project.tracks.get(&track_id) else {
                        continue;
                    };
                    let mut track_placements: Vec<&yeban_model::project::ClipPlacement> =
                        track.clips.values().collect();
                    track_placements.sort_by_key(|placement| (placement.start_tick, placement.id));
                    placements.extend(track_placements);
                }
                let total = placements.len();
                let limit = usize::try_from(page_query.limit).unwrap_or(usize::MAX);
                let start = usize::try_from(page_query.offset)
                    .unwrap_or(usize::MAX)
                    .min(total);
                let end = start.saturating_add(limit).min(total);
                let items: Vec<Value> = placements[start..end]
                    .iter()
                    .map(|placement| {
                        serde_json::json!({
                            "placementId": placement.id.to_canonical_string(),
                            "loop": {
                                "enabled": placement.loop_config.enabled,
                                "startTick": placement.loop_config.start_tick,
                                "endTick": placement.loop_config.end_tick,
                            },
                        })
                    })
                    .collect();
                let returned = items.len();
                let has_more = end < total;
                let next_offset = if has_more {
                    Some(u64::try_from(end).unwrap_or(u64::MAX))
                } else {
                    None
                };
                out.insert(
                    "placements".to_owned(),
                    serde_json::json!({
                        "selector": "placements.loop",
                        "items": items,
                        "page": {
                            "limit": page_query.limit,
                            "offset": page_query.offset,
                            "total": total,
                            "returned": returned,
                            "hasMore": has_more,
                            "nextOffset": next_offset,
                            "limitClamped": page_query.limit_clamped,
                        },
                        "hint": "slim loop 状态：仅 placementId + loop 三元组（enabled/startTick/endTick）；用 limit/offset 分页",
                    }),
                );
            }
            "clip_pool.usage" => {
                // 区分"有摆放的片段"与"池里孤儿/未摆放片段"：仅统计当前窗口内的片段，
                // 避免为了分页摘要扫描/输出整个 clip_pool。
                let mut counts: std::collections::BTreeMap<yeban_model::EntityId, (u64, u64)> =
                    clip_entries_slice
                        .iter()
                        .map(|(id, _)| (**id, (0_u64, 0_u64)))
                        .collect();
                for track in project.tracks.values() {
                    for placement in track.clips.values() {
                        if let Some((total, muted)) = counts.get_mut(&placement.clip_id) {
                            *total += 1;
                            if placement.muted {
                                *muted += 1;
                            }
                        }
                    }
                }
                let merged = ensure_object_slot(&mut out, "clip_pool");
                for &(id, _) in clip_entries_slice {
                    let Some(&(placement_count, muted_placement_count)) = counts.get(id) else {
                        continue;
                    };
                    let record = ensure_object_slot(merged, &id.to_canonical_string());
                    record.insert("placementCount".to_owned(), Value::from(placement_count));
                    record.insert(
                        "mutedPlacementCount".to_owned(),
                        Value::from(muted_placement_count),
                    );
                }
            }
            _ => unreachable!("all selectors validated against SELECTORS whitelist"),
        }
    }
    Ok(Value::Object(out))
}

#[inline]
fn ensure_object_slot<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    if !matches!(map.get(key), Some(Value::Object(_))) {
        map.insert(key.to_owned(), Value::Object(Map::new()));
    }
    map.get_mut(key)
        .and_then(Value::as_object_mut)
        .expect("just ensured Value::Object")
}

/// 把 `incoming` 的嵌套记录按 key 合并进 `target`（保留已有记录里 incoming 没带的键）。
/// 供 `tracks`/`clip_pool` 这类父选择器与子选择器组合使用：选择器结果取并集，与书写顺序无关。
fn merge_nested_records(target: &mut Map<String, Value>, incoming: Value) {
    let Value::Object(incoming) = incoming else {
        return;
    };
    for (key, value) in incoming {
        match (target.get_mut(&key), value) {
            (Some(Value::Object(existing)), Value::Object(extra)) => {
                for (field, field_value) in extra {
                    existing.insert(field, field_value);
                }
            }
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
}

/// 把 `clip_pool.usage` 写入的摆放计数并回 `clip_pool.full` 的记录（并集，不丢字段）。
fn merge_clip_usage_counts(target: &mut Value, source: &Value) {
    let (Some(target), Some(source)) = (target.as_object_mut(), source.as_object()) else {
        return;
    };
    for (id, record) in source {
        let Some(counts) = record.as_object() else {
            continue;
        };
        let Some(target_record) = target.get_mut(id).and_then(Value::as_object_mut) else {
            continue;
        };
        for field in ["placementCount", "mutedPlacementCount"] {
            if let Some(value) = counts.get(field) {
                target_record.insert(field.to_owned(), value.clone());
            }
        }
    }
}

/// 把查询视图里每条 automation lane 的 `points` 从内部 `EntityId` map 序
/// （JSON 对象、键序即 id 序）改写为 `(tick, id)` 升序数组，与
/// `yeban_edit_automation` 的 `lane.points` 回读逐点一致
/// （T-FIX-2020323 / ISS-MY8FW468-7046F2）。只动读面投影，
/// 不改存档格式与点身份语义；点对象本身原样搬移、不克隆。
fn sort_automation_points_on_tracks(tracks_val: &mut Value) {
    let Some(tracks) = tracks_val.as_object_mut() else {
        return;
    };
    for track in tracks.values_mut() {
        let Some(lanes) = track
            .get_mut("automation_lanes")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for lane in lanes {
            let Some(points) = lane.get_mut("points").filter(|p| p.is_object()) else {
                continue;
            };
            let Value::Object(map) = std::mem::take(points) else {
                unreachable!("points checked as object above");
            };
            let mut sorted: Vec<Value> = map.into_values().collect();
            sorted.sort_by(|a, b| {
                a["tick"]
                    .as_u64()
                    .unwrap_or_default()
                    .cmp(&b["tick"].as_u64().unwrap_or_default())
                    .then_with(|| {
                        a["id"]
                            .as_str()
                            .unwrap_or_default()
                            .cmp(b["id"].as_str().unwrap_or_default())
                    })
            });
            *points = Value::Array(sorted);
        }
    }
}

/// 给查询视图里每条摆放对象补 `placement_id`（= `id` 的别名）。
fn add_placement_id_aliases(object: &mut Map<String, Value>) {
    if let Some(tracks_val) = object.get_mut("tracks") {
        add_placement_id_aliases_on_tracks(tracks_val);
    }
}

fn add_placement_id_aliases_on_tracks(tracks_val: &mut Value) {
    let Some(Value::Object(tracks)) = Some(tracks_val) else {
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

fn add_placement_cues_on_tracks(tracks_val: &mut Value, project: &YebanProjectV1) {
    if project.placement_cues.is_empty() {
        return;
    }
    let Some(Value::Object(tracks)) = Some(tracks_val) else {
        return;
    };
    for track in tracks.values_mut() {
        let Some(Value::Object(clips)) = track.get_mut("clips") else {
            continue;
        };
        for (placement_id, clip) in clips.iter_mut() {
            let Some(id) = placement_id.parse::<yeban_model::EntityId>().ok() else {
                continue;
            };
            let Some(cue) = project.placement_cues.get(&id) else {
                continue;
            };
            let Some(clip) = clip.as_object_mut() else {
                continue;
            };
            // 已清除的文本字段回读缺省，不呈现为空串（T-FIX-2021010）：
            // 与落盘序列化 skip_serializing_if 空串同口径，null 清除
            // 与从未设置在回读上一致。
            if !cue.name.is_empty() {
                clip.insert("name".to_owned(), Value::from(cue.name.clone()));
            }
            if !cue.number.is_empty() {
                clip.insert("number".to_owned(), Value::from(cue.number.clone()));
            }
            if !cue.notes.is_empty() {
                clip.insert("notes".to_owned(), Value::from(cue.notes.clone()));
            }
            clip.insert("standby".to_owned(), Value::from(cue.standby));
        }
    }
}

fn build_entity_record(kind: &str, id: String, name: &str, extra: Option<(&str, Value)>) -> Value {
    let mut record = Map::with_capacity(if extra.is_some() { 4 } else { 3 });
    record.insert("kind".to_owned(), Value::from(kind));
    record.insert("id".to_owned(), Value::from(id));
    record.insert("name".to_owned(), Value::from(name));
    if let Some((key, value)) = extra {
        record.insert(key.to_owned(), value);
    }
    Value::Object(record)
}

/// 仅构造分页窗口 `start..end` 内的实体记录（与 [`entity_index`] 同序同形，避免全工程分配）。
fn entity_index_page(project: &YebanProjectV1, start: usize, end: usize) -> Vec<Value> {
    if start >= end {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(end - start);
    let mut offset = 0usize;

    let tracks_len = project.tracks.len();
    if start < offset + tracks_len && end > offset {
        let skip = start.saturating_sub(offset);
        let take = end.min(offset + tracks_len) - (offset + skip);
        for (id, track) in project.tracks.iter().skip(skip).take(take) {
            out.push(build_entity_record(
                "track",
                id.to_canonical_string(),
                &track.name,
                Some(("trackKind", Value::from(format!("{:?}", track.kind)))),
            ));
        }
    }
    offset += tracks_len;

    let sections_len = project.sections.len();
    if start < offset + sections_len && end > offset {
        let skip = start.saturating_sub(offset);
        let take = end.min(offset + sections_len) - (offset + skip);
        for (id, section) in project.sections.iter().skip(skip).take(take) {
            out.push(build_entity_record(
                "section",
                id.to_canonical_string(),
                &section.name,
                None,
            ));
        }
    }
    offset += sections_len;

    let scenes_len = project.scenes.len();
    if start < offset + scenes_len && end > offset {
        let skip = start.saturating_sub(offset);
        let take = end.min(offset + scenes_len) - (offset + skip);
        for (id, scene) in project.scenes.iter().skip(skip).take(take) {
            out.push(build_entity_record(
                "scene",
                id.to_canonical_string(),
                &scene.name,
                None,
            ));
        }
    }
    offset += scenes_len;

    let clips_len = project.clip_pool.len();
    if start < offset + clips_len && end > offset {
        let skip = start.saturating_sub(offset);
        let take = end.min(offset + clips_len) - (offset + skip);
        for (id, clip) in project.clip_pool.iter().skip(skip).take(take) {
            out.push(build_entity_record(
                "clip",
                id.to_canonical_string(),
                &clip.name,
                None,
            ));
        }
    }
    out
}

/// 实体索引：确定性顺序（`tracks` → `sections` → `scenes` → `clip_pool`，组内按身份升序）。
#[must_use]
pub fn entity_index(project: &YebanProjectV1) -> Vec<Value> {
    let total = project.tracks.len()
        + project.sections.len()
        + project.scenes.len()
        + project.clip_pool.len();
    entity_index_page(project, 0, total)
}

/// 名称子串匹配（大小写不敏感；`needle_lower` 须已小写）。
fn name_matches(name: &str, needle_lower: &str) -> bool {
    name.to_lowercase().contains(needle_lower)
}

/// 片段 kind 读数（与 clip_pool 摘要的 `kind` 同拼写）。
fn clip_kind_str(entry: &yeban_model::project::ClipPoolEntry) -> &'static str {
    match &entry.content {
        yeban_model::project::ClipContent::Midi { .. } => "midi",
        yeban_model::project::ClipContent::Audio { .. } => "audio",
    }
}

/// 带 name/kind 过滤与排序的实体索引（T-FIX-2020322）。
/// 过滤是逻辑与：`trackKind` 只留该类轨道、`clipKind` 只留该类片段，
/// 与 `entityKind` 矛盾时结果为空（不静默放宽任一条件）。
fn entity_index_filtered(project: &YebanProjectV1, query: &Query) -> Vec<Value> {
    let needle = query.name_query.as_deref().map(str::to_lowercase);
    let name_ok = |name: &str| needle.as_deref().is_none_or(|n| name_matches(name, n));
    let kind_ok = |kind: &str| query.entity_kind.as_deref().is_none_or(|want| want == kind);

    // (kind 组序, kind, id, name, record)
    let mut rows: Vec<(u8, &'static str, String, String, Value)> = Vec::new();
    if kind_ok("track") && query.clip_kind.is_none() {
        for (id, track) in &project.tracks {
            let track_kind = format!("{:?}", track.kind);
            if query
                .track_kind
                .as_deref()
                .is_some_and(|want| want != track_kind)
                || !name_ok(&track.name)
            {
                continue;
            }
            let id_str = id.to_canonical_string();
            rows.push((
                0,
                "track",
                id_str.clone(),
                track.name.clone(),
                build_entity_record(
                    "track",
                    id_str,
                    &track.name,
                    Some(("trackKind", Value::from(track_kind))),
                ),
            ));
        }
    }
    if kind_ok("section") && query.track_kind.is_none() && query.clip_kind.is_none() {
        for (id, section) in &project.sections {
            if !name_ok(&section.name) {
                continue;
            }
            let id_str = id.to_canonical_string();
            rows.push((
                1,
                "section",
                id_str.clone(),
                section.name.clone(),
                build_entity_record("section", id_str, &section.name, None),
            ));
        }
    }
    if kind_ok("scene") && query.track_kind.is_none() && query.clip_kind.is_none() {
        for (id, scene) in &project.scenes {
            if !name_ok(&scene.name) {
                continue;
            }
            let id_str = id.to_canonical_string();
            rows.push((
                2,
                "scene",
                id_str.clone(),
                scene.name.clone(),
                build_entity_record("scene", id_str, &scene.name, None),
            ));
        }
    }
    if kind_ok("clip") && query.track_kind.is_none() {
        for (id, clip) in &project.clip_pool {
            if query
                .clip_kind
                .as_deref()
                .is_some_and(|want| want != clip_kind_str(clip))
                || !name_ok(&clip.name)
            {
                continue;
            }
            let id_str = id.to_canonical_string();
            rows.push((
                3,
                "clip",
                id_str.clone(),
                clip.name.clone(),
                build_entity_record("clip", id_str, &clip.name, None),
            ));
        }
    }

    match query.sort {
        ListSort::Default => {}
        ListSort::Name => rows.sort_by(|a, b| {
            a.3.to_lowercase()
                .cmp(&b.3.to_lowercase())
                .then_with(|| a.2.cmp(&b.2))
        }),
        ListSort::NameDesc => rows.sort_by(|a, b| {
            b.3.to_lowercase()
                .cmp(&a.3.to_lowercase())
                .then_with(|| a.2.cmp(&b.2))
        }),
        ListSort::Kind => rows.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.3.to_lowercase().cmp(&b.3.to_lowercase()))
                .then_with(|| a.2.cmp(&b.2))
        }),
        ListSort::Created => rows.sort_by(|a, b| a.2.cmp(&b.2)),
    }
    rows.into_iter().map(|row| row.4).collect()
}

/// 按 name/kind 过滤修剪 `project.tracks` / `project.clip_pool` 映射（与 entities 同口径）。
fn prune_list_maps(project: &YebanProjectV1, query: &Query, project_val: &mut Value) {
    let Some(object) = project_val.as_object_mut() else {
        return;
    };
    let needle = query.name_query.as_deref().map(str::to_lowercase);
    if (needle.is_some() || query.track_kind.is_some())
        && let Some(Value::Object(tracks)) = object.get_mut("tracks")
    {
        tracks.retain(|id_str, _| {
            id_str
                .parse::<yeban_model::EntityId>()
                .ok()
                .and_then(|id| project.tracks.get(&id))
                .is_some_and(|track| {
                    needle
                        .as_deref()
                        .is_none_or(|n| name_matches(&track.name, n))
                        && query
                            .track_kind
                            .as_deref()
                            .is_none_or(|want| want == format!("{:?}", track.kind))
                })
        });
    }
    if (needle.is_some() || query.clip_kind.is_some())
        && let Some(Value::Object(clips)) = object.get_mut("clip_pool")
    {
        clips.retain(|id_str, _| {
            id_str
                .parse::<yeban_model::EntityId>()
                .ok()
                .and_then(|id| project.clip_pool.get(&id))
                .is_some_and(|clip| {
                    needle
                        .as_deref()
                        .is_none_or(|n| name_matches(&clip.name, n))
                        && query
                            .clip_kind
                            .as_deref()
                            .is_none_or(|want| want == clip_kind_str(clip))
                })
        });
    }
}

#[cfg(test)]
mod selector_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mix_and_usage_selectors_parse_and_render() {
        let query = parse(
            json!({"fields": ["tracks.mix", "clip_pool.usage", "dirty", "activePath", "pendingProposals"]})
                .as_object()
                .unwrap(),
        )
        .expect("new selectors must be accepted");
        assert_eq!(query.fields.len(), 5);
        let project = YebanProjectV1::default();
        let data = project_view(&project, &query.fields).expect("sparse view");
        assert!(data.get("tracks").is_some());
        assert!(data.get("clip_pool").is_some());
    }

    /// `ISS-MY0GY51W`：`tempo_map` 的 JSON 对象键序是字符串字典序，排序读数必须走数值 tick 升序数组。
    #[test]
    fn tempo_map_points_are_numerically_sorted_and_available_via_selector() {
        let mut project = YebanProjectV1::default();
        project.tempo_map.insert(10_080, 90.0);
        project.tempo_map.insert(1_440, 120.0);
        project.tempo_map.insert(2_880, 140.0);
        let points = super::tempo_map_points_value(&project.tempo_map);
        let ticks: Vec<u64> = points
            .as_array()
            .expect("points array")
            .iter()
            .map(|point| point["tick"].as_u64().expect("numeric tick"))
            .collect();
        assert_eq!(ticks, vec![1_440, 2_880, 10_080]);
        let query = parse(json!({"fields": ["tempo_map_points"]}).as_object().unwrap())
            .expect("tempo_map_points selector must be accepted");
        let data = project_view(&project, &query.fields).expect("sparse view");
        assert_eq!(data["tempo_map_points"].as_array().unwrap().len(), 3);
        assert_eq!(data["tempo_map_points"][0]["tick"], 1_440);
    }

    /// T-FIX-2020323 / ISS-MY8FW468-7046F2：query tracks 的 automation points
    /// 必须按 `(tick, id)` 升序数组输出，与 edit_automation 的 lane.points
    /// （`points_in_tick_order`）逐点一致，不能按内部 EntityId map 序。
    #[test]
    fn tracks_automation_points_are_tick_sorted_like_edit_automation() {
        use yeban_model::{
            AutomationLane, AutomationPoint, AutomationTarget, CurveType, EntityId, TrackV3,
        };
        let id = |n: u64| format!("{n:026}").parse::<EntityId>().expect("entity id");
        let track_id = id(9_999);
        // 1000 点：id 升序恰与 tick 升序相反。
        let mut volume = AutomationLane::implicit(AutomationTarget::TrackVolume { track_id });
        for i in 0..1000_u64 {
            let point_id = id(1000 - i);
            volume.points.insert(
                point_id,
                AutomationPoint {
                    id: point_id,
                    tick: i * 10,
                    value: i as f32,
                    curve: CurveType::Linear,
                },
            );
        }
        // 同 tick 多点：id 次序定序。
        let mut pan = AutomationLane::implicit(AutomationTarget::TrackPan { track_id });
        for n in [2003_u64, 2001, 2002] {
            pan.points.insert(
                id(n),
                AutomationPoint {
                    id: id(n),
                    tick: 480,
                    value: n as f32,
                    curve: CurveType::Hold,
                },
            );
        }
        let expected: Vec<Value> = [&volume, &pan]
            .iter()
            .map(|lane| serde_json::to_value(lane.points_in_tick_order()).expect("points json"))
            .collect();
        let mut track = TrackV3 {
            id: track_id,
            ..TrackV3::default()
        };
        track.automation_lanes.insert(volume.target, volume);
        track.automation_lanes.insert(pan.target, pan);
        let mut project = YebanProjectV1::default();
        project.tracks.insert(track_id, track);

        for fields in [vec!["tracks".to_owned()], Vec::new()] {
            let data = project_view(&project, &fields).expect("tracks view");
            let lanes = data["tracks"][track_id.to_canonical_string()]["automation_lanes"]
                .as_array()
                .expect("automation_lanes array")
                .clone();
            assert_eq!(lanes.len(), 2);
            for (lane, want) in lanes.iter().zip(&expected) {
                assert_eq!(
                    &lane["points"], want,
                    "points must match edit_automation order"
                );
            }
            let ticks: Vec<u64> = lanes[0]["points"]
                .as_array()
                .expect("points array")
                .iter()
                .map(|p| p["tick"].as_u64().expect("tick"))
                .collect();
            assert!(
                ticks.windows(2).all(|w| w[0] < w[1]),
                "ticks strictly ascending"
            );
            // 重复调用稳定。
            let again = project_view(&project, &fields).expect("tracks view again");
            assert_eq!(again["tracks"], data["tracks"]);
        }
        // 只改读面投影：存档往返（模型 serde）不丢点。
        let saved = serde_json::to_string(&project).expect("serialize project");
        let loaded: YebanProjectV1 = serde_json::from_str(&saved).expect("deserialize project");
        let counts: Vec<usize> = loaded.tracks[&track_id]
            .automation_lanes
            .values()
            .map(|lane| lane.points.len())
            .collect();
        assert_eq!(counts, vec![1000, 3]);
    }

    /// T-FIX-2020322：entities/tracks/clips 的 sort 与 name/kind 过滤。
    fn list_fixture() -> YebanProjectV1 {
        use yeban_model::project::{ClipContent, ClipPoolEntry, SceneV3, SectionV3};
        use yeban_model::{AssetHash, EntityId, TrackKind, TrackV3};
        let id = |n: u64| format!("{n:026}").parse::<EntityId>().expect("entity id");
        let mut project = YebanProjectV1::default();
        for (n, name, kind) in [
            (1_u64, "Bravo", TrackKind::Midi),
            (2, "alpha", TrackKind::Audio),
            (3, "Alpha Lead", TrackKind::Midi),
        ] {
            let track = TrackV3 {
                id: id(n),
                name: name.to_owned(),
                kind,
                ..TrackV3::default()
            };
            project.tracks.insert(id(n), track);
        }
        project.sections.insert(
            id(4),
            SectionV3 {
                id: id(4),
                name: "Intro".to_owned(),
                start_tick: 0,
                end_tick: 960,
                color: None,
            },
        );
        project.scenes.insert(
            id(5),
            SceneV3 {
                id: id(5),
                name: "Verse Scene".to_owned(),
                tempo: None,
                color: None,
                slots: std::collections::BTreeMap::new(),
            },
        );
        project.clip_pool.insert(
            id(6),
            ClipPoolEntry {
                id: id(6),
                name: "Motif".to_owned(),
                content: ClipContent::Midi {
                    notes: std::collections::BTreeMap::new(),
                },
            },
        );
        project.clip_pool.insert(
            id(7),
            ClipPoolEntry {
                id: id(7),
                name: "motif vox".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash("0".repeat(64)),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        project
    }

    fn entity_names(data: &Value) -> Vec<String> {
        data["entities"]
            .as_array()
            .expect("entities array")
            .iter()
            .map(|e| e["name"].as_str().expect("name").to_owned())
            .collect()
    }

    #[test]
    fn list_sort_and_filters_2020322() {
        let project = list_fixture();
        let run = |args: Value| {
            let query = parse(args.as_object().unwrap()).expect("parse query");
            data(&project, &query).expect("query data")
        };

        // 缺省：旧组序、page 无 sort/filters、映射全量。
        let base = run(json!({}));
        assert_eq!(
            entity_names(&base),
            [
                "Bravo",
                "alpha",
                "Alpha Lead",
                "Intro",
                "Verse Scene",
                "Motif",
                "motif vox"
            ]
        );
        assert_eq!(base["page"]["total"], 7);
        assert!(base["page"].get("sort").is_none());
        assert_eq!(base["project"]["tracks"].as_object().unwrap().len(), 3);
        assert_eq!(base["project"]["clip_pool"].as_object().unwrap().len(), 2);

        // sort=name / nameDesc / kind / created。
        assert_eq!(
            entity_names(&run(json!({"sort": "name"}))),
            [
                "alpha",
                "Alpha Lead",
                "Bravo",
                "Intro",
                "Motif",
                "motif vox",
                "Verse Scene"
            ]
        );
        assert_eq!(
            entity_names(&run(json!({"sort": "nameDesc"}))),
            [
                "Verse Scene",
                "motif vox",
                "Motif",
                "Intro",
                "Bravo",
                "Alpha Lead",
                "alpha"
            ]
        );
        assert_eq!(
            entity_names(&run(json!({"sort": "kind"}))),
            [
                "alpha",
                "Alpha Lead",
                "Bravo",
                "Intro",
                "Verse Scene",
                "Motif",
                "motif vox"
            ]
        );
        assert_eq!(
            entity_names(&run(json!({"sort": "created"}))),
            entity_names(&base)
        );

        // nameQuery：大小写不敏感子串，entities 与映射同口径，page 回读口径。
        let filtered = run(json!({"nameQuery": "ALPHA"}));
        assert_eq!(entity_names(&filtered), ["alpha", "Alpha Lead"]);
        assert_eq!(filtered["page"]["total"], 2);
        assert_eq!(filtered["page"]["filters"]["nameQuery"], "ALPHA");
        assert_eq!(filtered["project"]["tracks"].as_object().unwrap().len(), 2);
        assert_eq!(
            filtered["project"]["clip_pool"].as_object().unwrap().len(),
            0
        );

        // kind 过滤：entityKind / trackKind / clipKind，及矛盾组合为空。
        assert_eq!(
            entity_names(&run(json!({"entityKind": "clip"}))),
            ["Motif", "motif vox"]
        );
        assert_eq!(
            entity_names(&run(json!({"trackKind": "Midi"}))),
            ["Bravo", "Alpha Lead"]
        );
        assert_eq!(
            entity_names(&run(json!({"clipKind": "audio"}))),
            ["motif vox"]
        );
        assert_eq!(
            entity_names(&run(json!({"entityKind": "section", "trackKind": "Midi"}))),
            Vec::<String>::new()
        );

        // 过滤后分页：total 是过滤后计数，窗口在排序后列表上切。
        let paged = run(json!({"sort": "name", "limit": 2, "offset": 1}));
        assert_eq!(entity_names(&paged), ["Alpha Lead", "Bravo"]);
        assert_eq!(paged["page"]["total"], 7);
        assert_eq!(paged["page"]["sort"], "name");
    }

    #[test]
    fn list_sort_and_filter_invalid_values_rejected_2020322() {
        for args in [
            json!({"sort": "size"}),
            json!({"sort": 1}),
            json!({"entityKind": "note"}),
            json!({"trackKind": "midi"}),
            json!({"clipKind": "Midi"}),
            json!({"nameQuery": 3}),
        ] {
            assert!(
                parse(args.as_object().unwrap()).is_err(),
                "must reject {args}"
            );
        }
    }

    #[test]
    fn tracks_mix_exposes_invert_polarity() {
        let mut project = yeban_model::YebanProjectV1::default();
        let t_default = yeban_model::EntityId::new();
        let t_inv = yeban_model::EntityId::new();
        project.tracks.insert(
            t_default,
            yeban_model::TrackV3 {
                id: t_default,
                name: "Normal".to_owned(),
                ..yeban_model::TrackV3::default()
            },
        );
        project.tracks.insert(
            t_inv,
            yeban_model::TrackV3 {
                id: t_inv,
                name: "Inverted".to_owned(),
                invert_polarity: Some(true),
                ..yeban_model::TrackV3::default()
            },
        );
        let val = project_view(&project, &["tracks.mix".to_owned()]).expect("project_view");
        assert_eq!(
            val["tracks"][t_default.to_canonical_string()]["invert_polarity"],
            false
        );
        assert_eq!(
            val["tracks"][t_inv.to_canonical_string()]["invert_polarity"],
            true
        );
    }
    fn query_fixture_20261231() -> (YebanProjectV1, yeban_model::EntityId, yeban_model::EntityId) {
        use std::collections::BTreeMap;
        use yeban_model::music::MidiNote;
        use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry};
        use yeban_model::{EntityId, TrackKind, TrackV3};
        let id = |n: u64| format!("{n:026}").parse::<EntityId>().expect("entity id");
        let track_id = id(1);
        let clip_id = id(6);
        let mut notes = BTreeMap::new();
        for n in 101_u64..=106 {
            let note_id = id(n);
            notes.insert(
                note_id,
                MidiNote {
                    id: note_id,
                    start_tick: (n - 101) * 120,
                    duration_ticks: 120,
                    pitch: 60,
                    velocity: 100,
                    channel: None,
                    probability: None,
                    ratchet: None,
                    micro_timing_ticks: None,
                    slide: None,
                    pitch_bend_curve: Vec::new(),
                    syllable: None,
                    phonemes: Vec::new(),
                    detune_cents: None,
                },
            );
        }
        let mut track = TrackV3 {
            id: track_id,
            name: "Lead".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        let mut placement_a = ClipPlacement {
            id: id(901),
            clip_id,
            start_tick: 0,
            duration_ticks: 480,
            muted: true,
            ..ClipPlacement::default()
        };
        placement_a.loop_config.enabled = false;
        let mut placement_b = ClipPlacement {
            id: id(902),
            clip_id,
            start_tick: 480,
            duration_ticks: 480,
            ..ClipPlacement::default()
        };
        placement_b.loop_config.enabled = false;
        track.clips.insert(placement_a.id, placement_a);
        track.clips.insert(placement_b.id, placement_b);
        let mut project = YebanProjectV1::default();
        project.tracks.insert(track_id, track);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "Motif".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        for n in [7_u64, 8] {
            let cid = id(n);
            project.clip_pool.insert(
                cid,
                ClipPoolEntry {
                    id: cid,
                    name: format!("Empty-{n}"),
                    content: ClipContent::Midi {
                        notes: BTreeMap::new(),
                    },
                },
            );
        }
        (project, track_id, clip_id)
    }

    fn run_query_20261231(project: &YebanProjectV1, args: Value) -> Value {
        let query = parse(args.as_object().expect("args object")).expect("parse query");
        data(project, &query).expect("query data")
    }

    #[test]
    fn selector_order_independent_union_20261231() {
        let (project, track_id, clip_id) = query_fixture_20261231();
        let track_key = track_id.to_canonical_string();
        let clip_key = clip_id.to_canonical_string();

        for fields in [
            json!(["tracks.mix", "tracks"]),
            json!(["tracks", "tracks.mix"]),
        ] {
            let out = run_query_20261231(&project, json!({"fields": fields}));
            let track = &out["project"]["tracks"][&track_key];
            for key in [
                "armed",
                "frozen",
                "inputChannels",
                "delay_samples",
                "tune_offset_cents",
            ] {
                assert!(
                    track.get(key).is_some(),
                    "tracks+racks.mix {fields} lost {key}: {track}"
                );
            }
        }
        for fields in [
            json!(["tracks.sampler", "tracks"]),
            json!(["tracks", "tracks.sampler"]),
        ] {
            let out = run_query_20261231(&project, json!({"fields": fields}));
            assert!(
                out["project"]["tracks"][&track_key]
                    .get("sampler")
                    .is_some(),
                "tracks+tracks.sampler {fields} lost sampler"
            );
        }
        for fields in [
            json!(["clip_pool.usage", "clip_pool"]),
            json!(["clip_pool", "clip_pool.usage"]),
        ] {
            let out = run_query_20261231(&project, json!({"fields": fields}));
            let clip = &out["project"]["clip_pool"][&clip_key];
            assert_eq!(clip["name"], "Motif", "summary fields lost: {clip}");
            assert_eq!(clip["placementCount"], 2, "usage count lost: {clip}");
            assert_eq!(clip["mutedPlacementCount"], 1, "muted count lost: {clip}");
        }
        for fields in [
            json!(["clip_pool.full", "clip_pool.usage"]),
            json!(["clip_pool.usage", "clip_pool.full"]),
        ] {
            let out = run_query_20261231(&project, json!({"fields": fields}));
            let clip = &out["project"]["clip_pool"][&clip_key];
            assert_eq!(clip["placementCount"], 2, "full+usage lost count: {clip}");
            assert_eq!(
                clip["mutedPlacementCount"], 1,
                "full+usage lost muted: {clip}"
            );
            assert!(
                clip["content"]["Midi"]["notes"].is_object(),
                "full notes lost: {clip}"
            );
        }
        // 单选 clip_pool.full 必须保持稀疏，不得回落顶层默认全量视图。
        let full = run_query_20261231(&project, json!({"fields": ["clip_pool.full"]}));
        let keys: Vec<&String> = full["project"]
            .as_object()
            .expect("project object")
            .keys()
            .collect();
        assert_eq!(
            keys,
            vec!["clip_pool"],
            "single clip_pool.full leaked fields"
        );
        assert!(full["notesPage"].is_object());
        assert!(full["clipsPage"].is_object());
    }

    #[test]
    fn single_clip_pool_full_stays_sparse_20261231() {
        let (project, _, clip_id) = query_fixture_20261231();
        let out = run_query_20261231(&project, json!({"fields": ["clip_pool.full"]}));
        let keys: Vec<&String> = out["project"]
            .as_object()
            .expect("project object")
            .keys()
            .collect();
        assert_eq!(
            keys,
            vec!["clip_pool"],
            "single clip_pool.full leaked fields"
        );
        let pool = out["project"]["clip_pool"]
            .as_object()
            .expect("clip_pool object");
        assert_eq!(pool.len(), 3);
        assert!(
            pool[&clip_id.to_canonical_string()]["content"]["Midi"]["notes"].is_object(),
            "clip_pool.full must retain full notes"
        );
        assert!(out["notesPage"].is_object());
        assert!(out["clipsPage"].is_object());
    }

    #[test]
    fn pagination_limits_and_cursor_offset_20261231() {
        for args in [
            json!({"fields": ["clip_pool.full"], "noteLimit": 0}),
            json!({"fields": ["clip_pool.full"], "clipLimit": 0}),
            json!({"limit": 0}),
        ] {
            assert!(
                parse(args.as_object().unwrap()).is_err(),
                "must reject {args}"
            );
        }
        let clamped = parse(
            json!({"fields": ["clip_pool.full"], "noteLimit": 100000, "clipLimit": 100000})
                .as_object()
                .unwrap(),
        )
        .expect("clamp parse");
        let (project, _, _) = query_fixture_20261231();
        let clamped_out = data(&project, &clamped).expect("clamped data");
        assert_eq!(clamped_out["notesPage"]["limit"], MAX_LIMIT);
        assert_eq!(clamped_out["clipsPage"]["limit"], MAX_LIMIT);
        assert_eq!(clamped_out["notesPage"]["limitClamped"], true);
        assert_eq!(clamped_out["clipsPage"]["limitClamped"], true);
        let id = |n: u64| format!("{n:026}");
        let mut args = json!({
            "fields": ["clip_pool.full"],
            "noteAfterId": id(103),
            "noteOffset": 1,
            "noteLimit": 2,
            "clipLimit": 10,
        });
        let out = run_query_20261231(&project, args.clone());
        let clip = &out["project"]["clip_pool"][&id(6)];
        let note_keys: Vec<&String> = clip["content"]["Midi"]["notes"]
            .as_object()
            .expect("notes object")
            .keys()
            .collect();
        assert_eq!(note_keys, vec![&id(105), &id(106)], "cursor+offset notes");
        assert_eq!(out["notesPage"]["offset"], 1);
        assert_eq!(out["notesPage"]["returned"], 2);
        assert_eq!(out["notesPage"]["hasMore"], false);

        args = json!({
            "fields": ["clip_pool.full"],
            "clipAfterId": id(6),
            "clipOffset": 1,
            "clipLimit": 10,
            "noteLimit": 1,
        });
        let out = run_query_20261231(&project, args);
        let clip_keys: Vec<&String> = out["project"]["clip_pool"]
            .as_object()
            .expect("clip_pool object")
            .keys()
            .collect();
        assert_eq!(clip_keys, vec![&id(8)], "clip cursor+offset window");
        assert_eq!(out["clipsPage"]["offset"], 1);
        assert_eq!(out["clipsPage"]["returned"], 1);
        assert_eq!(out["clipsPage"]["total"], 3);

        // 显式一侧 limit / clipId 过滤时两页元数据都必须存在。
        for args in [
            json!({"fields": ["clip_pool.full"], "clipLimit": 1}),
            json!({"fields": ["clip_pool.full"], "noteLimit": 1}),
            json!({"fields": ["clip_pool.full"], "clipId": id(6)}),
        ] {
            let out = run_query_20261231(&project, args.clone());
            assert!(out["notesPage"].is_object(), "notesPage missing for {args}");
            assert!(out["clipsPage"].is_object(), "clipsPage missing for {args}");
            assert!(out["notesPage"]["total"].is_u64());
            assert!(out["clipsPage"]["total"].is_u64());
        }
    }
}
