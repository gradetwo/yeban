//! T-FIX-1427: render_master receipt must expose a stable top-level summary.
//! Red-first: before the fix `data.summary` is absent.

#![allow(unused)]

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    d.domain_mut().set_now_ms(1_760_000_000_000);
    (d, auth)
}

fn call(d: &mut Dispatcher, auth: &str, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0", "id": "t1427", "method": "tools/call",
        "params": {"name": name, "arguments": args}
    })
    .to_string();
    let out = d.handle_line(Channel::Http, Some(auth), &line);
    let r = out.response.expect("response");
    assert!(r.error.is_none(), "{name}: {:?}", r.error);
    r.result.expect("result")
}

fn setup(clipped: bool) -> (Dispatcher, String) {
    let (mut d, auth) = dispatcher();
    let dir = std::env::temp_dir().join(format!("t1427-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{}.yeban", if clipped { "clip" } else { "clean" }));
    let args = if clipped {
        json!({
            "path": path.display().to_string(), "create": true, "title": "T-FIX-1427",
            "bpm": 96.0, "timeSignature": "4/4",
            "seed": {"trackCount": 1, "clipName": "Seed", "notes": [
                {"pitch": 60, "durationTicks": 480},
                {"pitch": 64, "durationTicks": 480},
                {"pitch": 67, "durationTicks": 480},
                {"pitch": 72, "durationTicks": 480}
            ]},
        })
    } else {
        json!({
            "path": path.display().to_string(), "create": true, "title": "T-FIX-1427",
            "bpm": 96.0, "timeSignature": "4/4",
            "seed": {"trackCount": 1, "clipName": "Seed", "notes": [
                {"pitch": 60, "velocity": 28, "durationTicks": 480}
            ]},
        })
    };
    let created = call(&mut d, &auth, "yeban_open_project", args);
    assert_eq!(created["status"], "success", "{created}");
    if clipped {
        // Raise the seeded track to +12 dB so the render actually clips.
        let p = call(&mut d, &auth, "yeban_query_project", json!({}));
        let track = p["data"]["project"]["tracks"]
            .as_object()
            .unwrap()
            .values()
            .find(|t| t["kind"] == "Midi")
            .expect("midi track");
        let tid = track["id"].as_str().unwrap();
        let pl = track["clips"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .expect("placement");
        let cid = pl["clip_id"].as_str().unwrap();
        let edited = call(
            &mut d,
            &auth,
            "yeban_edit_notes",
            json!({
                "trackId": tid, "clipId": cid,
                "ops": [{"kind": "setParam", "lane": "TrackVolume", "value": 12.0}],
                "autoMerge": true,
            }),
        );
        assert_eq!(edited["status"], "success", "{edited}");
    }
    (d, auth)
}

fn render(d: &mut Dispatcher, auth: &str, name: &str) -> Value {
    let dir = std::env::temp_dir().join(format!("t1427-out-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let wav = dir.join(format!("{name}.wav"));
    call(
        d,
        auth,
        "yeban_render_master",
        json!({
            "format": "wav", "sampleRate": 48_000,
            "path": wav.display().to_string(),
        }),
    )
}

#[test]
fn t1427_summary_present_and_consistent_with_existing_fields() {
    for clipped in [false, true] {
        let (mut d, auth) = setup(clipped);
        let r = render(&mut d, &auth, if clipped { "clip" } else { "clean" });
        assert_eq!(r["status"], "success", "{r}");
        let data = &r["data"];
        let s = &data["summary"];
        assert!(
            s.is_object(),
            "data.summary 必须在位: keys={:?}",
            data.as_object().map(|m| m.keys().collect::<Vec<_>>())
        );
        // Summary values must equal the existing top-level readings.
        assert_eq!(s["clippedSamples"], data["clippedSamples"]);
        assert!(
            data["truePeakDbtp"].is_number(),
            "both fixture renders must produce a measured true peak: {data}"
        );
        assert_eq!(s["truePeakDbtp"], data["truePeakDbtp"]);
        assert_eq!(s["headroomDb"], data["headroomDb"]);
        let codes: Vec<&str> = s["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        let existing: Vec<&str> = data["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w["code"].as_str())
            .collect();
        assert_eq!(
            codes, existing,
            "summary.warnings 必须与 data.warnings[].code 一致"
        );
        if clipped {
            assert!(
                codes.contains(&"exportClipping"),
                "削波时 summary 必须含 exportClipping: {codes:?}"
            );
        }
        println!(
            "[t1427] clipped={clipped} summary={s} bytes={}",
            serde_json::to_string(data).unwrap().len()
        );
    }
}
