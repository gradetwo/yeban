//! T-FIX-2005303：GUI/CLI 导出路径的 BW64 ADM 入口。
//!
//! 这不是渲染单测的复述：判据打在**落盘文件**与**导出回执**两处。
//! 目录里给出 `axml`/`bxml`/`sxml`/`chna` ⇒ 文件里必须四个块都在且可逐字节读回；
//! 不给目录 ⇒ 不写任何 ADM 块，回执 `adm_chunks=none` / `adm_note=not-written`。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use yeban_app::export_wav::{
    ExportContainer, WavExportOptions,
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
