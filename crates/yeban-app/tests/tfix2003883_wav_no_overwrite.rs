//! T-FIX-2003883 / ARCH-SEC-004: preserve a WAV target unless replacement was explicit.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use yeban_app::cli::{EXIT_EXPORT, EXIT_USAGE};
use yeban_app::export_wav::{WavExportOptions, export_wav};
use yeban_model::samples::filled_project;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "yeban-wav-no-overwrite-{}",
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir(&path).expect("scratch directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!(
                "failed to remove test fixtures {}: {error}",
                self.0.display()
            );
        }
    }
}

fn run_export(target: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_yeban-app"))
        .args(["--headless", "--project-sample", "filled", "--export-wav"])
        .arg(target)
        .args(["--wav-frames", "480"])
        .args(extra)
        .output()
        .expect("run WAV export")
}

#[test]
fn cli_creates_a_new_wav_and_refuses_to_replace_it() {
    let directory = Scratch::new();
    let target = directory.0.join("song.wav");

    let first = run_export(&target, &[]);
    assert!(first.status.success(), "{first:?}");
    let receipt = String::from_utf8(first.stdout).expect("UTF-8 receipt");
    assert!(receipt.contains("overwritten=false"), "{receipt}");
    let original = std::fs::read(&target).expect("read the WAV");
    assert_eq!(&original[..4], b"RIFF");

    let second = run_export(&target, &[]);
    assert_eq!(
        second.status.code(),
        Some(i32::from(EXIT_EXPORT)),
        "{second:?}"
    );
    let message = String::from_utf8(second.stderr).expect("UTF-8 error");
    assert!(message.contains("目标已存在"), "{message}");
    assert!(message.contains("song.wav"), "{message}");
    assert_eq!(std::fs::read(&target).expect("read the WAV"), original);
}

#[test]
fn cli_rejects_shared_output_paths_before_writing() {
    let directory = Scratch::new();
    let target = directory.0.join("song.wav");
    let alternate = directory.0.join(".").join("song.wav");
    for flag in ["--save-as", "--export-midi"] {
        let output = run_export(&target, &[flag, alternate.to_str().expect("UTF-8 path")]);
        assert_eq!(
            output.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "{output:?}"
        );
        let message = String::from_utf8(output.stderr).expect("UTF-8 error");
        assert!(
            message.contains("--export-wav") && message.contains(flag),
            "{message}"
        );
        assert!(
            !target.exists(),
            "validation must happen before either export"
        );
    }
}

#[test]
fn replace_mode_keeps_the_explicit_library_callers_working() {
    let directory = Scratch::new();
    let target = directory.0.join("replace.wav");
    std::fs::write(&target, b"keep unless replacing").expect("write the sentinel");
    let project = filled_project();
    let options = WavExportOptions::resolve(&project, None, None, None, Some(480));
    let report = export_wav(&project, &target, options).expect("explicit replacement");
    assert!(report.overwritten);
    assert_eq!(
        &std::fs::read(&target).expect("read replaced WAV")[..4],
        b"RIFF"
    );
}
