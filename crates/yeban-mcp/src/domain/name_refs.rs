//! 便捷寻址：按名 / 按序号解析音轨、片段、段落身份（T-FIX-563）。
//!
//! 口径（与 `yeban_edit_automation` 的 `paramName` 同款纪律，见
//! `crates/yeban-mcp/src/tools.rs` 里 `DeviceParam` 的 `paramName` 描述）：
//! - `trackId` / `trackName` / `trackIndex` 三选一；`clipId` / `clipName` 二选一；
//!   `sectionId` / `sectionName` 二选一（只在 `removeSection` op 里）。
//!   并存时必须指向同一实体，不一致响亮拒绝（`reason: "<kind>RefConflict"`），不猜；
//! - 名字**精确匹配**（大小写敏感，空串响亮拒绝）；零命中响亮拒绝
//!   （`reason: "<kind>NotFoundByName"`）；多命中响亮报错并给候选
//!   （`reason: "ambiguous<Kind>Name"`，`candidates[]` 带 id＋name＋位置），不猜；
//! - `trackIndex` 是 `display_track_ids()` 里的位置（不含主总线），与
//!   `yeban_move_track` 的 `newIndex` 同一把尺；越界 `INDEX_OUT_OF_BOUNDS`；
//! - ULID 直给时**不回显**（调用方已经知道它）；只有走了名字/序号才进
//!   `resolvedIds`（`Plan::Propose.resolved_ids` / `AutomationEdit.resolved_ids`）。
//!
//! 名字可以重复：模型不对 `track.name` / `ClipPoolEntry.name` /
//! `SectionV3.name` 做唯一性校验（`yeban_model` 里没有这类校验），
//! 因此多义是**合法输入**，必须报错而不是静默取第一条。

use std::str::FromStr as _;

use serde_json::{Map, Value};
use yeban_model::{EntityId, YebanProjectV1};

use super::error::Fault;
use crate::tools::ErrorCode;

/// 一次引用解析的结果：解析出的身份 + 回显给 `resolvedIds` 的条目。
///
/// `echo` 是 `(键, 值)`：走了名字/序号时为 `Some(("trackId", "<ulid>"))` 这类
/// 单键条目；ULID 直给时为 `None`（调用方已经知道它，不重复回显）。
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

/// 解析一条音轨引用：`trackId` / `trackName` / `trackIndex`。
///
/// 全缺 ⇒ `Ok(None)`（调用方按既有缺参口径报错）；给了才解析。
///
/// # Errors
///
/// 引用非法 / 名字零命中 / 名字多义 / 序号越界 / 并存引用不一致。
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
///
/// # Errors
///
/// 与 [`resolve_track`] 相同，另加全缺时的缺参错误。
pub fn resolve_track_required(
    project: &YebanProjectV1,
    args: &Map<String, Value>,
) -> Result<ResolvedRef, Fault> {
    resolve_track(project, args)?.ok_or_else(missing_track_ref)
}

/// 解析一条片段引用：`clipId` / `clipName`。
///
/// 全缺 ⇒ `Ok(None)`（调用方按既有缺参口径报错）；给了才解析。
///
/// # Errors
///
/// 引用非法 / 名字零命中 / 名字多义 / 并存引用不一致。
pub fn resolve_clip(
    project: &YebanProjectV1,
    args: &Map<String, Value>,
) -> Result<Option<ResolvedRef>, Fault> {
    let by_id = read_ulid(args, "clipId")?;
    let by_name = match read_name(args, "clipName")? {
        None => None,
        Some(name) => Some(resolve_clip_by_name(project, &name)?),
    };
    combine("clip", "clipId / clipName", by_id, by_name, None)
}

/// 按名解析一条段落：`sectionName`（只在 `removeSection` op 里用）。
///
/// # Errors
///
/// 名字零命中 / 名字多义。
pub fn resolve_section_by_name(project: &YebanProjectV1, name: &str) -> Result<EntityId, Fault> {
    let matches: Vec<_> = project
        .sections
        .values()
        .filter(|section| section.name == name)
        .collect();
    match matches.len() {
        0 => Err(Fault::domain_with_data(
            ErrorCode::EntityNotFound,
            format!("没有名为 `{name}` 的段落"),
            serde_json::json!({
                "reason": "sectionNotFoundByName",
                "sectionName": name,
                "hint": "用 yeban_query_project 列出段落名，或给 sectionId 精确指名",
            }),
        )),
        1 => Ok(matches[0].id),
        _ => Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!(
                "段落名 `{name}` 有 {} 个命中，无法唯一确定（不猜）",
                matches.len()
            ),
            serde_json::json!({
                "reason": "ambiguousSectionName",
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
                "hint": "给 sectionId 精确指名要取走的那一段",
            }),
        )),
    }
}

/// 至少给一个音轨引用时用的缺参错误（与既有 `arg_id` 的缺参口径同型，但点名三种写法）。
#[must_use]
pub fn missing_track_ref() -> Fault {
    Fault::domain(
        ErrorCode::InvalidParameterRange,
        "缺少音轨寻址：`trackId` / `trackName` / `trackIndex` 至少给一个 \
         （按 ULID、按名、按显示序号三选一）",
    )
}

/// 至少给一个片段引用时用的缺参错误。
#[must_use]
pub fn missing_clip_ref() -> Fault {
    Fault::domain(
        ErrorCode::InvalidParameterRange,
        "缺少片段寻址：`clipId` / `clipName` 至少给一个（按 ULID、按名二选一）",
    )
}

/// 合并同一实体的多路引用：全缺 ⇒ `None`；一路 ⇒ 它；多路一致 ⇒ 它（回显取走了
/// 名字/序号的那一路）；多路不一致 ⇒ `reason: "<kind>RefConflict"` 响亮拒绝。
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
                Err(Fault::domain_with_data(
                    ErrorCode::InvalidParameterRange,
                    format!(
                        "并存的 {kind} 引用指向不同实体（不猜）：{}",
                        given.join(" / ")
                    ),
                    serde_json::json!({
                        "reason": format!("{kind}RefConflict"),
                        "candidates": given,
                        "hint": format!("{alternatives} 只给一个，或确认它们指向同一实体"),
                    }),
                ))
            }
        }
    }
}

/// 引用种类的回显键：`track` ⇒ `trackId`，`clip` ⇒ `clipId`。
fn id_key(kind: &str) -> String {
    format!("{kind}Id")
}

/// 读 ULID 引用：缺 ⇒ `None`；字符串 ⇒ 解析（非法响亮拒绝）；非字符串 ⇒ 响亮拒绝。
/// 口径与 `domain::arg_id` 一致（同一句错误文案）。
fn read_ulid(args: &Map<String, Value>, name: &str) -> Result<Option<EntityId>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!("`{name}` 必须是 26 字符 ULID 字符串"),
                )
            })?;
            EntityId::from_str(text).map(Some).map_err(|error| {
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!("`{name}` 不是合法 ULID: {error}"),
                )
            })
        }
    }
}

/// 读名字引用：缺 ⇒ `None`；空串响亮拒绝；非字符串响亮拒绝。
fn read_name(args: &Map<String, Value>, name: &str) -> Result<Option<String>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!("`{name}` 必须是字符串"),
                )
            })?;
            if text.is_empty() {
                return Err(Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!("`{name}` 不得为空字符串"),
                ));
            }
            Ok(Some(text.to_owned()))
        }
    }
}

/// 读序号引用：缺 ⇒ `None`；非负整数 ⇒ `Some(usize)`；其他 ⇒ 响亮拒绝。
/// （协议层已先校验 integer 类型；这里只做宽度转换与缺省处理。）
fn read_index(args: &Map<String, Value>, name: &str) -> Result<Option<usize>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let number = value.as_u64().ok_or_else(|| {
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!("`{name}` 必须是非负整数"),
                )
            })?;
            usize::try_from(number).map(Some).map_err(|_| {
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!("`{name}` 超出 usize 表示范围"),
                )
            })
        }
    }
}

/// 按名解析音轨：精确匹配；零命中 ⇒ `TRACK_NOT_FOUND`；多命中 ⇒ 候选报错。
fn resolve_track_by_name(project: &YebanProjectV1, name: &str) -> Result<EntityId, Fault> {
    let matches: Vec<_> = project
        .tracks
        .values()
        .filter(|track| track.name == name)
        .collect();
    match matches.len() {
        0 => Err(Fault::domain_with_data(
            ErrorCode::TrackNotFound,
            format!("没有名为 `{name}` 的音轨"),
            serde_json::json!({
                "reason": "trackNotFoundByName",
                "trackName": name,
                "hint": "用 yeban_query_project 或 get_song_overview 列出音轨名，或给 trackId/trackIndex 精确指名",
            }),
        )),
        1 => Ok(matches[0].id),
        _ => {
            let display = project.display_track_ids();
            Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!(
                    "音轨名 `{name}` 有 {} 个命中，无法唯一确定（不猜）",
                    matches.len()
                ),
                serde_json::json!({
                    "reason": "ambiguousTrackName",
                    "trackName": name,
                    "candidates": matches
                        .iter()
                        .map(|track| serde_json::json!({
                            "trackId": track.id.to_canonical_string(),
                            "name": track.name,
                            "index": display.iter().position(|id| id == &track.id),
                        }))
                        .collect::<Vec<_>>(),
                    "hint": "给 trackId 或 trackIndex 精确指名要操作的那一条（index 是显示顺序里的位置，不含主总线）",
                }),
            ))
        }
    }
}

/// 按序号解析音轨：`display_track_ids()` 里的位置（不含主总线）。
fn resolve_track_by_index(project: &YebanProjectV1, index: usize) -> Result<EntityId, Fault> {
    let ids = project.display_track_ids();
    ids.get(index).copied().ok_or_else(|| {
        Fault::domain_with_data(
            ErrorCode::IndexOutOfBounds,
            format!("trackIndex {index} 越界：显示顺序只有 {} 条轨", ids.len()),
            serde_json::json!({
                "reason": "trackIndexOutOfBounds",
                "trackIndex": index,
                "trackCount": ids.len(),
                "hint": "trackIndex 是显示顺序里的位置（0 起，不含主总线）；用 yeban_query_project 看当前顺序",
            }),
        )
    })
}

/// 按名解析片段：精确匹配；零命中 ⇒ `CLIP_NOT_FOUND`；多命中 ⇒ 候选报错。
fn resolve_clip_by_name(project: &YebanProjectV1, name: &str) -> Result<EntityId, Fault> {
    let matches: Vec<_> = project
        .clip_pool
        .values()
        .filter(|entry| entry.name == name)
        .collect();
    match matches.len() {
        0 => Err(Fault::domain_with_data(
            ErrorCode::ClipNotFound,
            format!("没有名为 `{name}` 的片段"),
            serde_json::json!({
                "reason": "clipNotFoundByName",
                "clipName": name,
                "hint": "用 yeban_query_project 列出片段池条目名，或给 clipId 精确指名",
            }),
        )),
        1 => Ok(matches[0].id),
        _ => Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!(
                "片段名 `{name}` 有 {} 个命中，无法唯一确定（不猜）",
                matches.len()
            ),
            serde_json::json!({
                "reason": "ambiguousClipName",
                "clipName": name,
                "candidates": matches
                    .iter()
                    .map(|entry| serde_json::json!({
                        "clipId": entry.id.to_canonical_string(),
                        "name": entry.name,
                        "placements": clip_placements(project, &entry.id),
                    }))
                    .collect::<Vec<_>>(),
                "hint": "给 clipId 精确指名要编辑的那一条",
            }),
        )),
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

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::samples::filled_project;

    /// 名字解析的最小读数：样板工程里 "Lead" 唯一、"Clip" 唯一、"Intro" 唯一。
    #[test]
    fn name_resolution_finds_unique_tracks_clips_and_sections() {
        let project = filled_project();
        let lead = project
            .tracks
            .values()
            .find(|track| track.name == "Lead")
            .expect("样板工程必须有 Lead 轨");
        let resolved = resolve_track(
            &project,
            &serde_json::json!({"trackName": "Lead"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect("唯一名必须解析")
        .expect("给了引用必须有结果");
        assert_eq!(resolved.id, lead.id);
        assert_eq!(
            resolved.echo,
            Some((
                "trackId".to_owned(),
                Value::from(lead.id.to_canonical_string())
            )),
            "走了名字必须回显"
        );

        let clip = project
            .clip_pool
            .values()
            .find(|entry| entry.name == "Clip")
            .expect("样板工程必须有 Clip 片段");
        let resolved = resolve_clip(
            &project,
            &serde_json::json!({"clipName": "Clip"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect("唯一名必须解析")
        .expect("给了引用必须有结果");
        assert_eq!(resolved.id, clip.id);

        let section = project
            .sections
            .values()
            .find(|section| section.name == "Intro")
            .expect("样板工程必须有 Intro 段落");
        assert_eq!(
            resolve_section_by_name(&project, "Intro").expect("唯一名必须解析"),
            section.id
        );
    }

    /// ULID 直给：解析恒等，不回显。
    #[test]
    fn ulid_reference_resolves_to_itself_without_echo() {
        let project = filled_project();
        let lead = project
            .tracks
            .values()
            .find(|track| track.name == "Lead")
            .expect("样板工程必须有 Lead 轨");
        let resolved = resolve_track(
            &project,
            &serde_json::json!({"trackId": lead.id.to_canonical_string()})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect("ULID 必须解析")
        .expect("给了引用必须有结果");
        assert_eq!(resolved.id, lead.id);
        assert_eq!(resolved.echo, None, "ULID 直给不回显");
    }

    /// 全缺 ⇒ `None`（调用方按既有缺参口径报错，本层不替它报错）。
    #[test]
    fn no_reference_given_returns_none() {
        let project = filled_project();
        assert!(
            resolve_track(&project, &Map::new())
                .expect("全缺不是错误")
                .is_none()
        );
        assert!(
            resolve_clip(&project, &Map::new())
                .expect("全缺不是错误")
                .is_none()
        );
    }

    /// 零命中响亮拒绝，带 `reason`。
    #[test]
    fn unknown_name_is_rejected_with_reason() {
        let project = filled_project();
        let fault = resolve_track(
            &project,
            &serde_json::json!({"trackName": "不存在的轨"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect_err("零命中必须拒绝");
        let Fault::Domain { code, data, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert_eq!(code, ErrorCode::TrackNotFound);
        assert_eq!(
            data.as_ref().expect("data")["reason"],
            "trackNotFoundByName"
        );
        let fault = resolve_clip(
            &project,
            &serde_json::json!({"clipName": "不存在的片段"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect_err("零命中必须拒绝");
        let Fault::Domain { code, data, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert_eq!(code, ErrorCode::ClipNotFound);
        assert_eq!(data.as_ref().expect("data")["reason"], "clipNotFoundByName");
    }

    /// 序号越界响亮拒绝。
    #[test]
    fn track_index_out_of_range_is_rejected() {
        let project = filled_project();
        let count = project.display_track_ids().len();
        let fault = resolve_track(
            &project,
            &serde_json::json!({"trackIndex": count})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect_err("越界必须拒绝");
        let Fault::Domain { code, data, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert_eq!(code, ErrorCode::IndexOutOfBounds);
        assert_eq!(
            data.as_ref().expect("data")["reason"],
            "trackIndexOutOfBounds"
        );
        assert_eq!(
            data.as_ref().expect("data")["trackCount"],
            Value::from(count as u64)
        );
    }

    /// `echo_value`：走了名字/序号 ⇒ 单键对象；ULID 直给 ⇒ 空对象。
    #[test]
    fn echo_value_returns_single_key_object_or_empty_object() {
        let project = filled_project();
        let lead = project
            .tracks
            .values()
            .find(|track| track.name == "Lead")
            .expect("样板工程必须有 Lead 轨");
        let by_name = resolve_track(
            &project,
            &serde_json::json!({"trackName": "Lead"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect("唯一名必须解析")
        .expect("给了引用必须有结果");
        assert_eq!(
            by_name.echo_value(),
            serde_json::json!({"trackId": lead.id.to_canonical_string()})
        );
        let by_id = resolve_track(
            &project,
            &serde_json::json!({"trackId": lead.id.to_canonical_string()})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect("ULID 必须解析")
        .expect("给了引用必须有结果");
        assert_eq!(by_id.echo_value(), serde_json::json!({}));
    }

    /// `resolve_track_required`：全缺 ⇒ 缺参错误；给了引用 ⇒ 与 `resolve_track` 同值。
    #[test]
    fn resolve_track_required_rejects_when_nothing_given() {
        let project = filled_project();
        let fault = resolve_track_required(&project, &Map::new()).expect_err("全缺必须拒绝");
        let Fault::Domain { code, .. } = fault else {
            panic!("必须是领域失败");
        };
        assert_eq!(code, ErrorCode::InvalidParameterRange);
        let lead = project
            .tracks
            .values()
            .find(|track| track.name == "Lead")
            .expect("样板工程必须有 Lead 轨");
        let resolved = resolve_track_required(
            &project,
            &serde_json::json!({"trackName": "Lead"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .expect("唯一名必须解析");
        assert_eq!(resolved.id, lead.id);
    }
}
