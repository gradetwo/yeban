//! T-FIX-2016691 判据：导出**容器与文件后缀不一致时响亮拒绝**，不再静默写出名实不符的文件
//! （裁决 3868 F-01；审计 T-AUDIT-20261211-147，节点 muse-ext-004）。
//!
//! 三例后果逐例覆盖：
//! (a) 对话框选 MP3/FLAC/OGG 而路径仍是默认 `.wav` ⇒ 拒绝，且不落字节；
//! (b) 选 WAV 而路径是 `.mp3`/`.flac`/`.ogg` ⇒ 拒绝（旧行为被后缀静默覆盖）；
//! (c) 选 WAV 而路径是 `.bw64`/`.rf64` ⇒ 拒绝（`.rf64` 另给「界面与 CLI 没有可选的 RF64 容器」的专文）。
//!
//! 红对照：`legacy_planned_container` 逐字复刻基线 `2895d5873` 的
//! `lossy_container_for_path(path).unwrap_or(options.container)`，证明同输入下旧规则产出的容器
//! 与后缀不符（即静默错名），而 `planned_export_container` 在同一输入上返回拒绝。
//!
//! 两个落盘入口同修，本文件两处入口都调用：
//! - 报告式入口 `export_wav_with_sfz_file_and_assets_to_target`；
//! - ADM/进度入口 `export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm`。

use std::path::{Path, PathBuf};

use yeban_app::export_wav::{
    self, ExportContainer, SUPPORTED_EXPORT_SUFFIXES, WavExportError, planned_export_container,
};
use yeban_model::samples::demo_project;
use yeban_render::wav::WavWriteTarget;

/// 判据用的小工程（缺省 48 kHz 立体声；20 ms 足够验证容器字节）。
const FRAMES: u64 = 960;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-t2016691-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 报告式入口（`:1245` 附近）：一次导出 + 回执。
fn export_report(
    path: &Path,
    container: ExportContainer,
) -> Result<yeban_app::export_wav::WavExportReport, WavExportError> {
    let project = demo_project();
    let mut options = yeban_app::export_wav::WavExportOptions {
        container,
        frames: FRAMES,
        ..yeban_app::export_wav::WavExportOptions::default()
    };
    options.sample_rate = project.sample_rate().hz();
    yeban_app::export_wav::export_wav_with_sfz_file_and_assets_to_target(
        &project,
        WavWriteTarget::CreateNew(path),
        options,
        None,
        &[],
        None,
        None,
    )
}

/// ADM/进度入口（`:1607` 附近）：GUI 真正走的那条。
fn export_adm(
    path: &Path,
    container: ExportContainer,
) -> Result<yeban_app::export_wav::WavExportExecution, WavExportError> {
    let project = demo_project();
    let mut options = yeban_app::export_wav::WavExportOptions {
        container,
        frames: FRAMES,
        ..yeban_app::export_wav::WavExportOptions::default()
    };
    options.sample_rate = project.sample_rate().hz();
    yeban_app::export_wav::export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
        &project,
        WavWriteTarget::CreateNew(path),
        options,
        None,
        &[] as &[(yeban_model::AssetHash, Vec<u8>)],
        None,
        0,
        false,
        None,
        None,
        None,
    )
}

/// 旧判据（基线 `2895d5873`）：后缀只认 mp3/ogg/flac，其余一律回落到所选容器，从不拒绝。
fn legacy_planned_container(path: &Path, selected: ExportContainer) -> ExportContainer {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mp3") => ExportContainer::Mp3,
        Some("ogg") => ExportContainer::Ogg,
        Some("flac") => ExportContainer::Flac,
        _ => selected,
    }
}

fn refusal<T>(result: Result<T, WavExportError>) -> String {
    match result {
        Ok(_) => panic!("必须拒绝，却成功了"),
        Err(WavExportError::Write(reason)) => reason,
        Err(other) => panic!("必须是 Write 拒绝，实际: {other:?}"),
    }
}

fn assert_no_bytes(path: &Path) {
    assert!(
        path.symlink_metadata().is_err(),
        "拒绝时一个字节都不能落：{} 已存在",
        path.display()
    );
    let leftovers: Vec<_> = std::fs::read_dir(path.parent().expect("有父目录"))
        .expect("读目录")
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains("yeban-lossy-tmp")
        })
        .map(|entry| entry.path())
        .collect();
    assert!(leftovers.is_empty(), "拒绝时不能留临时文件: {leftovers:?}");
}

#[test]
fn suffix_table_matches_the_supported_export_list() {
    for suffix in SUPPORTED_EXPORT_SUFFIXES {
        let container = export_wav::container_for_export_suffix(suffix);
        if suffix == "rf64" {
            assert_eq!(container, None, "`.rf64` 没有任何容器能写，必须是 None");
            continue;
        }
        let container = container.unwrap_or_else(|| panic!("`.{suffix}` 必须有容器"));
        let canonical = container.canonical_suffix();
        assert!(
            canonical == suffix || (suffix == "wave" && canonical == "wav"),
            "`.{suffix}` 映射回的容器 {container:?} 必须写同一个后缀（`.wave` 是 `.wav` 的别名）"
        );
    }
    assert_eq!(
        export_wav::container_for_export_suffix("WAV"),
        Some(ExportContainer::Wav),
        "后缀大小写不敏感"
    );
    for unknown in ["aiff", "m4a", "txt"] {
        assert_eq!(
            export_wav::container_for_export_suffix(unknown),
            None,
            "未知后缀不能有容器"
        );
    }
}

/// 红对照：旧规则把所选容器与后缀的冲突**静默**解掉，新判定一律拒绝。
#[test]
fn legacy_rule_silently_mismatched_where_the_new_gate_refuses() {
    // (a) 选 MP3 而路径是 .wav：旧规则直接按 Mp3 写，字节进 .wav。
    let case_a = Path::new("/tmp/case-a.wav");
    assert_eq!(
        legacy_planned_container(case_a, ExportContainer::Mp3),
        ExportContainer::Mp3,
        "旧规则在 (a) 上选 Mp3，与后缀 .wav 不符"
    );
    assert!(planned_export_container(case_a, ExportContainer::Mp3).is_err());

    // (b) 选 WAV 而路径是 .mp3：旧规则被后缀静默覆盖成 Mp3。
    let case_b = Path::new("/tmp/case-b.mp3");
    assert_eq!(
        legacy_planned_container(case_b, ExportContainer::Wav),
        ExportContainer::Mp3,
        "旧规则在 (b) 上覆盖了用户所选的 WAV"
    );
    assert!(planned_export_container(case_b, ExportContainer::Wav).is_err());

    // (c) 选 WAV 而路径是 .bw64：旧规则按 Wav 写普通 RIFF 进 .bw64。
    let case_c = Path::new("/tmp/case-c.bw64");
    assert_eq!(
        legacy_planned_container(case_c, ExportContainer::Wav),
        ExportContainer::Wav,
        "旧规则在 (c) 上按 WAV 写进 .bw64"
    );
    assert!(planned_export_container(case_c, ExportContainer::Wav).is_err());
}

/// (a) 对话框选 MP3/FLAC/OGG 而路径仍为默认 `.wav` ⇒ 拒绝，不落字节（两个入口同判）。
#[test]
fn case_a_dialog_format_with_wav_path_is_refused_and_writes_nothing() {
    let dir = scratch("case-a");
    for container in [
        ExportContainer::Mp3,
        ExportContainer::Flac,
        ExportContainer::Ogg,
    ] {
        let path = dir.join(format!("a-{}.wav", container.canonical_suffix()));
        let reason = refusal(export_report(&path, container));
        assert!(
            reason.contains(container.name()),
            "拒绝信息必须写出所选容器 {}: {reason}",
            container.name()
        );
        assert!(
            reason.contains(".wav"),
            "拒绝信息必须写出所给后缀: {reason}"
        );
        assert_no_bytes(&path);

        let adm_path = dir.join(format!("a-adm-{}.wav", container.canonical_suffix()));
        let adm_reason = refusal(export_adm(&adm_path, container));
        assert!(
            adm_reason.contains(container.name()) && adm_reason.contains(".wav"),
            "ADM 入口必须给出同一拒绝: {adm_reason}"
        );
        assert_no_bytes(&adm_path);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// (b) 选 WAV 而路径为 `.mp3` / `.flac` / `.ogg` ⇒ 拒绝，不再被后缀静默覆盖。
#[test]
fn case_b_wav_selection_on_lossy_suffixes_is_refused() {
    let dir = scratch("case-b");
    for suffix in ["mp3", "flac", "ogg"] {
        let path = dir.join(format!("b.{suffix}"));
        let reason = refusal(export_report(&path, ExportContainer::Wav));
        assert!(
            reason.contains("WAV"),
            "拒绝信息必须写出所选容器 WAV: {reason}"
        );
        assert!(
            reason.contains(&format!(".{suffix}")),
            "拒绝信息必须写出所给后缀 .{suffix}: {reason}"
        );
        assert_no_bytes(&path);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// (c) 选 WAV 而路径为 `.bw64` / `.rf64`（后者是界面与 CLI 没有可选容器的后缀）。
#[test]
fn case_c_wav_selection_on_bw64_and_rf64_is_refused() {
    let dir = scratch("case-c");
    let bw64 = dir.join("c.bw64");
    let reason = refusal(export_report(&bw64, ExportContainer::Wav));
    assert!(
        reason.contains(".bw64") && reason.contains("WAV"),
        "拒绝信息必须写出容器与后缀: {reason}"
    );
    assert_no_bytes(&bw64);

    let rf64 = dir.join("c.rf64");
    let rf64_reason = refusal(export_adm(&rf64, ExportContainer::Wav));
    assert!(
        rf64_reason.contains(".rf64") && rf64_reason.contains("RF64"),
        "`.rf64` 的拒绝必须点明界面与 CLI 没有可选的 RF64 容器: {rf64_reason}"
    );
    assert_no_bytes(&rf64);

    // 选 BW64 而路径是 .wav 同样拒绝（反方向也错名）。
    let reverse = dir.join("c-reverse.wav");
    let reverse_reason = refusal(export_report(&reverse, ExportContainer::Bw64));
    assert!(
        reverse_reason.contains("BW64") && reverse_reason.contains(".wav"),
        "BW64 选进 .wav 必须拒绝: {reverse_reason}"
    );
    assert_no_bytes(&reverse);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 一致时照常写出，且文件头与该容器相符（WAV=RIFF、BW64=BW64、FLAC=fLaC、OGG=OggS、MP3=MPEG 同步字）。
#[test]
fn matching_suffix_still_writes_the_matching_container_header() {
    let dir = scratch("matches");
    let cases: [(ExportContainer, &str, &[u8]); 5] = [
        (ExportContainer::Wav, "ok.wav", b"RIFF"),
        (ExportContainer::Wav, "ok-upper.WAVE", b"RIFF"),
        (ExportContainer::Bw64, "ok.bw64", b"BW64"),
        (ExportContainer::Flac, "ok.flac", b"fLaC"),
        (ExportContainer::Ogg, "ok.ogg", b"OggS"),
    ];
    for (container, name, magic) in cases {
        let path = dir.join(name);
        export_report(&path, container)
            .unwrap_or_else(|error| panic!("{name} 应写出成功: {error}"));
        let bytes = std::fs::read(&path).expect("读导出文件");
        assert!(
            bytes.starts_with(magic),
            "{name} 的文件头必须是 {magic:?}，实际 {:?}",
            &bytes[..4.min(bytes.len())]
        );
        assert!(bytes.len() > magic.len(), "{name} 不能只有头");
    }

    let mp3 = dir.join("ok.mp3");
    export_report(&mp3, ExportContainer::Mp3).expect("mp3 应写出成功");
    let bytes = std::fs::read(&mp3).expect("读 mp3");
    assert_eq!(
        bytes.first().copied(),
        Some(0xFF),
        "MP3 必须以 MPEG 同步字 0xFF 开头"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 无后缀：后端不替用户改名，按所选容器写出原文件名（GUI 侧 `ensure_export_extension`
/// 才补后缀；见 `host::project_io::ensure_export_extension`）。
#[test]
fn no_extension_keeps_the_given_name_and_uses_the_selected_container() {
    let dir = scratch("extension");
    let bare = dir.join("bare");
    export_report(&bare, ExportContainer::Mp3).expect("无后缀 + MP3 必须按所选容器写出");
    let bytes = std::fs::read(&bare).expect("读导出文件");
    assert_eq!(
        bytes.first().copied(),
        Some(0xFF),
        "无后缀时按所选容器写，MP3 同步字必须在"
    );
    assert!(
        !dir.join("bare.mp3").exists(),
        "后端不改名：补后缀是 GUI 侧 `ensure_export_extension` 的职责"
    );

    let named = dir.join("named.wav");
    export_report(&named, ExportContainer::Wav).expect("WAV 默认名照旧");
    assert!(named.exists(), "`.wav` 必须原样保留");
    let _ = std::fs::remove_dir_all(&dir);
}
