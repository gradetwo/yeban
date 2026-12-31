//! T-FIX-2020863 / ISS-MYAX5DYR-37FE1A: `yeban_export_diagnostics` 直达音频输入
//! （analyzeAudioPath / compareMasterPath+referenceAudioPath / alignMasterToReference）
//! 在打开前拒绝非普通文件（FIFO/symlink-to-FIFO//dev/zero//dev/null/目录/socket），
//! 并在读取前施加上限；每次调用带超时断言，修复前 FIFO 会挂死并触发超时失败。
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const TIMEOUT: Duration = Duration::from_secs(3);

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn execute_with_timeout(args: Value, project_path: Option<PathBuf>, label: &str) -> Value {
    let args_text = args.to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut domain = Domain::new();
        if let Some(path) = project_path {
            let opened = domain::execute(
                &mut domain,
                &call(
                    "yeban_open_project",
                    json!({ "path": path.to_string_lossy(), "create": true,
                            "seed": { "trackCount": 1 } }),
                ),
            );
            if let Ok(value) = opened {
                assert_eq!(value["status"], json!("success"), "open project: {value}");
            }
        }
        let outcome = match domain::execute(&mut domain, &call("yeban_export_diagnostics", args)) {
            Ok(value) => Ok(value),
            Err(error) => Err(format!("{error:?}")),
        };
        let _ = tx.send(outcome);
    });
    match rx.recv_timeout(TIMEOUT) {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => panic!("{label}: unexpected RPC error: {error}"),
        Err(_) => panic!(
            "{label}: yeban_export_diagnostics did not return within {TIMEOUT:?} (hung input): {args_text}"
        ),
    }
}

fn assert_non_regular_rejected(label: &str, args: Value, project_path: Option<PathBuf>) {
    let value = execute_with_timeout(args, project_path, label);
    assert_eq!(value["status"], json!("error"), "{label}: {value}");
    assert_eq!(
        value["error"]["code"],
        json!("IO_ERROR"),
        "{label}: {value}"
    );
    let data = &value["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("inputNotRegularFile"),
        "{label}: {value}"
    );
    assert_eq!(data["stateChanged"], json!(false), "{label}: {value}");
    assert!(
        data["path"].as_str().is_some_and(|p| !p.is_empty()),
        "{label}: path must be disclosed: {value}"
    );
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("不是普通文件")),
        "{label}: message must explain non-regular-file rejection: {value}"
    );
}

#[test]
fn non_regular_audio_inputs_rejected_fast_in_all_three_modes() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020863-nonregular-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");

    let fifo = dir.join("audio.fifo");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("spawn mkfifo");
    assert!(status.success(), "mkfifo failed: {status}");
    let symlink_fifo = dir.join("link-to-fifo.wav");
    std::os::unix::fs::symlink(&fifo, &symlink_fifo).expect("symlink to fifo");
    let directory = dir.join("audio-dir.wav");
    std::fs::create_dir_all(&directory).expect("create dir target");
    let socket = dir.join("audio.sock");
    let _socket_listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind socket");

    let inputs: Vec<(&str, PathBuf)> = vec![
        ("fifo", fifo.clone()),
        ("symlink_to_fifo", symlink_fifo),
        ("dev_zero", PathBuf::from("/dev/zero")),
        ("dev_null", PathBuf::from("/dev/null")),
        ("directory", directory),
        ("socket", socket),
    ];

    // Positive ordinary WAV used as the valid counterpart in compare/align modes.
    let valid_wav = dir.join("valid.wav");
    write_tone_wav(&valid_wav);
    let empty_ref_dir = dir.join("empty-refs");
    std::fs::create_dir_all(&empty_ref_dir).expect("create ref dir");

    for (kind, bad) in &inputs {
        let bad_text = bad.to_string_lossy().into_owned();
        assert_non_regular_rejected(
            &format!("analyze/{kind}"),
            json!({ "analyzeAudioPath": bad_text }),
            None,
        );
        assert_non_regular_rejected(
            &format!("compare_target/{kind}"),
            json!({
                "compareMasterPath": bad_text,
                "referenceAudioPath": valid_wav.to_string_lossy(),
            }),
            None,
        );
        assert_non_regular_rejected(
            &format!("compare_reference/{kind}"),
            json!({
                "compareMasterPath": valid_wav.to_string_lossy(),
                "referenceAudioPath": bad_text,
            }),
            None,
        );
        let project_path = dir.join(format!("align-{kind}.yeban"));
        assert_non_regular_rejected(
            &format!("align/{kind}"),
            json!({
                "matchReferenceDir": empty_ref_dir.to_string_lossy(),
                "alignMasterToReference": bad_text,
                "dryRun": true,
            }),
            Some(project_path),
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oversized_audio_input_rejected_before_read() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020863-oversize-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");

    let huge = dir.join("huge-sparse.wav");
    let file = std::fs::File::create(&huge).expect("create sparse file");
    file.set_len(512 * 1024 * 1024 + 1)
        .expect("set sparse length");
    drop(file);

    let value = execute_with_timeout(
        json!({ "analyzeAudioPath": huge.to_string_lossy() }),
        None,
        "analyze/oversized",
    );
    assert_eq!(value["status"], json!("error"), "{value}");
    assert_eq!(value["error"]["code"], json!("IO_ERROR"), "{value}");
    assert_eq!(
        value["error"]["data"]["reason"],
        json!("inputExceedsByteLimit"),
        "{value}"
    );
    assert_eq!(
        value["error"]["data"]["maxBytes"],
        json!(536_870_912),
        "{value}"
    );
    assert_eq!(
        value["error"]["data"]["stateChanged"],
        json!(false),
        "{value}"
    );
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("超过允许上限")),
        "{value}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn regular_wav_still_analyzes_compares_and_aligns() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020863-regular-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let wav = dir.join("tone.wav");
    write_tone_wav(&wav);
    let wav_text = wav.to_string_lossy().into_owned();

    let analyzed = execute_with_timeout(
        json!({ "analyzeAudioPath": wav_text }),
        None,
        "analyze/valid",
    );
    assert_eq!(analyzed["status"], json!("success"), "{analyzed}");
    assert_eq!(
        analyzed["data"]["bands"].as_array().map(Vec::len),
        Some(6),
        "{analyzed}"
    );
    assert!(
        analyzed["data"]["durationSec"]
            .as_f64()
            .is_some_and(|d| d > 0.2),
        "{analyzed}"
    );

    let compared = execute_with_timeout(
        json!({
            "compareMasterPath": wav_text,
            "referenceAudioPath": wav_text,
            "suggestPeq": true,
        }),
        None,
        "compare/valid",
    );
    assert_eq!(compared["status"], json!("success"), "{compared}");
    assert!(
        compared["data"]["bandErrorSumPct"]
            .as_f64()
            .is_some_and(|e| e < 0.01),
        "{compared}"
    );

    let ref_dir = dir.join("empty-refs");
    std::fs::create_dir_all(&ref_dir).expect("create ref dir");
    let project = dir.join("align-valid.yeban");
    let aligned = execute_with_timeout(
        json!({
            "matchReferenceDir": ref_dir.to_string_lossy(),
            "alignMasterToReference": wav_text,
            "dryRun": true,
        }),
        Some(project),
        "align/valid",
    );
    assert_eq!(aligned["status"], json!("success"), "{aligned}");
    assert!(
        aligned["data"]["masterAlignment"]["referenceLufs"]
            .as_f64()
            .is_some(),
        "{aligned}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// PCM16 mono WAV at 48 kHz, 1 s 440 Hz sine (loudness-analyzable reference).
fn write_tone_wav(path: &Path) {
    let frames = 48_000u32;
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
        let phase = 2.0 * std::f64::consts::PI * 440.0 * f64::from(i) / 48_000.0;
        let sample = (phase.sin() * 0.25 * 32_767.0) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}
