//! 便捷寻址：按名 / 按序号解析音轨、片段、段落身份（T-FIX-563）。

use std::str::FromStr as _;

use serde_json::{Map, Value};
use yeban_model::display_name::normalize_display_name;
use yeban_model::{EntityId, YebanProjectV1};

use super::error::Fault;

/// 一次引用解析的结果：解析出的身份 + 回显给 `resolvedIds` 的条目。
#[derive(Debug, Clone)]
pub struct ResolvedRef {
    /// 解析出的身份。
    pub id: EntityId,
    /// 回显给 `resolvedIds` 的条目；ULID 直给时为 `None`。
    pub echo: Option<(String, Value)>,
}

impl ResolvedRef {
    /// 回显成 `resolvedIds` 的值：走了名字/序号时为单键对象，否则为空对象。
    #[must_use]
    pub fn echo_value(&self) -> Value {
        let mut map = Map::new();
        if let Some((key, value)) = &self.echo {
            map.insert(key.clone(), value.clone());
        }
        Value::Object(map)
    }
}

/// 名字相等按 NFC 规范形判（T-FIX-2020681）：存量 NFD 名与 NFC 查询
/// 视觉相同即同一名字；两条视觉相同实体并存时按名查找命中两条，
/// 由各解析器响亮报 ambiguous，不再各自精确形式静默命中一条。
fn name_matches(stored: &str, query_normalized: &str) -> bool {
    normalize_display_name(stored) == query_normalized
}

/// 解析一条音轨引用：`trackId` / `trackName` / `trackIndex`。
pub fn resolve_track(
    project: &YebanProjectV1,
    args: &Map<String, Value>,
) -> Result<Option<ResolvedRef>, Fault> {
    let by_id = read_ulid(args, "trackId")?;
    let by_name = match read_name(args, "trackName")? {
        None => None,
        Some(name) => Some(resolve_track_by_name(project, &name)?),
    };
    let by_index = match read_index(args, "trackIndex")? {
        None => None,
        Some(index) => Some(resolve_track_by_index(project, index)?),
    };
    combine(
        "track",
        "trackId / trackName / trackIndex",
        by_id,
        by_name,
        by_index,
    )
}

/// `resolve_track` 的"必填"变体：没有给任何一种引用时报缺参错误。
pub fn resolve_track_required(
    project: &YebanProjectV1,
    args: &Map<String, Value>,
) -> Result<ResolvedRef, Fault> {
    resolve_track(project, args)?.ok_or_else(missing_track_ref)
}

/// 解析一条片段引用：`clipId` / `clipName`。
pub fn resolve_clip(
    project: &YebanProjectV1,
    args: &Map<String, Value>,
) -> Result<Option<ResolvedRef>, Fault> {
    let by_id = read_ulid(args, "clipId")?;
    let by_name = match read_name(args, "clipName")? {
        None => None,
        Some(name) => {
            if let Some(clip_id) = by_id
                && !project
                    .clip_pool
                    .values()
                    .any(|entry| name_matches(&entry.name, &normalize_display_name(&name)))
            {
                // 给了合法 clipId 时 clipName 只能是对同一片段的名称别名；
                // 新名字是 `create: true` 的标签，不是现有片段寻址。旧实现
                // 先按名查池报 CLIP_NOT_FOUND(clipNotFoundByName)，提示却让
                // 调用方用 clipId 精确指名，与已给 clipId 的实参矛盾。
                let clip_token = clip_id.to_canonical_string();
                return Err(fault_json!(conflict, format!(
                    "`clipName` (`{name}`) 在片段池里不存在，且本次已给 `clipId` ({clip_token})；`create: false` 时 clipName 只能引用与 clipId 相同的现有片段（新片段标签请配 `create: true`）"
                ), "reason": "clipNameNotExistingWithClipId",
                    "clipId": clip_token,
                    "clipName": name,
                    "hint": "编辑现有片段时只给 `clipId`（要改名请用片段改名操作）；`create: true` 时 `clipName` 才是新片段标签",));
            }
            Some(resolve_clip_by_name(project, &name)?)
        }
    };
    combine("clip", "clipId / clipName", by_id, by_name, None)
}

/// 按名解析一条段落：`sectionName`（只在 `removeSection` op 里用）。
pub fn resolve_section_by_name(project: &YebanProjectV1, name: &str) -> Result<EntityId, Fault> {
    let query = normalize_display_name(name);
    let matches: Vec<_> = project
        .sections
        .values()
        .filter(|section| name_matches(&section.name, &query))
        .collect();
    match matches.len() {
        0 => Err(
            fault_json!(entity_not_found, format!("没有名为 `{name}` 的段落"), "reason": "sectionNotFoundByName",
                "sectionName": name,
                "hint": "用 yeban_query_project 列出段落名，或给 sectionId 精确指名",),
        ),
        1 => Ok(matches[0].id),
        _ => Err(fault_json!(invalid_param, format!(
                "段落名 `{name}` 有 {} 个命中，无法唯一确定（不猜）",
                matches.len()
            ), "reason": "ambiguousSectionName",
                "sectionName": name,
                "candidates": matches
                    .iter()
                    .map(|section| serde_json::json!({
                        "sectionId": section.id.to_canonical_string(),
                        "name": section.name,
                        "startTick": section.start_tick,
                        "endTick": section.end_tick,
                    }))
                    .collect::<Vec<_>>(),
                "hint": "给 sectionId 精确指名要取走的那一段",)),
    }
}

/// 至少给一个音轨引用时用的缺参错误（与既有 `arg_id` 的缺参口径同型，但点名三种写法）。
#[must_use]
pub fn missing_track_ref() -> Fault {
    Fault::invalid_param_msg(
        "缺少音轨寻址：`trackId` / `trackName` / `trackIndex` 至少给一个 \
         （按 ULID、按名、按显示序号三选一）",
    )
}

/// 合并同一实体的多路引用：全缺 ⇒ `None`；一路 ⇒ 它；多路一致 ⇒ 它（回显取走了
fn combine(
    kind: &str,
    alternatives: &str,
    by_id: Option<EntityId>,
    by_name: Option<EntityId>,
    by_index: Option<EntityId>,
) -> Result<Option<ResolvedRef>, Fault> {
    let mut found: Vec<(EntityId, Option<(String, Value)>)> = Vec::new();
    if let Some(id) = by_id {
        found.push((id, None));
    }
    if let Some(id) = by_name {
        found.push((
            id,
            Some((id_key(kind), Value::from(id.to_canonical_string()))),
        ));
    }
    if let Some(id) = by_index {
        found.push((
            id,
            Some((id_key(kind), Value::from(id.to_canonical_string()))),
        ));
    }
    match found.as_slice() {
        [] => Ok(None),
        [(id, echo)] => Ok(Some(ResolvedRef {
            id: *id,
            echo: echo.clone(),
        })),
        _ => {
            if found.iter().all(|(id, _)| *id == found[0].0) {
                let echo = found.iter().find_map(|(_, echo)| echo.clone());
                Ok(Some(ResolvedRef {
                    id: found[0].0,
                    echo,
                }))
            } else {
                let given: Vec<String> = found
                    .iter()
                    .map(|(id, _)| id.to_canonical_string())
                    .collect();
                Err(fault_json!(invalid_param, format!(
                        "并存的 {kind} 引用指向不同实体（不猜）：{}",
                        given.join(" / ")
                    ), "reason": format!("{kind}RefConflict"),
                        "candidates": given,
                        "hint": format!("{alternatives} 只给一个，或确认它们指向同一实体"),))
            }
        }
    }
}

/// 引用种类的回显键：`track` ⇒ `trackId`，`clip` ⇒ `clipId`。
fn id_key(kind: &str) -> String {
    format!("{kind}Id")
}

/// 读 ULID 引用：缺 ⇒ `None`；字符串 ⇒ 解析（非法响亮拒绝）；非字符串 ⇒ 响亮拒绝。
fn read_ulid(args: &Map<String, Value>, name: &str) -> Result<Option<EntityId>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                Fault::invalid_param_msg(format!("`{name}` 必须是 26 字符 ULID 字符串"))
            })?;
            EntityId::from_str(text).map(Some).map_err(|error| {
                Fault::invalid_param_msg(format!("`{name}` 不是合法 ULID: {error}"))
            })
        }
    }
}

/// 读名字引用：缺 ⇒ `None`；空串响亮拒绝；非字符串响亮拒绝。
fn read_name(args: &Map<String, Value>, name: &str) -> Result<Option<String>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let text = value
                .as_str()
                .ok_or_else(|| Fault::invalid_param_msg(format!("`{name}` 必须是字符串")))?;
            if text.is_empty() {
                return Err(Fault::invalid_param_msg(format!("`{name}` 不得为空字符串")));
            }
            Ok(Some(text.to_owned()))
        }
    }
}

/// 读序号引用：缺 ⇒ `None`；非负整数 ⇒ `Some(usize)`；其他 ⇒ 响亮拒绝。
fn read_index(args: &Map<String, Value>, name: &str) -> Result<Option<usize>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| Fault::invalid_param_msg(format!("`{name}` 必须是非负整数")))?;
            usize::try_from(number)
                .map(Some)
                .map_err(|_| Fault::invalid_param_msg(format!("`{name}` 超出 usize 表示范围")))
        }
    }
}

/// 按名解析音轨：精确匹配；零命中 ⇒ `TRACK_NOT_FOUND`；多命中 ⇒ 候选报错。
fn resolve_track_by_name(project: &YebanProjectV1, name: &str) -> Result<EntityId, Fault> {
    let query = normalize_display_name(name);
    let matches: Vec<_> = project
        .tracks
        .values()
        .filter(|track| name_matches(&track.name, &query))
        .collect();
    match matches.len() {
        0 => Err(
            fault_json!(track_not_found, format!("没有名为 `{name}` 的音轨"), "reason": "trackNotFoundByName",
                "trackName": name,
                "hint": "用 yeban_query_project 或 get_song_overview 列出音轨名，或给 trackId/trackIndex 精确指名",),
        ),
        1 => Ok(matches[0].id),
        _ => {
            let display = project.display_track_ids();
            Err(fault_json!(invalid_param, format!(
                    "音轨名 `{name}` 有 {} 个命中，无法唯一确定（不猜）",
                    matches.len()
                ), "reason": "ambiguousTrackName",
                    "trackName": name,
                    "candidates": matches
                        .iter()
                        .map(|track| serde_json::json!({
                            "trackId": track.id.to_canonical_string(),
                            "name": track.name,
                            "index": display.iter().position(|id| id == &track.id),
                        }))
                        .collect::<Vec<_>>(),
                    "hint": "给 trackId 或 trackIndex 精确指名要操作的那一条（index 是显示顺序里的位置，不含主总线）",))
        }
    }
}

/// 按序号解析音轨：`display_track_ids()` 里的位置（不含主总线）。
fn resolve_track_by_index(project: &YebanProjectV1, index: usize) -> Result<EntityId, Fault> {
    let ids = project.display_track_ids();
    ids.get(index).copied().ok_or_else(|| {
        fault_json!(index_out_of_bounds, format!("trackIndex {index} 越界：显示顺序只有 {} 条轨", ids.len()), "reason": "trackIndexOutOfBounds",
                "trackIndex": index,
                "trackCount": ids.len(),
                "hint": "trackIndex 是显示顺序里的位置（0 起，不含主总线）；用 yeban_query_project 看当前顺序",)
    })
}

/// 按名解析片段：精确匹配；零命中 ⇒ `CLIP_NOT_FOUND`；多命中 ⇒ 候选报错。
fn resolve_clip_by_name(project: &YebanProjectV1, name: &str) -> Result<EntityId, Fault> {
    let query = normalize_display_name(name);
    let matches: Vec<_> = project
        .clip_pool
        .values()
        .filter(|entry| name_matches(&entry.name, &query))
        .collect();
    match matches.len() {
        0 => Err(
            fault_json!(clip_not_found, format!("没有名为 `{name}` 的片段"), "reason": "clipNotFoundByName",
                "clipName": name,
                "hint": "用 yeban_query_project 列出片段池条目名，或给 clipId 精确指名",),
        ),
        1 => Ok(matches[0].id),
        _ => Err(fault_json!(invalid_param, format!(
                "片段名 `{name}` 有 {} 个命中，无法唯一确定（不猜）",
                matches.len()
            ), "reason": "ambiguousClipName",
                "clipName": name,
                "candidates": matches
                    .iter()
                    .map(|entry| serde_json::json!({
                        "clipId": entry.id.to_canonical_string(),
                        "name": entry.name,
                        "placements": clip_placements(project, &entry.id),
                    }))
                    .collect::<Vec<_>>(),
                "hint": "给 clipId 精确指名要编辑的那一条",)),
    }
}

/// 一条片段在各轨上的摆放（候选里的"位置"）：`{trackId, trackName, startTick}`。
fn clip_placements(project: &YebanProjectV1, clip_id: &EntityId) -> Vec<Value> {
    let mut out = Vec::new();
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if placement.clip_id == *clip_id {
                out.push(serde_json::json!({
                    "trackId": track.id.to_canonical_string(),
                    "trackName": track.name,
                    "startTick": placement.start_tick,
                }));
            }
        }
    }
    out
}
