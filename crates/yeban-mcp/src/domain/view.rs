//! `yeban_query_project` 的**稀疏视图**与**分页** [MCP-TOOL-004]。
//!
//! ## 两个独立的口子，因为它们是两类不同的事故
//!
//! 1. **字段选择器**（`fields`）：白名单外的选择器一律 `INVALID_FIELD_SELECTOR`。
//!    "静默返回空对象"是最坏的一种成功 —— Agent 会以为自己拿到了数据。
//! 2. **分页**（`limit` / `offset`）：实体的扁平索引被切片，因此响应体积与工程规模
//!    **解耦**。索引项只带 `{kind, id, name}`，**从不**包含音符集 ——
//!    一个百万音符的工程与一个空工程的响应体积在同一量级。
//!    `project.clip_pool` 默认也只给**摘要**（`id` / `name` / `kind` / `noteCount` /
//!    `endTick`），⛔ 不再把每个音符序列化进响应；要全量音符必须**显式**选
//!    `clip_pool.full`（该选择器与音符数线性，适用于明确知道自己在拉大对象的调用方）。
//!    "同一量级"由单元判据
//!    `a_twenty_thousand_note_project_stays_below_sixty_four_kilobytes` 与
//!    `response_bytes_do_not_grow_with_the_number_of_notes` 钉住（20k 实测 4,787 B、
//!    100k 实测 4,789 B；修前 20k `limit:1` 为 3,130,680 B）。
//!
//! ## 为什么选择器是白名单而不是自由 JSONPath
//!
//! 白名单可以**静态**对账：`SELECTORS` 里的每一项都必须能在
//! `YebanProjectV1` 的序列化结果里取到值（判据
//! `every_selector_resolves_against_a_filled_project`）。自由 JSONPath 做不到这件事，
//! 而"选择器语法"本身会变成第二份需要与 `schemas/project.schema.json` 同步的契约。

use serde_json::{Map, Value};

use yeban_model::YebanProjectV1;

use super::error::Fault;
use crate::tools::ErrorCode;

/// 允许的字段选择器（白名单；`snake_case` 与 `schemas/project.schema.json` 一致）。
///
/// 两类形态：
/// - **顶层字段**（`tracks` / `bpm` / …）；
/// - **一层下钻**（`tracks.id`）：根是"实体集合对象"时，按 BTreeMap 键序展开成
///   `{id: {leaf: value}}`；根是普通对象（如 `routing_graph`）时，直接取 `leaf`。
///
/// ⭐ [G15] 例外：`sections.timeline` 是**派生视图** —— 除了根键 `sections`
/// （其值与单独选择 `sections` 逐字节同形，满足"每个选择器都取得到根键"的单元判据），
/// 还输出一个独立顶层键 `sectionsTimeline`（按 `(start_tick, id)` 升序的段落数组）。
/// `sections` 的原始键序是**身份序**（ULID 插入序，⛔ 不是时间序），调用方本来必须自己重排。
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
    // UI 轨道交互线新增：`track_order` 是 schema 顶层键，须进白名单
    //（`view_selectors` 判据双向对账：schema 有而白名单无 ⇒ 静默漏字段）。
    "track_order",
    // take 组表是 schema 顶层键，须进白名单（同上）。
    "take_groups",
    // C3 歌词轨新增：`lyrics` 是 schema 顶层键，须进白名单（同上）。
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
    // T-FIX-1050：轨上的设备链与采样器/音源；此前只能按名字猜轨，或整份 tracks 全量拉取。
    "tracks.devices",
    "tracks.sampler",
    "sections.name",
    "sections.timeline",
    "clip_pool.name",
    // ⭐ T-FIX-366：全量音符的**显式**出口。默认 `clip_pool` 只给摘要；
    // 这个选择器才返回带 `content.Midi.notes` 的完整片段池（体积与音符数线性）。
    "clip_pool.full",
];

/// `limit` 缺省值。
pub const DEFAULT_LIMIT: u64 = 100;

/// `limit` 上限（超过则**夹紧**并在 `page.limitClamped` 里如实报告）。
pub const MAX_LIMIT: u64 = 1000;

/// 把 [`SELECTORS`] 转成 JSON 数组（`json!` 的数组字面只覆盖到 32 项）。
#[must_use]
fn selectors_value() -> Value {
    // `json!` 的数组字面实现只覆盖到 32 项；白名单已到 35 项，按迭代器构造。
    Value::Array(
        SELECTORS
            .iter()
            .map(|selector| Value::from(*selector))
            .collect(),
    )
}

/// `tools/list` 里 `yeban_query_project.fields.items` 的 schema（`#177` 坑⑩）。
///
/// 此前 `fields` 只广播 `{"type": "array"}` ⇒ 合法字段名**无从得知**，外部 Agent
/// 只能猜，而猜错一律 `INVALID_FIELD_SELECTOR`。这里的 `enum` **就是** [`SELECTORS`]
/// 本身：白名单只有一份，广播面与解析面因此不可能漂移（判据 `tests/trap_177.rs`
/// 逐字对账 —— 不是手抄一份 24 项的清单）。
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
///
/// # Errors
///
/// - `limit` 不在 `1..=`[`MAX_LIMIT`] 里（含 0 与负数）→ `INVALID_PARAMETER_RANGE`，
///   `data.expected` 写明区间；`offset` 不是非负整数 → 同码；
/// - `fields` 里有白名单外的选择器（或元素不是字符串）→ `INVALID_FIELD_SELECTOR`。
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
///
/// ⚠ 文案里不能写“非负整数”——那暗示 0 合法，而 0 实际被拒（要空结果请用 `offset` 越界）。
/// `data.expected` 给的是代码里的真实区间 `1..=MAX_LIMIT`；超过上限不是错误（按夹紧处理，
/// 由调用方看 `limitClamped`），所以这里只判类型与下界。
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
///
/// 只用于**下界为 0** 的参数；下界为 1 的参数（`limit`、`bars`）各自有带真实区间的读取器，
/// ⛔ 不要用这里的“非负整数”文案去描述它们（那会把 0 说成合法）。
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
///
/// ⭐ T-FIX-366：这是"响应体积与音符数解耦"的落点。原先 `project_view` 无条件把
/// `YebanProjectV1` 整个序列化，20,000 音符工程 `limit:1` 仍有 3.13 MB；摘要后
/// 默认响应不再包含任何音符。全量音符必须显式选 [`SELECTORS`] 里的
/// `clip_pool.full`（见 [`project_view`] 的 `sections.timeline` 同款例外臂）。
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
///
/// # Errors
///
/// 工程无法序列化成 JSON（理论上不会）。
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

/// 稀疏视图：`fields` 为空时是工程的**稀疏顶层视图**（`clip_pool` 只给摘要）。
///
/// ⭐ T-FIX-366：唯一例外是显式选择 `clip_pool.full` —— 它返回原始片段池
/// （含每个音符），体积与音符数线性；默认视图与 `clip_pool` 选择器都不含音符。
///
/// # Errors
///
/// 工程无法序列化成 JSON（理论上不会）。
pub fn project_view(project: &YebanProjectV1, fields: &[String]) -> Result<Value, Fault> {
    let full = serde_json::to_value(project)
        .map_err(|error| Fault::io_msg(format!("序列化工程视图失败: {error}")))?;
    let mut object = full.as_object().cloned().unwrap_or_default();
    // T-FIX-1425：既有字段不动（`trackCount` 在原始视图里根本不存在，这里补一个
    // 明确不含 Master 的计数，Master 仍由 `master_bus_track_id` 可查）。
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
    // ⭐ T-FIX-366：默认 `project.clip_pool` 只留摘要；全量音符走 `clip_pool.full`。
    object.insert("clip_pool".to_owned(), clip_pool_summary(project));
    // ⭐ T-FIX-659：`tracks[].clips` 里各摆放对象补 `placement_id` 别名（与 `id`
    // 同值），让调用方一眼分清摆放身份与材质 `clip_id`；旧 `id`/`clip_id` 字段不动，
    // 模型与落盘格式也不动（只改查询视图的投影，在字段选择之前注入，各选择器都可见）。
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
            // ⭐ T-FIX-366：全量片段池的显式出口。必须排在通用下钻臂之前 ——
            // 通用臂会把 `full` 当成片段条目里的叶子，取不到值。
            Some(("clip_pool", "full")) => {
                out.insert(
                    "clip_pool".to_owned(),
                    full.get("clip_pool").cloned().unwrap_or(Value::Null),
                );
            }
            // ⭐ [G15] 派生视图：段落按时间轴升序（走独立输出键，⛔ 不改 `sections`
            // 原始形状）。必须排在通用下钻臂**之前** —— 否则这里会静默产出空对象。
            // ⚠ 根键 `sections` 必须**同时**出现（取不到根键 = 白名单与数据模型漂移，
            // 单元判据 `every_selector_resolves_against_a_filled_project` 钉住这件事）；
            // 其值与单独选择 `sections` 时**逐字节同形**（同一份序列化投影的克隆）。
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
            // T-FIX-1050：`tracks.sampler` 对**未绑定**的轨也要有键（null），
            // 否则通用下钻会把"没有采样器"与"字段不存在"混为一谈。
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
                    // 普通对象 + 一层下钻（如 `routing_graph.nodes`）。
                    Some(Value::Object(inner)) if inner.contains_key(leaf) => {
                        let mut merged = out
                            .get(root)
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        merged.insert(leaf.to_owned(), inner[leaf].clone());
                        merged
                    }
                    // 实体集合对象 + 一层下钻（如 `tracks.id`）：按键序展开。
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
///
/// 只改 `project_view` 产出的投影：模型不变、落盘不变；`clips` 为空的音轨无事可做。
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
///
/// **刻意不含音符** —— 这是"防止海量音符撑爆 Agent 上下文"的落点。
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
