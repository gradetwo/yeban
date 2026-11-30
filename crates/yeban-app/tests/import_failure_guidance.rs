//! 导入读取失败的用户可见回报。
//!
//! 判据只走**真二进制** `yeban-app --headless`，不直接断言内部实现：
//! 1. 不存在的 MIDI 路径必须报“读取失败”，不得报成“解析 MIDI 失败”；
//! 2. 读取失败必须带可执行的“下一步”；
//! 3. 用户可见文本不得出现内部记号（`⛔` / `⇒`）。

mod common;

use common::bin_path;
use std::path::PathBuf;
use std::process::Command;

fn missing_path(extension: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-import-guidance-{}-{}.{extension}",
        std::process::id(),
        yeban_model::EntityId::new().to_canonical_string()
    ))
}

fn run_import(flag: &str, path: &PathBuf) -> (bool, String) {
    let output = Command::new(bin_path())
        .arg("--headless")
        .arg(flag)
        .arg(path)
        .output()
        .expect("运行真二进制");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.success(), text)
}

#[test]
fn missing_midi_file_is_reported_as_read_failure_with_next_step() {
    let path = missing_path("mid");
    assert!(!path.exists(), "夹具前提：文件必须不存在");
    let (success, text) = run_import("--import-midi", &path);
    assert!(!success, "文件读不到时命令必须失败，实际文本：{text}");
    assert!(
        text.contains("无法读取 MIDI 文件"),
        "读取失败必须说成读取失败，实际文本：{text}"
    );
    assert!(
        !text.contains("解析 MIDI 失败"),
        "读取失败不得误报成解析失败，实际文本：{text}"
    );
    assert!(
        text.contains("下一步") && text.contains("路径") && text.contains("权限"),
        "读取失败必须带可执行的下一步，实际文本：{text}"
    );
    assert!(
        !text.contains('⛔') && !text.contains('⇒'),
        "用户可见文本不得出现内部记号，实际文本：{text}"
    );
}

#[test]
fn missing_audio_file_is_reported_as_read_failure_with_next_step() {
    let path = missing_path("wav");
    assert!(!path.exists(), "夹具前提：文件必须不存在");
    let (success, text) = run_import("--import-audio", &path);
    assert!(!success, "文件读不到时命令必须失败，实际文本：{text}");
    assert!(
        text.contains("读 ") && text.contains("失败"),
        "读取失败必须如实回报，实际文本：{text}"
    );
    assert!(
        text.contains("下一步"),
        "读取失败必须带可执行的下一步，实际文本：{text}"
    );
    assert!(
        !text.contains('⛔') && !text.contains('⇒'),
        "用户可见文本不得出现内部记号，实际文本：{text}"
    );
}
