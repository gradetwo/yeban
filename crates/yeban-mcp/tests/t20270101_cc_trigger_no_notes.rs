//! T-FIX-2021099: SFZ `on_loccN`/`on_hiccN` CC-trigger regions were
//! silently ineffective in offline render. Two stacked causes:
//! (1) `DemandLoadFilter::wants` rejected every `trigger_by_note == false`
//!     (`key=-1`) region, so its sample was never decoded and the engine
//!     flattened it to `NO_SAMPLE` — the CC crossing created zero voices;
//! (2) render source assembly skipped the engine source entirely for
//!     tracks with zero scheduled notes, so a CC-trigger-only track had
//!     nowhere for the crossing to land.
//! Both scenarios below use a track with no notes at all.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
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
        "yeban-tfix-2021099-{tag}-{}-{}",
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

fn write_tone_wav(path: &Path, frames: u32) {
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let sample = if i % 2 == 0 { 8_000i16 } else { -8_000i16 };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

fn wav_peak(path: &Path) -> f64 {
    let bytes = std::fs::read(path).expect("read rendered wav");
    let mut pos = 12usize;
    let (mut format, mut bits) = (1u16, 16u16);
    let mut data: &[u8] = &[];
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = &bytes[pos + 8..(pos + 8 + size).min(bytes.len())];
        if id == b"fmt " {
            format = u16::from_le_bytes(body[0..2].try_into().unwrap());
            bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if id == b"data" {
            data = body;
        }
        pos += 8 + size + (size % 2);
    }
    let mut peak = 0.0f64;
    match (format, bits) {
        (3, 32) => {
            for c in data.as_chunks::<4>().0 {
                peak = peak.max(f32::from_le_bytes(*c).abs() as f64);
            }
        }
        (_, 24) => {
            for c in data.as_chunks::<3>().0 {
                let v = i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8;
                peak = peak.max((v as f64 / 8_388_608.0).abs());
            }
        }
        _ => {
            for c in data.as_chunks::<2>().0 {
                let v = i16::from_le_bytes([c[0], c[1]]) as f64 / 32768.0;
                peak = peak.max(v.abs());
            }
        }
    }
    peak
}

/// One zero-note track bound to `sfz_text`, CC64 lane `points`, render 2 s.
/// Returns (peak, render warnings).
fn render_cc_trigger(tag: &str, sfz_text: &str, points: Value) -> (f64, Value) {
    let dir = scratch_dir(tag);
    write_tone_wav(&dir.join("pedal.wav"), 24_000);
    let sfz = dir.join("pedal.sfz");
    std::fs::write(&sfz, sfz_text).expect("write sfz");

    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": dir.join("proj.yeban").to_string_lossy(),
            "create": true,
            "title": "CcTrigger",
            "seed": { "trackCount": 0 },
        }),
    );
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [{ "kind": "addTrack", "name": "Pedal", "trackKind": "Midi" }],
            "autoMerge": true,
        }),
    );
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "track_order"], "limit": 100 }),
    );
    let track_id = queried["project"]["track_order"][0]
        .as_str()
        .expect("track id")
        .to_owned();

    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackSampler", "trackId": track_id,
                      "sampler": sfz.to_string_lossy() }],
        }),
    );
    run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "MidiCc",
            "controller": 64,
            "points": points,
        }),
    );

    let out = dir.join("out.wav");
    let rendered = run_result(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav", "frames": 96000, "sampleRate": 48000,
            "path": out.to_string_lossy(), "overwrite": true,
        }),
    );
    assert_eq!(rendered["status"], json!("success"), "render: {rendered}");
    let peak = wav_peak(&out);
    let warnings = rendered["data"]["warnings"].clone();
    let _ = std::fs::remove_dir_all(&dir);
    (peak, warnings)
}

#[test]
fn cc_trigger_regions_sound_on_note_less_track() {
    // Pedal-press style: key=-1 region, CC64 crosses up into [64, 127].
    let (peak, warnings) = render_cc_trigger(
        "press",
        "<region> sample=pedal.wav key=-1 on_locc64=64 on_hicc64=127\n",
        json!([
            { "tick": 0, "value": 0.0, "curve": "Hold" },
            { "tick": 960, "value": 127.0 }
        ]),
    );
    assert!(
        peak > 0.01,
        "on_locc/on_hicc press region must sound on a note-less track, peak={peak} warnings={warnings}"
    );

    // Pedal-release style: note-keyed region, CC64 crosses down into
    // [0, 63]; no track note ever hits key 60 either.
    let (peak, warnings) = render_cc_trigger(
        "release",
        "<region> sample=pedal.wav key=60 on_hicc64=63\n",
        json!([
            { "tick": 0, "value": 127.0, "curve": "Hold" },
            { "tick": 960, "value": 0.0 }
        ]),
    );
    assert!(
        peak > 0.01,
        "on_hicc release region must sound on a note-less track, peak={peak} warnings={warnings}"
    );
}
