//! T-FIX-2020293 (ISS-MY88YIFS-D7F8CA): `yeban_export_stems` tick range
//! (`startTick`/`endTick`) shares the render_master range semantics, rejects
//! inverted/out-of-content ranges loudly, clamps tail overruns with warnings,
//! and discloses the resolved range in both the response and the manifest.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{EntityId, SectionV3, YebanProjectV1};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} plan failed: {error:?}"));
    let resp = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("{name} apply failed: {error:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"].as_str(), Some("success"), "{name}: {value}");
    value["data"].clone()
}

fn run_tool_err(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = call(name, args);
    match domain::plan(domain, &call) {
        Err(error) => format!("{error:?}"),
        Ok(plan) => match domain::apply(domain, plan) {
            Err(error) => format!("{error:?}"),
            Ok(resp) => panic!("{name} unexpectedly succeeded: {}", resp.to_value()),
        },
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020293-{tag}-{}-{}",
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

fn three_chapter_project(dir: &Path, tag: &str) -> (PathBuf, YebanProjectV1) {
    let path = dir.join(format!("{tag}.yeban"));
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "clipName": "Lead",
                "notes": [
                    { "pitch": 69, "startTick": 0,    "durationTicks": 3000, "velocity": 30 },
                    { "pitch": 69, "startTick": 3200, "durationTicks": 3000, "velocity": 110 },
                    { "pitch": 69, "startTick": 6400, "durationTicks": 3000, "velocity": 70 }
                ]
            }
        }),
    );
    let mut project = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    // Seed places a 1-bar MIDI clip; stretch it to the full 3-chapter 9600 ticks.
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.duration_ticks = 9600;
        }
    }
    for (index, (name, start, end)) in [("Ch1", 0, 3200), ("Ch2", 3200, 6400), ("Ch3", 6400, 9600)]
        .into_iter()
        .enumerate()
    {
        let id = EntityId::new();
        let _ = index;
        project.sections.insert(
            id,
            SectionV3 {
                id,
                name: name.to_owned(),
                start_tick: start,
                end_tick: end,
                color: None,
            },
        );
    }
    (path, project)
}

fn open_project(path: &Path, project: YebanProjectV1) -> Domain {
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path.to_path_buf(), project, false, BTreeMap::new())
        .expect("open in-memory project");
    domain
}

fn stem_rows(values: &Value) -> Vec<&Value> {
    values["stems"]
        .as_array()
        .expect("stems array")
        .iter()
        .collect()
}

#[test]
fn stems_tick_range_matches_chapters_and_is_disclosed_in_response_and_manifest() {
    let dir = scratch_dir("stems-range-chapters");
    let (path, project) = three_chapter_project(&dir, "song");
    let mut domain = open_project(&path, project);

    let mut chapter_peaks = Vec::new();
    for (index, (start, end)) in [(0u64, 3200u64), (3200, 6400), (6400, 9600)]
        .into_iter()
        .enumerate()
    {
        let out = dir.join(format!("chapter-{index}"));
        let data = run_tool(
            &mut domain,
            "yeban_export_stems",
            json!({
                "outDir": out.display().to_string(),
                "startTick": start,
                "endTick": end,
            }),
        );
        let range = &data["renderRange"];
        assert_eq!(range["startTick"].as_u64(), Some(start), "{data}");
        assert_eq!(range["endTick"].as_u64(), Some(end), "{data}");
        assert_eq!(range["startFrame"].as_u64(), Some(start * 25), "{data}");
        assert_eq!(range["endFrame"].as_u64(), Some(end * 25), "{data}");
        assert_eq!(range["frames"].as_u64(), Some(80_000), "{data}");
        assert!(range.get("clampedFrames").is_none(), "{data}");
        for row in stem_rows(&data) {
            assert_eq!(row["frames"].as_u64(), Some(80_000), "{row}");
            let path = row["path"].as_str().expect("stem path");
            assert!(std::fs::metadata(path).is_ok(), "stem missing at {path}");
        }
        let manifest_path = out.join("stems-manifest.json");
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).expect("read stems manifest"))
                .expect("manifest json");
        assert_eq!(manifest["renderRange"], data["renderRange"], "{manifest}");
        assert_eq!(manifest["request"]["startTick"].as_u64(), Some(start));
        assert_eq!(manifest["request"]["endTick"].as_u64(), Some(end));

        // Peak of exported 32-bit float WAV per chapter (all stems), read by
        // raw RIFF parsing: response also exposes per-stem peakDb; use it.
        let peak = data["stems"][0]["peakDbfs"]
            .as_f64()
            .unwrap_or(f64::NEG_INFINITY);
        chapter_peaks.push(peak);
    }
    // Chapter 2 is the loudest (velocity 110), Chapter 1 the quietest (30).
    if chapter_peaks.iter().any(|value| value.is_finite()) {
        assert!(
            chapter_peaks[1] > chapter_peaks[2] && chapter_peaks[2] > chapter_peaks[0],
            "chapter peaks must follow note velocity: {chapter_peaks:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stems_range_rejects_inverted_and_out_of_content_ranges_loudly() {
    let dir = scratch_dir("stems-range-reject");
    let (path, project) = three_chapter_project(&dir, "song");
    let mut domain = open_project(&path, project);

    let err = run_tool_err(
        &mut domain,
        "yeban_export_stems",
        json!({
            "outDir": dir.join("inverted").display().to_string(),
            "startTick": 6400,
            "endTick": 3200,
        }),
    );
    assert!(
        err.contains("InvalidParameterRange") || err.contains("invalid_param"),
        "inverted range must be rejected loudly: {err}"
    );
    assert!(
        err.contains("startTick") || err.contains("endTick"),
        "{err}"
    );

    let err = run_tool_err(
        &mut domain,
        "yeban_export_stems",
        json!({
            "outDir": dir.join("past-end").display().to_string(),
            "startTick": 30000,
            "endTick": 32000,
        }),
    );
    assert!(
        err.contains("RenderFailed") || err.contains("RENDER_FAILED"),
        "range starting past content end must be rejected loudly: {err}"
    );
    assert!(err.contains("startFrame"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stems_range_clamps_tail_overrun_with_warning_in_response_and_manifest() {
    let dir = scratch_dir("stems-range-clamp");
    let (path, project) = three_chapter_project(&dir, "song");
    let mut domain = open_project(&path, project);

    let out = dir.join("clamped");
    let data = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({
            "outDir": out.display().to_string(),
            "startTick": 3200,
            "endTick": 20000,
        }),
    );
    let range = &data["renderRange"];
    assert_eq!(range["startTick"].as_u64(), Some(3200), "{data}");
    // 钳位后 endTick 报实际生效值（内容末端 tick），请求值另放
    // requestedEndTick（ISS-MYB1MI0N-CB24E4）；manifest 与响应同形。
    let full_frames = range["fullFrames"].as_u64().expect("fullFrames");
    assert_eq!(range["endTick"].as_u64(), Some(full_frames / 25), "{data}");
    assert_eq!(
        range["effectiveEndTick"].as_u64(),
        Some(full_frames / 25),
        "{data}"
    );
    assert_eq!(range["requestedEndTick"].as_u64(), Some(20000), "{data}");
    assert!(
        range["requestedEndFrame"].as_u64().unwrap() > full_frames,
        "{data}"
    );
    assert_eq!(range["endFrame"].as_u64(), Some(full_frames), "{data}");
    assert!(range["clampedFrames"].as_u64().unwrap() > 0, "{data}");

    let warnings = data["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.iter().any(|warning| {
            warning["code"].as_str() == Some("renderRangeClampedToContentEnd")
                && warning["severity"].as_str() == Some("warning")
                && warning["clampedFrames"].as_u64() == range["clampedFrames"].as_u64()
                && warning["endTick"].as_u64() == Some(full_frames / 25)
                && warning["effectiveEndTick"].as_u64() == Some(full_frames / 25)
                && warning["requestedEndTick"].as_u64() == Some(20000)
        }),
        "clamp warning must disclose clamped frames: {data}"
    );

    let manifest: Value = serde_json::from_slice(
        &std::fs::read(out.join("stems-manifest.json")).expect("read stems manifest"),
    )
    .expect("manifest json");
    assert_eq!(manifest["renderRange"], data["renderRange"], "{manifest}");
    assert!(
        manifest["warnings"]
            .as_array()
            .is_some_and(|warnings| warnings
                .iter()
                .any(|warning| warning["code"].as_str() == Some("renderRangeClampedToContentEnd"))),
        "manifest must carry the same clamp warning: {manifest}"
    );
    for row in stem_rows(&data) {
        assert_eq!(
            row["frames"].as_u64(),
            Some(full_frames - 3200 * 25),
            "{row}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stems_range_frames_match_manifest_when_notes_overhang_short_clip() {
    let dir = scratch_dir("stems-range-overhang");
    let (path, mut project) = three_chapter_project(&dir, "short");
    // Shrink the MIDI clip so the second note (3200..6200) overhangs its end;
    // the basis render's real window includes that note tail, and every stem
    // must still honor the resolved range frame count from the manifest.
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.duration_ticks = 3840;
        }
    }
    let mut domain = open_project(&path, project);
    let data = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({
            "outDir": dir.join("out").display().to_string(),
            "startTick": 3200,
            "endTick": 6400,
        }),
    );
    let range_frames = data["renderRange"]["frames"]
        .as_u64()
        .expect("range frames");
    assert_eq!(range_frames, 75_000, "{data}");
    for row in stem_rows(&data) {
        assert_eq!(
            row["frames"].as_u64(),
            Some(range_frames),
            "stem frames must match disclosed range frames: {row}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
