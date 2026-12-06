//! T-FIX-2005303：GUI/CLI 导出路径的 BW64 ADM 入口。
//!
//! 这不是渲染单测的复述：判据打在**落盘文件**与**导出回执**两处。
//! 目录里给出 `axml`/`bxml`/`sxml`/`chna` ⇒ 文件里必须四个块都在且可逐字节读回；
//! 不给目录 ⇒ 不写任何 ADM 块，回执 `adm_chunks=none` / `adm_note=not-written`。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use yeban_app::export_wav::{
    ExportContainer, WavExportError, WavExportOptions,
    export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm,
};
use yeban_render::rf64::parse_container;
use yeban_render::wav::WavWriteTarget;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-bw64-adm-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn gui_export_writes_adm_chunks_and_reports_them() {
    let scratch = Scratch::new("with");
    let adm_dir = scratch.0.join("adm");
    std::fs::create_dir_all(&adm_dir).expect("ADM 目录");
    let payloads = [
        (
            "axml",
            b"<ebuCoreMain><coreMetadata/></ebuCoreMain>".as_slice(),
        ),
        ("bxml", b"BXML-PAYLOAD-4-3-2-1".as_slice()),
        ("sxml", b"SXML-PAYLOAD".as_slice()),
        ("chna", b"CHNA-0123".as_slice()),
    ];
    for (name, bytes) in payloads {
        std::fs::write(adm_dir.join(name), bytes).expect("写 ADM 块");
    }
    let out = scratch.0.join("with.bw64");
    let project = yeban_model::samples::filled_project();
    let assets = yeban_model::samples::filled_project_assets();
    let mut options = WavExportOptions::resolve(&project, None, None, Some(1.0), None);
    options.container = ExportContainer::Bw64;
    let execution = export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
        &project,
        WavWriteTarget::CreateNew(&out),
        options,
        None,
        &assets,
        None,
        0,
        false,
        None,
        Some(&adm_dir),
        None,
    )
    .expect("BW64 + ADM 导出");
    assert_eq!(execution.report.container, "BW64");
    assert_eq!(
        execution.report.adm_chunks,
        vec!["axml", "bxml", "sxml", "chna"]
    );
    assert!(execution.report.adm_note.starts_with("written"));
    let bytes = std::fs::read(&out).expect("读回 BW64");
    assert_eq!(&bytes[..4], b"BW64");
    let parsed = parse_container(&bytes).expect("BW64 必须可解析");
    for (name, payload) in payloads {
        let actual = match name {
            "axml" => parsed.adm.axml.as_deref(),
            "bxml" => parsed.adm.bxml.as_deref(),
            "sxml" => parsed.adm.sxml.as_deref(),
            "chna" => parsed.adm.chna.as_deref(),
            _ => unreachable!(),
        };
        assert_eq!(actual, Some(payload), "块 `{name}` 必须逐字节读回");
    }
}

#[test]
fn gui_export_without_adm_says_not_written() {
    let scratch = Scratch::new("without");
    let out = scratch.0.join("without.bw64");
    let project = yeban_model::samples::filled_project();
    let assets = yeban_model::samples::filled_project_assets();
    let mut options = WavExportOptions::resolve(&project, None, None, Some(1.0), None);
    options.container = ExportContainer::Bw64;
    let execution = export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
        &project,
        WavWriteTarget::CreateNew(&out),
        options,
        None,
        &assets,
        None,
        0,
        false,
        None,
        None,
        None,
    )
    .expect("无 ADM 的 BW64 导出");
    assert!(execution.report.adm_chunks.is_empty());
    assert!(execution.report.adm_note.starts_with("not-written"));
    let parsed = parse_container(&std::fs::read(&out).expect("读回")).expect("解析");
    assert!(parsed.adm.is_empty(), "无数据时不得凭空写块");
}

/// T-FIX-2006888：范围/ADM 导出入口的采样率守卫回归。
/// 48 kHz 工程选 44100 ⇒ `SampleRateMismatch`（requested 44100 / project 48000），且不写文件。
/// 守卫在渲染前返回（export_wav.rs，f134d1754 落地）；此前没有任何测试覆盖该拒绝路径。
#[test]
fn range_export_rejects_mismatched_sample_rate_and_writes_nothing() {
    let scratch = Scratch::new("rate-mismatch");
    let out = scratch.0.join("mismatch.wav");
    let project = yeban_model::samples::filled_project();
    assert_eq!(project.sample_rate().hz(), 48_000);
    let assets = yeban_model::samples::filled_project_assets();
    let options = WavExportOptions::resolve(
        &project,
        Some(yeban_model::SampleRate::Hz44100),
        None,
        Some(1.0),
        None,
    );
    let result = export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
        &project,
        WavWriteTarget::CreateNew(&out),
        options,
        None,
        &assets,
        None,
        0,
        false,
        None,
        None,
        None,
    );
    assert!(
        matches!(
            result,
            Err(WavExportError::SampleRateMismatch {
                requested: 44_100,
                project: 48_000
            })
        ),
        "48k 工程选 44100 必须返回 SampleRateMismatch，实际：{result:?}"
    );
    assert!(!out.exists(), "被拒绝的导出不得写文件");
}

/// T-FIX-2006888：同一入口的显式匹配档对照组。
/// 48 kHz 工程显式选 48000 ⇒ 成功，回执 `sample_rate=48000` 且文件落盘。
/// auto 档（None ⇒ 工程率）的成功路径由本文件既有两测覆盖（均以 None 解析）。
#[test]
fn range_export_accepts_explicit_matching_sample_rate() {
    let scratch = Scratch::new("rate-match");
    let out = scratch.0.join("match.bw64");
    let project = yeban_model::samples::filled_project();
    let assets = yeban_model::samples::filled_project_assets();
    let mut options = WavExportOptions::resolve(
        &project,
        Some(yeban_model::SampleRate::Hz48000),
        None,
        Some(1.0),
        None,
    );
    options.container = ExportContainer::Bw64;
    let execution = export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
        &project,
        WavWriteTarget::CreateNew(&out),
        options,
        None,
        &assets,
        None,
        0,
        false,
        None,
        None,
        None,
    )
    .expect("48k 工程显式选 48000 必须成功");
    assert_eq!(execution.report.sample_rate, 48_000);
    assert!(out.exists(), "匹配档导出必须落盘");
}
