//! 便捷寻址：按名 / 按序号解析音轨、片段、段落身份（T-FIX-563）。
//!
//! 错误 message/hint 走 `crate::locale` 目录随会话语言
//! （T-FIX-2020661，跟踪清单 ISS-MY9ZQ5B1-D2583A 第 3 项）；
//! zh-CN 文案与目录化之前逐字一致，默认行为不变。

use std::str::FromStr as _;

use serde_json::{Map, Value};
use yeban_model::display_name::normalize_display_name;
use yeban_model::{EntityId, YebanProjectV1};

use super::error::Fault;
use crate::locale::{Locale, Msg};
use crate::recovery::MAX_CANDIDATES;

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
    locale: Locale,
) -> Result<Option<ResolvedRef>, Fault> {
    let by_id = read_ulid(args, "trackId", locale)?;
    let by_index = match read_index(args, "trackIndex", locale)? {
        None => None,
        Some(index) => Some(resolve_track_by_index(project, index, locale)?),
    };
    let by_name = match read_name(args, "trackName", locale)? {
        None => None,
        Some(name) => Some(resolve_track_by_name(
            project,
            &name,
            by_id.or(by_index),
            locale,
        )?),
    };
    combine(
        "track",
        "trackId / trackName / trackIndex",
        by_id,
        by_name,
        by_index,
        locale,
    )
}

/// `resolve_track` 的"必填"变体：没有给任何一种引用时报缺参错误。
pub fn resolve_track_required(
    project: &YebanProjectV1,
    args: &Map<String, Value>,
    locale: Locale,
) -> Result<ResolvedRef, Fault> {
    resolve_track(project, args, locale)?.ok_or_else(|| missing_track_ref(locale))
}

/// 解析一条片段引用：`clipId` / `clipName`。
pub fn resolve_clip(
    project: &YebanProjectV1,
    args: &Map<String, Value>,
    locale: Locale,
) -> Result<Option<ResolvedRef>, Fault> {
    let by_id = read_ulid(args, "clipId", locale)?;
    let by_name = match read_name(args, "clipName", locale)? {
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
                return Err(fault_json!(conflict, locale.render(
                    Msg::ClipNameNotExistingWithClipId,
                    &[&name, &clip_token],
                ), "reason": "clipNameNotExistingWithClipId",
                    "clipId": clip_token,
                    "clipName": name,
                    "hint": locale.render(Msg::ClipNameNotExistingWithClipIdHint, &[]),));
            }
            Some(resolve_clip_by_name(project, &name, by_id, locale)?)
        }
    };
    combine("clip", "clipId / clipName", by_id, by_name, None, locale)
}

/// 按名解析一条段落：`sectionName`（只在 `removeSection` op 里用）。
pub fn resolve_section_by_name(
    project: &YebanProjectV1,
    name: &str,
    locale: Locale,
) -> Result<EntityId, Fault> {
    let query = normalize_display_name(name);
    let matches: Vec<_> = project
        .sections
        .values()
        .filter(|section| name_matches(&section.name, &query))
        .collect();
    match matches.len() {
        0 => Err(
            fault_json!(entity_not_found, locale.render(Msg::SectionNotFoundByName, &[name]), "reason": "sectionNotFoundByName",
                "sectionName": name,
                "hint": locale.render(Msg::SectionNotFoundByNameHint, &[]),),
        ),
        1 => Ok(matches[0].id),
        _ => Err(fault_json!(invalid_param, locale.render(
                Msg::AmbiguousSectionName,
                &[name, &matches.len().to_string()],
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
                "hint": locale.render(Msg::AmbiguousSectionNameHint, &[]),)),
    }
}

/// 至少给一个音轨引用时用的缺参错误（与既有 `arg_id` 的缺参口径同型，但点名三种写法）。
#[must_use]
pub fn missing_track_ref(locale: Locale) -> Fault {
    Fault::invalid_param_msg(locale.render(Msg::MissingTrackRef, &[]))
}

/// 合并同一实体的多路引用：全缺 ⇒ `None`；一路 ⇒ 它；多路一致 ⇒ 它（回显取走了
/// 名字/序号的那路）；多路不一致 ⇒ 响亮拒绝（不猜）。
fn combine(
    kind: &str,
    alternatives: &str,
    by_id: Option<EntityId>,
    by_name: Option<EntityId>,
    by_index: Option<EntityId>,
    locale: Locale,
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
                Err(fault_json!(invalid_param, locale.render(
                        Msg::RefConflict,
                        &[kind, &given.join(" / ")],
                    ), "reason": format!("{kind}RefConflict"),
                        "candidates": given,
                        "hint": locale.render(Msg::RefConflictHint, &[alternatives]),))
            }
        }
    }
}

/// 引用种类的回显键：`track` ⇒ `trackId`，`clip` ⇒ `clipId`。
fn id_key(kind: &str) -> String {
    format!("{kind}Id")
}

/// 读 ULID 引用：缺 ⇒ `None`；字符串 ⇒ 解析（非法响亮拒绝）；非字符串 ⇒ 响亮拒绝。
fn read_ulid(
    args: &Map<String, Value>,
    name: &str,
    locale: Locale,
) -> Result<Option<EntityId>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                Fault::invalid_param_msg(locale.render(Msg::RefUlidNotString, &[name]))
            })?;
            EntityId::from_str(text).map(Some).map_err(|error| {
                Fault::invalid_param_msg(
                    locale.render(Msg::RefUlidInvalid, &[name, &error.to_string()]),
                )
            })
        }
    }
}

/// 读名字引用：缺 ⇒ `None`；空串响亮拒绝；非字符串响亮拒绝。
fn read_name(
    args: &Map<String, Value>,
    name: &str,
    locale: Locale,
) -> Result<Option<String>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                Fault::invalid_param_msg(locale.render(Msg::RefNameNotString, &[name]))
            })?;
            if text.is_empty() {
                return Err(Fault::invalid_param_msg(
                    locale.render(Msg::RefNameEmpty, &[name]),
                ));
            }
            Ok(Some(text.to_owned()))
        }
    }
}

/// 读序号引用：缺 ⇒ `None`；非负整数 ⇒ `Some(usize)`；其他 ⇒ 响亮拒绝。
fn read_index(
    args: &Map<String, Value>,
    name: &str,
    locale: Locale,
) -> Result<Option<usize>, Fault> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let number = value.as_u64().ok_or_else(|| {
                Fault::invalid_param_msg(locale.render(Msg::RefIndexNotNonNegative, &[name]))
            })?;
            usize::try_from(number).map(Some).map_err(|_| {
                Fault::invalid_param_msg(locale.render(Msg::RefIndexTooLarge, &[name]))
            })
        }
    }
}

/// 按名解析音轨：精确匹配；零命中 ⇒ `TRACK_NOT_FOUND`；多命中但有并存的
/// `trackId`/`trackIndex` 显式指名且命中其中之一时按其消歧，否则候选报错。
fn resolve_track_by_name(
    project: &YebanProjectV1,
    name: &str,
    preferred: Option<EntityId>,
    locale: Locale,
) -> Result<EntityId, Fault> {
    let query = normalize_display_name(name);
    let matches: Vec<_> = project
        .tracks
        .values()
        .filter(|track| name_matches(&track.name, &query))
        .collect();
    match matches.len() {
        0 => Err(
            fault_json!(track_not_found, locale.render(Msg::TrackNotFoundByName, &[name]), "reason": "trackNotFoundByName",
                "trackName": name,
                "hint": locale.render(Msg::TrackNotFoundByNameHint, &[]),),
        ),
        1 => Ok(matches[0].id),
        _ => {
            let total = matches.len();
            let candidate_ids: Vec<String> = matches
                .iter()
                .map(|track| track.id.to_canonical_string())
                .collect();
            if let Some(chosen) = preferred {
                if matches.iter().any(|track| track.id == chosen) {
                    return Ok(chosen);
                }
                let chosen_text = chosen.to_canonical_string();
                let shown: Vec<String> =
                    candidate_ids.iter().take(MAX_CANDIDATES).cloned().collect();
                let mut given = format!("{chosen_text} / {}", shown.join(" / "));
                if total > shown.len() {
                    given = format!("{given} (+{} more)", total - shown.len());
                }
                let mut payload = Map::new();
                payload.insert("reason".to_owned(), Value::from("trackRefConflict"));
                payload.insert("trackName".to_owned(), Value::from(name));
                payload.insert("providedTrackId".to_owned(), Value::from(chosen_text));
                payload.insert(
                    "hint".to_owned(),
                    Value::from(locale.render(Msg::AmbiguousTrackNameHint, &[])),
                );
                let display = project.display_track_ids();
                let candidate_objects: Vec<Value> = matches
                    .iter()
                    .map(|track| {
                        serde_json::json!({
                            "trackId": track.id.to_canonical_string(),
                            "name": track.name,
                            "index": display.iter().position(|id| id == &track.id),
                        })
                    })
                    .collect();
                // ISS-MXSOI589-C72D83: include {trackId, name, index} objects matching ambiguous-name branch.
                attach_capped_candidates(&mut payload, total, candidate_objects);
                return Err(Fault::invalid_param(
                    locale.render(Msg::RefConflict, &["track", &given]),
                    Value::Object(payload),
                ));
            }
            let display = project.display_track_ids();
            let mut candidates: Vec<Value> = matches
                .iter()
                .map(|track| {
                    serde_json::json!({
                        "trackId": track.id.to_canonical_string(),
                        "name": track.name,
                        "index": display.iter().position(|id| id == &track.id),
                    })
                })
                .collect();
            // ISS-MY5HONE0-1DA3FA: sort ambiguousTrackName candidates by display track index.
            candidates.sort_by_key(|c| c.get("index").and_then(Value::as_u64).unwrap_or(u64::MAX));
            let mut payload = Map::new();
            payload.insert("reason".to_owned(), Value::from("ambiguousTrackName"));
            payload.insert("trackName".to_owned(), Value::from(name));
            payload.insert(
                "hint".to_owned(),
                Value::from(locale.render(Msg::AmbiguousTrackNameHint, &[])),
            );
            attach_capped_candidates(&mut payload, total, candidates);
            Err(Fault::invalid_param(
                locale.render(Msg::AmbiguousTrackName, &[name, &total.to_string()]),
                Value::Object(payload),
            ))
        }
    }
}

/// 按序号解析音轨：`display_track_ids()` 里的位置（不含主总线）。
fn resolve_track_by_index(
    project: &YebanProjectV1,
    index: usize,
    locale: Locale,
) -> Result<EntityId, Fault> {
    let ids = project.display_track_ids();
    ids.get(index).copied().ok_or_else(|| {
        fault_json!(index_out_of_bounds, locale.render(
                Msg::TrackIndexOutOfBoundsRef,
                &[&index.to_string(), &ids.len().to_string()],
            ), "reason": "trackIndexOutOfBounds",
                "trackIndex": index,
                "trackCount": ids.len(),
                "hint": locale.render(Msg::TrackIndexOutOfBoundsRefHint, &[]),)
    })
}

/// 按名解析片段：精确匹配；零命中 ⇒ `CLIP_NOT_FOUND`；多命中 ⇒ 候选报错。
fn resolve_clip_by_name(
    project: &YebanProjectV1,
    name: &str,
    preferred: Option<EntityId>,
    locale: Locale,
) -> Result<EntityId, Fault> {
    let query = normalize_display_name(name);
    let matches: Vec<_> = project
        .clip_pool
        .values()
        .filter(|entry| name_matches(&entry.name, &query))
        .collect();
    match matches.len() {
        0 => Err(
            fault_json!(clip_not_found, locale.render(Msg::ClipNotFoundByName, &[name]), "reason": "clipNotFoundByName",
                "clipName": name,
                "hint": locale.render(Msg::ClipNotFoundByNameHint, &[]),),
        ),
        1 => Ok(matches[0].id),
        _ => {
            let total = matches.len();
            let candidate_ids: Vec<String> = matches
                .iter()
                .map(|entry| entry.id.to_canonical_string())
                .collect();
            if let Some(chosen) = preferred {
                if matches.iter().any(|entry| entry.id == chosen) {
                    return Ok(chosen);
                }
                let chosen_text = chosen.to_canonical_string();
                let shown: Vec<String> =
                    candidate_ids.iter().take(MAX_CANDIDATES).cloned().collect();
                let mut given = format!("{chosen_text} / {}", shown.join(" / "));
                if total > shown.len() {
                    given = format!("{given} (+{} more)", total - shown.len());
                }
                let mut payload = Map::new();
                payload.insert("reason".to_owned(), Value::from("clipRefConflict"));
                payload.insert("clipName".to_owned(), Value::from(name));
                payload.insert("providedClipId".to_owned(), Value::from(chosen_text));
                payload.insert(
                    "hint".to_owned(),
                    Value::from(locale.render(Msg::AmbiguousClipNameHint, &[])),
                );
                let candidate_objects: Vec<Value> = matches
                    .iter()
                    .map(|entry| {
                        serde_json::json!({
                            "clipId": entry.id.to_canonical_string(),
                            "name": entry.name,
                            "placements": clip_placements(project, &entry.id),
                        })
                    })
                    .collect();
                // ISS-MXSOI589-C72D83: include {clipId, name, placements} objects matching ambiguousClipName branch.
                attach_capped_candidates(&mut payload, total, candidate_objects);
                return Err(Fault::invalid_param(
                    locale.render(Msg::RefConflict, &["clip", &given]),
                    Value::Object(payload),
                ));
            }
            let candidates: Vec<Value> = matches
                .iter()
                .map(|entry| {
                    serde_json::json!({
                        "clipId": entry.id.to_canonical_string(),
                        "name": entry.name,
                        "placements": clip_placements(project, &entry.id),
                    })
                })
                .collect();
            let mut payload = Map::new();
            payload.insert("reason".to_owned(), Value::from("ambiguousClipName"));
            payload.insert("clipName".to_owned(), Value::from(name));
            payload.insert(
                "hint".to_owned(),
                Value::from(locale.render(Msg::AmbiguousClipNameHint, &[])),
            );
            attach_capped_candidates(&mut payload, total, candidates);
            Err(Fault::invalid_param(
                locale.render(Msg::AmbiguousClipName, &[name, &total.to_string()]),
                Value::Object(payload),
            ))
        }
    }
}

/// 候选对象清单封顶到 [`MAX_CANDIDATES`]，超出时同时披露总数与截断标记，
/// 避免同名实体很多时候选回执随命中数线性放大。
fn attach_capped_candidates(data: &mut Map<String, Value>, total: usize, candidates: Vec<Value>) {
    let truncated = total > MAX_CANDIDATES;
    let shown: Vec<Value> = candidates.into_iter().take(MAX_CANDIDATES).collect();
    data.insert("candidates".to_owned(), Value::Array(shown));
    if truncated {
        data.insert("totalCandidates".to_owned(), Value::from(total));
        data.insert("truncated".to_owned(), Value::Bool(true));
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

    fn fault_text(fault: &Fault) -> (String, String) {
        match fault {
            Fault::Domain { message, data, .. } => (
                message.clone(),
                data.as_ref()
                    .and_then(|data| data.get("hint"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ),
            Fault::Impl { .. } => panic!("domain fault expected"),
        }
    }

    fn has_han(text: &str) -> bool {
        text.chars()
            .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
    }

    #[test]
    fn t20270101_name_ref_errors_follow_locale() {
        // zh-CN 逐字保持目录化之前原文（默认行为不变）。
        let (message, _) = fault_text(&missing_track_ref(Locale::ZhCn));
        assert_eq!(
            message,
            "缺少音轨寻址：`trackId` / `trackName` / `trackIndex` 至少给一个 \
             （按 ULID、按名、按显示序号三选一）"
        );
        // 非中文 locale：message 与 hint 均无汉字、关键参数名保留。
        for locale in Locale::ALL.into_iter().filter(|l| *l != Locale::ZhCn) {
            let (message, _) = fault_text(&missing_track_ref(locale));
            assert_ne!(message, fault_text(&missing_track_ref(Locale::ZhCn)).0);
            if locale != Locale::JaJp {
                assert!(!has_han(&message), "{locale:?} missing ref: {message}");
            }
            assert!(message.contains("trackId"), "{locale:?}: {message}");

            let mut args = Map::new();
            args.insert("trackName".to_owned(), Value::from(""));
            let err = read_name(&args, "trackName", locale).expect_err("empty name rejected");
            let (message, _) = fault_text(&err);
            if locale != Locale::JaJp {
                assert!(!has_han(&message), "{locale:?} empty name: {message}");
            }
            assert!(message.contains("trackName"), "{locale:?}: {message}");

            let mut args = Map::new();
            args.insert("trackIndex".to_owned(), Value::from(-1));
            let err = read_index(&args, "trackIndex", locale).expect_err("negative rejected");
            let (message, _) = fault_text(&err);
            if locale != Locale::JaJp {
                assert!(!has_han(&message), "{locale:?} index: {message}");
            }

            // 多路引用冲突：message + hint 同随 locale。
            let a = EntityId::from_str("01ARZ3NDEKTSV4RRFFQ69G5FAV").expect("ulid");
            let b = EntityId::from_str("01BX5ZZKBKACTAV9WEVGEMMVRZ").expect("ulid");
            let err = combine(
                "track",
                "trackId / trackName / trackIndex",
                Some(a),
                Some(b),
                None,
                locale,
            )
            .expect_err("conflict rejected");
            let (message, hint) = fault_text(&err);
            if locale != Locale::JaJp {
                assert!(!has_han(&message), "{locale:?} conflict: {message}");
                assert!(!has_han(&hint), "{locale:?} conflict hint: {hint}");
            }
            assert!(hint.contains("trackId"), "{locale:?} hint: {hint}");
        }
    }
}
