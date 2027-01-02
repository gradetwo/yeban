//! T-FIX-2021028 / ISS-MYBP2OK0-7D93BA：export_diagnostics 对 >2 声道必须响亮拒绝，
//! 不得只测前两声道并把后置声道有声文件报成 -120 dB 假静音（analyze/compare/match 同口径）。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{ErrorCode, ToolCall};

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Result<Value, Fault> {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call)?;
    let resp = domain::apply(domain, plan).map_err(|err| {
        panic!("apply tool {name} failed unexpectedly: {err:?}");
    })?;
    Ok(resp.to_value()["data"].clone())
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2021028-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 生成 16-bit PCM WAV；仅 `audible` 列出的声道带 440 Hz 正弦，其余声道为数字静音。
fn write_multichannel_wav(
    path: &Path,
    sr: u32,
    frames: usize,
    channels: u16,
    audible: impl Fn(usize) -> bool,
) {
    let bits_per_sample: u16 = 16;
    let byte_rate = sr * u32::from(channels) * u32::from(bits_per_sample) / 8;
    let block_align = channels * bits_per_sample / 8;
    let data_bytes = u32::try_from(frames * usize::from(block_align)).expect("wav data size");
    let riff_size = 36 + data_bytes;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&block_align.to_le_bytes());
    buf.extend_from_slice(&bits_per_sample.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..frames {
        let sample = 0.5_f32 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin();
        let q = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        for ch in 0..usize::from(channels) {
            let v = if audible(ch) { q } else { 0 };
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }
    std::fs::write(path, buf).expect("write wav");
}

fn assert_multichannel_rejected(result: Result<Value, Fault>, label: &str, expected_channels: u16) {
    match result {
        Ok(value) => {
            panic!("{label}: >2 声道文件必须响亮拒绝，禁止按前两声道假成功；实际成功回执: {value}")
        }
        Err(Fault::Domain {
            code,
            message,
            data,
        }) => {
            assert_eq!(
                code,
                ErrorCode::InvalidParameterRange,
                "{label}: 错误码必须为 INVALID_PARAMETER_RANGE，实际 {code:?}, message={message}"
            );
            let data = data.unwrap_or_else(|| panic!("{label}: 缺少结构化错误 data: {message}"));
            assert_eq!(
                data["reason"], "unsupportedChannelLayout",
                "{label}: reason 须为 unsupportedChannelLayout，实际 {data}"
            );
            assert_eq!(
                data["channels"],
                json!(expected_channels),
                "{label}: 须披露实际声道数 {expected_channels}，实际 {data}"
            );
            assert_eq!(
                data["supported"],
                json!([1, 2]),
                "{label}: 须披露支持 1–2 声道，实际 {data}"
            );
            assert_eq!(
                data["stateChanged"], false,
                "{label}: 拒绝不得改状态，实际 {data}"
            );
            assert!(
                message.contains("声道") && message.contains("1–2"),
                "{label}: 错误文案须点明仅支持 1–2 声道，实际: {message}"
            );
        }
        Err(other) => {
            panic!("{label}: 期望领域 INVALID_PARAMETER_RANGE，实际实现级错误: {other:?}")
        }
    }
}

#[test]
fn analyze_rejects_rear_audible_multichannel_instead_of_false_silence() {
    let dir = scratch_dir("analyze");
    let cases = [
        ("center3.wav", 3u16, "ch2 有声 (3 声道)"),
        ("rear8.wav", 8u16, "ch2-7 有声 (8 声道)"),
        ("last8.wav", 8u16, "仅 ch7 有声 (8 声道)"),
    ];
    let mut domain = Domain::new();
    for (name, channels, label) in cases {
        let path = dir.join(name);
        let audible: fn(usize) -> bool = match (name, channels) {
            ("center3.wav", 3) => |ch| ch == 2,
            ("rear8.wav", 8) => |ch| ch >= 2,
            _ => |ch| ch == 7,
        };
        write_multichannel_wav(&path, 48_000, 4_800, channels, audible);
        let result = run_tool(
            &mut domain,
            "yeban_export_diagnostics",
            json!({ "analyzeAudioPath": path.to_string_lossy() }),
        );
        assert_multichannel_rejected(result, label, channels);
    }

    // 2 声道对照仍正常测量（有声内容不得被误拒）。
    let stereo = dir.join("stereo_loud.wav");
    write_multichannel_wav(&stereo, 48_000, 4_800, 2, |ch| ch <= 1);
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "analyzeAudioPath": stereo.to_string_lossy() }),
    )
    .expect("stereo control must analyze");
    assert_eq!(data["channels"], 2, "{data}");
    let peak = data["samplePeakDb"].as_f64().expect("peak");
    assert!(
        (peak + 6.021).abs() < 0.05,
        "stereo control peak must be about -6.021 dBFS, got {peak}: {data}"
    );
    assert!(data["activeRmsDb"].as_f64().is_some(), "{data}");
}

#[test]
fn compare_rejects_multichannel_target_or_reference() {
    let dir = scratch_dir("compare");
    let rear8 = dir.join("rear8.wav");
    write_multichannel_wav(&rear8, 48_000, 4_800, 8, |ch| ch >= 2);
    let stereo_silence = dir.join("silence.wav");
    write_multichannel_wav(&stereo_silence, 48_000, 4_800, 2, |_| false);
    let stereo_loud = dir.join("loud.wav");
    write_multichannel_wav(&stereo_loud, 48_000, 4_800, 2, |_| true);

    let mut domain = Domain::new();
    let reference_is_multichannel = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "referenceAudioPath": rear8.to_string_lossy(),
            "compareMasterPath": stereo_silence.to_string_lossy(),
            "suggestPeq": true
        }),
    );
    assert_multichannel_rejected(reference_is_multichannel, "8ch rear-only 作为 reference", 8);

    let target_is_multichannel = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "referenceAudioPath": stereo_loud.to_string_lossy(),
            "compareMasterPath": rear8.to_string_lossy(),
            "suggestPeq": true
        }),
    );
    assert_multichannel_rejected(target_is_multichannel, "8ch rear-only 作为 target", 8);

    // 全立体声对照回归：不因 >2 声道守卫受影响。
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "referenceAudioPath": stereo_loud.to_string_lossy(),
            "compareMasterPath": stereo_silence.to_string_lossy(),
            "suggestPeq": true
        }),
    )
    .expect("stereo compare must still work");
    assert_eq!(data["target"]["channels"], 2, "{data}");
    assert_eq!(data["reference"]["channels"], 2, "{data}");
}

fn domain_with_track1(dir: &Path) -> Domain {
    let proj_path = dir.join("proj.yeban");
    let src_wav = dir.join("src.wav");
    write_multichannel_wav(&src_wav, 44_100, 44_100, 2, |_| true);
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    )
    .expect("open project");
    run_tool(
        &mut domain,
        "yeban_import_audio",
        json!({
            "path": src_wav.to_string_lossy(),
            "name": "src",
            "license": "CC0-1.0"
        }),
    )
    .expect("import audio");
    let mut proj = domain.active_project().unwrap().clone();
    let tid = *proj
        .tracks
        .keys()
        .find(|&&id| id != proj.master_bus_track_id)
        .unwrap();
    proj.tracks.get_mut(&tid).unwrap().name = "Track 1".to_owned();
    let wav_bytes = std::fs::read(&src_wav).unwrap();
    let wav_hash = yeban_model::AssetHash::of_bytes(&wav_bytes);
    domain
        .open_in_memory_with_assets(
            &proj_path,
            proj,
            false,
            std::iter::once((wav_hash, wav_bytes)),
        )
        .unwrap();
    domain
}

#[test]
fn match_rejects_multichannel_reference_and_never_writes_calibration() {
    let dir = scratch_dir("match");
    let ref_dir = dir.join("refs");
    std::fs::create_dir_all(&ref_dir).unwrap();
    let ref_wav = ref_dir.join("Track 1.wav");
    write_multichannel_wav(&ref_wav, 44_100, 44_100, 8, |ch| ch >= 2);

    let mut domain = domain_with_track1(&dir);
    let before_project = serde_json::to_value(domain.active_project().unwrap()).unwrap();
    let before_dirty = domain.is_dirty();

    let result = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "dryRun": false
        }),
    );
    assert_multichannel_rejected(result, "matchReferenceDir 8ch rear-only", 8);

    let after_project = serde_json::to_value(domain.active_project().unwrap()).unwrap();
    assert_eq!(
        after_project, before_project,
        "match 被 >2 声道参考拒绝后工程必须零改动（不得写入 -60 dB 校准设备或母带 trim）"
    );
    assert_eq!(
        domain.is_dirty(),
        before_dirty,
        "match 拒绝后不得把工程置脏"
    );
}
