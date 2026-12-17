//! T-FIX-2020132 F2 判据：CLI 改工程后 `--save-as` 必须写出新图谱与内嵌触发样本。
use std::fs;
use std::path::PathBuf;

use yeban_app::cli::{parse, run_batch};
use yeban_model::container::{ContainerLimits, read_project_container};

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020132-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn run(items: &[&str]) -> Vec<String> {
    let options = parse(&args(items)).expect("parse cli");
    run_batch(&options).expect("run cli")
}

#[test]
fn cli_edit_then_save_as_repacks_history_and_embedded_samples() {
    let dir = scratch("repack");
    let input = dir.join("in.yeban");
    let output = dir.join("out.yeban");
    let ops = dir.join("ops.json");
    let sfz = dir.join("inst.sfz");
    let wav = dir.join("tone.wav");
    // 最小可读 WAV（44 字节头 + 4 个静音 16-bit 采样）
    let mut wav_bytes = Vec::new();
    wav_bytes.extend_from_slice(b"RIFF");
    wav_bytes.extend_from_slice(&40u32.to_le_bytes());
    wav_bytes.extend_from_slice(b"WAVEfmt ");
    wav_bytes.extend_from_slice(&16u32.to_le_bytes());
    wav_bytes.extend_from_slice(&1u16.to_le_bytes());
    wav_bytes.extend_from_slice(&1u16.to_le_bytes());
    wav_bytes.extend_from_slice(&48_000u32.to_le_bytes());
    wav_bytes.extend_from_slice(&96_000u32.to_le_bytes());
    wav_bytes.extend_from_slice(&2u16.to_le_bytes());
    wav_bytes.extend_from_slice(&16u16.to_le_bytes());
    wav_bytes.extend_from_slice(b"data");
    wav_bytes.extend_from_slice(&8u32.to_le_bytes());
    wav_bytes.extend_from_slice(&[0u8; 8]);
    fs::write(&wav, &wav_bytes).expect("wav");
    fs::write(&sfz, "<region> sample=tone.wav key=60 pitch_keycenter=60\n").expect("sfz");
    run(&["--save-as", input.to_str().expect("utf8")]);
    let initial = read_project_container(
        &fs::read(&input).expect("read in"),
        &ContainerLimits::default(),
    )
    .expect("read in container");
    let track_id = initial
        .project
        .track_order
        .first()
        .copied()
        .or_else(|| initial.project.tracks.keys().next().copied())
        .expect("default project has a track")
        .to_canonical_string();
    fs::write(
        &ops,
        format!(
            r#"{{"trackId":"{track_id}","ops":[{{"kind":"setTitle","title":"After CLI Save"}}]}}"#
        ),
    )
    .expect("ops");
    let lines = run(&[
        "--open",
        input.to_str().expect("utf8"),
        "--track-sampler",
        sfz.to_str().expect("utf8"),
        "--apply-ops",
        ops.to_str().expect("utf8"),
        "--save-as",
        output.to_str().expect("utf8"),
    ]);
    let saved = lines
        .iter()
        .find(|l| l.starts_with("saved:"))
        .expect("saved line");
    let history_bytes: usize = saved
        .split("history-bytes=")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|v| v.parse().ok())
        .expect("history-bytes");
    assert!(history_bytes > 16, "saved 回执应报新图谱字节: {saved}");
    let bytes = fs::read(&output).expect("read out");
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("read container");
    assert_eq!(archive.project.title, "After CLI Save");
    assert!(
        archive.history_dag.len() > 16,
        "重开 history.dag 不得为空/旧短字节"
    );
    let graph = yeban_model::decode_history_dag(&archive.history_dag)
        .expect("decode dag")
        .expect("graph present");
    assert!(
        graph.commits.len() >= 2,
        "图谱应含新提交: {}",
        graph.commits.len()
    );
    assert!(
        archive
            .project
            .embedded_samples
            .keys()
            .any(|k| k.ends_with("inst.sfz")),
        "触发 SFZ 应写入 embedded_samples: {:?}",
        archive.project.embedded_samples
    );
    assert!(
        !archive.assets.is_empty(),
        "触发样本与 SFZ 定义应进入 CAS 资产池"
    );
    let _ = fs::remove_dir_all(&dir);
}
