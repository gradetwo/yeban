//! 全音源工厂预设批量渲染与声学体检 CLI (`preset-audit`)。
//!
//! 用法示例：
//! ```bash
//! cargo run --release -p yeban-mcp --bin preset-audit -- --internal --out-dir /tmp/preset_audition
//! cargo run --release -p yeban-mcp --bin preset-audit -- --presets sys:salamander-grand:piano-warm-room --out-dir /tmp/preset_audition
//! cargo run --release -p yeban-mcp --bin preset-audit -- --all --jobs 4 --out-dir /tmp/preset_audition
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use serde_json::{Value, json};
use yeban_mcp::domain::preset::factory_presets;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::{Dispatcher, Outcome};
use yeban_model::preset::Preset;

struct CliArgs {
    presets: Vec<String>,
    all: bool,
    internal_only: bool,
    macros_sweep: bool,
    jobs: usize,
    out_dir: Option<PathBuf>,
}

fn parse_args() -> Result<CliArgs, String> {
    let default_jobs = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    let mut args = CliArgs {
        presets: Vec::new(),
        all: false,
        internal_only: false,
        macros_sweep: false,
        jobs: default_jobs,
        out_dir: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--all" => args.all = true,
            "--internal" => args.internal_only = true,
            "--macros" => args.macros_sweep = true,
            "--presets" => {
                let raw = it
                    .next()
                    .ok_or_else(|| "--presets requires a comma-separated list".to_owned())?;
                args.presets = raw
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--jobs" => {
                let raw = it
                    .next()
                    .ok_or_else(|| "--jobs requires a number".to_owned())?;
                args.jobs = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --jobs value: {raw}"))?
                    .max(1);
            }
            "--out-dir" => {
                let raw = it
                    .next()
                    .ok_or_else(|| "--out-dir requires a path".to_owned())?;
                args.out_dir = Some(PathBuf::from(raw));
            }
            "-h" | "--help" => {
                println!(
                    "Usage: preset-audit [--all | --internal | --presets id1,id2] [--macros] [--jobs N] [--out-dir DIR]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if !args.all && !args.internal_only && args.presets.is_empty() {
        args.all = true;
    }
    Ok(args)
}

fn call_tool(
    dispatcher: &mut Dispatcher,
    auth: &str,
    id: u64,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
        }
    });
    let Outcome { response, .. } =
        dispatcher.handle_line(Channel::Stdio, Some(auth), &req.to_string());
    let val = serde_json::to_value(&response).map_err(|e| e.to_string())?;
    if let Some(err) = val.get("error") {
        return Err(format!("{name} failed: {err}"));
    }
    let result = val
        .get("result")
        .ok_or_else(|| format!("{name} missing result"))?;
    if result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(format!("{name} returned tool error: {result}"));
    }
    if let Some(parsed) = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("text"))
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
    {
        return Ok(parsed);
    }
    if let Some(sc) = result.get("structuredContent") {
        return Ok(sc.clone());
    }
    Ok(result.clone())
}

struct WavMetrics {
    rms_db: f64,
    peak_db: f64,
    lr_diff_db: f64,
    corr: f64,
    clips: u64,
}

fn measure_wav_stereo(path: &std::path::Path) -> Option<WavMetrics> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut bits_per_sample = 24u16;
    let mut audio_fmt = 1u16;
    let mut channels = 2u16;
    let mut data_slice: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if pos + size > bytes.len() {
            break;
        }
        if id == b"fmt " && size >= 16 {
            audio_fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..pos + size]);
            break;
        }
        pos += size + (size & 1);
    }
    let data = data_slice?;
    let mut samples = Vec::new();
    match (audio_fmt, bits_per_sample) {
        (1, 24) => {
            for ch in data.as_chunks::<3>().0 {
                let raw = ((ch[2] as i8 as i32) << 16) | ((ch[1] as i32) << 8) | (ch[0] as i32);
                samples.push((raw as f64) / 8_388_608.0);
            }
        }
        (1, 16) => {
            for ch in data.as_chunks::<2>().0 {
                let raw = i16::from_le_bytes([ch[0], ch[1]]);
                samples.push((raw as f64) / 32_768.0);
            }
        }
        (3, 32) => {
            for ch in data.as_chunks::<4>().0 {
                samples.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) as f64);
            }
        }
        _ => return None,
    }
    if samples.is_empty() {
        return None;
    }
    let mut sum_l2 = 0.0f64;
    let mut sum_r2 = 0.0f64;
    let mut sum_lr = 0.0f64;
    let mut peak = 0.0f64;
    let mut clips = 0u64;
    let mut frames = 0u64;
    if channels >= 2 {
        for pair in samples.chunks_exact(channels as usize) {
            let l = pair[0];
            let r = pair[1];
            for s in [l, r] {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                if a >= 0.999_999 {
                    clips += 1;
                }
            }
            sum_l2 += l * l;
            sum_r2 += r * r;
            sum_lr += l * r;
            frames += 1;
        }
    } else {
        for &s in &samples {
            let a = s.abs();
            if a > peak {
                peak = a;
            }
            if a >= 0.999_999 {
                clips += 1;
            }
            sum_l2 += s * s;
            sum_r2 += s * s;
            sum_lr += s * s;
            frames += 1;
        }
    }
    if frames == 0 {
        return None;
    }
    let rms_l = (sum_l2 / frames as f64).sqrt();
    let rms_r = (sum_r2 / frames as f64).sqrt();
    let rms = ((sum_l2 + sum_r2) / (2.0 * frames as f64)).sqrt();
    let rms_db = if rms > 1e-12 {
        20.0 * rms.log10()
    } else {
        -120.0
    };
    let peak_db = if peak > 1e-12 {
        20.0 * peak.log10()
    } else {
        -120.0
    };
    let lr_diff_db = if rms_l > 1e-12 && rms_r > 1e-12 {
        20.0 * (rms_r / rms_l).log10()
    } else {
        0.0
    };
    let denom = (sum_l2 * sum_r2).sqrt();
    let corr = if denom > 1e-12 { sum_lr / denom } else { 1.0 };
    Some(WavMetrics {
        rms_db,
        peak_db,
        lr_diff_db,
        corr,
        clips,
    })
}

fn note(start: u64, pitch: u8, dur: u64, vel: u8) -> Value {
    json!({
        "startTick": start,
        "pitch": pitch,
        "durationTicks": dur,
        "velocity": vel,
    })
}

/// Tailored musical audition phrase per instrument family (at 100 BPM, 480 PPQ; 2 bars + 1 bar tail).
fn audition_notes_for(preset: &Preset) -> Vec<Value> {
    let id = preset.id.as_str();
    let inst = preset.instrument.as_str();

    // Drums / Body percussion
    if inst.contains("drums") || inst.contains("body-percussion") {
        let (k, s, h, o) = (36, 38, 42, 46);
        let mut v = Vec::new();
        for bar in 0..2u64 {
            let b = bar * 1920;
            v.push(note(b, k, 240, 108));
            v.push(note(b + 480, s, 240, 104));
            v.push(note(b + 840, k, 240, 92));
            v.push(note(b + 960, k, 240, 106));
            v.push(note(b + 1440, s, 240, 108));
            for step in 0..8u64 {
                let p = if step == 7 { o } else { h };
                let vel = if step % 2 == 0 { 88 } else { 64 };
                v.push(note(b + step * 240, p, 180, vel));
            }
        }
        return v;
    }

    // Sub Bass / Electric Bass / Double Bass / Meatbass / Pastabass / Black & Blue Bass
    if id.contains("bass") || inst.contains("bass") {
        return vec![
            note(0, 40, 420, 96),    // E2
            note(480, 40, 220, 82),  // E2
            note(720, 43, 220, 88),  // G2
            note(960, 45, 420, 94),  // A2
            note(1440, 47, 420, 90), // B2
            note(1920, 43, 420, 94), // G2
            note(2400, 45, 420, 92), // A2
            note(2880, 40, 900, 98), // E2
        ];
    }

    // Timpani
    if id.contains("timpani") {
        return vec![
            note(0, 45, 460, 95),
            note(480, 45, 460, 85),
            note(960, 50, 460, 100),
            note(1440, 45, 460, 90),
            note(1920, 40, 900, 108),
            note(2880, 45, 900, 102),
        ];
    }

    // Pads / Choir / String ensembles / Organs
    if id.contains("pad")
        || id.contains("organ")
        || inst.contains("merry-orks")
        || inst.contains("string-cyborgs")
        || inst == "vsco2ce"
    {
        let oct_shift: i8 = if inst.contains("merry-orks") { -12 } else { 0 };
        let sh = |p: u8| (p as i8 + oct_shift) as u8;
        return vec![
            // Bar 1: Cmaj7
            note(0, sh(60), 1880, 86),
            note(0, sh(64), 1880, 82),
            note(0, sh(67), 1880, 80),
            note(0, sh(71), 1880, 78),
            // Bar 2: Am9
            note(1920, sh(57), 1880, 86),
            note(1920, sh(64), 1880, 82),
            note(1920, sh(67), 1880, 80),
            note(1920, sh(72), 1880, 78),
        ];
    }

    // 39 Coupled Folk / Tang instruments (`yeban-folk`): idiomatic register & pentatonic phrase
    if inst == "yeban-folk" {
        if id.contains("jiegu")
            || id.contains("maoyuangu")
            || id.contains("dutangu")
            || id.contains("dalagu")
            || id.contains("jilougu")
            || id.contains("paiban")
            || id.contains("geban")
            || id.contains("tongbo")
        {
            let pitch = if id.contains("maoyuangu") {
                47
            } else if id.contains("dalagu") {
                52
            } else if id.contains("jilougu") || id.contains("geban") {
                64
            } else {
                57
            };
            return vec![
                note(0, pitch, 300, 102),
                note(480, pitch, 240, 86),
                note(960, pitch, 300, 96),
                note(1440, pitch, 240, 84),
                note(1920, pitch, 360, 106),
                note(2640, pitch, 360, 92),
            ];
        }
        let base: u8 = if id.contains("guqin") || id.contains("morin-khuur") {
            50 // D3
        } else if id.contains("zhongruan")
            || id.contains("ruanxian")
            || id.contains("tang-se")
            || id.contains("tang-bei")
        {
            55 // G3
        } else if id.contains("dizi")
            || id.contains("hengdi")
            || id.contains("bianqing")
            || id.contains("fangxiang")
            || id.contains("paixiao")
        {
            74 // D5
        } else {
            62 // D4
        };
        return vec![
            note(0, base, 440, 92),
            note(480, base + 2, 440, 88),
            note(960, base + 4, 440, 94),
            note(1440, base + 7, 440, 96),
            note(1920, base + 9, 680, 98),
            note(2640, base + 7, 440, 90),
            note(3120, base, 720, 92),
        ];
    }

    // Solo melodic winds & bowed strings (Cello, Flute, Sax, Erhu, Pipes, Lead, Cowsynth)
    if inst.contains("cello")
        || inst.contains("flute")
        || inst.contains("sax")
        || inst.contains("erhu")
        || inst.contains("squidpipes")
        || inst.contains("cowsynth")
        || id.contains("lead")
    {
        let base: u8 = if inst.contains("cello") {
            48
        } else if inst.contains("flute") || inst.contains("mtg-solo-sax") {
            72
        } else {
            60
        };
        return vec![
            note(0, base, 460, 86),
            note(480, base + 2, 460, 88),
            note(960, base + 4, 460, 92),
            note(1440, base + 7, 460, 96),
            note(1920, base + 9, 460, 94),
            note(2400, base + 7, 460, 88),
            note(2880, base + 4, 920, 84),
        ];
    }

    // Distorted electric guitar (power chords + riff)
    if inst.contains("fsbs-dist2") {
        return vec![
            note(0, 52, 440, 102),
            note(0, 59, 440, 98),
            note(480, 52, 220, 90),
            note(720, 55, 220, 95),
            note(960, 57, 440, 102),
            note(960, 64, 440, 98),
            note(1440, 55, 440, 96),
            note(1920, 52, 920, 104),
            note(1920, 59, 920, 100),
            note(2880, 55, 920, 98),
        ];
    }

    // Default: Piano, Guitars, Harp, Zither, Sitar, Marimba, Bell, Pluck, Accordion, Cithara, Ganjo
    vec![
        // Expressive arpeggiated Cmaj9 -> Am7
        note(0, 48, 1800, 82),
        note(240, 55, 1500, 78),
        note(480, 60, 1300, 84),
        note(720, 64, 1100, 86),
        note(960, 67, 900, 88),
        note(1200, 71, 700, 84),
        note(1440, 74, 480, 80),
        note(1920, 45, 1800, 82),
        note(2160, 52, 1500, 78),
        note(2400, 57, 1300, 84),
        note(2640, 60, 1100, 86),
        note(2880, 64, 900, 88),
        note(3120, 67, 700, 84),
    ]
}

struct AuditRow {
    line: String,
    failed: bool,
}

fn sanitize_filename(id: &str) -> String {
    id.replace(':', "__").replace('/', "_")
}

fn audit_one_preset(
    dispatcher: &mut Dispatcher,
    auth: &str,
    req_id: &mut u64,
    work_dir: &std::path::Path,
    keep_wavs: bool,
    macros_sweep: bool,
    preset: &Preset,
) -> AuditRow {
    let fname = sanitize_filename(&preset.id);
    let proj_path = work_dir.join(format!("{fname}.yeban"));
    let wav_path = work_dir.join(format!("{fname}.wav"));
    let _ = std::fs::remove_file(&proj_path);
    let _ = std::fs::remove_file(&wav_path);

    let open_res = call_tool(
        dispatcher,
        auth,
        *req_id,
        "yeban_open_project",
        json!({
            "path": proj_path.to_string_lossy(),
            "create": true,
            "bpm": 100,
            "seed": { "trackCount": 0 },
        }),
    );
    *req_id += 1;
    if let Err(e) = open_res {
        return AuditRow {
            line: format!("| `{}` | FAIL (open: {e}) |", preset.id),
            failed: true,
        };
    }

    let add_track = call_tool(
        dispatcher,
        auth,
        *req_id,
        "yeban_edit_notes",
        json!({
            "ops": [{ "kind": "addTrack", "name": "Audition", "trackKind": "Midi" }],
            "autoMerge": true,
        }),
    );
    *req_id += 1;
    if let Err(e) = add_track {
        let _ = call_tool(dispatcher, auth, *req_id, "yeban_close_project", json!({}));
        *req_id += 1;
        return AuditRow {
            line: format!("| `{}` | FAIL (addTrack: {e}) |", preset.id),
            failed: true,
        };
    }
    let is_pure_mix_chain = preset.instrument == "internal"
        && preset.instrument_sfz.trim().is_empty()
        && !preset
            .devices
            .iter()
            .any(|d| d.kind == yeban_model::DeviceKind::InternalInstrument);
    if is_pure_mix_chain {
        let seed_preset = if preset.id.contains("drum") {
            "sys:yeban-drums:drums-pop-punchy"
        } else {
            "sys:yeban-synth:warm-ep"
        };
        let seed_res = call_tool(
            dispatcher,
            auth,
            *req_id,
            "yeban_apply_preset",
            json!({
                "trackName": "Audition",
                "presetId": seed_preset,
                "autoMerge": true,
            }),
        );
        *req_id += 1;
        if let Err(e) = seed_res {
            let _ = call_tool(dispatcher, auth, *req_id, "yeban_close_project", json!({}));
            *req_id += 1;
            return AuditRow {
                line: format!("| `{}` | FAIL (seed: {e}) |", preset.id),
                failed: true,
            };
        }
    }
    let apply_args = if is_pure_mix_chain {
        json!({
            "trackName": "Audition",
            "presetId": preset.id,
            "categories": ["strip", "effects", "sends", "macros", "mix"],
            "autoMerge": true,
        })
    } else {
        json!({
            "trackName": "Audition",
            "presetId": preset.id,
            "autoMerge": true,
        })
    };
    let apply_res = call_tool(dispatcher, auth, *req_id, "yeban_apply_preset", apply_args);
    *req_id += 1;
    if let Err(e) = apply_res {
        let _ = call_tool(dispatcher, auth, *req_id, "yeban_close_project", json!({}));
        *req_id += 1;
        return AuditRow {
            line: format!(
                "| `{}` | SKIP/ERR ({}) |",
                preset.id,
                e.chars().take(90).collect::<String>()
            ),
            failed: true,
        };
    }

    let notes = audition_notes_for(preset);
    let clip_res = call_tool(
        dispatcher,
        auth,
        *req_id,
        "yeban_edit_notes",
        json!({
            "trackName": "Audition",
            "create": true,
            "clipName": "Audition",
            "placement": { "startTick": 0, "durationTicks": 5760 },
            "ops": [{ "kind": "addNotes", "notes": notes }],
            "autoMerge": true,
        }),
    );
    *req_id += 1;
    if let Err(e) = clip_res {
        let _ = call_tool(dispatcher, auth, *req_id, "yeban_close_project", json!({}));
        *req_id += 1;
        return AuditRow {
            line: format!("| `{}` | FAIL (notes: {e}) |", preset.id),
            failed: true,
        };
    }

    let render_res = call_tool(
        dispatcher,
        auth,
        *req_id,
        "yeban_render_master",
        json!({
            "path": wav_path.to_string_lossy(),
            "format": "wav",
            "sampleRate": 48000,
        }),
    );
    *req_id += 1;

    if let Err(e) = render_res {
        let _ = call_tool(dispatcher, auth, *req_id, "yeban_close_project", json!({}));
        *req_id += 1;
        let _ = std::fs::remove_file(&proj_path);
        return AuditRow {
            line: format!("| `{}` | FAIL (render: {e}) |", preset.id),
            failed: true,
        };
    }

    let metrics = measure_wav_stereo(&wav_path);
    if !keep_wavs {
        let _ = std::fs::remove_file(&wav_path);
    }

    // Optional macro sweep: test all macros at 0.5 and 1.0 before closing the project.
    let mut macro_extra = String::new();
    let mut macro_failed = false;
    if macros_sweep && !preset.macros.is_empty() {
        for (tag, val) in [("m0.5", 0.5_f64), ("m1.0", 1.0_f64)] {
            for idx in 0..preset.macros.len() {
                let set_res = call_tool(
                    dispatcher,
                    auth,
                    *req_id,
                    "yeban_set_macro",
                    json!({
                        "trackName": "Audition",
                        "macroIndex": idx,
                        "value": val,
                        "autoMerge": true,
                    }),
                );
                *req_id += 1;
                if let Err(e) = set_res {
                    macro_failed = true;
                    macro_extra.push_str(&format!(" {tag}:ERR({e})"));
                    break;
                }
            }
            let sweep_wav = work_dir.join(format!("{fname}_{tag}.wav"));
            let r = call_tool(
                dispatcher,
                auth,
                *req_id,
                "yeban_render_master",
                json!({
                    "path": sweep_wav.to_string_lossy(),
                    "format": "wav",
                    "sampleRate": 48000,
                }),
            );
            *req_id += 1;
            if r.is_ok() {
                if let Some(sm) = measure_wav_stereo(&sweep_wav) {
                    let s_clip = sm.clips > 0;
                    let s_silent = sm.rms_db < -65.0;
                    if s_clip || s_silent {
                        macro_failed = true;
                    }
                    macro_extra.push_str(&format!(" {tag}:pk={:.1}/clip={}", sm.peak_db, sm.clips));
                } else {
                    macro_failed = true;
                    macro_extra.push_str(&format!(" {tag}:UNREAD"));
                }
            } else {
                macro_failed = true;
                macro_extra.push_str(&format!(" {tag}:RFAIL"));
            }
            if !keep_wavs {
                let _ = std::fs::remove_file(&sweep_wav);
            }
        }
    }

    let _ = call_tool(dispatcher, auth, *req_id, "yeban_close_project", json!({}));
    *req_id += 1;
    let _ = std::fs::remove_file(&proj_path);

    match metrics {
        Some(m) => {
            let crest = m.peak_db - m.rms_db;
            let silent = m.rms_db < -65.0;
            let clipped = m.clips > 0;
            let status = if silent {
                "SILENT"
            } else if clipped {
                "CLIP"
            } else if macro_failed {
                "MACRO_CLIP"
            } else {
                "OK"
            };
            AuditRow {
                line: format!(
                    "| `{}` | {:>6.1} | {:>6.1} | {:>5.1} | {:>+5.1} | {:>5.2} | {:>4} | {}{} |",
                    preset.id,
                    m.rms_db,
                    m.peak_db,
                    crest,
                    m.lr_diff_db,
                    m.corr,
                    m.clips,
                    status,
                    macro_extra
                ),
                failed: silent || clipped || macro_failed,
            }
        }
        None => AuditRow {
            line: format!("| `{}` | FAIL (wav unreadable) |", preset.id),
            failed: true,
        },
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let all_presets = factory_presets();
    let targets: Vec<Preset> = if args.internal_only {
        all_presets
            .into_iter()
            .filter(|p| p.instrument_sfz.trim().is_empty())
            .collect()
    } else if !args.presets.is_empty() {
        all_presets
            .into_iter()
            .filter(|p| {
                args.presets
                    .iter()
                    .any(|q| p.id == *q || p.instrument == *q || p.id.contains(q.as_str()))
            })
            .collect()
    } else {
        all_presets
    };

    if targets.is_empty() {
        eprintln!("no matching factory presets found");
        return ExitCode::FAILURE;
    }

    let keep_wavs = args.out_dir.is_some();
    let work_dir = args
        .out_dir
        .unwrap_or_else(|| std::env::temp_dir().join("yeban-preset-audit"));
    if let Err(e) = std::fs::create_dir_all(&work_dir) {
        eprintln!("failed to create {}: {e}", work_dir.display());
        return ExitCode::FAILURE;
    }

    let started = Instant::now();
    let workers = args.jobs.min(targets.len()).max(1);
    let next_idx = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<AuditRow>>> =
        Mutex::new((0..targets.len()).map(|_| None).collect());

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let next_idx = &next_idx;
            let results = &results;
            let targets = &targets;
            let work_dir = &work_dir;
            let macros_sweep = args.macros_sweep;
            scope.spawn(move || {
                let generated = BearerToken::generate();
                let auth = format!("Bearer {}", generated.token.expose());
                let mut dispatcher =
                    Dispatcher::new(generated.token, ScopeSet::all(), RunMode::Production);
                let mut req_id = 1u64;
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= targets.len() {
                        break;
                    }
                    let row = audit_one_preset(
                        &mut dispatcher,
                        &auth,
                        &mut req_id,
                        work_dir,
                        keep_wavs,
                        macros_sweep,
                        &targets[idx],
                    );
                    if let Ok(mut guard) = results.lock() {
                        guard[idx] = Some(row);
                    }
                }
            });
        }
    });

    println!("| Preset ID | RMS dB | Peak dB | Crest | L/R dB | Corr  | Clip | Status |");
    println!("|---|---:|---:|---:|---:|---:|---:|---|");
    let mut failed = 0usize;
    let rows = results.into_inner().unwrap();
    for row in rows.into_iter().flatten() {
        println!("{}", row.line);
        if row.failed {
            failed += 1;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "\nAudited {} presets in {:.2}s ({} worker{}): {} passed, {} failed.",
        targets.len(),
        elapsed,
        workers,
        if workers == 1 { "" } else { "s" },
        targets.len() - failed,
        failed
    );
    if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
