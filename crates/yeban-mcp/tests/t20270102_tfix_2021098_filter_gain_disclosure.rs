//! T-FIX-2021098 / ISS-MYC0TQPB-1F1171: SFZ `fil_gain` / `fil2_gain` must not
//! be silently inert or unbounded.  In-range gain on filters that do not consume
//! it (non-lsh/hsh/peq or bypassed cutoff) stays behaviorally unchanged but is
//! disclosed on load, bind, project render and preview; out-of-range values are
//! rejected loudly like `resonance`; lsh/hsh/peq still apply the gain.

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))).expect("parse call")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let result = run_result(domain, name, args);
    assert_eq!(
        result["status"],
        json!("success"),
        "{name} failed: {result}"
    );
    result["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sfz-gain-{tag}-{}-{}",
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

fn write_sine_wav(path: &Path, frames: u32, hz: f32) {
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
        let sample = (0.25 * (TAU * hz * i as f32 / 48_000.0).sin() * i16::MAX as f32) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write sine wav");
}

struct Session {
    domain: Domain,
    dir: PathBuf,
    sfz: PathBuf,
    track_id: String,
    loaded: Value,
}

impl Session {
    fn new(tag: &str, region: &str) -> Self {
        let dir = scratch_dir(tag);
        write_sine_wav(&dir.join("a.wav"), 24_000, 100.0);
        let sfz = dir.join("t.sfz");
        std::fs::write(
            &sfz,
            format!("<region> sample=a.wav lokey=0 hikey=127 pitch_keycenter=60 {region}\n"),
        )
        .expect("write sfz");
        let mut domain = Domain::new();
        run_tool(
            &mut domain,
            "yeban_open_project",
            json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true,
                    "seed": { "trackCount": 1 } }),
        );
        let query = run_tool(
            &mut domain,
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned();
        let track_id = query["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .find(|id| id.as_str() != master)
            .expect("seeded track")
            .clone();
        let loaded = run_tool(
            &mut domain,
            "yeban_load_sfz",
            json!({ "path": sfz.to_string_lossy() }),
        );
        Self {
            domain,
            dir,
            sfz,
            track_id,
            loaded,
        }
    }

    fn bind(&mut self) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{ "kind": "setTrackSampler", "trackId": self.track_id,
                          "sampler": self.sfz.to_string_lossy() }],
            }),
        )
    }

    fn render_master(&mut self) -> Value {
        self.bind();
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id, "create": true, "autoMerge": true, "clipName": "C",
                "ops": [{ "kind": "add", "note": { "startTick": 0, "pitch": 60, "durationTicks": 480 } }],
                "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 },
            }),
        );
        run_tool(
            &mut self.domain,
            "yeban_render_master",
            json!({
                "format": "wav", "frames": 48000, "sampleRate": 48000,
                "path": self.dir.join("master.wav").to_string_lossy(), "overwrite": true,
            }),
        )
    }

    fn render_preview(&mut self) -> Value {
        let instrument_id = self.loaded["instrumentId"].as_u64().expect("instrumentId");
        run_tool(
            &mut self.domain,
            "yeban_render_sfz_wav",
            json!({
                "instrumentId": instrument_id, "frames": 48000, "note": 60,
                "path": self.dir.join("direct.wav").to_string_lossy(), "overwrite": true,
            }),
        )
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn warning_text(value: &Value, surface: &str) -> String {
    let warnings = value.get("warnings").cloned().unwrap_or(Value::Null);
    assert!(
        warnings.as_array().is_some_and(|items| !items.is_empty()),
        "{surface} must expose a non-empty warnings array: {value}"
    );
    warnings.to_string()
}

#[test]
fn non_eq_filter_gain_warns_on_load_bind_render_preview_and_keeps_pcm_control() {
    let mut gain = Session::new("lpf-gain", "cutoff=1000 fil_gain=12");
    let mut control = Session::new("lpf-control", "cutoff=1000");

    let loaded = gain.loaded.clone();
    let bound = gain.bind();
    let rendered = gain.render_master();
    let gain_peak = rendered["peak"]["after"].as_f64().expect("gain peak");
    let preview = gain.render_preview();
    for (surface, value) in [
        ("load_sfz", loaded),
        ("bind", bound),
        ("render_master", rendered),
        ("preview", preview),
    ] {
        let warnings = warning_text(&value, surface);
        assert!(
            warnings.contains("fil_gain=12")
                && warnings.contains("fil_type=lpf_2p")
                && warnings.contains("filter gain only applies to lsh/hsh/peq"),
            "{surface}: missing filter-gain disclosure: {warnings}"
        );
        assert!(
            warnings.contains("sfzParserWarning") || surface == "preview",
            "{surface}: warning should carry sfzParserWarning code: {warnings}"
        );
    }

    let control_peak = control.render_master()["peak"]["after"]
        .as_f64()
        .expect("control peak");
    assert!(
        (gain_peak - control_peak).abs() <= 1e-6,
        "lpf_2p ignores fil_gain as spec says; PCM stays control-identical: gain={gain_peak} control={control_peak}"
    );
}

#[test]
fn fil2_gain_on_non_eq_filter_warns_and_absent_cutoff_warns_without_warning_on_zero() {
    let mut second = Session::new("fil2-lpf", "cutoff2=1000 fil2_gain=6");
    let warnings = warning_text(&second.loaded, "load_sfz fil2_gain");
    assert!(
        warnings.contains("fil2_gain=6")
            && warnings.contains("fil2_type=lpf_2p")
            && warnings.contains("lsh/hsh/peq"),
        "fil2_gain disclosure missing: {warnings}"
    );
    let render_warnings = warning_text(&second.render_master(), "render_master fil2_gain");
    assert!(
        render_warnings.contains("fil2_gain=6"),
        "render must disclose fil2_gain: {render_warnings}"
    );

    let bypassed = Session::new("fil-gain-no-cutoff", "fil_gain=6");
    let warnings = warning_text(&bypassed.loaded, "load_sfz bypassed");
    assert!(
        warnings.contains("fil_gain=6")
            && warnings.contains("`cutoff` is absent or 0")
            && warnings.contains("filter bypassed"),
        "absent cutoff disclosure missing: {warnings}"
    );

    let zero = Session::new("fil-gain-zero", "cutoff=1000 fil_gain=0");
    assert!(
        !zero.loaded["warnings"].to_string().contains("fil_gain"),
        "explicit zero gain must not warn: {}",
        zero.loaded["warnings"]
    );

    let eq = Session::new("lsh-gain", "fil_type=lsh cutoff=200 fil_gain=12");
    assert!(
        !eq.loaded["warnings"].to_string().contains("has no effect"),
        "lsh consumes fil_gain and must not warn: {}",
        eq.loaded["warnings"]
    );
}

#[test]
fn out_of_range_filter_gain_is_clamped_with_warning_at_load_and_bind() {
    for (key, bad, clamped) in [
        ("fil_gain", "1000000000", "96"),
        ("fil_gain", "-100", "-96"),
        ("fil_gain", "100", "96"),
        ("fil2_gain", "1000000000", "96"),
    ] {
        let mut session = Session::new(
            &format!("oob-{key}-{bad}"),
            &format!("cutoff=1000 cutoff2=1000 {key}={bad}"),
        );
        let loaded_warnings = warning_text(&session.loaded, "load_sfz clamped");
        assert!(
            loaded_warnings.contains(&format!(
                "`{key}` value {bad} out of range, clamped to {clamped}"
            )) && loaded_warnings.contains("sfzParserWarning"),
            "{key}={bad}: load must disclose clamp to {clamped}: {loaded_warnings}"
        );
        let bound = session.bind();
        let bound_warnings = warning_text(&bound, "bind clamped");
        assert!(
            bound_warnings.contains(&format!(
                "`{key}` value {bad} out of range, clamped to {clamped}"
            )),
            "{key}={bad}: bind must disclose clamp: {bound_warnings}"
        );
    }
}

#[test]
fn lsh_filter_gain_changes_rendered_level() {
    let mut plain = Session::new("lsh-zero", "fil_type=lsh cutoff=200 fil_gain=0");
    let mut boosted = Session::new("lsh-boost", "fil_type=lsh cutoff=200 fil_gain=12");
    let plain_peak = plain.render_master()["peak"]["after"]
        .as_f64()
        .expect("plain peak");
    let boosted_peak = boosted.render_master()["peak"]["after"]
        .as_f64()
        .expect("boost peak");
    assert!(
        boosted_peak > plain_peak * 1.5,
        "lsh fil_gain=+12 dB must raise a 100 Hz tone below 200 Hz cutoff: plain={plain_peak} boosted={boosted_peak}"
    );
}
