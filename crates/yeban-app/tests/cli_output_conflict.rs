//! **`--export-midi` 与 `--save-as` 同路径冲突**（ISS-MX3391V3-E96320）。
//!
//! 基线行为：两个开关指向同一个文件时没有冲突校验；批处理先写 MIDI，再写
//! `.yeban` 容器，后者把前者覆盖 ⇒ 用户只拿到一份“扩展名是 .mid 的工程”。
//!
//! 判据要求参数校验阶段（退出码 2）拒绝同路径，点名两个开关，并保证一个字节
//! 都不落盘；两个不同路径仍然正常工作。

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

mod common;

use common::bin_path;

fn scratch(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("系统时间晚于 epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "yeban-cli-output-conflict-{tag}-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn run(args: &[String]) -> Output {
    Command::new(bin_path())
        .args(args)
        .output()
        .expect("启动 yeban-app 真二进制")
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap_or(-1)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn export_midi_and_save_as_on_the_same_path_is_a_usage_error() {
    let dir = scratch("same");
    let target = dir.join("collide.mid");
    let output = run(&[
        "--headless".to_owned(),
        "--project-sample".to_owned(),
        "default".to_owned(),
        "--export-midi".to_owned(),
        target.display().to_string(),
        "--save-as".to_owned(),
        target.display().to_string(),
    ]);

    assert_eq!(
        code(&output),
        2,
        "同路径必须在参数校验阶段退出 2，实际 stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        stderr(&output)
    );
    let text = stderr(&output);
    assert!(
        text.contains("--export-midi") && text.contains("--save-as") && text.contains("不同"),
        "错误文案必须点名两个输出且说明必须不同，实际: {text}"
    );
    assert!(
        !target.exists(),
        "用法错误不得留下任何文件（既不是 MIDI，也不是工程）"
    );
}

#[test]
fn distinct_export_midi_and_save_as_paths_still_work() {
    let dir = scratch("distinct");
    let midi = dir.join("out.mid");
    let project = dir.join("out.yeban");
    let output = run(&[
        "--headless".to_owned(),
        "--project-sample".to_owned(),
        "default".to_owned(),
        "--export-midi".to_owned(),
        midi.display().to_string(),
        "--save-as".to_owned(),
        project.display().to_string(),
    ]);

    assert_eq!(
        code(&output),
        0,
        "两个不同路径必须成功: {}",
        stderr(&output)
    );
    assert!(midi.is_file(), "MIDI 输出缺失: {}", midi.display());
    assert!(project.is_file(), "工程输出缺失: {}", project.display());
    assert_ne!(
        std::fs::read(&midi).expect("读 MIDI"),
        std::fs::read(&project).expect("读工程"),
        "两个产物不能是同一份字节"
    );
}
