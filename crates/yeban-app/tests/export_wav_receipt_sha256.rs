//! 实机单 #122：WAV 导出回执的 `digest` 必须是导出文件**字节**的 SHA256，
//! 且口径如实登记。红对照见 logs/red-contrast.log。
// @ui-declaration-guard: WAV 回执口径（digest 必须来自导出文件字节）的声明面判据；运行时导出由同文件 wav_export_digest_is_the_exported_file_sha256 覆盖，声明判据以 contract_ 命名。

use sha2::Digest;
use yeban_app::export_wav::{WavExportOptions, export_wav};

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = sha2::Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest.iter() {
        use std::fmt::Write;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[test]
fn wav_export_digest_is_the_exported_file_sha256() {
    let project = yeban_model::samples::filled_project();
    let dir = std::env::temp_dir().join(format!(
        "yeban-wav-sha256-{:?}-{}",
        std::thread::current().id(),
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    let target = dir.join("out.wav");
    let options = WavExportOptions::resolve(&project, None, None, Some(0.1), None);
    let report = export_wav(&project, &target, options).expect("导出成功");

    let bytes = std::fs::read(&target).expect("导出文件可读");
    let expected = sha256_hex(&bytes);
    assert_eq!(report.digest, expected, "digest 必须等于文件字节 SHA256");
    assert_eq!(report.digest_kind, "file-sha256", "口径必须如实登记");
    assert_eq!(
        report.bytes as usize,
        bytes.len(),
        "byte 字段也必须来自文件"
    );
    assert_eq!(report.digest.len(), 64, "SHA256 十六进制应为 64 字符");
    assert!(
        report
            .digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn contract_digest_fallback_is_honestly_labelled() {
    let src = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/export_wav.rs"));
    assert!(
        src.contains("pub digest_kind: &'static str,"),
        "报告须带口径字段"
    );
    assert!(
        src.contains("None => (digest, \"render-output\"),"),
        "读文件失败须如实回退并标注"
    );
    assert!(
        src.contains("Some(hex) => (hex, \"file-sha256\"),"),
        "成功时口径为文件 SHA256"
    );
}
