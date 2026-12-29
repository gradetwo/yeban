//! T-FIX-2020321 / ISS-MY8FVLLS-FD3A69：
//! `yeban_query_project` 的 `limit/offset` 必须窗口化 fields 选中的 tracks 映射，
//! 轻量 `clip_pool` 映射必须响应 `clipLimit/clipOffset`，`clip_pool.full` 不得回落倾倒默认顶层全量，
//! 且无 `fields` 默认投影必须有界并响亮提示（tracksPage/clipsPage/omittedFields/warnings）。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use yeban_mcp::domain::view;
use yeban_model::project::{ClipContent, ClipPoolEntry, RoutingEdge, RoutingKind};
use yeban_model::{EntityId, MidiNote, TrackKind, TrackV3, YebanProjectV1};

const TRACK_COUNT: usize = 514;
const CLIP_COUNT: usize = 257;

fn fixture() -> YebanProjectV1 {
    let mut project = YebanProjectV1::default();
    project.tracks.clear();
    project.clip_pool.clear();
    project.routing_graph.nodes.clear();
    project.routing_graph.edges.clear();

    let mut master_id = None;
    for n in 1..=TRACK_COUNT as u64 {
        let id = format!("{n:026}").parse::<EntityId>().expect("track id");
        let kind = if n == TRACK_COUNT as u64 {
            master_id = Some(id);
            TrackKind::Master
        } else {
            TrackKind::Midi
        };
        project.tracks.insert(
            id,
            TrackV3 {
                id,
                name: format!("Track {n:03}"),
                kind,
                ..TrackV3::default()
            },
        );
        project.routing_graph.nodes.push(id);
    }
    let master_id = master_id.expect("master track");
    project.master_bus_track_id = master_id;

    for n in 1..=CLIP_COUNT as u64 {
        let id = format!("{:026}", 10_000 + n)
            .parse::<EntityId>()
            .expect("clip id");
        let mut notes = BTreeMap::new();
        for k in 0..2u64 {
            let nid = format!("{:026}", 100_000 + n * 10 + k)
                .parse::<EntityId>()
                .expect("note id");
            notes.insert(
                nid,
                MidiNote {
                    start_tick: k * 120,
                    duration_ticks: 100,
                    pitch: 60,
                    velocity: 90,
                    ..MidiNote::default()
                },
            );
        }
        project.clip_pool.insert(
            id,
            ClipPoolEntry {
                id,
                name: format!("Clip {n:03}"),
                content: ClipContent::Midi { notes },
            },
        );
    }
    for (index, track_id) in project.tracks.keys().copied().enumerate() {
        if track_id == master_id {
            continue;
        }
        let edge_id = format!("{:026}", 200_000 + index as u64)
            .parse::<EntityId>()
            .expect("edge id");
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project
}

fn query(project: &YebanProjectV1, args: Value) -> Value {
    let parsed = view::parse(args.as_object().expect("object args")).expect("parse query");
    view::data(project, &parsed).expect("query data")
}

fn chars(value: &Value) -> usize {
    serde_json::to_string(value)
        .expect("serialize query response")
        .chars()
        .count()
}

#[test]
fn tracks_name_limit_windows_map_and_paginates_without_gaps_or_duplicates() {
    let project = fixture();
    let first = query(
        &project,
        json!({ "fields": ["tracks.name"], "limit": 10, "offset": 0 }),
    );
    let first_tracks = first["project"]["tracks"].as_object().expect("tracks map");
    assert_eq!(
        first_tracks.len(),
        10,
        "limit=10 must window fields=tracks.name, got {}",
        first_tracks.len()
    );
    assert_eq!(first["tracksPage"]["total"], TRACK_COUNT);
    assert_eq!(first["tracksPage"]["returned"], 10);
    assert_eq!(first["tracksPage"]["hasMore"], true);
    assert_eq!(first["tracksPage"]["nextOffset"], 10);
    let first_chars = chars(&first);
    println!("T-FIX-2020321 tracks.name limit=10 chars={first_chars}");

    let mut seen = BTreeSet::new();
    let mut pages = 0usize;
    let mut offset = 0u64;
    loop {
        let page = query(
            &project,
            json!({ "fields": ["tracks.name"], "limit": 10, "offset": offset }),
        );
        let map = page["project"]["tracks"].as_object().expect("tracks map");
        assert!(
            map.len() <= 10,
            "page offset={offset} returned {} tracks",
            map.len()
        );
        for key in map.keys() {
            assert!(
                seen.insert(key.clone()),
                "duplicate track across pages: {key}"
            );
        }
        pages += 1;
        assert!(pages <= TRACK_COUNT, "pagination did not terminate");
        let meta = &page["tracksPage"];
        assert_eq!(meta["total"], TRACK_COUNT);
        let returned = meta["returned"].as_u64().expect("returned");
        assert_eq!(returned as usize, map.len());
        if !meta["hasMore"].as_bool().expect("hasMore") {
            break;
        }
        offset = meta["nextOffset"].as_u64().expect("nextOffset");
        assert_eq!(offset, meta["offset"].as_u64().unwrap() + returned);
    }
    assert_eq!(pages, TRACK_COUNT.div_ceil(10));
    assert_eq!(
        seen.len(),
        TRACK_COUNT,
        "pagination must cover every track exactly once"
    );
}

#[test]
fn clip_pool_name_clip_limit_and_offset_are_effective() {
    let project = fixture();
    let page = query(
        &project,
        json!({ "fields": ["clip_pool.name"], "clipLimit": 10, "clipOffset": 240 }),
    );
    let pool = page["project"]["clip_pool"]
        .as_object()
        .expect("clip_pool map");
    assert_eq!(
        pool.len(),
        10,
        "clipLimit=10 must window lightweight clip_pool.name, got {}",
        pool.len()
    );
    assert_eq!(page["clipsPage"]["total"], CLIP_COUNT);
    assert_eq!(page["clipsPage"]["offset"], 240);
    assert_eq!(page["clipsPage"]["limit"], 10);
    assert_eq!(page["clipsPage"]["returned"], 10);
    assert_eq!(page["clipsPage"]["hasMore"], true);
    assert_eq!(page["clipsPage"]["defaultCapApplied"], false);
    assert!(
        page.get("warnings").is_none(),
        "effective clipLimit must not emit unusedPaginationParams: {page}"
    );
    let page_chars = chars(&page);
    println!("T-FIX-2020321 clip_pool.name clipOffset=240 clipLimit=10 chars={page_chars}");

    let tail = query(
        &project,
        json!({ "fields": ["clip_pool.name"], "clipLimit": 10, "clipOffset": 250 }),
    );
    assert_eq!(
        tail["project"]["clip_pool"].as_object().expect("map").len(),
        7
    );
    assert_eq!(tail["clipsPage"]["hasMore"], false);
}

#[test]
fn clip_pool_full_only_projection_does_not_dump_unselected_tracks_or_heavy_maps() {
    let project = fixture();
    let page = query(
        &project,
        json!({ "fields": ["clip_pool.full"], "clipLimit": 10 }),
    );
    let project_obj = page["project"].as_object().expect("project object");
    assert!(
        !project_obj.contains_key("tracks"),
        "unselected tracks dumped: {page}"
    );
    assert!(
        !project_obj.contains_key("routing_graph"),
        "unselected routing_graph dumped: {page}"
    );
    assert!(
        !project_obj.contains_key("assets"),
        "unselected assets dumped: {page}"
    );
    let pool = project_obj["clip_pool"].as_object().expect("clip_pool");
    assert_eq!(pool.len(), 10);
    assert_eq!(page["clipsPage"]["total"], CLIP_COUNT);
    assert_eq!(page["clipsPage"]["returned"], 10);
    let page_chars = chars(&page);
    println!("T-FIX-2020321 clip_pool.full clipLimit=10 chars={page_chars}");
    assert!(
        page_chars < 40_000,
        "clip_pool.full clipLimit=10 response should drop by orders of magnitude, got {page_chars} chars"
    );
}

#[test]
fn default_projection_is_bounded_and_loudly_reports_truncation() {
    let project = fixture();
    let page = query(&project, json!({ "limit": 1 }));
    let project_obj = page["project"].as_object().expect("project object");
    assert_eq!(
        project_obj["tracks"].as_object().expect("tracks").len(),
        1,
        "default tracks map must honor limit window"
    );
    assert_eq!(
        project_obj["clip_pool"]
            .as_object()
            .expect("clip_pool")
            .len(),
        50,
        "default clip_pool summary must be capped at 50"
    );
    assert!(!project_obj.contains_key("routing_graph"));
    assert_eq!(page["tracksPage"]["total"], TRACK_COUNT);
    assert_eq!(page["tracksPage"]["hasMore"], true);
    assert_eq!(page["clipsPage"]["total"], CLIP_COUNT);
    assert_eq!(page["clipsPage"]["hasMore"], true);
    let omitted = project_obj["omittedFields"]["fields"]
        .as_array()
        .expect("omittedFields.fields")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    assert!(omitted.contains(&"routing_graph"), "omitted={omitted:?}");
    let warnings = page["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == "defaultProjectionWindowed"),
        "default truncation must be loud: {warnings:?}"
    );
    let page_chars = chars(&page);
    println!("T-FIX-2020321 default limit=1 chars={page_chars}");
    assert!(
        page_chars < 30_000,
        "default limit=1 must be bounded, got {page_chars} chars"
    );
}
