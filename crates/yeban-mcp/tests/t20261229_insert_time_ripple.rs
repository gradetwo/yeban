//! T-FIX-2020318: `yeban_edit_notes` 新增 `insertTime` 原子时间插入/波纹移位：
//! 一次调用移位 atTick 起的 placements / sections / automation 点，单条历史提交、
//! 一步撤销还原；跨界 section 同步尾部并在 warnings 可见；越界/重叠整批响亮拒绝。
//! 同时保留红对照：旧逐个 placement move 路径不会带动 sections。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-insert-time-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

struct Fx {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
    clip_id: String,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open_fx(tag: &str, placements: usize) -> Fx {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 0 } }),
    );
    // 空工程 + 显式新建一条 MIDI 轨：避免种子片段干扰 placement 计数。
    let added = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "addTrack", "name": "RippleTrack", "trackKind": "Midi" }]
        }),
    );
    let track_id = added["createdTrackIds"][0]
        .as_str()
        .expect("created track id")
        .to_owned();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "RippleClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 240, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    for i in 1..placements {
        let start = i as u64 * 960;
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "add", "startTick": start, "durationTicks": 480 }
            }),
        );
    }
    Fx {
        domain,
        dir,
        track_id,
        clip_id,
    }
}

fn query_project(fx: &mut Fx) -> Value {
    run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "sections"], "limit": 1000 }),
    )["project"]
        .clone()
}

fn history_commits(fx: &mut Fx) -> u64 {
    run_tool(
        &mut fx.domain,
        "yeban_query_project",
        json!({ "fields": [] }),
    )["historyCommits"]
        .as_u64()
        .expect("historyCommits")
}

fn placement_starts(project: &Value, track_id: &str) -> BTreeMap<String, u64> {
    project["tracks"][track_id]["clips"]
        .as_object()
        .expect("clips object")
        .iter()
        .map(|(id, placement)| {
            (
                id.clone(),
                placement["start_tick"].as_u64().expect("start_tick"),
            )
        })
        .collect()
}

fn section_ranges(project: &Value) -> BTreeMap<String, (u64, u64)> {
    project["sections"]
        .as_object()
        .expect("sections object")
        .iter()
        .map(|(id, section)| {
            (
                id.clone(),
                (
                    section["start_tick"].as_u64().expect("start_tick"),
                    section["end_tick"].as_u64().expect("end_tick"),
                ),
            )
        })
        .collect()
}

fn create_sections(fx: &mut Fx, specs: &[(&str, u64, u64)]) -> BTreeMap<String, String> {
    let ids: Vec<String> = specs
        .iter()
        .enumerate()
        .map(|(i, _)| format!("01J8ZQ0000000000000000S{:03}", i))
        .collect();
    let ops: Vec<Value> = specs
        .iter()
        .zip(&ids)
        .map(|((name, start, end), id)| {
            json!({
                "kind": "setSection",
                "section": {
                    "sectionId": id,
                    "create": true,
                    "name": name,
                    "startTick": start,
                    "endTick": end,
                }
            })
        })
        .collect();
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    );
    specs
        .iter()
        .zip(ids)
        .map(|((name, _, _), id)| ((*name).to_owned(), id))
        .collect()
}

fn lane_ticks(fx: &mut Fx) -> Vec<u64> {
    let read = run_tool(
        &mut fx.domain,
        "yeban_edit_automation",
        json!({ "trackId": fx.track_id, "lane": "TrackVolume", "pointsLimit": 1000 }),
    );
    read["lane"]["points"]
        .as_array()
        .expect("lane.points")
        .iter()
        .map(|point| point["tick"].as_u64().expect("tick"))
        .collect()
}

#[test]
fn insert_time_shifts_8_placements_sections_automation_one_call_and_undo_once() {
    let mut fx = open_fx("eight", 8);
    let before = query_project(&mut fx);
    let starts_before = placement_starts(&before, &fx.track_id);
    assert_eq!(starts_before.len(), 8);
    let mut starts_sorted: Vec<u64> = starts_before.values().copied().collect();
    starts_sorted.sort_unstable();
    assert_eq!(
        starts_sorted,
        vec![0, 960, 1920, 2880, 3840, 4800, 5760, 6720]
    );

    let sections = create_sections(
        &mut fx,
        &[
            ("Intro", 0, 960),
            ("Verse", 960, 1920),
            ("Chorus", 1920, 2880),
        ],
    );
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_automation",
        json!({
            "trackId": fx.track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 0, "value": -18.0 },
                { "tick": 960, "value": -12.0 },
                { "tick": 1920, "value": -6.0 }
            ]
        }),
    );
    assert_eq!(lane_ticks(&mut fx), vec![0, 960, 1920]);
    let before = query_project(&mut fx);
    let sections_before = section_ranges(&before);
    assert_eq!(sections_before[&sections["Intro"]], (0, 960));
    let commits_before = history_commits(&mut fx);
    let graph_before = fx.domain.commit_count();

    let delta = 480i64;
    let data = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 0, "deltaTicks": delta }]
        }),
    );
    assert_eq!(data["autoMerged"], json!(true), "{data}");
    assert_eq!(
        data["warnings"],
        json!([]),
        "no spanning sections at tick 0: {data}"
    );

    let after = query_project(&mut fx);
    let starts_after = placement_starts(&after, &fx.track_id);
    for id in starts_before.keys() {
        assert_eq!(
            starts_after[id],
            starts_before[id] + 480,
            "placement {id} shifted"
        );
    }
    let sections_after = section_ranges(&after);
    for (name, id) in &sections {
        let (start, end) = sections_before[id];
        assert_eq!(
            sections_after[id],
            (start + 480, end + 480),
            "section {name} shifted +480"
        );
    }
    assert_eq!(
        lane_ticks(&mut fx),
        vec![480, 1440, 2400],
        "automation points shifted +480"
    );

    let commits_after = history_commits(&mut fx);
    let graph_after = fx.domain.commit_count();
    eprintln!(
        "8 placements insertTime: historyCommits {} -> {} (+{}), graph commits {} -> {} (+{})",
        commits_before,
        commits_after,
        commits_after - commits_before,
        graph_before,
        graph_after,
        graph_after - graph_before
    );
    assert!(
        graph_after - graph_before <= 2,
        "one call must stay single-call/proposal level history delta, got +{}",
        graph_after - graph_before
    );
    assert!(
        commits_after - commits_before <= 2,
        "active history delta too large: +{}",
        commits_after - commits_before
    );

    // 一步撤销还原 placements / sections / automation。
    let undo = run_tool(&mut fx.domain, "yeban_undo", json!({}));
    assert_eq!(
        undo["steps"],
        json!(1),
        "single undo step reverts whole ripple: {undo}"
    );
    let restored = query_project(&mut fx);
    assert_eq!(placement_starts(&restored, &fx.track_id), starts_before);
    assert_eq!(section_ranges(&restored), sections_before);
    assert_eq!(lane_ticks(&mut fx), vec![0, 960, 1920]);
}

#[test]
fn insert_time_handles_64_placements_in_one_call() {
    let mut fx = open_fx("sixtyfour", 64);
    let before = query_project(&mut fx);
    let starts_before = placement_starts(&before, &fx.track_id);
    assert_eq!(starts_before.len(), 64);
    let _ = create_sections(&mut fx, &[("All", 0, 63 * 960 + 480)]);
    let before = query_project(&mut fx);
    let sections_before = section_ranges(&before);
    let graph_before = fx.domain.commit_count();

    let data = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 0, "deltaTicks": 960 }]
        }),
    );
    assert_eq!(data["autoMerged"], json!(true), "{data}");
    let after = query_project(&mut fx);
    let starts_after = placement_starts(&after, &fx.track_id);
    for id in starts_before.keys() {
        assert_eq!(starts_after[id], starts_before[id] + 960, "placement {id}");
    }
    let sections_after = section_ranges(&after);
    for (id, (start, end)) in sections_before {
        assert_eq!(sections_after[&id], (start + 960, end + 960));
    }
    assert!(
        fx.domain.commit_count() - graph_before <= 2,
        "64 placements one-call history delta must stay single-call level"
    );
}

#[test]
fn red_control_individual_moves_leave_sections_behind() {
    let mut fx = open_fx("red-old-path", 8);
    let sections = create_sections(&mut fx, &[("Intro", 0, 960), ("Verse", 960, 1920)]);
    let before = query_project(&mut fx);
    let starts_before = placement_starts(&before, &fx.track_id);
    let sections_before = section_ranges(&before);
    let graph_before = fx.domain.commit_count();
    let history_before = history_commits(&mut fx);

    // 旧路径：8 个 placement 必须逐个 move（8 次 edit_notes 调用）。
    for (placement_id, start) in &starts_before {
        let _ = run_tool(
            &mut fx.domain,
            "yeban_edit_notes",
            json!({
                "trackId": fx.track_id,
                "clipId": fx.clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "move", "placementId": placement_id, "startTick": start + 480 }
            }),
        );
    }
    let after = query_project(&mut fx);
    let starts_after = placement_starts(&after, &fx.track_id);
    for (id, start) in &starts_before {
        assert_eq!(starts_after[id], start + 480);
    }
    assert_eq!(
        section_ranges(&after),
        sections_before,
        "old individual moves do not touch sections {}",
        sections.len()
    );
    let graph_delta = fx.domain.commit_count() - graph_before;
    let history_delta = history_commits(&mut fx) - history_before;
    eprintln!(
        "red control 8 individual moves: graph commits +{graph_delta}, historyCommits +{history_delta}"
    );
    assert!(
        graph_delta >= 16 || history_delta >= 16,
        "old path must reproduce multi-call history growth (got graph +{graph_delta}, history +{history_delta})"
    );
}

#[test]
fn insert_time_spanning_section_warns_and_shifts_following_sections() {
    let mut fx = open_fx("spanning", 1);
    let sections = create_sections(&mut fx, &[("Long", 0, 1920), ("Follow", 1920, 3840)]);
    let data = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 960, "deltaTicks": 480 }]
        }),
    );
    let warnings = data["warnings"].as_array().expect("warnings array");
    let warning = warnings
        .iter()
        .find(|w| w["code"] == "sectionSpanningAtTickExtended")
        .unwrap_or_else(|| panic!("missing spanning section warning: {data}"));
    assert_eq!(warning["sectionId"], json!(sections["Long"]));
    assert_eq!(warning["sectionName"], json!("Long"));
    assert_eq!(warning["oldStartTick"], json!(0));
    assert_eq!(warning["oldEndTick"], json!(1920));
    assert_eq!(warning["newStartTick"], json!(0));
    assert_eq!(warning["newEndTick"], json!(2400));

    let project = query_project(&mut fx);
    let ranges = section_ranges(&project);
    assert_eq!(
        ranges[&sections["Long"]],
        (0, 2400),
        "spanning section end +480"
    );
    assert_eq!(
        ranges[&sections["Follow"]],
        (2400, 4320),
        "following section starts at shifted boundary"
    );
}

#[test]
fn insert_time_negative_shrinks_spanning_section_and_moves_later_placement_left() {
    let mut fx = open_fx("negative", 3);
    let sections = create_sections(&mut fx, &[("A", 0, 1920), ("B", 1920, 2880)]);
    let before = query_project(&mut fx);
    let starts_before = placement_starts(&before, &fx.track_id);

    let data = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 1440, "deltaTicks": -480 }]
        }),
    );
    let warnings = data["warnings"].as_array().expect("warnings");
    let warning = warnings
        .iter()
        .find(|w| w["code"] == "sectionSpanningAtTickExtended")
        .expect("spanning shrink warning");
    assert_eq!(warning["sectionId"], json!(sections["A"]));
    assert_eq!(warning["oldEndTick"], json!(1920));
    assert_eq!(warning["newEndTick"], json!(1440));

    let after = query_project(&mut fx);
    let starts_after = placement_starts(&after, &fx.track_id);
    for (id, old_start) in &starts_before {
        let expected = if *old_start >= 1440 {
            old_start - 480
        } else {
            *old_start
        };
        assert_eq!(starts_after[id], expected, "placement {id}");
    }
    let ranges = section_ranges(&after);
    assert_eq!(
        ranges[&sections["A"]],
        (0, 1440),
        "spanning section shrinks by 480"
    );
    assert_eq!(
        ranges[&sections["B"]],
        (1440, 2400),
        "following section moves left 480"
    );
}

#[test]
fn insert_time_rejects_overlap_and_overflow_atomically() {
    let mut fx = open_fx("reject", 2);
    let sections = create_sections(&mut fx, &[("A", 0, 1920), ("B", 1920, 3840)]);
    // 2 placements at 0 and 960; negative delta -480 at 0 would move both out of bounds? at=0, both shift -480 -> underflow.
    let before = query_project(&mut fx);
    let starts_before = placement_starts(&before, &fx.track_id);
    let ranges_before = section_ranges(&before);
    let history_before = history_commits(&mut fx);

    // 负向移除 at=1920：B 左移 480 会与 A 重叠 → 响亮拒绝。
    let rejected = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 1920, "deltaTicks": -480 }]
        }),
    );
    assert_eq!(
        rejected["status"],
        json!("error"),
        "overlap must reject: {rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["reason"],
        json!("rippleSectionOverlap"),
        "{rejected}"
    );
    assert_eq!(rejected["error"]["data"]["stateChanged"], json!(false));

    // 越界：at=0 delta=+100000000 让 960 起的摆放超上限 → 响亮拒绝。
    let rejected = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "insertTime", "atTick": 0, "deltaTicks": 100_000_000 }]
        }),
    );
    assert_eq!(
        rejected["status"],
        json!("error"),
        "overflow must reject: {rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["reason"],
        json!("rippleTickOutOfRange"),
        "{rejected}"
    );

    // delta 为 0 / 未知字段 / 缺字段均响亮拒绝。
    let rejected = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [{ "kind": "insertTime", "atTick": 0, "deltaTicks": 0 }] }),
    );
    assert_eq!(
        rejected["error"]["data"]["reason"],
        json!("rippleDeltaZero"),
        "{rejected}"
    );
    let rejected = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [{ "kind": "insertTime", "atTick": 0, "deltaTicks": 480, "bogus": 1 }] }),
    );
    assert_eq!(rejected["status"], json!("error"), "{rejected}");

    let after = query_project(&mut fx);
    assert_eq!(
        placement_starts(&after, &fx.track_id),
        starts_before,
        "atomic: placements unchanged"
    );
    assert_eq!(
        section_ranges(&after),
        ranges_before,
        "atomic: sections unchanged"
    );
    assert_eq!(
        history_commits(&mut fx),
        history_before,
        "atomic: no history commit"
    );
    let _ = sections;
}

#[test]
fn insert_time_schema_and_count_registration_exposed() {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let response = {
        let line = json!({"jsonrpc":"2.0","id":"1","method":"tools/list"});
        let resp = dispatcher
            .handle_line(Channel::Stdio, None, &line.to_string())
            .response
            .expect("tools/list response");
        serde_json::to_value(resp).expect("serialize")
    };
    let tools = response["result"]["tools"].as_array().expect("tools array");
    let edit = tools
        .iter()
        .find(|tool| tool["name"] == "yeban_edit_notes")
        .expect("yeban_edit_notes tool");
    let branches = edit["inputSchema"]["properties"]["ops"]["items"]["oneOf"]
        .as_array()
        .expect("oneOf");
    let branch = branches
        .iter()
        .find(|branch| branch["properties"]["kind"]["const"] == "insertTime")
        .unwrap_or_else(|| panic!("missing insertTime schema branch"));
    assert_eq!(branch["required"], json!(["kind", "atTick", "deltaTicks"]));
    let property_names: Vec<&str> = branch["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(property_names, vec!["atTick", "deltaTicks", "kind"]);
    assert_eq!(branch["properties"]["atTick"]["type"], json!("integer"));
    assert_eq!(branch["properties"]["atTick"]["minimum"], json!(0));
    assert_eq!(
        branch["properties"]["atTick"]["maximum"],
        json!(100_000_000)
    );
    assert_eq!(branch["properties"]["deltaTicks"]["type"], json!("integer"));
    let total = branches.len();
    assert!(total > 60, "schema branches present: {total}");
    let kinds = yeban_mcp::domain::notes::OP_KINDS;
    assert!(
        kinds.contains(&"insertTime"),
        "OP_KINDS must register insertTime"
    );
    let ops_desc = edit["inputSchema"]["properties"]["ops"]["items"]["description"]
        .as_str()
        .unwrap_or("");
    assert!(
        ops_desc.contains(&format!("共 {} 个", kinds.len())),
        "tools/list schema kind count must equal OP_KINDS.len {}: {ops_desc}",
        kinds.len()
    );

    // tools/list 会压缩深层描述；同步性以原始 schema 发布面（op_schema::ops_items）为准。
    let raw = yeban_mcp::op_schema::ops_items();
    let raw_branches = raw["oneOf"].as_array().expect("raw oneOf");
    assert_eq!(
        raw_branches.len(),
        total,
        "raw schema branch count matches tools/list"
    );
    let raw_branch = raw_branches
        .iter()
        .find(|branch| branch["properties"]["kind"]["const"] == "insertTime")
        .expect("raw insertTime branch");
    let raw_desc = raw_branch["description"].as_str().unwrap_or("");
    assert!(
        raw_desc.contains("insertTime")
            && raw_desc.contains("atTick")
            && raw_desc.contains("deltaTicks"),
        "raw schema branch description must document insertTime fields: {raw_desc}"
    );
    assert!(raw_desc.contains("sectionSpanningAtTickExtended"));
    assert!(raw_desc.contains("撤销一步还原"));
    assert!(
        raw["description"]
            .as_str()
            .unwrap_or("")
            .contains(&format!("共 {} 个", kinds.len())),
        "raw schema description count must match OP_KINDS.len {}: {}",
        kinds.len(),
        raw["description"]
    );
}
