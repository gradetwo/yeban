//! T-FIX-2016206：Windows 单条 WAV 导出的 `MAX_PATH` 预检判据。
//!
//! 红：修复前，长目标会先渲染/进入写盘，临时文件名拼接后才报底层 `os error 3`。
//! 绿：修复后，同一目标在写任何样本前返回带「路径过长」字样的结构化错误。

#[cfg(windows)]
use std::path::{Path, PathBuf};

use yeban_render::dither::PcmBuffer;
#[cfg(windows)]
use yeban_render::wav::WavPublishError;
use yeban_render::wav::{WavWriteTarget, format_of, write_plain_wav_to_target};

#[cfg(windows)]
fn path_utf16_units(path: &Path) -> usize {
    path.as_os_str().to_string_lossy().encode_utf16().count()
}

#[cfg(windows)]
fn long_target(root: &Path) -> PathBuf {
    let mut parent = root.to_path_buf();
    // 每级目录都含中文与空格；逐级建到约 205 个 UTF-16 单元（每级操作仍低于 260）。
    while path_utf16_units(&parent) + 1 + 9 <= 205 {
        parent.push("长 目录 测试");
    }
    std::fs::create_dir_all(&parent).expect("长目录逐级创建应成功");

    let fixed = "导出 结果-";
    let suffix = ".wav";
    let fixed_units = fixed.encode_utf16().count() + suffix.encode_utf16().count();
    // 目标定在 247 个单元：本身低于 259，但加上临时名后缀后必定超过 260。
    let fill = 247 - path_utf16_units(&parent) - 1 - fixed_units;
    assert!(fill > 0, "测试路径的父目录过长，无法构造 247 单元目标");
    let file_name = format!("{fixed}{}{suffix}", "a".repeat(fill));
    let target = parent.join(file_name);
    assert_eq!(path_utf16_units(&target), 247);
    target
}

#[cfg(windows)]
#[test]
fn long_target_is_rejected_before_any_sample_is_written() {
    let temp = tempfile::tempdir().expect("临时根目录");
    let target = long_target(temp.path());
    let buffer = PcmBuffer::Float32(vec![0.0_f32; 8]);
    let format = format_of(&buffer, 2, 48_000);

    let error = write_plain_wav_to_target(WavWriteTarget::CreateNew(&target), &format, &buffer)
        .expect_err("247 单元目标 + 临时名后缀应被预检拒绝");

    let message = match &error {
        WavPublishError::Write(wav_error) => wav_error.to_string(),
        other => format!("{other:?}"),
    };
    assert!(
        message.contains("路径过长"),
        "错误文案必须明确说路径过长: {message}"
    );
    assert!(
        message.contains("259"),
        "错误文案必须报 Windows MAX_PATH 上限: {message}"
    );
    assert!(!target.exists(), "预检拒绝时目标不应被写出");
    assert!(
        std::fs::read_dir(target.parent().unwrap())
            .expect("读取父目录")
            .all(|entry| !entry
                .expect("目录项")
                .file_name()
                .to_string_lossy()
                .contains(".yeban.tmp-")),
        "预检拒绝时不应留下临时文件"
    );
}

#[test]
fn short_target_still_writes_normally() {
    let temp = tempfile::tempdir().expect("临时根目录");
    let target = temp.path().join("短 路径 导出.wav");
    let buffer = PcmBuffer::Float32(vec![0.0_f32, 0.25, -0.25, 0.5]);
    let format = format_of(&buffer, 2, 48_000);

    write_plain_wav_to_target(WavWriteTarget::Replace(&target), &format, &buffer)
        .expect("短路径导出不应受 MAX_PATH 预检影响");
    let bytes = std::fs::metadata(&target).expect("短路径产物应存在").len();
    assert!(bytes > 44, "WAV 头 + 4 个样本应大于 44 字节，实际 {bytes}");
}
