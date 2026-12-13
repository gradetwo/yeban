//! T-FIX-2019224 判据（审计 T-AUDIT-20261213-046 N1）：CLI 没有容器选择
//! 参数，`--export-wav` 的容器必须由输出后缀预设，与 `--help`
//! 「输出后缀决定容器」的承诺一致。
//!
//! 红对照：旧 CLI 恒用缺省 `Wav` 容器，`.flac` / `.mp3` / `.ogg` /
//! `.bw64` 四后缀全部被 `planned_export_container` 响亮拒绝（帮助承诺
//! 与行为相反）。本判据证明预设后四后缀真实落盘且魔数与后缀一致，
//! `.rf64` 仍拒绝且不落字节。

use std::path::PathBuf;

use yeban_app::export_wav::{
    ExportContainer, WavExportOptions, container_preset_for_export_path,
    export_wav_with_sfz_file_and_assets_to_target, planned_export_container,
};
use yeban_model::samples::demo_project;
use yeban_render::wav::WavWriteTarget;

const FRAMES: u64 = 4_800;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-t2019224-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn export_with_preset(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let project = demo_project();
    let mut options = WavExportOptions {
        container: container_preset_for_export_path(path),
        frames: FRAMES,
        ..WavExportOptions::default()
    };
    options.sample_rate = project.sample_rate().hz();
    export_wav_with_sfz_file_and_assets_to_target(
        &project,
        WavWriteTarget::CreateNew(path),
        options,
        None,
        &[],
        None,
        None,
    )
    .map_err(|error| error.to_string())?;
    std::fs::read(path).map_err(|error| error.to_string())
}

#[test]
fn cli_suffix_preset_exports_four_containers_with_matching_magic() {
    let dir = scratch("four");
    // (文件名, 预设容器, 文件头魔数)
    let cases: [(&str, ExportContainer, &[u8]); 5] = [
        ("out.wav", ExportContainer::Wav, b"RIFF"),
        ("out.bw64", ExportContainer::Bw64, b"BW64"),
        ("out.flac", ExportContainer::Flac, b"fLaC"),
        ("out.ogg", ExportContainer::Ogg, b"OggS"),
        // MP3 帧同步字 0xFFEx；只钉首字节 0xFF，第二字节高三位全 1。
        ("out.mp3", ExportContainer::Mp3, &[0xFF]),
    ];
    for (name, expected, magic) in cases {
        let path = dir.join(name);
        assert_eq!(container_preset_for_export_path(&path), expected, "{name}");
        if expected != ExportContainer::Wav {
            assert!(
                planned_export_container(&path, ExportContainer::Wav).is_err(),
                "红对照：旧恒 Wav 必须拒绝 {name}"
            );
        }
        let bytes = export_with_preset(&path).unwrap_or_else(|e| panic!("{name} 导出失败：{e}"));
        assert!(
            bytes.len() > magic.len() && &bytes[..magic.len()] == magic,
            "{name} 魔数不符：{:02x?}",
            &bytes[..bytes.len().min(8)]
        );
        if name == "out.mp3" {
            assert_eq!(bytes[1] & 0xE0, 0xE0, "MP3 帧同步字不符");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_suffix_preset_still_rejects_rf64_without_bytes() {
    let dir = scratch("rf64");
    let path = dir.join("out.rf64");
    assert_eq!(
        container_preset_for_export_path(&path),
        ExportContainer::Wav
    );
    let error = export_with_preset(&path).expect_err(".rf64 必须响亮拒绝");
    assert!(error.contains("rf64"), "{error}");
    assert!(!path.exists(), "拒绝时不得落字节");
    let _ = std::fs::remove_dir_all(&dir);
}
