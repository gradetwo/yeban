//! Test-only helper: install a header-readable Virtuosity Drums library.
//!
//! The repository ships SFZ text only (`assets/samples/virtuosity-drums` has no
//! `Samples/` bytes), while nightly packages ship only `assets/samples/manifest.json`.
//! This helper copies the real SFZ tree into a temporary library root and writes a
//! tiny valid WAV/FLAC for every declared `sample=`, so the default-kit probe can
//! distinguish “pack installed” from “pack absent”.
//!
//! It intentionally does not participate in production resolution; the production
//! path uses `render::resolve_sampler_path` plus `sfz::probe_samples`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use yeban_decode::testfix::{FlacSpec, flac_constant};

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn copy_sfz_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create sfz dir");
    for entry in fs::read_dir(src).expect("read sfz dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            copy_sfz_tree(&path, &dst.join(entry.file_name()));
        } else if path.extension().and_then(|e| e.to_str()) == Some("sfz") {
            fs::copy(&path, dst.join(entry.file_name())).expect("copy sfz");
        }
    }
}

fn walk_sfz(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("walk sfz dir") {
        let entry = entry.expect("walk entry");
        let path = entry.path();
        if path.is_dir() {
            walk_sfz(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("sfz") {
            out.push(path);
        }
    }
}

fn constant_wav_bytes(frames: usize, sample_rate: u32, value: i16) -> Vec<u8> {
    let mut data = Vec::with_capacity(frames * 2);
    for _ in 0..frames {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32::try_from(36 + data.len()).expect("small").to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::try_from(data.len()).expect("small").to_le_bytes());
    out.extend_from_slice(&data);
    out
}

fn install_virtuosity_library(root: &Path) -> PathBuf {
    let kit = root.join("virtuosity-drums");
    copy_sfz_tree(&repo_root().join("assets/samples/virtuosity-drums"), &kit);

    let flac = flac_constant(
        &FlacSpec {
            sample_rate: 48_000,
            channels: 1,
            bits: 16,
            block_frames: 256,
            total_samples_override: None,
        },
        8,
        1_000,
    );
    let wav = constant_wav_bytes(2_048, 48_000, 1_000);
    let mut sfz_files = Vec::new();
    walk_sfz(&kit.join("Programs"), &mut sfz_files);
    let program_dir = kit.join("Programs");
    let mut created = BTreeSet::new();
    for sfz in sfz_files {
        let text = fs::read_to_string(&sfz).expect("read sfz text");
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix("sample=") else {
                continue;
            };
            let raw = rest.split_whitespace().next().unwrap_or("");
            if raw.is_empty() || raw == "*silence" {
                continue;
            }
            let target = program_dir.join(raw);
            if created.insert(target.clone()) {
                fs::create_dir_all(target.parent().expect("sample parent"))
                    .expect("create sample dir");
                if target.extension().and_then(|e| e.to_str()) == Some("wav") {
                    fs::write(&target, &wav).expect("write wav sample stub");
                } else {
                    fs::write(&target, &flac).expect("write flac sample stub");
                }
            }
        }
    }
    root.to_path_buf()
}

/// Build the fixture once per test process and point `YEBAN_SAMPLE_LIBRARY` at it.
pub fn ensure_virtuosity_library() -> &'static Path {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |delta| delta.as_nanos());
            let root = std::env::temp_dir().join(format!(
                "yeban-sample-library-fixture-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&root).expect("create fixture root");
            let library = install_virtuosity_library(&root);
            // SAFETY: called once inside OnceLock, before any test reads the variable
            // through `ensure_virtuosity_library`; tests in this process share it.
            unsafe { std::env::set_var("YEBAN_SAMPLE_LIBRARY", &library) };
            library
        })
        .as_path()
}
