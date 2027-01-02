//! Shift-Left 端到端回归测试：验证 `yeban-folk` 离线 MIDI CC（含 CC20 技法分区）
//! 与 `yeban-folk` / `yeban-modal` 离线弯音曲线（`pitchBendCurve`）
//! 真正进入渲染波形、不静音、且 MCP 契约准确报告 `appliedInOfflineRender`。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn make_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn decode_wav_mono(path: &std::path::Path) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("read rendered wav");
    assert!(
        bytes.len() > 44 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "invalid wav header: {}",
        path.display()
    );
    let mut pos = 12usize;
    let mut audio_fmt = 1u16;
    let mut channels = 2u16;
    let mut bits_per_sample = 16u16;
    let mut data: &[u8] = &[];
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body_start = pos + 8;
        let body_end = (body_start + sz).min(bytes.len());
        if id == b"fmt " && sz >= 16 {
            audio_fmt = u16::from_le_bytes(bytes[body_start..body_start + 2].try_into().unwrap());
            channels =
                u16::from_le_bytes(bytes[body_start + 2..body_start + 4].try_into().unwrap());
            bits_per_sample =
                u16::from_le_bytes(bytes[body_start + 14..body_start + 16].try_into().unwrap());
        } else if id == b"data" {
            data = &bytes[body_start..body_end];
            break;
        }
        pos = body_end + (sz & 1);
    }
    let samples: Vec<f32> = match (audio_fmt, bits_per_sample) {
        (3, 32) => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| f32::from_le_bytes(c))
            .collect(),
        (1, 16) => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| f32::from(i16::from_le_bytes(c)) / 32768.0)
            .collect(),
        (1, 24) => data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&c| {
                let raw =
                    i32::from_le_bytes([c[0], c[1], c[2], if c[2] & 0x80 != 0 { 0xFF } else { 0 }]);
                raw as f32 / 8_388_608.0
            })
            .collect(),
        _ => panic!("unsupported wav fmt={audio_fmt} bits={bits_per_sample}"),
    };
    let ch = usize::from(channels.max(1));
    samples
        .chunks_exact(ch)
        .map(|frame| frame.iter().sum::<f32>() / ch as f32)
        .collect()
}

fn rms(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = buf.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum_sq / buf.len() as f64).sqrt() as f32
}

fn diff_rms(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let sum_sq: f64 = a[..n]
        .iter()
        .zip(&b[..n])
        .map(|(&x, &y)| {
            let d = f64::from(x - y);
            d * d
        })
        .sum();
    (sum_sq / n as f64).sqrt() as f32
}

/// 用 Hann 窗 DFT 能量扫描 `[f_min_hz, f_max_hz]` 估计稳态基频（Hz）。
fn estimate_fundamental_in_range_hz(buf: &[f32], sr: f32, f_min_hz: f32, f_max_hz: f32) -> f32 {
    let n = buf.len().min(4096);
    if n < 64 {
        return 0.0;
    }
    let mut best_hz = f_min_hz;
    let mut best_mag = -1.0_f64;
    let mut hz = f_min_hz;
    while hz <= f_max_hz {
        let w = 2.0 * std::f64::consts::PI * f64::from(hz) / f64::from(sr);
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        for (i, &x) in buf[..n].iter().enumerate() {
            let hann = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
            let v = f64::from(x) * hann;
            let phi = w * i as f64;
            re += v * phi.cos();
            im -= v * phi.sin();
        }
        let mag = re * re + im * im;
        if mag > best_mag {
            best_mag = mag;
            best_hz = hz;
        }
        hz += 2.0;
    }
    best_hz
}

fn setup_project_with_preset(
    d: &mut Dispatcher,
    dir: &std::path::Path,
    tag: &str,
    preset_id: &str,
) -> String {
    let proj_path = dir.join(format!("{tag}.yeban"));
    let opened = call_tool(
        d,
        "yeban_open_project",
        json!({ "create": true, "path": proj_path.display().to_string(), "title": tag }),
    );
    assert_eq!(opened["status"], "success", "open {tag}: {opened}");

    let q = call_tool(
        d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("default midi track");

    let applied = call_tool(
        d,
        "yeban_apply_preset",
        json!({ "trackId": track_id, "presetId": preset_id, "autoMerge": true }),
    );
    assert_eq!(
        applied["status"], "success",
        "apply preset {preset_id}: {applied}"
    );
    track_id
}

#[test]
fn folk_offline_cc20_articulation_applies_and_changes_audio() {
    let dir = std::env::temp_dir().join(format!("yeban_shift_left_cc20_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 覆盖三类 CC20 Zone 2（64–95）：
    // - 吹管花舌：tang-bili
    // - 弹拨轮指：tang-quxiang-pipa
    // - 拨弦泛音：guqin-silk
    for (tag, preset_id, pitch) in [
        ("bili", "sys:yeban-folk:tang-bili", 69),
        ("pipa", "sys:yeban-folk:tang-quxiang-pipa", 62),
        ("guqin", "sys:yeban-folk:guqin-silk", 55),
    ] {
        // 1. 基准渲染（无 CC20，包含 tick=0 与 tick=480 两音）
        let mut d_base = make_dispatcher();
        let track_base =
            setup_project_with_preset(&mut d_base, &dir, &format!("{tag}_base"), preset_id);
        let add_notes = call_tool(
            &mut d_base,
            "yeban_edit_notes",
            json!({
                "trackId": track_base,
                "create": true,
                "clipName": "Base",
                "placement": { "startTick": 0, "durationTicks": 1920 },
                "ops": [{
                    "kind": "addNotes",
                    "notes": [
                        { "pitch": pitch, "startTick": 0, "durationTicks": 420, "velocity": 100 },
                        { "pitch": pitch + 2, "startTick": 480, "durationTicks": 960, "velocity": 100 }
                    ]
                }],
                "autoMerge": true
            }),
        );
        assert_eq!(
            add_notes["status"], "success",
            "{tag} base notes: {add_notes}"
        );
        let base_wav = dir.join(format!("{tag}_base.wav"));
        let r_base = call_tool(
            &mut d_base,
            "yeban_render_master",
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "durationSeconds": 1.6,
                "overwrite": true,
                "path": base_wav.display().to_string()
            }),
        );
        assert_eq!(r_base["status"], "success", "{tag} base render: {r_base}");
        let base_pcm = decode_wav_mono(&base_wav);
        assert!(
            rms(&base_pcm) > 0.005,
            "{tag} base render unexpectedly silent: rms={}",
            rms(&base_pcm)
        );

        // 2. CC20 = 72 渲染（tick=0 触发 Zone 2，验证首音前 CC20、MCP 报告、非静音及波形差异）
        let mut d_cc = make_dispatcher();
        let track_cc =
            setup_project_with_preset(&mut d_cc, &dir, &format!("{tag}_cc20"), preset_id);
        let add_notes_cc = call_tool(
            &mut d_cc,
            "yeban_edit_notes",
            json!({
                "trackId": track_cc,
                "create": true,
                "clipName": "Cc20",
                "placement": { "startTick": 0, "durationTicks": 1920 },
                "ops": [{
                    "kind": "addNotes",
                    "notes": [
                        { "pitch": pitch, "startTick": 0, "durationTicks": 420, "velocity": 100 },
                        { "pitch": pitch + 2, "startTick": 480, "durationTicks": 960, "velocity": 100 }
                    ]
                }],
                "autoMerge": true
            }),
        );
        assert_eq!(
            add_notes_cc["status"], "success",
            "{tag} cc notes: {add_notes_cc}"
        );
        let write_cc20 = call_tool(
            &mut d_cc,
            "yeban_edit_automation",
            json!({
                "trackId": track_cc,
                "lane": "MidiCc",
                "controller": 20,
                "points": [
                    { "tick": 0, "value": 72.0 },
                    { "tick": 480, "value": 72.0 }
                ]
            }),
        );
        assert_eq!(
            write_cc20["status"], "success",
            "{tag} write CC20: {write_cc20}"
        );
        assert_eq!(
            write_cc20["data"]["appliedInOfflineRender"], true,
            "{tag} CC20 on folk track MUST report appliedInOfflineRender=true: {write_cc20}"
        );
        let warnings = write_cc20["data"]["warnings"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            !warnings.iter().any(|w| w["reason"] == "midiCcInert"),
            "{tag} CC20 on folk track MUST NOT emit midiCcInert: {write_cc20}"
        );

        let cc_wav = dir.join(format!("{tag}_cc20.wav"));
        let r_cc = call_tool(
            &mut d_cc,
            "yeban_render_master",
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "durationSeconds": 1.6,
                "overwrite": true,
                "path": cc_wav.display().to_string()
            }),
        );
        assert_eq!(r_cc["status"], "success", "{tag} cc20 render: {r_cc}");
        assert!(
            r_cc["data"]["automation"]["appliedLanes"]
                .as_u64()
                .unwrap_or(0)
                >= 1,
            "{tag} render automation must count CC20 as applied: {}",
            r_cc["data"]["automation"]
        );
        assert_eq!(
            r_cc["data"]["automation"]["unsupportedLanes"]
                .as_u64()
                .unwrap_or(0),
            0,
            "{tag} render automation must have 0 unsupportedLanes: {}",
            r_cc["data"]["automation"]
        );

        let cc_pcm = decode_wav_mono(&cc_wav);
        let cc_rms = rms(&cc_pcm);
        assert!(
            cc_rms > 0.005,
            "{tag} CC20 render silent (did unautomated CC11 get zeroed?): rms={cc_rms}"
        );
        let delta = diff_rms(&base_pcm, &cc_pcm);
        eprintln!(
            "[CC20] {tag}: base_rms={:.4}, cc20_rms={:.4}, diff_rms={:.4}",
            rms(&base_pcm),
            cc_rms,
            delta
        );
        assert!(
            delta > 0.002,
            "{tag} CC20=72 produced negligible difference vs CC20=0: diff_rms={delta}"
        );

        // 3. 验证 folk 轨上未支持的 CC99 仍准确报 midiCcInert（不虚报 applied）
        let write_cc99 = call_tool(
            &mut d_cc,
            "yeban_edit_automation",
            json!({
                "trackId": track_cc,
                "lane": "MidiCc",
                "controller": 99,
                "points": [{ "tick": 0, "value": 64.0 }]
            }),
        );
        assert_eq!(
            write_cc99["status"], "success",
            "{tag} write CC99: {write_cc99}"
        );
        assert_eq!(
            write_cc99["data"]["appliedInOfflineRender"], false,
            "{tag} unsupported CC99 on folk track must remain appliedInOfflineRender=false: {write_cc99}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folk_and_modal_offline_pitch_bend_curves_shift_rendered_audio() {
    let dir = std::env::temp_dir().join(format!(
        "yeban_shift_left_pitch_bend_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 覆盖 folk（吹管/拉弦/弹拨）+ modal（耦合大提琴/尼龙吉他/定音鼓）
    for (tag, preset_id, pitch, measure_f0_at_s) in [
        ("folk_bili", "sys:yeban-folk:tang-bili", 64, Some(0.35_f32)),
        (
            "folk_erhu",
            "sys:yeban-folk:erhu-concert",
            64,
            Some(0.35_f32),
        ),
        ("folk_pipa", "sys:yeban-folk:tang-quxiang-pipa", 62, None),
        (
            "modal_cello",
            "sys:yeban-modal:coupled-chamber-cello",
            52,
            Some(0.92_f32),
        ),
        (
            "modal_guitar",
            "sys:yeban-modal:coupled-nylon-guitar",
            57,
            None,
        ),
        (
            "modal_timpani",
            "sys:yeban-modal:coupled-concert-timpani",
            45,
            None,
        ),
    ] {
        // 1. 无弯音基准
        let mut d_flat = make_dispatcher();
        let track_flat =
            setup_project_with_preset(&mut d_flat, &dir, &format!("{tag}_flat"), preset_id);
        let add_flat = call_tool(
            &mut d_flat,
            "yeban_edit_notes",
            json!({
                "trackId": track_flat,
                "create": true,
                "clipName": "Flat",
                "placement": { "startTick": 0, "durationTicks": 1920 },
                "ops": [{
                    "kind": "addNotes",
                    "notes": [
                        { "pitch": pitch, "startTick": 0, "durationTicks": 1920, "velocity": 104 }
                    ]
                }],
                "autoMerge": true
            }),
        );
        assert_eq!(add_flat["status"], "success", "{tag} flat note: {add_flat}");
        let flat_wav = dir.join(format!("{tag}_flat.wav"));
        let r_flat = call_tool(
            &mut d_flat,
            "yeban_render_master",
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "durationSeconds": 1.6,
                "overwrite": true,
                "path": flat_wav.display().to_string()
            }),
        );
        assert_eq!(r_flat["status"], "success", "{tag} flat render: {r_flat}");
        let flat_pcm = decode_wav_mono(&flat_wav);
        assert!(rms(&flat_pcm) > 0.004, "{tag} flat silent");

        // 2. +500 cents 弯音曲线（0 → 300 → 500 cents）
        let mut d_bent = make_dispatcher();
        let track_bent =
            setup_project_with_preset(&mut d_bent, &dir, &format!("{tag}_bent"), preset_id);
        let add_bent = call_tool(
            &mut d_bent,
            "yeban_edit_notes",
            json!({
                "trackId": track_bent,
                "create": true,
                "clipName": "Bent",
                "placement": { "startTick": 0, "durationTicks": 1920 },
                "ops": [{
                    "kind": "addNotes",
                    "notes": [
                        {
                            "pitch": pitch,
                            "startTick": 0,
                            "durationTicks": 1920,
                            "velocity": 104,
                            "pitchBendCurve": [[0, 0], [240, 300], [960, 500]]
                        }
                    ]
                }],
                "autoMerge": true
            }),
        );
        assert_eq!(add_bent["status"], "success", "{tag} bent note: {add_bent}");
        let bent_wav = dir.join(format!("{tag}_bent.wav"));
        let r_bent = call_tool(
            &mut d_bent,
            "yeban_render_master",
            json!({
                "format": "wav",
                "sampleRate": 48000,
                "durationSeconds": 1.6,
                "overwrite": true,
                "path": bent_wav.display().to_string()
            }),
        );
        assert_eq!(r_bent["status"], "success", "{tag} bent render: {r_bent}");
        let bent_pcm = decode_wav_mono(&bent_wav);
        assert!(rms(&bent_pcm) > 0.004, "{tag} bent silent");

        let delta = diff_rms(&flat_pcm, &bent_pcm);
        eprintln!(
            "[PITCH_BEND] {tag}: flat_rms={:.4}, bent_rms={:.4}, diff_rms={:.4}",
            rms(&flat_pcm),
            rms(&bent_pcm),
            delta
        );
        assert!(
            delta > 0.005,
            "{tag} +500c pitchBendCurve produced negligible waveform delta: {delta}"
        );

        if let Some(t_sec) = measure_f0_at_s {
            let start = (48_000.0 * t_sec) as usize;
            let end = (start + 4096).min(flat_pcm.len()).min(bent_pcm.len());
            let base_hz = 440.0 * 2.0_f32.powf((pitch as f32 - 69.0) / 12.0);
            let f_flat = estimate_fundamental_in_range_hz(
                &flat_pcm[start..end],
                48_000.0,
                base_hz * 0.85,
                base_hz * 1.50,
            );
            let f_bent = estimate_fundamental_in_range_hz(
                &bent_pcm[start..end],
                48_000.0,
                base_hz * 0.85,
                base_hz * 1.50,
            );
            eprintln!(
                "[PITCH_BEND F0] {tag} @{t_sec:.2}s: flat={f_flat:.1} Hz -> bent={f_bent:.1} Hz"
            );
            assert!(
                f_bent > f_flat * 1.22,
                "{tag} expected upward f0 shift (+500c): flat={f_flat:.1} Hz, bent={f_bent:.1} Hz"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

fn setup_default_polysynth_project(d: &mut Dispatcher, dir: &std::path::Path, tag: &str) -> String {
    let proj_path = dir.join(format!("{tag}.yeban"));
    let opened = call_tool(
        d,
        "yeban_open_project",
        json!({ "create": true, "path": proj_path.display().to_string(), "title": tag }),
    );
    assert_eq!(opened["status"], "success", "open {tag}: {opened}");

    let q = call_tool(
        d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("default polysynth track")
}

#[test]
fn polysynth_and_modal_offline_cc_apply_while_unsupported_stays_inert() {
    let dir =
        std::env::temp_dir().join(format!("yeban_shift_left_cc_scope_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. PolySynth: CC11=127 vs CC11=32 must apply and drop RMS by > 6 dB
    let mut d_hi = make_dispatcher();
    let tid_hi = setup_default_polysynth_project(&mut d_hi, &dir, "poly_cc11_hi");
    let _ = call_tool(
        &mut d_hi,
        "yeban_edit_notes",
        json!({
            "trackId": tid_hi,
            "create": true,
            "clipName": "PolyHi",
            "placement": { "startTick": 0, "durationTicks": 1920 },
            "ops": [{ "kind": "addNotes", "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 1440, "velocity": 100 }] }],
            "autoMerge": true
        }),
    );
    let cc_hi = call_tool(
        &mut d_hi,
        "yeban_edit_automation",
        json!({
            "trackId": tid_hi,
            "lane": "MidiCc",
            "controller": 11,
            "points": [{ "tick": 0, "value": 127.0, "curve": "Hold" }]
        }),
    );
    assert_eq!(
        cc_hi["data"]["appliedInOfflineRender"], true,
        "PolySynth CC11 must apply: {cc_hi}"
    );
    let wav_hi = dir.join("poly_cc11_hi.wav");
    let _ = call_tool(
        &mut d_hi,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48000, "durationSeconds": 1.0, "overwrite": true, "path": wav_hi.display().to_string() }),
    );
    let pcm_hi = decode_wav_mono(&wav_hi);

    let mut d_lo = make_dispatcher();
    let tid_lo = setup_default_polysynth_project(&mut d_lo, &dir, "poly_cc11_lo");
    let _ = call_tool(
        &mut d_lo,
        "yeban_edit_notes",
        json!({
            "trackId": tid_lo,
            "create": true,
            "clipName": "PolyLo",
            "placement": { "startTick": 0, "durationTicks": 1920 },
            "ops": [{ "kind": "addNotes", "notes": [{ "pitch": 60, "startTick": 0, "durationTicks": 1440, "velocity": 100 }] }],
            "autoMerge": true
        }),
    );
    let cc_lo = call_tool(
        &mut d_lo,
        "yeban_edit_automation",
        json!({
            "trackId": tid_lo,
            "lane": "MidiCc",
            "controller": 11,
            "points": [{ "tick": 0, "value": 32.0, "curve": "Hold" }]
        }),
    );
    assert_eq!(
        cc_lo["data"]["appliedInOfflineRender"], true,
        "PolySynth CC11 low must apply: {cc_lo}"
    );
    let wav_lo = dir.join("poly_cc11_lo.wav");
    let _ = call_tool(
        &mut d_lo,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48000, "durationSeconds": 1.0, "overwrite": true, "path": wav_lo.display().to_string() }),
    );
    let pcm_lo = decode_wav_mono(&wav_lo);
    let rms_hi = rms(&pcm_hi[4800..24000]);
    let rms_lo = rms(&pcm_lo[4800..24000]);
    assert!(
        rms_hi > rms_lo * 2.5,
        "PolySynth CC11=32 should attenuate strongly vs CC11=127: rms_hi={rms_hi}, rms_lo={rms_lo}"
    );

    // 2. PolySynth CC1 (mod vibrato) & CC74 (cutoff) apply and change rendered audio
    let cc1 = call_tool(
        &mut d_hi,
        "yeban_edit_automation",
        json!({
            "trackId": tid_hi,
            "lane": "MidiCc",
            "controller": 1,
            "points": [{ "tick": 0, "value": 110.0, "curve": "Hold" }]
        }),
    );
    assert_eq!(
        cc1["data"]["appliedInOfflineRender"], true,
        "PolySynth CC1 must apply: {cc1}"
    );
    let cc74 = call_tool(
        &mut d_hi,
        "yeban_edit_automation",
        json!({
            "trackId": tid_hi,
            "lane": "MidiCc",
            "controller": 74,
            "points": [{ "tick": 0, "value": 30.0, "curve": "Hold" }]
        }),
    );
    assert_eq!(
        cc74["data"]["appliedInOfflineRender"], true,
        "PolySynth CC74 must apply: {cc74}"
    );
    let wav_mod = dir.join("poly_cc1_cc74.wav");
    let _ = call_tool(
        &mut d_hi,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48000, "durationSeconds": 1.0, "overwrite": true, "path": wav_mod.display().to_string() }),
    );
    let pcm_mod = decode_wav_mono(&wav_mod);
    assert!(
        diff_rms(&pcm_hi[4800..24000], &pcm_mod[4800..24000]) > 0.01,
        "PolySynth CC1+CC74 must audibly alter rendered audio"
    );

    // 3. Modal: CC11 applies & attenuates, whereas unsupported CC20 reports midiCcInert
    let mut d_mod = make_dispatcher();
    let tid_mod = setup_project_with_preset(
        &mut d_mod,
        &dir,
        "modal_cc",
        "sys:yeban-modal:coupled-nylon-guitar",
    );
    let _ = call_tool(
        &mut d_mod,
        "yeban_edit_notes",
        json!({
            "trackId": tid_mod,
            "create": true,
            "clipName": "ModalCc",
            "placement": { "startTick": 0, "durationTicks": 1920 },
            "ops": [{ "kind": "addNotes", "notes": [{ "pitch": 62, "startTick": 0, "durationTicks": 1440, "velocity": 100 }] }],
            "autoMerge": true
        }),
    );
    let m_cc11 = call_tool(
        &mut d_mod,
        "yeban_edit_automation",
        json!({
            "trackId": tid_mod,
            "lane": "MidiCc",
            "controller": 11,
            "points": [{ "tick": 0, "value": 32.0, "curve": "Hold" }]
        }),
    );
    assert_eq!(
        m_cc11["data"]["appliedInOfflineRender"], true,
        "Modal CC11 must apply: {m_cc11}"
    );
    let m_cc20 = call_tool(
        &mut d_mod,
        "yeban_edit_automation",
        json!({
            "trackId": tid_mod,
            "lane": "MidiCc",
            "controller": 20,
            "points": [{ "tick": 0, "value": 72.0, "curve": "Hold" }]
        }),
    );
    assert_eq!(
        m_cc20["data"]["appliedInOfflineRender"], false,
        "Modal CC20 must remain inert: {m_cc20}"
    );
    assert_eq!(m_cc20["data"]["residualReason"], "midiCcInert", "{m_cc20}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn per_note_detune_cents_shifts_pitch_on_folk_modal_and_polysynth() {
    let dir = std::env::temp_dir().join(format!("yeban_shift_left_detune_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Test across folk (tang-bili), modal (guzheng), and PolySynth: +50 cents quarter-tone shift
    for (tag, preset_opt, pitch, f_min, f_max) in [
        (
            "folk",
            Some("sys:yeban-folk:tang-bili"),
            69u8,
            415.0_f32,
            475.0_f32,
        ),
        (
            "modal",
            Some("sys:yeban-modal:coupled-nylon-guitar"),
            69u8,
            415.0_f32,
            475.0_f32,
        ),
        ("poly", None, 69u8, 415.0_f32, 475.0_f32),
    ] {
        // Baseline: detuneCents omitted (A4 = 440 Hz)
        let mut d0 = make_dispatcher();
        let t0 = match preset_opt {
            Some(p) => setup_project_with_preset(&mut d0, &dir, &format!("{tag}_0"), p),
            None => setup_default_polysynth_project(&mut d0, &dir, &format!("{tag}_0")),
        };
        let add0 = call_tool(
            &mut d0,
            "yeban_edit_notes",
            json!({
                "trackId": t0,
                "create": true,
                "clipName": "Detune0",
                "placement": { "startTick": 0, "durationTicks": 1920 },
                "ops": [{
                    "kind": "addNotes",
                    "notes": [{ "pitch": pitch, "startTick": 0, "durationTicks": 1440, "velocity": 100 }]
                }],
                "autoMerge": true
            }),
        );
        assert_eq!(add0["status"], "success", "{tag} add0: {add0}");
        let wav0 = dir.join(format!("{tag}_0.wav"));
        let _ = call_tool(
            &mut d0,
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 48000, "durationSeconds": 1.0, "overwrite": true, "path": wav0.display().to_string() }),
        );
        let pcm0 = decode_wav_mono(&wav0);
        let f0_base = estimate_fundamental_in_range_hz(&pcm0[9600..13696], 48_000.0, f_min, f_max);

        // Detuned: +50 cents via addNotes.detuneCents (A4 + 50c ≈ 452.9 Hz)
        let mut d1 = make_dispatcher();
        let t1 = match preset_opt {
            Some(p) => setup_project_with_preset(&mut d1, &dir, &format!("{tag}_p50"), p),
            None => setup_default_polysynth_project(&mut d1, &dir, &format!("{tag}_p50")),
        };
        let note_id = yeban_model::EntityId::new().to_canonical_string();
        let add1 = call_tool(
            &mut d1,
            "yeban_edit_notes",
            json!({
                "trackId": t1,
                "create": true,
                "clipName": "DetuneP50",
                "placement": { "startTick": 0, "durationTicks": 1920 },
                "ops": [{
                    "kind": "addNotes",
                    "notes": [{ "id": note_id, "pitch": pitch, "startTick": 0, "durationTicks": 1440, "velocity": 100, "detuneCents": 50.0 }]
                }],
                "autoMerge": true
            }),
        );
        assert_eq!(add1["status"], "success", "{tag} add1: {add1}");
        let wav1 = dir.join(format!("{tag}_p50.wav"));
        let _ = call_tool(
            &mut d1,
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 48000, "durationSeconds": 1.0, "overwrite": true, "path": wav1.display().to_string() }),
        );
        let pcm1 = decode_wav_mono(&wav1);
        let f0_p50 = estimate_fundamental_in_range_hz(&pcm1[9600..13696], 48_000.0, f_min, f_max);

        let shift_cents = 1200.0 * (f0_p50 / f0_base).log2();
        assert!(
            (shift_cents - 50.0).abs() < 15.0,
            "{tag} detuneCents=+50 expected ~+50c shift, got base={f0_base} Hz, p50={f0_p50} Hz ({shift_cents:.1}c)"
        );

        // Now test setNoteDetune op: update note to -50 cents and verify frequency drops below baseline
        let clip_id = add1["data"]["clipId"]
            .as_str()
            .or_else(|| add1["data"]["receipt"]["clipId"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let q = call_tool(
                    &mut d1,
                    "yeban_query_project",
                    json!({ "fields": ["clip_pool"], "limit": 100 }),
                );
                q["data"]["project"]["clip_pool"]
                    .as_object()
                    .and_then(|m| {
                        m.iter()
                            .find(|(_, v)| v["name"] == "DetuneP50")
                            .map(|(k, _)| k.clone())
                    })
                    .expect("DetuneP50 clip_id")
            });

        let edit = call_tool(
            &mut d1,
            "yeban_edit_notes",
            json!({
                "trackId": t1,
                "clipId": clip_id,
                "ops": [{ "kind": "setNoteDetune", "noteId": note_id, "detuneCents": -50.0 }],
                "autoMerge": true
            }),
        );
        assert_eq!(edit["status"], "success", "{tag} setNoteDetune -50: {edit}");
        let wav2 = dir.join(format!("{tag}_m50.wav"));
        let _ = call_tool(
            &mut d1,
            "yeban_render_master",
            json!({ "format": "wav", "sampleRate": 48000, "durationSeconds": 1.0, "overwrite": true, "path": wav2.display().to_string() }),
        );
        let pcm2 = decode_wav_mono(&wav2);
        let f0_m50 = estimate_fundamental_in_range_hz(&pcm2[9600..13696], 48_000.0, f_min, f_max);
        let shift_m50 = 1200.0 * (f0_m50 / f0_base).log2();
        assert!(
            (shift_m50 + 50.0).abs() < 15.0,
            "{tag} setNoteDetune=-50 expected ~-50c shift, got base={f0_base} Hz, m50={f0_m50} Hz ({shift_m50:.1}c)"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folk_per_sample_vibrato_and_subblock_cc_precision() {
    let dir = std::env::temp_dir().join(format!("yeban_shift_left_prec_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Fast 16-tick vibrato curve on folk (tang-bili) + rapid sub-block CC11 ramp
    let mut d = make_dispatcher();
    let tid = setup_project_with_preset(&mut d, &dir, "folk_fast_vib", "sys:yeban-folk:tang-bili");
    let mut curve = Vec::new();
    for step in 0..=48u64 {
        let cents = if step % 2 == 0 { 80 } else { -80 };
        curve.push(json!([step * 16, cents]));
    }
    let add = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": tid,
            "create": true,
            "clipName": "FastVib",
            "placement": { "startTick": 0, "durationTicks": 1920 },
            "ops": [{
                "kind": "addNotes",
                "notes": [{
                    "pitch": 69,
                    "startTick": 0,
                    "durationTicks": 960,
                    "velocity": 100,
                    "pitchBendCurve": curve
                }]
            }],
            "autoMerge": true
        }),
    );
    assert_eq!(add["status"], "success", "add fast vib: {add}");
    let cc = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": tid,
            "lane": "MidiCc",
            "controller": 11,
            "points": [
                { "tick": 0, "value": 20.0, "curve": "Linear" },
                { "tick": 120, "value": 127.0, "curve": "Linear" }
            ]
        }),
    );
    assert_eq!(cc["data"]["appliedInOfflineRender"], true, "{cc}");
    let wav = dir.join("folk_fast_vib.wav");
    let r = call_tool(
        &mut d,
        "yeban_render_master",
        json!({ "format": "wav", "sampleRate": 48000, "durationSeconds": 0.8, "overwrite": true, "path": wav.display().to_string() }),
    );
    assert_eq!(r["status"], "success", "{r}");
    let pcm = decode_wav_mono(&wav);
    assert!(
        pcm.iter().all(|s| s.is_finite()),
        "all samples must be finite"
    );
    assert!(
        rms(&pcm[4800..24000]) > 0.005,
        "rendered audio must not be silent"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
