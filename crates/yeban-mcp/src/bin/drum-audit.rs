//! 鼓组预设批量渲染与声学体检 CLI (`drum-audit`)。
//!
//! 用法示例：
//! ```bash
//! cargo run --release -p yeban-mcp --bin drum-audit -- --styles drill,phonk,boombap,rock
//! cargo run --release -p yeban-mcp --bin drum-audit -- --all --bars 4 --jobs 4 --out-dir /tmp/audition
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use serde_json::{Value, json};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::{Dispatcher, Outcome};

struct CliArgs {
    styles: Vec<String>,
    all: bool,
    bars: u64,
    complexity: u64,
    intensity: u64,
    jobs: usize,
    out_dir: Option<PathBuf>,
}

fn parse_args() -> Result<CliArgs, String> {
    let default_jobs = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    let mut args = CliArgs {
        styles: Vec::new(),
        all: false,
        bars: 4,
        complexity: 75,
        intensity: 85,
        jobs: default_jobs,
        out_dir: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--all" => args.all = true,
            "--styles" => {
                let raw = it
                    .next()
                    .ok_or_else(|| "--styles requires a comma-separated list".to_owned())?;
                args.styles = raw
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--bars" => {
                let raw = it
                    .next()
                    .ok_or_else(|| "--bars requires a number".to_owned())?;
                args.bars = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --bars value: {raw}"))?;
            }
            "--complexity" => {
                let raw = it
                    .next()
                    .ok_or_else(|| "--complexity requires a number".to_owned())?;
                args.complexity = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --complexity value: {raw}"))?;
            }
            "--intensity" => {
                let raw = it
                    .next()
                    .ok_or_else(|| "--intensity requires a number".to_owned())?;
                args.intensity = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --intensity value: {raw}"))?;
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
                    "Usage: drum-audit [--all | --styles a,b,c] [--bars 4] [--complexity 75] [--intensity 85] [--jobs N] [--out-dir DIR]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if !args.all && args.styles.is_empty() {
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

/// Reads a 16/24/32-bit PCM WAV file and returns `(rms_dbfs, peak_dbfs, clip_samples)`.
fn measure_wav_pcm(path: &std::path::Path) -> Option<(f64, f64, u64)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut bits_per_sample = 24u16;
    let mut audio_fmt = 1u16;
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
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..pos + size]);
            break;
        }
        pos += size + (size & 1);
    }
    let data = data_slice?;
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f64;
    let mut clips = 0u64;
    let mut count = 0u64;
    match (audio_fmt, bits_per_sample) {
        (1, 24) => {
            for ch in data.as_chunks::<3>().0 {
                let raw = ((ch[2] as i8 as i32) << 16) | ((ch[1] as i32) << 8) | (ch[0] as i32);
                let s = (raw as f64) / 8_388_608.0;
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                if a >= 0.999_999 {
                    clips += 1;
                }
                sum_sq += s * s;
                count += 1;
            }
        }
        (1, 16) => {
            for ch in data.as_chunks::<2>().0 {
                let raw = i16::from_le_bytes([ch[0], ch[1]]);
                let s = (raw as f64) / 32_768.0;
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                if a >= 0.999_999 {
                    clips += 1;
                }
                sum_sq += s * s;
                count += 1;
            }
        }
        (3, 32) => {
            for ch in data.as_chunks::<4>().0 {
                let s = f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) as f64;
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                if a >= 1.0 {
                    clips += 1;
                }
                sum_sq += s * s;
                count += 1;
            }
        }
        _ => return None,
    }
    if count == 0 {
        return None;
    }
    let rms = (sum_sq / count as f64).sqrt();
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
    Some((rms_db, peak_db, clips))
}

struct AuditRow {
    line: String,
    failed: bool,
}

struct GenParams {
    bars: u64,
    complexity: u64,
    intensity: u64,
}

fn audit_one_style(
    dispatcher: &mut Dispatcher,
    auth: &str,
    req_id: &mut u64,
    work_dir: &std::path::Path,
    keep_wavs: bool,
    params: &GenParams,
    style_bpm: &(String, u16),
) -> AuditRow {
    let (bars, complexity, intensity) = (params.bars, params.complexity, params.intensity);
    let (style, bpm) = (style_bpm.0.as_str(), style_bpm.1);
    let proj_path = work_dir.join(format!("{style}.yeban"));
    let wav_path = work_dir.join(format!("{style}.wav"));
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
            "bpm": bpm,
        }),
    );
    *req_id += 1;
    if let Err(e) = open_res {
        return AuditRow {
            line: format!("| `{style}` | {bpm} | - | - | - | - | FAIL ({e}) |"),
            failed: true,
        };
    }

    let gen_res = call_tool(
        dispatcher,
        auth,
        *req_id,
        "yeban_generate_drum_pattern",
        json!({
            "style": style,
            "loop": "main_a",
            "bars": bars,
            "complexity": complexity,
            "intensity": intensity,
            "seed": 42,
            "fill": false,
            "autoMerge": true,
        }),
    );
    *req_id += 1;
    let gen_val = match gen_res {
        Ok(v) => v,
        Err(e) => {
            return AuditRow {
                line: format!("| `{style}` | {bpm} | - | - | - | - | FAIL ({e}) |"),
                failed: true,
            };
        }
    };
    if let Some(pid) = gen_val
        .get("proposalId")
        .or_else(|| gen_val.pointer("/proposal/proposalId"))
        .or_else(|| gen_val.pointer("/data/proposalId"))
        .and_then(Value::as_str)
    {
        let merge_res = call_tool(
            dispatcher,
            auth,
            *req_id,
            "yeban_merge_proposal",
            json!({ "proposalId": pid }),
        );
        *req_id += 1;
        if let Err(e) = merge_res {
            return AuditRow {
                line: format!("| `{style}` | {bpm} | - | - | - | - | FAIL ({e}) |"),
                failed: true,
            };
        }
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

    let _ = call_tool(dispatcher, auth, *req_id, "yeban_close_project", json!({}));
    *req_id += 1;
    let wav_metrics = measure_wav_pcm(&wav_path);
    let _ = std::fs::remove_file(&proj_path);
    if !keep_wavs {
        let _ = std::fs::remove_file(&wav_path);
    }

    match render_res {
        Ok(raw_val) => {
            let val = raw_val.get("data").unwrap_or(&raw_val);
            let lufs = val
                .pointer("/loudness/measuredIntegratedLufs")
                .or_else(|| val.pointer("/loudness/beforeGainLufs"))
                .or_else(|| val.pointer("/loudness/after"))
                .or_else(|| val.get("integratedLufs"))
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            let tp = val
                .pointer("/summary/truePeakDbtp")
                .or_else(|| val.get("truePeakDbtp"))
                .or_else(|| val.pointer("/peak/afterDbfs"))
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            let lufs = if lufs.is_finite() {
                lufs
            } else {
                wav_metrics.map_or(f64::NAN, |(r, _, _)| r)
            };
            let tp = if tp.is_finite() {
                tp
            } else {
                wav_metrics.map_or(f64::NAN, |(_, pk, _)| pk)
            };
            let clips = val
                .get("clippedSamples")
                .or_else(|| val.get("clips"))
                .and_then(Value::as_u64)
                .unwrap_or_else(|| wav_metrics.map_or(0, |(_, _, c)| c));
            let sc_nokey = val
                .get("sidechainEdgesDeclaredWithoutKeyInput")
                .or_else(|| val.get("sidechainNoKeyCount"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let ok = clips == 0 && sc_nokey == 0;
            let status = if ok { "OK" } else { "WARN" };
            AuditRow {
                line: format!(
                    "| `{style}` | {bpm} | {lufs:.2} | {tp:.2} | {clips} | {sc_nokey} | {status} |"
                ),
                failed: !ok,
            }
        }
        Err(e) => AuditRow {
            line: format!("| `{style}` | {bpm} | - | - | - | - | FAIL ({e}) |"),
            failed: true,
        },
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let all_styles = match yeban_theory::factory_drum_styles_cached() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to load factory drum styles: {e}");
            return ExitCode::from(1);
        }
    };
    let target_styles: Vec<(String, u16)> = if args.all {
        all_styles
            .iter()
            .map(|s| (s.id.clone(), s.bpm_default))
            .collect()
    } else {
        args.styles
            .iter()
            .map(|style| {
                let bpm = all_styles
                    .iter()
                    .find(|s| &s.id == style)
                    .map_or(120, |s| s.bpm_default);
                (style.clone(), bpm)
            })
            .collect()
    };

    let keep_wavs = args.out_dir.is_some();
    let work_dir = args.out_dir.unwrap_or_else(|| {
        std::env::temp_dir().join(format!("yeban-drum-audit-{}", std::process::id()))
    });
    if let Err(e) = std::fs::create_dir_all(&work_dir) {
        eprintln!("failed to create work dir {}: {e}", work_dir.display());
        return ExitCode::from(1);
    }

    let t0 = Instant::now();
    let worker_count = args.jobs.min(target_styles.len().max(1));
    let cursor = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<AuditRow>>> =
        Mutex::new((0..target_styles.len()).map(|_| None).collect());

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let cursor = &cursor;
            let results = &results;
            let target_styles = &target_styles;
            let work_dir = &work_dir;
            let bars = args.bars;
            let complexity = args.complexity;
            let intensity = args.intensity;
            scope.spawn(move || {
                let generated = BearerToken::generate();
                let auth = format!("Bearer {}", generated.token.expose());
                let mut dispatcher =
                    Dispatcher::new(generated.token, ScopeSet::all(), RunMode::Production);
                let mut req_id = 1u64;
                loop {
                    let idx = cursor.fetch_add(1, Ordering::Relaxed);
                    if idx >= target_styles.len() {
                        break;
                    }
                    let params = GenParams {
                        bars,
                        complexity,
                        intensity,
                    };
                    let row = audit_one_style(
                        &mut dispatcher,
                        &auth,
                        &mut req_id,
                        work_dir,
                        keep_wavs,
                        &params,
                        &target_styles[idx],
                    );
                    if let Ok(mut guard) = results.lock() {
                        guard[idx] = Some(row);
                    }
                }
            });
        }
    });

    println!("| Style | BPM | LUFS | True Peak (dBTP) | Clips | SC NoKey | Status |");
    println!("| :--- | :---: | :---: | :---: | :---: | :---: | :---: |");

    let mut failures = 0usize;
    let rows = results.into_inner().unwrap_or_default();
    for row in rows.into_iter().flatten() {
        if row.failed {
            failures += 1;
        }
        println!("{}", row.line);
    }
    let elapsed_s = t0.elapsed().as_secs_f64();
    eprintln!(
        "[drum-audit] {} styles audited in {:.2}s ({} workers, {} failures)",
        target_styles.len(),
        elapsed_s,
        worker_count,
        failures
    );

    if !keep_wavs {
        let _ = std::fs::remove_dir_all(&work_dir);
    }

    if failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
