// @ui-declaration-guard: CLI 契约判据，断言真二进制的退出码与输出文本，非 UI 控件判据。
//! `yeban-app` 命令行面的**真二进制**端到端判据。

#![allow(unused)]
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod common;

use common::bin_path;

/// 一次子进程执行的全部可观测输出。
#[derive(Debug)]
struct Run {
    /// 退出码（被信号杀死时为 `-1`）。
    code: i32,
    /// stdout 全文。
    stdout: String,
    /// stderr 全文。
    stderr: String,
}

/// 一次子进程执行允许的最长时间。
const RUN_TIMEOUT: Duration = Duration::from_secs(120);

/// 用给定参数跑一次真二进制（**只用无窗口参数**，见模块文档）。
fn invoke(args: &[&str]) -> Run {
    invoke_with_env(args, &[])
}

/// 同 [`invoke`]，但可以额外注入环境变量（`SLINT_BACKEND` 哨兵的判据用）。
///
/// 语言钉死 `zh-CN`（T-FIX-2016857）：本文件断言依赖中文文案，而走 i18n 的
/// 文案在语言为 en 的 runner 上渲染英文 msgstr，断言会逐个翻红。`--lang`
/// 在产品侧优先级最高（`--lang` > 已存选择 > 自动检测），统一在此前置，
/// 用例自身已带 `--lang` 时不重复加（其显式选择为准）。
fn invoke_with_env(args: &[&str], env: &[(&str, &str)]) -> Run {
    let bin = bin_path();
    let mut full_args: Vec<&str> = Vec::with_capacity(args.len() + 2);
    if !args
        .iter()
        .any(|arg| *arg == "--lang" || arg.starts_with("--lang="))
    {
        full_args.extend(["--lang", "zh-CN"]);
    }
    full_args.extend_from_slice(args);
    let mut command = Command::new(&bin);
    command
        .args(&full_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command
        .spawn()
        .unwrap_or_else(|error| panic!("无法执行 {bin:?}: {error}"));

    let mut stdout_pipe = child.stdout.take().expect("取 stdout 管道");
    let mut stderr_pipe = child.stderr.take().expect("取 stderr 管道");
    let stdout_reader = std::thread::spawn(move || read_pipe_to_string(&mut stdout_pipe, "stdout"));
    let stderr_reader = std::thread::spawn(move || read_pipe_to_string(&mut stderr_pipe, "stderr"));

    let deadline = Instant::now() + RUN_TIMEOUT;
    let status = loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => break status,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "`yeban-app {full_args:?}` 在 {RUN_TIMEOUT:?} 内没有退出 —— \
                         它多半进了阻塞事件循环 (无窗口开关不该开窗口)"
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };

    let stdout = stdout_reader.join().expect("stdout 读线程");
    let stderr = stderr_reader.join().expect("stderr 读线程");
    Run {
        code: status.code().unwrap_or(-1),
        stdout,
        stderr,
    }
}

/// 把一根管道读到字符串（读线程用；子进程写多少都不阻塞）。
fn read_pipe_to_string(pipe: &mut impl std::io::Read, name: &str) -> String {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes)
        .unwrap_or_else(|error| panic!("读子进程 {name} 失败: {error}"));
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 一次性的临时目录（**不用外部 crate**）。
fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-cli-bin-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 取某一行里 `key=value` 的 `value`（到下一个空白为止）。
fn field(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

/// 取以 `prefix` 开头的那一行。
fn line_with<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines().find(|line| line.starts_with(prefix))
}

/// 断言一次调用是**用法错误**：退出码 2、stdout 为空、stderr 点名原因并附上用法文本。
fn expect_usage(run: &Run, needle: &str) {
    assert_eq!(run.code, 2, "用法错误必须是退出码 2: {run:?}");
    assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
    assert!(
        run.stderr.contains(needle),
        "stderr 必须点名 `{needle}`: {run:?}"
    );
    assert!(
        run.stderr.contains("相关开关：") || run.stderr.contains("--help"),
        "用法错误必须附上相关开关或 --help 指引: {run:?}"
    );
}

/// 断言一次调用是 **`run_batch` 守卫**的拒绝：退出码 2、stdout 为空、stderr 点名原因。
fn expect_usage_reason(run: &Run, needle: &str) {
    assert_eq!(run.code, 2, "守卫拒绝必须是退出码 2: {run:?}");
    assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
    assert!(
        run.stderr.contains(needle),
        "stderr 必须点名 `{needle}`: {run:?}"
    );
}

/// 断言一次导出写盘失败：退出码 5、stdout 为空、stderr 点名导出目标与精确的 I/O 动作。
///
/// Linux 在写临时文件那步失败（`写临时文件`）；Windows 先被
/// `normalize_save_target`（T-FIX-2016205）拦在 `SaveError::Path`，精确动作是
/// 「无法取得 Windows 长名 ⇒ 拒绝写盘」。该句走 i18n：runner 语言为 en 时渲染
/// 英文 msgstr、zh 时渲染中文 msgid，两种都是产品原文，认其一即可；不得放宽成
/// 任意 stderr 通过。
fn expect_export_write_failure(run: &Run, target: &str) {
    assert_eq!(run.code, 5, "写不出去是退出码 5: {run:?}");
    assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
    assert!(
        run.stderr.contains(target)
            && (run.stderr.contains("写临时文件")
                || run.stderr.contains("无法取得 Windows 长名 ⇒ 拒绝写盘")
                || run
                    .stderr
                    .contains("cannot be resolved to its Windows long name ⇒ refusing to write")),
        "必须说清是导出失败以及精确的 I/O 动作: {run:?}"
    );
}

/// 演示工程的音符键（通道， 音高， 力度， 起始 tick, 时值），按 (通道， 音高， 起始）排过序。
fn demo_note_keys() -> Vec<(u8, u8, u8, u64, u64)> {
    let project = yeban_app::bridge::demo_project();
    let mut keys = Vec::new();
    for entry in project.clip_pool.values() {
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        for note in notes.values() {
            keys.push((
                note.channel.unwrap_or(0),
                note.pitch,
                note.velocity,
                note.start_tick,
                note.duration_ticks,
            ));
        }
    }
    keys.sort_unstable();
    keys
}

/// 回读一份 `--export-wav` 的产物：断言它非静音，并返回（帧数， 采样率， 声道， 位深， 是否浮点）。
fn read_wav_shape(path: &Path) -> (u64, u32, u32, u32, bool) {
    use yeban_render::dither::PcmBuffer;
    use yeban_render::wav::read_plain_wav;
    let (format, buffer) = read_plain_wav(path).expect("写出的 WAV 必须可回读");
    let frames = u64::try_from(buffer.len() / usize::from(format.channels)).expect("帧数");
    let peak = match &buffer {
        PcmBuffer::Int16(samples) => samples
            .iter()
            .map(|sample| sample.unsigned_abs() as u64)
            .max()
            .unwrap_or(0),
        PcmBuffer::Int24(samples) => samples
            .iter()
            .map(|sample| sample.unsigned_abs() as u64)
            .max()
            .unwrap_or(0),
        PcmBuffer::Float32(samples) => u64::from(samples.iter().any(|sample| sample.abs() > 0.0)),
    };
    assert!(
        peak > 0,
        "导出的 WAV 不能是静音（{} peak = {peak}）",
        path.display()
    );
    (
        frames,
        format.sample_rate,
        u32::from(format.channels),
        u32::from(format.bits_per_sample),
        format.is_float,
    )
}

/// 从 `yeban_render` 的**公开**逐族常量里取某个 chunk 家族在**可读序**下的实测条数。
#[cfg(feature = "experimental-logic-export")]
fn donor_family_count(landed_tag: &[u8; 4]) -> usize {
    let readable = [landed_tag[3], landed_tag[2], landed_tag[1], landed_tag[0]];
    let name = std::str::from_utf8(&readable).expect("落盘 chunk 名必须是 ASCII");
    yeban_render::logic::LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES
        .iter()
        .find_map(|(tag, count)| (*tag == name).then_some(*count))
        .unwrap_or_else(|| {
            panic!("`LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES` 里必须有 `{name}`（`#199`）")
        })
}

/// 造一个**真容器**（含 `history.dag` 与一个 CAS 资产）并写盘。
fn write_real_container(dir: &Path, name: &str) -> PathBuf {
    write_real_container_at_rate(dir, name, yeban_model::SampleRate::Hz48000)
}

fn write_real_container_at_rate(
    dir: &Path,
    name: &str,
    sample_rate: yeban_model::SampleRate,
) -> PathBuf {
    use std::collections::BTreeMap;
    use yeban_model::container::write_project_container;
    use yeban_model::ids::AssetHash;

    let mut project = yeban_app::bridge::demo_project();
    project.audio_config.sample_rate = sample_rate;
    let assets: BTreeMap<AssetHash, Vec<u8>> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, b"binary-history", &assets).expect("写出真容器");
    let path = dir.join(name);
    std::fs::write(&path, &bytes).expect("写容器");
    path
}

fn write_real_container_with_empty_history(dir: &Path, name: &str) -> PathBuf {
    use std::collections::BTreeMap;
    use yeban_model::container::write_project_container;
    use yeban_model::ids::AssetHash;

    let project = yeban_app::bridge::demo_project();
    let assets: BTreeMap<AssetHash, Vec<u8>> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, b"", &assets).expect("写出真容器");
    let path = dir.join(name);
    std::fs::write(&path, &bytes).expect("写容器");
    path
}

/// 判据 B1: `--help` 与 `--version` 走短路路径、退出码 0、内容是真的。
#[test]
fn help_and_version_are_real_and_short_circuit() {
    let help = invoke(&["--help"]);
    assert_eq!(help.code, 0, "--help 必须是退出码 0: {help:?}");
    assert!(
        help.stderr.is_empty(),
        "--help 不该往 stderr 写东西: {help:?}"
    );
    assert!(help.stdout.contains("用法:"), "--help 必须是真的用法文本");
    assert!(help.stdout.contains("--open"), "--help 必须列出 --open");
    assert!(
        help.stdout.contains("--save-as"),
        "--help 必须列出 --save-as"
    );
    assert!(
        help.stdout.contains("--export-midi") && help.stdout.contains("--export-wav"),
        "--help 必须列出导出开关"
    );

    let version = invoke(&["--version"]);
    assert_eq!(version.code, 0, "--version 必须是退出码 0: {version:?}");
    assert!(
        version.stderr.is_empty(),
        "--version 不该往 stderr 写东西: {version:?}"
    );
    assert_eq!(
        version.stdout.trim(),
        format!("yeban-app {}", yeban_model::project::DEFAULT_WRITER_VERSION),
        "--version 必须显示与工程 writer_version 同一份构建标识（包版本 + build metadata）"
    );

    let short = invoke(&["--help", "--bogus"]);
    assert_eq!(short.code, 0, "--help 必须短路掉后面的未知开关: {short:?}");
    assert!(short.stderr.is_empty(), "短路后 stderr 必须为空: {short:?}");
    assert!(
        short.stdout.contains("--save-as"),
        "短路后仍是真的 help 文本（不是一句空话）"
    );
}

/// 判据 B2: 无头握手行**恰好**出现一次，且工程来源被明写。
#[test]
fn headless_handshake_appears_exactly_once_and_names_the_source() {
    let run = invoke(&["--headless"]);
    assert_eq!(run.code, 0, "--headless 必须是退出码 0: {run:?}");
    assert!(
        run.stderr.is_empty(),
        "--headless 不该往 stderr 写东西: {run:?}"
    );
    assert_eq!(
        run.stdout
            .lines()
            .filter(|line| *line == "headless ok")
            .count(),
        1,
        "无头握手行必须**恰好**出现一次:\n{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("project-source: sample=default (内置演示工程; 未给 --open ⇒ 未读任何文件)"),
        "工程来源必须明写是演示工程、未读任何文件:\n{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("未构造 MainWindow"),
        "边界声明必须出现（没有建窗口）:\n{}",
        run.stdout
    );
}

/// 判据 B2b: `SLINT_BACKEND=headless` **单独**（不给任何参数）也等价于 `--headless`。
#[test]
fn slint_backend_headless_sentinel_alone_keeps_the_window_closed() {
    let run = invoke_with_env(&[], &[("SLINT_BACKEND", "headless")]);
    assert_eq!(run.code, 0, "哨兵单独给时必须是退出码 0: {run:?}");
    assert!(
        run.stderr.is_empty(),
        "哨兵路径不该往 stderr 写东西: {run:?}"
    );
    assert_eq!(
        run.stdout
            .lines()
            .filter(|line| *line == "headless ok")
            .count(),
        1,
        "哨兵必须等价于 --headless（握手行恰好一次）:\n{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("project-source: sample=default"),
        "哨兵路径的工程来源必须是演示工程:\n{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("未构造 MainWindow"),
        "哨兵路径必须没有建窗口:\n{}",
        run.stdout
    );
}

/// 判据 B3b: `--project-sample empty` 在**真二进制**上是 0 条音轨 ＋ 1 条主总线，
#[test]
fn empty_sample_reports_zero_audio_tracks_and_default_reports_six() {
    use yeban_app::cli::Sample;
    let empty = Sample::Empty.project();
    assert_eq!(empty.tracks.len(), 1, "empty 必须恰有 1 条轨（主总线）");
    assert_eq!(
        empty.tracks.len() - 1,
        0,
        "empty 的**非主总线轨**必须是 0 条"
    );
    let demo = Sample::Default.project();
    assert_eq!(demo.tracks.len(), 7, "演示夹具的轨道数变了 ⇒ 本判据需同步");
    assert_eq!(demo.tracks.len() - 1, 6, "default 的普通轨必须是 6 条");

    let empty_run = invoke(&["--project-sample", "empty", "--headless"]);
    assert_eq!(
        empty_run.code, 0,
        "--project-sample empty 必须是退出码 0: {empty_run:?}"
    );
    assert!(
        empty_run
            .stdout
            .contains("project-counts: tracks-all=1 master-track=1"),
        "empty 的轨道数见证必须是 1（1 主总线 ＋ 0 音轨）:\n{}",
        empty_run.stdout
    );
    assert!(
        empty_run
            .stdout
            .contains("project-source: sample=empty (内置空工程 0 音轨 ＋ 1 主总线"),
        "来源行必须如实说明这是空工程（不许写成演示工程）:\n{}",
        empty_run.stdout
    );
    assert!(
        empty_run.stdout.contains("view-counts: tracks=0 master=1"),
        "0 音轨空工程必须**能**被投影（主总线投影到 `master`）:\n{}",
        empty_run.stdout
    );

    let demo_run = invoke(&["--project-sample", "default", "--headless"]);
    assert!(
        demo_run
            .stdout
            .contains("project-counts: tracks-all=7 master-track=1"),
        "default 的对照读数必须是 7（6 普通 + 1 主总线）:\n{}",
        demo_run.stdout
    );
    assert_ne!(
        empty_run.stdout, demo_run.stdout,
        "两个样本必须给出不同的读数（相同 ⇒ 模式没生效，见证是空转）"
    );
}

/// 判据 B3c: `--headless-idle --idle-seconds N` **真的**构造了 Slint 控件树。
#[test]
fn headless_idle_builds_a_real_control_tree_and_reports_a_non_trivial_witness() {
    let run = invoke(&["--headless-idle", "--idle-seconds", "1"]);
    assert_eq!(run.code, 0, "--headless-idle 必须是退出码 0: {run:?}");
    assert!(
        run.stderr.is_empty(),
        "--headless-idle 不该往 stderr 写东西: {run:?}"
    );
    let witness = line_with(&run.stdout, "headless-idle-witness:")
        .expect("必须有 headless-idle-witness 见证行");
    assert_eq!(
        field(witness, "windows-created").as_deref(),
        Some("1"),
        "必须真的建了一个窗口对象: {witness}"
    );
    assert_eq!(
        field(witness, "size").as_deref(),
        Some("1920x1080"),
        "见证视口必须是 1920x1080: {witness}"
    );
    assert_eq!(
        field(witness, "rendered").as_deref(),
        Some("true"),
        "必须真的渲染了一帧: {witness}"
    );
    let lines: usize = field(witness, "lines")
        .as_deref()
        .expect("lines")
        .parse()
        .expect("lines 必须是数字");
    assert_eq!(lines, 1080, "必须逐行光栅化 1080 行: {witness}");
    let pixels: usize = field(witness, "non-black-pixels")
        .as_deref()
        .expect("non-black-pixels")
        .parse()
        .expect("non-black-pixels 必须是数字");
    assert!(
        pixels > 0,
        "必须真的画了非黑像素（空转会被判红）: {witness}"
    );
    let permille: usize = field(witness, "non-black-permille")
        .as_deref()
        .expect("non-black-permille")
        .parse()
        .expect("non-black-permille 必须是数字");
    assert!(
        (0..=1000).contains(&permille),
        "千分比必须在 0..=1000 内: {witness}"
    );
    let colors: usize = field(witness, "distinct-colors")
        .as_deref()
        .expect("distinct-colors")
        .parse()
        .expect("distinct-colors 必须是数字");
    assert!(colors > 1, "画面必须多于一种颜色: {witness}");
    let elements: usize = field(witness, "elements")
        .as_deref()
        .expect("elements")
        .parse()
        .expect("elements 必须是数字");
    assert!(elements > 0, "控件树必须非空: {witness}");
    let view = line_with(&run.stdout, "view-counts:").expect("必须有 view-counts 行");
    assert_eq!(
        field(view, "elements").as_deref(),
        Some(elements.to_string().as_str()),
        "见证的 elements 必须与投影一致: {view} / {witness}"
    );
    let idle = line_with(&run.stdout, "headless-idle-idle:").expect("必须有空闲行");
    assert_eq!(
        field(idle, "seconds").as_deref(),
        Some("1"),
        "空闲行必须报出请求的秒数: {idle}"
    );
    let ticks: usize = field(idle, "ticks")
        .as_deref()
        .expect("ticks")
        .parse()
        .expect("ticks 必须是数字");
    assert!(ticks > 0, "空闲循环必须真的走了 tick: {idle}");
    assert!(
        run.stdout.contains("已构造真 MainWindow"),
        "必须声明构造了真 MainWindow（不是降级成不建树）:\n{}",
        run.stdout
    );
}

/// 判据 B3: `--open` 真容器 ⇒ 打印的读数与工程一致（轨道 / 音符 / 历史 / 资产）。
#[test]
fn open_reports_the_real_project_counts() {
    let dir = scratch_dir("open-counts");
    let path = write_real_container(&dir, "song.yeban");
    let run = invoke(&["--open", &path.display().to_string(), "--headless"]);
    assert_eq!(run.code, 0, "--open 必须是退出码 0: {run:?}");
    assert!(
        run.stderr.is_empty(),
        "--open 不该往 stderr 写东西: {run:?}"
    );

    let project = yeban_app::bridge::demo_project();
    assert_eq!(
        project.tracks.len(),
        7,
        "演示夹具的轨道数变了 ⇒ 本判据需同步"
    );
    let counts = line_with(&run.stdout, "project-counts:").expect("必须有 project-counts 行");
    assert_eq!(
        field(counts, "tracks-all").as_deref(),
        Some(project.tracks.len().to_string().as_str()),
        "打印的轨道数必须与工程一致: {counts}"
    );
    assert_eq!(
        field(counts, "master-track").as_deref(),
        Some("1"),
        "工程有主总线: {counts}"
    );
    assert_eq!(
        field(counts, "history-bytes").as_deref(),
        Some("14"),
        "夹具的 history.dag 是 binary-history（14 字节）: {counts}"
    );
    assert_eq!(
        field(counts, "asset-blobs").as_deref(),
        Some("1"),
        "资产池必须如实报告: {counts}"
    );
    assert_eq!(
        field(counts, "midi-notes").as_deref(),
        Some("6"),
        "演示夹具的六颗音符: {counts}"
    );
    assert!(
        run.stdout.contains("format=yeban-container"),
        "报告必须明说容器格式:\n{}",
        run.stdout
    );
    let opened = line_with(&run.stdout, "opened:").expect("必须有 opened 行");
    assert!(
        opened.contains("song.yeban"),
        "opened 行必须点名打开的文件: {opened}"
    );
    assert_eq!(
        field(opened, "format").as_deref(),
        Some("yeban-container"),
        "opened 行必须报出容器格式: {opened}"
    );
    let view = line_with(&run.stdout, "view-counts:").expect("--headless 必须给出 view-counts");
    assert_eq!(
        field(view, "tracks").as_deref(),
        Some((project.tracks.len() - 1).to_string().as_str()),
        "投影的轨道数 = 工程轨道数 - 主总线: {view}"
    );
    assert_eq!(
        field(view, "notes").as_deref(),
        Some("6"),
        "界面投影的音符数必须与工程同口径: {view}"
    );
    assert_eq!(
        field(view, "master").as_deref(),
        Some("1"),
        "主总线必须出现在投影里: {view}"
    );
    assert_eq!(
        run.stdout
            .lines()
            .filter(|line| *line == "headless ok")
            .count(),
        1,
        "无头握手行必须恰好一次:\n{}",
        run.stdout
    );
    assert!(run.stdout.contains("未构造 MainWindow"), "边界声明必须出现");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B4: 坏输入 ⇒ **非零退出码 + 精确原因**，不是 panic、不是空工程。
#[test]
fn broken_inputs_exit_non_zero_without_panicking() {
    let dir = scratch_dir("broken-inputs");
    let source = write_real_container(&dir, "good.yeban");
    let bytes = std::fs::read(&source).expect("读容器");
    let truncated = dir.join("truncated.yeban");
    std::fs::write(&truncated, &bytes[..bytes.len() / 2]).expect("写截断容器");
    let junk = dir.join("junk.bin");
    std::fs::write(&junk, b"not a zip").expect("写垃圾");
    let empty = dir.join("empty.bin");
    std::fs::write(&empty, b"").expect("写空文件");

    let run = invoke(&["--open", &truncated.display().to_string(), "--headless"]);
    assert_eq!(run.code, 3, "截断容器必须是退出码 3: {run:?}");
    assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
    assert!(
        run.stderr.contains("容器被拒绝"),
        "必须转达容器裁决: {run:?}"
    );
    assert!(
        run.stderr.contains("end-of-central-directory"),
        "必须是**精确**的容器原因: {run:?}"
    );

    for bad in [&junk, &empty] {
        let run = invoke(&["--open", &bad.display().to_string(), "--headless"]);
        assert_eq!(run.code, 3, "非容器必须是退出码 3: {run:?}");
        assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
        assert!(run.stderr.contains("不是 `.yeban` 容器"), "实测: {run:?}");
        assert!(
            run.stderr.contains("end-of-central-directory"),
            "必须带上容器的精确原裁决: {run:?}"
        );
    }

    let missing = dir.join("nope.yeban");
    for bad in [&missing, &dir] {
        let run = invoke(&["--open", &bad.display().to_string(), "--headless"]);
        assert_eq!(run.code, 3, "打不开必须是退出码 3: {run:?}");
        assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
        assert!(
            run.stderr.contains("无法读取"),
            "实测: {run:?} (path={})",
            bad.display()
        );
        assert!(
            !run.stderr.contains("panicked"),
            "坏输入绝不能 panic: {run:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B5: `--open` + `--save-as` ⇒ 落盘文件能被公开入口读回，且**归档等价**；
#[test]
fn save_as_round_trips_and_is_deterministic_from_the_real_binary() {
    let dir = scratch_dir("save");
    let source = write_real_container(&dir, "in.yeban");
    let first = dir.join("out-a.yeban");
    let second = dir.join("out-b.yeban");
    let source = source.to_str().expect("utf8");

    let mut printed_bytes = Vec::new();
    for target in [&first, &second] {
        let run = invoke(&[
            "--open",
            source,
            "--save-as",
            target.to_str().expect("utf8"),
        ]);
        assert_eq!(run.code, 0, "stderr={}", run.stderr);
        let saved = line_with(&run.stdout, "saved:").expect("必须有 saved: 行");
        assert!(saved.contains("assets=1"), "资产池不得静默丢失: {saved}");
        assert!(
            saved.contains("history-bytes=14"),
            "history.dag 必须被保真写出: {saved}"
        );
        let expected = std::fs::metadata(target).expect("文件在").len();
        assert_eq!(
            field(saved, "bytes").as_deref(),
            Some(expected.to_string().as_str()),
            "打印的字节数必须是实际落盘字节数: {saved}"
        );
        printed_bytes.push(field(saved, "bytes").expect("bytes="));
    }
    assert_eq!(printed_bytes[0], printed_bytes[1], "两次保存字节数必须相同");
    let (names_a, entries_a) = read_container_entries(&first);
    let (names_b, entries_b) = read_container_entries(&second);
    assert_eq!(names_a, names_b, "两次保存的容器条目名/顺序必须相同");
    for name in &names_a {
        if name == "project.json" {
            let mut a: serde_json::Value =
                serde_json::from_slice(&entries_a[name]).expect("project.json 必须是 JSON");
            let mut b: serde_json::Value =
                serde_json::from_slice(&entries_b[name]).expect("project.json 必须是 JSON");
            for v in [&mut a, &mut b] {
                if let Some(meta) = v
                    .get_mut("metadata")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    meta.remove("modified_at_unix_ms");
                }
            }
            assert_eq!(a, b, "project.json 除 modified_at_unix_ms 外必须逐字段相同");
        } else {
            assert_eq!(
                entries_a[name], entries_b[name],
                "条目 {name} 必须逐字节相同"
            );
        }
    }

    let read_back = yeban_app::open::open_project_file(&first).expect("读回");
    let mut expected = yeban_app::bridge::demo_project();
    expected.metadata.modified_at_unix_ms = read_back.metadata.modified_at_unix_ms;
    expected.writer_version = yeban_model::project::DEFAULT_WRITER_VERSION.to_owned();
    assert_eq!(read_back, expected);
    let archive = yeban_app::open::open_project_archive_file(
        &first,
        &yeban_app::open::ProjectOpenOptions::default(),
    )
    .expect("全保真读回");
    assert_eq!(archive.history_dag, b"binary-history");
    assert_eq!(archive.assets.len(), 1);
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .expect("列目录")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B5（样本路径补充）：无 `--open` 的两次 `--save-as`（内置样本）⇒
#[test]
fn save_as_sample_is_deterministic_except_created_at() {
    let dir = scratch_dir("sample-determinism");
    let first = dir.join("sample-a.yeban");
    let second = dir.join("sample-b.yeban");

    let mut printed_bytes = Vec::new();
    for target in [&first, &second] {
        let run = invoke(&["--save-as", target.to_str().expect("utf8")]);
        assert_eq!(run.code, 0, "stderr={}", run.stderr);
        let saved = line_with(&run.stdout, "saved:").expect("必须有 saved: 行");
        let expected = std::fs::metadata(target).expect("文件在").len();
        assert_eq!(
            field(saved, "bytes").as_deref(),
            Some(expected.to_string().as_str()),
            "打印的字节数必须是实际落盘字节数: {saved}"
        );
        printed_bytes.push(field(saved, "bytes").expect("bytes="));
    }
    assert_eq!(printed_bytes[0], printed_bytes[1], "两次保存字节数必须相同");

    let (names_a, entries_a) = read_container_entries(&first);
    let (names_b, entries_b) = read_container_entries(&second);
    assert_eq!(names_a, names_b, "两次保存的容器条目名/顺序必须相同");
    let mut stamps = Vec::new();
    for name in &names_a {
        if name == "project.json" {
            let mut a: serde_json::Value =
                serde_json::from_slice(&entries_a[name]).expect("project.json 必须是 JSON");
            let mut b: serde_json::Value =
                serde_json::from_slice(&entries_b[name]).expect("project.json 必须是 JSON");
            let stamp = |v: &serde_json::Value| {
                v.get("metadata")
                    .and_then(|m| m.get("created_at_unix_ms"))
                    .and_then(serde_json::Value::as_u64)
            };
            let stamp_a = stamp(&a);
            let stamp_b = stamp(&b);
            assert!(
                stamp_a.is_some_and(|v| v > 0),
                "第一次保存必须写真实创建时刻（实得 {stamp_a:?} ⇒ BWF 起源日期会退回 1970-01-01）"
            );
            assert!(
                stamp_b.is_some_and(|v| v > 0),
                "第二次保存必须写真实创建时刻（实得 {stamp_b:?} ⇒ BWF 起源日期会退回 1970-01-01）"
            );
            stamps.push((stamp_a.unwrap(), stamp_b.unwrap()));
            for v in [&mut a, &mut b] {
                if let Some(meta) = v
                    .get_mut("metadata")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    meta.remove("created_at_unix_ms");
                    meta.remove("modified_at_unix_ms");
                }
            }
            assert_eq!(a, b, "project.json 除创建/修改时刻外必须逐字段相同");
        } else {
            assert_eq!(
                entries_a[name], entries_b[name],
                "条目 {name} 必须逐字节相同（history.dag / 资产池 blob 也不例外）"
            );
        }
    }
    for (a, b) in stamps {
        assert!(
            (1_000_000_000_000..10_000_000_000_000).contains(&a),
            "创建时刻必须是 13 位墙钟毫秒: {a}"
        );
        assert!(
            (1_000_000_000_000..10_000_000_000_000).contains(&b),
            "创建时刻必须是 13 位墙钟毫秒: {b}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 把 `.yeban` 容器按条目读成（条目名顺序，条目名 → 原始字节）。
fn read_container_entries(
    path: &Path,
) -> (Vec<String>, std::collections::BTreeMap<String, Vec<u8>>) {
    use std::io::Read as _;
    let file = std::fs::File::open(path).expect("打开容器");
    let mut archive = zip::ZipArchive::new(file).expect("容器必须是 zip");
    let mut names = Vec::new();
    let mut entries = std::collections::BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).expect("条目在");
        let name = entry.name().expect("条目名").into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).expect("读条目");
        names.push(name.clone());
        entries.insert(name, bytes);
    }
    (names, entries)
}

/// 判据 B6: `--save-as` 不给 `--open` ⇒ 保存演示工程，并且**在输出里明说**这一点。
#[test]
fn save_as_without_open_says_it_saved_the_demo_project() {
    let dir = scratch_dir("sample");
    let target = dir.join("demo.yeban");
    let run = invoke(&["--save-as", target.to_str().expect("utf8")]);
    assert_eq!(run.code, 0, "stderr={}", run.stderr);
    assert!(
        run.stdout.contains("project-source: sample=default"),
        "必须明写工程来自内置样本:\n{}",
        run.stdout
    );
    assert!(run.stdout.contains("未读任何文件"), "{}", run.stdout);
    let saved = line_with(&run.stdout, "saved:").expect("saved:");
    assert!(
        saved.contains("from=sample=default") && saved.contains("不是从文件打开的"),
        "saved: 行必须说清来源: {saved}"
    );
    let read_back = yeban_app::open::open_project_file(&target).expect("读回");
    assert!(
        read_back.metadata.created_at_unix_ms > 0,
        "新建工程必须写真实创建时刻（实得 0 ⇒ BWF 起源日期会退回 1970-01-01）"
    );
    let mut expected = yeban_app::bridge::demo_project_for_playback();
    expected.metadata.created_at_unix_ms = read_back.metadata.created_at_unix_ms;
    expected.metadata.modified_at_unix_ms = read_back.metadata.modified_at_unix_ms;
    expected.writer_version = yeban_model::project::DEFAULT_WRITER_VERSION.to_owned();
    assert_eq!(read_back, expected, "除创建时刻外必须逐字段等于演示工程");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B7: 未知开关 / 缺取值 ⇒ 退出码 2 + **用法提示**（不许静默忽略）。
#[test]
fn unknown_switches_exit_two_with_usage_on_stderr() {
    for (args, needle) in [
        (&["--bogus"][..], "无法识别的参数 `--bogus`"),
        (&["--open"][..], "`--open` 需要一个取值"),
        (&["--open", "--headless"][..], "`--open` 需要一个取值"),
        (&["--headless=1"][..], "`--headless` 不接受取值"),
        (&["--project-sample", "nope"][..], "未知的工程样本 `nope`"),
        (&["--open", "a", "--open", "b"][..], "`--open` 只能给一次"),
        (&["--export-midi"][..], "`--export-midi` 需要一个取值"),
        (&["--open="][..], "`--open` 需要一个取值"),
    ] {
        let run = invoke(args);
        expect_usage(&run, needle);
    }

    for args in [
        vec!["filled"],
        vec!["--save-as"],
        vec!["--save-as", "a", "--save-as", "b"],
        vec!["--export-elements", "a", "--export-elements", "b"],
        vec!["--export-midi", "a", "--export-midi", "b"],
    ] {
        let run = invoke(&args);
        assert_eq!(run.code, 2, "{args:?} 必须是退出码 2: {run:?}");
        assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
        assert!(!run.stderr.is_empty(), "错误必须有可读原因: {run:?}");
        assert!(
            run.stderr.contains("相关开关：") || run.stderr.contains("--help"),
            "用法错误必须附上相关开关或 --help 指引: {run:?}"
        );
    }

    let usage = yeban_app::cli::usage_text();
    assert!(usage.contains("--save-as"), "用法文本必须提到 --save-as");
    assert!(
        !usage.contains("无法识别的参数"),
        "用法文本不该自带一条报错"
    );
}

/// 判据 B7b: **未编译该 feature 的产物层面**拒绝 `--enable-mcp-http`（`[ROAD-M4-001]` / `[MUST-GATE-009]`）。
#[cfg(not(feature = "in-process-mcp"))]
#[test]
fn default_artifact_refuses_the_in_process_mcp_switch() {
    let run = invoke(&["--enable-mcp-http"]);
    expect_usage(
        &run,
        "`--enable-mcp-http` 需要本次构建带 `--features in-process-mcp`",
    );
    let valued = invoke(&["--enable-mcp-http=1"]);
    assert_eq!(
        valued.code, 2,
        "--enable-mcp-http=1 必须是退出码 2: {valued:?}"
    );
    assert!(
        valued.stdout.is_empty(),
        "失败时 stdout 必须为空: {valued:?}"
    );
    assert!(
        valued.stderr.contains("`--enable-mcp-http` 不接受取值"),
        "实测: {valued:?}"
    );
}

/// 判据 B7c-2: **默认产物层面**拒绝 `--enable-ui-mcp-http`（`[ARCH-UI-004]` / `[MUST-GATE-009]`）。
#[cfg(not(feature = "ui-mcp-http"))]
#[test]
fn default_artifact_refuses_the_ui_mcp_http_switch() {
    let run = invoke(&["--enable-ui-mcp-http"]);
    expect_usage(
        &run,
        "`--enable-ui-mcp-http` 需要本次构建带 `--features ui-mcp-http`",
    );
}

/// 判据 B7d-logic: **默认产物层面**拒绝 `--export-logic`（`[ARCH-FMT-002]` / `[ROAD-M4-007]`）。
#[cfg(not(feature = "experimental-logic-export"))]
#[test]
fn default_artifact_refuses_the_experimental_logic_switch() {
    let run = invoke(&["--export-logic", "x.logicx"]);
    expect_usage(
        &run,
        "`--export-logic` 需要本次构建带 `--features experimental-logic-export`",
    );
}

/// 判据 B7c: **默认产物层面**拒绝 `--export-als`（`[ARCH-FMT-002]` / `[ROAD-M4-007]`）。
#[cfg(not(feature = "experimental-als-export"))]
#[test]
fn default_artifact_refuses_the_experimental_als_switch() {
    let run = invoke(&["--export-als", "x.als"]);
    expect_usage(
        &run,
        "`--export-als` 需要本次构建带 `--features experimental-als-export`",
    );
}

/// 判据 B7d-overview: **未编译该 feature 的产物层面**拒绝 `--export-song-overview`。
#[cfg(not(feature = "in-process-mcp"))]
#[test]
fn default_artifact_refuses_the_song_overview_switch() {
    let run = invoke(&["--export-song-overview", "overview.json"]);
    expect_usage(
        &run,
        "--export-song-overview 需要本次构建带 `--features in-process-mcp`",
    );
}

/// 判据 B7e: **未编译该 feature 的产物层面**拒绝 `--apply-ops`。
#[cfg(not(feature = "in-process-mcp"))]
#[test]
fn default_artifact_refuses_the_apply_ops_switch() {
    let run = invoke(&["--apply-ops", "ops.json"]);
    expect_usage(
        &run,
        "--apply-ops 需要本次构建带 `--features in-process-mcp`",
    );
}

/// 判据 B7f: **未编译该 feature 的产物层面**拒绝 `--export-stems`。
#[cfg(not(feature = "in-process-mcp"))]
#[test]
fn default_artifact_refuses_the_export_stems_switch() {
    let run = invoke(&["--export-stems", "stems"]);
    expect_usage(
        &run,
        "--export-stems 需要本次构建带 `--features in-process-mcp`",
    );
}

/// 判据 B8: `--export-elements` 与 `--dump-elements` 同源（同一批行、同一个字节数）。
#[test]
fn export_elements_matches_dump_elements() {
    let dir = scratch_dir("export-elements");
    let source = write_real_container(&dir, "src.yeban");
    let target = dir.join("elements.txt");
    let saved = dir.join("out.yeban");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--dump-elements",
        "--export-elements",
        &target.display().to_string(),
        "--save-as",
        &saved.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "导出 + 保存必须是退出码 0: {run:?}");

    let dumped: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("element "))
        .collect();
    assert!(!dumped.is_empty(), "必须有元素行:\n{}", run.stdout);
    let file = std::fs::read_to_string(&target).expect("读导出文件");
    assert_eq!(
        file.lines().count(),
        dumped.len(),
        "行数必须一致（落盘 {} 行，stdout {} 行）",
        file.lines().count(),
        dumped.len()
    );
    for line in &dumped {
        assert!(file.contains(line), "导出文件必须含 `{line}`");
    }
    let exported = line_with(&run.stdout, "exported:").expect("必须有 exported: 行");
    assert_eq!(
        field(exported, "lines").as_deref(),
        Some(dumped.len().to_string().as_str()),
        "导出的行数必须是实际落盘行数: {exported}"
    );
    assert_eq!(
        field(exported, "bytes").as_deref(),
        Some(file.len().to_string().as_str()),
        "导出的字节数必须是实际落盘字节数: {exported}"
    );
    assert!(saved.exists(), "两个都给时保存也要发生");
    let saved_bytes = std::fs::read(&saved).expect("读保存的工程");

    let blocked = dir.join("blocked").join("elements.txt");
    let failed = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-elements",
        &blocked.display().to_string(),
        "--save-as",
        &saved.display().to_string(),
    ]);
    assert_eq!(failed.code, 5, "导出失败是退出码 5: {failed:?}");
    assert!(
        failed.stdout.is_empty(),
        "失败时 stdout 必须为空: {failed:?}"
    );
    assert!(
        failed.stderr.contains("导出元素清单"),
        "必须说清是导出元素清单失败: {failed:?}"
    );
    assert!(!blocked.exists(), "失败不得留下目标文件");
    assert!(
        !dir.join("blocked").exists(),
        "失败不得凭空造出目录（更不许留半个文件）"
    );
    assert_eq!(
        std::fs::read(&saved).expect("旧文件仍在"),
        saved_bytes,
        "被拒绝的保存绝不能碰旧文件"
    );
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .expect("列目录")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(yeban_app::save::TEMP_INFIX))
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B9: 只读目录下 `--save-as` ⇒ 退出码 4，且**原文件一字未改**（原子替换的可观测后果）。
#[cfg(unix)]
#[test]
fn save_as_into_a_read_only_directory_exits_four_and_keeps_the_old_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("readonly");
    // 原地另存（--open target --save-as target）才走到原子替换失败路径；
    // 若 --save-as 指向另一个已存在的文件，CLI 会先在「目标已存在」守卫拒绝。
    let target = write_real_container(&dir, "target.yeban");
    let before = std::fs::read(&target).expect("读原文");

    let mut permissions = std::fs::metadata(&dir).expect("目录元数据").permissions();
    permissions.set_mode(0o555);
    std::fs::set_permissions(&dir, permissions).expect("降权");

    let probe = dir.join(".probe");
    let writable = std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(&probe);

    if writable {
        eprintln!("[tests/cli_contract] 只读目录仍可写 (特权进程?), 本条判据无从判定 —— 响亮跳过");
    } else {
        let run = invoke(&[
            "--open",
            target.to_str().expect("utf8"),
            "--save-as",
            target.to_str().expect("utf8"),
        ]);
        assert_eq!(run.code, 4, "只读目录必须退出 4; stderr={}", run.stderr);
        assert!(run.stderr.contains("保存到"), "{}", run.stderr);
        assert_eq!(
            std::fs::read(&target).expect("旧文件必须还在"),
            before,
            "失败的保存绝不能破坏旧文件 (这就是原子替换的意义)"
        );
    }

    let mut permissions = std::fs::metadata(&dir).expect("目录元数据").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&dir, permissions).expect("还原权限");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B14（`ROAD-M4-008` 选项 (a) 第三片）：`.yeban.lock` 被**别的持有者**持有时，
#[test]
fn save_as_is_refused_while_the_project_lock_is_held() {
    use yeban_app::project_lock::lock::{LockMode, acquire, lock_path};
    let dir = scratch_dir("locked-save");
    let source = write_real_container(&dir, "src.yeban");
    let target = dir.join("locked.yeban");
    // 目标不存在，避免先被「另存为目标已存在」守卫拦下；这里要考的是锁守卫。
    assert!(!target.exists());

    let guard = acquire(&target, LockMode::ExclusiveWrite).expect("取排他写建议锁");
    let refused = invoke(&[
        "--open",
        &source.display().to_string(),
        "--save-as",
        &target.display().to_string(),
    ]);
    assert_eq!(refused.code, 4, "持锁时保存必须是退出码 4: {refused:?}");
    assert!(
        refused.stdout.is_empty(),
        "失败时 stdout 必须为空: {refused:?}"
    );
    assert!(
        refused.stderr.contains(".yeban.lock"),
        "拒绝必须点名被占用的锁文件: {refused:?}"
    );
    assert!(
        refused.stderr.contains(&target.display().to_string()),
        "拒绝必须点名企图写入的工程: {refused:?}"
    );
    assert!(!target.exists(), "被拒绝的保存绝不能写出目标文件");
    drop(guard);

    let after = invoke(&[
        "--open",
        &source.display().to_string(),
        "--save-as",
        &target.display().to_string(),
    ]);
    assert_eq!(after.code, 0, "锁释放后必须能保存: {after:?}");
    assert!(
        !lock_path(&target).exists(),
        "成功的排他保存必须把自己的锁文件收走（不留残留锁）: {}",
        lock_path(&target).display()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B10（**反转**）: 裸 `project.json` 必须被**明确拒绝** —— 容器是唯一工程格式
#[test]
fn open_rejects_a_bare_project_json_with_a_precise_reason() {
    use yeban_model::container::{ContainerLimits, read_container};
    let dir = scratch_dir("bare-json");
    let source = write_real_container(&dir, "src.yeban");
    let bytes = std::fs::read(&source).expect("读容器");
    let json = read_container(&bytes, &ContainerLimits::default())
        .expect("真容器")
        .get("project.json")
        .expect("必有 project.json")
        .data
        .clone();
    let bare = dir.join("project.json");
    std::fs::write(&bare, &json).expect("写裸 JSON");

    let run = invoke(&["--open", &bare.display().to_string(), "--headless"]);
    assert_eq!(run.code, 3, "裸 project.json 必须是退出码 3: {run:?}");
    assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
    assert!(run.stderr.contains("不是 `.yeban` 容器"), "实测: {run:?}");
    assert!(
        run.stderr.contains("end-of-central-directory"),
        "必须带上容器的精确原裁决: {run:?}"
    );

    let usage = yeban_app::cli::usage_text();
    assert!(
        !usage.contains("裸 JSON")
            && !usage.contains("裸 project.json")
            && !usage.contains("project-json"),
        "用法不得再提裸 JSON 读法（裸路径入口与此无关）"
    );

    let wrapped = dir.join("wrapped.yeban");
    let ok = invoke(&[
        "--open",
        &source.display().to_string(),
        "--save-as",
        &wrapped.display().to_string(),
    ]);
    assert_eq!(ok.code, 0, "容器必须能打开并另存: {ok:?}");
    assert!(wrapped.exists(), "另存的文件必须真的在");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B11: `--print-shortcuts` 是无窗口路径，且退出 0（CI 与人核对策略表的入口）。
#[test]
fn print_shortcuts_is_a_batch_command() {
    let run = invoke(&["--print-shortcuts"]);
    assert_eq!(run.code, 0, "--print-shortcuts 必须是退出码 0: {run:?}");
    assert!(
        run.stderr.is_empty(),
        "--print-shortcuts 不该往 stderr 写东西: {run:?}"
    );
    let expected = yeban_app::cli::shortcut_lines();
    let stdout_lines: Vec<&str> = run.stdout.lines().collect();
    assert!(
        stdout_lines.len() > expected.len(),
        "表后面必须还有批处理报告（只印表、没有批处理尾 = 形态错了）"
    );
    for (index, line) in expected.iter().enumerate() {
        assert_eq!(
            stdout_lines[index], line,
            "第 {index} 行必须与 shortcut_lines() 逐字一致"
        );
    }
    assert_eq!(
        run.stdout
            .lines()
            .filter(|line| *line == "headless ok")
            .count(),
        1,
        "无头握手行必须恰好一次:\n{}",
        run.stdout
    );
    assert!(run.stdout.contains("(未实现)"), "表里必须标出未实现的键");
    assert!(run.stdout.contains("界面直达键"), "表后必须有界面直达键段");
}

/// 判据 B11b: 快捷键表**说能用**的键, 解析 + 宿主必须真的接受; 表里标 `(未实现)` 的键,
#[test]
fn shortcut_table_status_matches_the_resolution_and_host_pipeline() {
    use yeban_app::cli::{UNIMPLEMENTED_MARKER, shortcut_rows};
    use yeban_app::host::action_has_implementation;
    use yeban_app::input::{Focus, InputContext};
    let run = invoke(&["--print-shortcuts"]);
    assert_eq!(run.code, 0, "--print-shortcuts 必须是退出码 0: {run:?}");
    let rows = shortcut_rows();
    let stdout_lines: Vec<&str> = run.stdout.lines().collect();
    assert!(
        stdout_lines.len() >= 5 + rows.len(),
        "stdout 必须完整印出 {} 行快捷键表（实际 {} 行）",
        rows.len(),
        stdout_lines.len()
    );
    assert_eq!(
        stdout_lines[0], "# 快捷键策略表 (yeban-app scaffold)",
        "表头第一行必须逐字一致"
    );

    let mut canvas = InputContext::new();
    canvas.set_focus(Focus::MainCanvas);
    let mut composing = InputContext::new();
    composing.set_focus(Focus::TextInput);
    composing.begin_composition();
    let mut unimplemented = 0usize;
    for (index, row) in rows.iter().enumerate() {
        let rendered = stdout_lines[5 + index];
        let label = row.label.replace(
            "Cmd/Ctrl+",
            if cfg!(target_os = "macos") {
                "Cmd+"
            } else {
                "Ctrl+"
            },
        );
        assert!(
            rendered.contains(&label),
            "第 {index} 行必须印出规范写法 `{label}`: {rendered}"
        );
        assert!(
            rendered.contains(&format!("{:?}", canvas.resolve(row.key, row.modifiers))),
            "第 {index} 行的画布列必须等于 resolve 的结果: {rendered}"
        );
        assert!(
            rendered.contains(&format!("{:?}", composing.resolve(row.key, row.modifiers))),
            "第 {index} 行的合成态列必须等于 resolve 的结果: {rendered}"
        );
        if !matches!(
            composing.resolve(row.key, row.modifiers),
            yeban_app::input::Resolution::ConsumedByIme
        ) {
            assert!(
                label.contains("F5") || label.contains("F6"),
                "合成态下非 F5/F6 的键必须被输入法吞掉: {rendered}"
            );
        }
        assert_eq!(
            row.implemented,
            action_has_implementation(row.action),
            "第 {index} 行（{}）的主张与宿主陈述分叉",
            row.label
        );
        if row.implemented {
            assert!(
                !rendered.contains(UNIMPLEMENTED_MARKER),
                "已实现的行不该带未实现标记: {rendered}"
            );
        } else {
            assert!(
                rendered.contains(UNIMPLEMENTED_MARKER),
                "未实现的行必须带标记: {rendered}"
            );
            unimplemented += 1;
        }
    }
    assert_eq!(unimplemented, 0, "接线完成后快捷表不允许再有未实现条目");
}

/// 判据 B11c: `Delete/Backspace → 删除` 已落地 —— 宿主认它, 快捷表也说能用, 渲染不带标记。
#[test]
fn delete_selection_is_implemented_in_the_host_table_and_rendered_output() {
    use yeban_app::cli::shortcut_rows;
    use yeban_app::host::action_has_implementation;
    use yeban_app::input::{Focus, InputContext};
    let rows = shortcut_rows();
    let row = rows
        .iter()
        .find(|row| row.label.contains("Delete/Backspace → 删除"))
        .expect("表里必须有删除行");
    assert!(row.implemented, "删除键必须已实现");
    assert!(
        action_has_implementation(row.action),
        "宿主必须消费删除动作"
    );
    let run = invoke(&["--print-shortcuts"]);
    assert_eq!(run.code, 0, "--print-shortcuts 必须是退出码 0: {run:?}");
    let rendered = run
        .stdout
        .lines()
        .find(|line| line.contains("Delete/Backspace → 删除"))
        .expect("渲染输出里必须有删除行");
    assert!(
        rendered.contains("Action(DeleteSelection)"),
        "渲染行必须解析到 DeleteSelection: {rendered}"
    );
    assert!(
        !rendered.contains(yeban_app::cli::UNIMPLEMENTED_MARKER),
        "删除行不该带未实现标记: {rendered}"
    );
    let mut canvas = InputContext::new();
    canvas.set_focus(Focus::MainCanvas);
    assert_eq!(
        format!("{:?}", canvas.resolve(row.key, row.modifiers)),
        "Action(DeleteSelection)",
        "画布聚焦下删除键必须解析到 DeleteSelection"
    );
}

/// 判据 B11d: `Z → 选区撑满视口` 与 `Shift+Z → 全曲总览` 已落地 —— 宿主认它们,
#[test]
fn zoom_shortcuts_are_implemented_in_the_host_table_and_rendered_output() {
    use yeban_app::cli::shortcut_rows;
    use yeban_app::host::action_has_implementation;
    use yeban_app::input::Action;
    let rows = shortcut_rows();
    let zoom: Vec<_> = rows
        .iter()
        .filter(|row| {
            matches!(
                row.action,
                Action::ZoomIn
                    | Action::ZoomOut
                    | Action::ZoomToSelection
                    | Action::ZoomToFit
                    | Action::VerticalZoomIn
                    | Action::VerticalZoomOut
            )
        })
        .collect();
    assert_eq!(zoom.len(), 6, "缩放族必须恰好 6 条（水平/垂直/选区/总览）");
    for row in &zoom {
        assert!(row.implemented, "{} 必须已实现", row.label);
        assert!(
            action_has_implementation(row.action),
            "宿主必须消费 {}",
            row.label
        );
    }
    let run = invoke(&["--print-shortcuts"]);
    assert_eq!(run.code, 0, "--print-shortcuts 必须是退出码 0: {run:?}");
    for row in &zoom {
        let label = row.label.replace(
            "Cmd/Ctrl+",
            if cfg!(target_os = "macos") {
                "Cmd+"
            } else {
                "Ctrl+"
            },
        );
        let rendered = run
            .stdout
            .lines()
            .find(|line| line.contains(&label))
            .unwrap_or_else(|| panic!("渲染输出里必须有 `{label}` 行"));
        assert!(
            rendered.contains(&format!("Action({:?})", row.action)),
            "渲染行必须解析到 {:?}: {rendered}",
            row.action
        );
        assert!(
            !rendered.contains(yeban_app::cli::UNIMPLEMENTED_MARKER),
            "缩放行不该带未实现标记: {rendered}"
        );
    }
}

/// 判据 B11e: `Cmd/Ctrl+D → 复制选区（音符右移一格；片段落在原片段结束处）` 已落地 —— 宿主认它, 快捷表也说能用, 渲染不带 `(未实现)`。
#[test]
fn duplicate_shortcut_is_implemented_in_the_host_table_and_rendered_output() {
    use yeban_app::cli::shortcut_rows;
    use yeban_app::host::action_has_implementation;
    use yeban_app::input::{Focus, InputContext};
    let rows = shortcut_rows();
    let row = rows
        .iter()
        .find(|row| row.label.contains("复制选区"))
        .expect("表里必须有复制行");
    assert!(row.implemented, "复制键必须已实现");
    // 判据（T-FIX-2019262 F6）: 标签必须与实现一致 —— 片段副本落在原片段结束处
    // （`duplicate_clip_placement_ops_for` 取 `start_tick + duration_ticks`），
    // 不能只写"下一格"（那只是音符的右移一个网格）。
    assert!(
        row.label.contains("片段落在原片段结束处"),
        "复制行标签必须写明片段副本落点: {}",
        row.label
    );
    assert!(
        action_has_implementation(row.action),
        "宿主必须消费复制动作"
    );
    let run = invoke(&["--print-shortcuts"]);
    assert_eq!(run.code, 0, "--print-shortcuts 必须是退出码 0: {run:?}");
    let rendered = run
        .stdout
        .lines()
        .find(|line| line.contains("复制选区"))
        .expect("渲染输出里必须有复制行");
    assert!(
        rendered.contains("Action(Duplicate)"),
        "渲染行必须解析到 Duplicate: {rendered}"
    );
    assert!(
        !rendered.contains(yeban_app::cli::UNIMPLEMENTED_MARKER),
        "复制行不该带未实现标记: {rendered}"
    );
    let mut canvas = InputContext::new();
    canvas.set_focus(Focus::MainCanvas);
    assert_eq!(
        format!("{:?}", canvas.resolve(row.key, row.modifiers)),
        "Action(Duplicate)",
        "画布聚焦下复制键必须解析到 Duplicate"
    );
}

/// 判据 B11f: **盲听两键已接线** —— 快捷表主张、宿主陈述与渲染三面对账为零未实现
#[test]
fn the_audition_keys_are_wired_and_declared_implemented() {
    use yeban_app::cli::{UNIMPLEMENTED_MARKER, shortcut_rows};
    use yeban_app::host::action_has_implementation;
    use yeban_app::input::Action;
    let rows = shortcut_rows();
    let unimplemented: Vec<_> = rows.iter().filter(|row| !row.implemented).collect();
    assert!(
        unimplemented.is_empty(),
        "接线完成后不允许再有未实现条目: {:?}",
        unimplemented
            .iter()
            .map(|row| &row.label)
            .collect::<Vec<_>>()
    );
    for (label_part, action) in [
        ("[ → 试听主线", Action::AuditionMain),
        ("] → 试听 AI 提案分支", Action::AuditionProposal),
    ] {
        let row = rows
            .iter()
            .find(|row| row.label.contains(label_part))
            .unwrap_or_else(|| panic!("快捷表里必须有 `{label_part}` 行"));
        assert!(
            row.action == action,
            "`{label_part}` 行的动作必须是 {action:?}"
        );
        assert!(row.implemented, "`{label_part}` 必须声明已实现");
        assert!(
            action_has_implementation(row.action),
            "`{label_part}` 的宿主陈述必须为真"
        );
    }
    let run = invoke(&["--print-shortcuts"]);
    assert_eq!(run.code, 0, "--print-shortcuts 必须是退出码 0: {run:?}");
    let marked: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| line.contains(UNIMPLEMENTED_MARKER) && line.contains("Action("))
        .collect();
    assert!(
        marked.is_empty(),
        "接线完成后渲染不允许再带未实现标记: {marked:?}"
    );
    let accept = rows
        .iter()
        .find(|row| row.label.contains("采纳 AI 建议"))
        .expect("表里必须有采纳 AI 建议行");
    assert!(accept.implemented, "Shift+Enter 采纳 AI 建议保持已实现");
    assert!(
        action_has_implementation(accept.action),
        "宿主必须继续消费采纳 AI 建议"
    );
}

/// 判据 B12: `--export-midi` 从**真二进制**导出的字节可被 SMF 读取面读回，
#[test]
fn export_midi_writes_a_parseable_deterministic_smf_from_the_real_binary() {
    use yeban_render::midi::{MidiFormat, parse_smf, track_chunks};
    let dir = scratch_dir("export-midi");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("song.mid");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-midi",
        &target.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "--export-midi 必须是退出码 0: {run:?}");
    let exported = line_with(&run.stdout, "exported-midi:").expect("必须有 exported-midi: 行");

    assert!(exported.contains("song.mid"), "{exported}");
    assert_eq!(field(exported, "ppq").as_deref(), Some("960"), "{exported}");
    assert_eq!(
        field(exported, "format").as_deref(),
        Some("parallel"),
        "{exported}"
    );
    assert_eq!(
        field(exported, "tracks").as_deref(),
        Some("1"),
        "{exported}"
    );
    assert_eq!(field(exported, "notes").as_deref(), Some("6"), "{exported}");
    assert_eq!(
        field(exported, "tempos").as_deref(),
        Some("1"),
        "{exported}"
    );
    assert_eq!(
        field(exported, "channelsReused").as_deref(),
        Some("0"),
        "exported-midi: 必须披露复用通道数: {exported}"
    );
    assert_eq!(
        field(exported, "maxTracksPerChannel").as_deref(),
        Some("1"),
        "exported-midi: 必须披露单通道最大轨数: {exported}"
    );
    assert_eq!(
        field(exported, "controlChanges").as_deref(),
        Some("3"),
        "exported-midi: 必须披露实际导出的 CC 条数: {exported}"
    );
    assert_eq!(
        field(exported, "controlChangesByController").as_deref(),
        Some("7:3"),
        "exported-midi: 必须披露按控制器号的 CC 分布: {exported}"
    );
    assert_eq!(
        field(exported, "controlChangesSkipped").as_deref(),
        Some("3"),
        "exported-midi: 必须披露被跳过的 CC 条数: {exported}"
    );
    assert_eq!(
        field(exported, "controlChangesSkippedByReason").as_deref(),
        Some("noMidiContent:3"),
        "exported-midi: 必须披露 CC 跳过原因: {exported}"
    );
    assert!(
        exported.contains(yeban_app::save::TEMP_INFIX),
        "必须用临时文件（原子落盘）: {exported}"
    );
    assert!(
        exported.contains("from=") && exported.contains("song.yeban"),
        "exported-midi: 行必须说清来源: {exported}"
    );
    let bytes = std::fs::read(&target).expect("文件必须真的在");
    assert_eq!(
        field(exported, "bytes").as_deref(),
        Some(bytes.len().to_string().as_str()),
        "打印的字节数必须是实际落盘字节数: {exported}"
    );

    let chunks = track_chunks(&bytes).expect("chunk 布局");
    assert_eq!(&chunks[0].fourcc, b"MThd");
    assert_eq!(chunks.len(), 3);
    for chunk in &chunks[1..] {
        let payload = &bytes[chunk.payload.clone()];
        assert_eq!(payload[payload.len() - 3..], [0xFF, 0x2F, 0x00]);
    }
    let parsed = parse_smf(&bytes).expect("回读");
    assert_eq!(parsed.format, MidiFormat::Parallel);
    assert_eq!(parsed.ppq, 960);
    assert_eq!(&bytes[12..14], &[0x03, 0xC0], "0x03C0 = 960");

    let mut actual: Vec<(u8, u8, u8, u64, u64)> =
        parsed.notes.iter().map(|note| note.key()).collect();
    actual.sort_unstable();
    assert_eq!(actual, demo_note_keys(), "六颗音符逐项一致");

    let second = dir.join("song-again.mid");
    let again = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-midi",
        &second.display().to_string(),
    ]);
    assert_eq!(again.code, 0, "第二次导出必须成功: {again:?}");
    assert_eq!(
        std::fs::read(&target).expect("读第一次"),
        std::fs::read(&second).expect("读第二次"),
        "同一工程的两次导出必须逐字节相同"
    );
    assert!(
        run.stdout.lines().any(|line| line == "headless ok"),
        "无窗口路径必须打印握手行"
    );
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .expect("列目录")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(yeban_app::save::TEMP_INFIX))
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 C（回归）: `--export-wav` **单独**（不给 `--headless`，也不给
#[test]
fn export_wav_runs_on_the_windowless_path_from_the_real_binary() {
    let dir = scratch_dir("export-wav");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("song.wav");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &target.display().to_string(),
        "--wav-seconds",
        "8",
    ]);
    assert_eq!(run.code, 0, "--export-wav 必须是退出码 0: {run:?}");
    let line = line_with(&run.stdout, "exported-wav:").expect("必须有 exported-wav 报告行");
    assert!(line.contains("from="), "报告行必须明说来源: {line}");
    assert!(line.contains("source="), "报告行必须登记音源: {line}");
    assert_eq!(
        field(line, "frames").as_deref(),
        Some("384000"),
        "帧数必须与请求的 8 秒一致: {line}"
    );
    // T-FIX-2019828 F-01：exported-wav 主行必须带响度三项（数值或明确 none）。
    for key in ["true_peak_dbtp", "integrated_lufs", "lra_lu"] {
        let value = field(line, key).unwrap_or_else(|| panic!("主行必须含 {key}=: {line}"));
        assert!(
            value == "none" || value.parse::<f64>().is_ok(),
            "{key} 必须是数值或 none: {line}"
        );
    }

    let (frames, sample_rate, channels, bits, is_float) = read_wav_shape(&target);
    assert_eq!(sample_rate, 48_000, "采样率");
    assert_eq!(channels, 2, "声道");
    assert_eq!(bits, 24, "位深");
    assert!(!is_float, "整数 PCM");
    assert_eq!(frames, 48_000 * 8, "帧数与请求一致");

    let again = dir.join("song-again.wav");
    let second = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &again.display().to_string(),
        "--wav-seconds",
        "8",
    ]);
    assert_eq!(second.code, 0, "第二次导出必须成功: {second:?}");
    assert_eq!(
        std::fs::read(&target).expect("读第一次"),
        std::fs::read(&again).expect("读第二次"),
        "同一工程的两次导出必须逐字节相同"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B16: `--export-wav` 的**位深 / 采样率 / 时长 / 精确帧数**可被 CLI 选，
#[test]
fn export_wav_bit_depth_sample_rate_and_seconds_are_selectable_and_default_stays_compatible() {
    let dir = scratch_dir("export-wav-shape");
    let source = write_real_container(&dir, "song.yeban");

    let mismatch = dir.join("wrong-rate.wav");
    let rejected = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &mismatch.display().to_string(),
        "--wav-sample-rate",
        "44100",
        "--wav-seconds",
        "1",
    ]);
    assert_ne!(rejected.code, 0, "{rejected:?}");
    assert!(
        rejected.stderr.contains("44100") && rejected.stderr.contains("48000"),
        "{rejected:?}"
    );
    assert!(!mismatch.exists());

    let source_44k =
        write_real_container_at_rate(&dir, "song-44k.yeban", yeban_model::SampleRate::Hz44100);
    let s16 = dir.join("s16.wav");
    let run = invoke(&[
        "--open",
        &source_44k.display().to_string(),
        "--export-wav",
        &s16.display().to_string(),
        "--wav-bit-depth",
        "16",
        "--wav-sample-rate",
        "44100",
        "--wav-seconds",
        "1",
    ]);
    assert_eq!(run.code, 0, "16-bit/44100 导出必须是退出码 0: {run:?}");
    let line = line_with(&run.stdout, "exported-wav:").expect("必须有 exported-wav 行");
    assert_eq!(
        field(line, "sample_rate").as_deref(),
        Some("44100"),
        "{line}"
    );
    assert_eq!(field(line, "bits").as_deref(), Some("16"), "{line}");
    let (frames, sample_rate, channels, bits, is_float) = read_wav_shape(&s16);
    assert_eq!(
        (frames, sample_rate, channels, bits),
        (44_100, 44_100, 2, 16),
        "回读的形状必须与请求一致"
    );
    assert!(!is_float, "16-bit 必须是整数 PCM");

    let f = dir.join("f.wav");
    let run2 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &f.display().to_string(),
        "--wav-frames",
        "48000",
    ]);
    assert_eq!(run2.code, 0, "--wav-frames 导出必须是退出码 0: {run2:?}");
    let (frames2, _, _, _, _) = read_wav_shape(&f);
    assert_eq!(frames2, 48_000, "显式帧数必须原样使用");

    let d = dir.join("d.wav");
    let run3 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &d.display().to_string(),
    ]);
    assert_eq!(run3.code, 0, "默认导出必须是退出码 0: {run3:?}");
    let line3 = line_with(&run3.stdout, "exported-wav:").expect("必须有 exported-wav 行");
    assert_eq!(
        field(line3, "sample_rate").as_deref(),
        Some("48000"),
        "默认采样率必须是 48000: {line3}"
    );
    assert_eq!(
        field(line3, "bits").as_deref(),
        Some("24"),
        "默认位深必须是 24: {line3}"
    );
    assert_eq!(
        field(line3, "secondsSource").as_deref(),
        Some("projectEnd"),
        "默认时长必须取工程可闻末端: {line3}"
    );
    let expected_end =
        yeban_app::export_wav::project_audible_end_seconds(&yeban_app::bridge::demo_project())
            .expect("演示工程必须有可闻末端");
    let reported_end: f64 = field(line3, "projectEndSeconds")
        .expect("projectEndSeconds")
        .parse()
        .expect("projectEndSeconds 必须是数字");
    assert!(
        (reported_end - expected_end).abs() < 0.002,
        "回执的末端秒数必须与工程一致: {line3}"
    );
    let (frames3, _, _, _, _) = read_wav_shape(&d);
    assert_eq!(
        frames3,
        (expected_end * 48_000.0).round() as u64,
        "默认导出的帧数必须是末端 × 采样率"
    );

    let clash = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &dir.join("x.wav").display().to_string(),
        "--wav-frames",
        "100",
        "--wav-seconds",
        "1",
    ]);
    expect_usage(&clash, "`--wav-frames` 与 `--wav-seconds` 互斥");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据（审评 2026-10-31，P1-1）：`--render-threads` 只改耗时、不改字节 ——
#[test]
fn export_wav_render_threads_change_only_time_not_bytes() {
    let dir = scratch_dir("export-wav-threads");
    let source = write_real_container(&dir, "song.yeban");
    let t4 = dir.join("t4.wav");
    let run4 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &t4.display().to_string(),
        "--render-threads",
        "4",
        "--wav-seconds",
        "1",
    ]);
    assert_eq!(run4.code, 0, "--render-threads 4 必须是退出码 0: {run4:?}");
    let t0 = dir.join("t0.wav");
    let run0 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &t0.display().to_string(),
        "--wav-seconds",
        "1",
    ]);
    assert_eq!(run0.code, 0, "默认线程数必须是退出码 0: {run0:?}");
    assert_eq!(
        std::fs::read(&t4).expect("读 4 线程产物"),
        std::fs::read(&t0).expect("读默认产物"),
        "--render-threads 只改时间、不改字节"
    );
    let digest4 = field(
        line_with(&run4.stdout, "exported-wav:").expect("t4 报告行"),
        "digest",
    )
    .expect("digest");
    let digest0 = field(
        line_with(&run0.stdout, "exported-wav:").expect("t0 报告行"),
        "digest",
    )
    .expect("digest");
    assert_eq!(digest4, digest0, "digest 必须相同");
    let alone = invoke(&["--headless", "--render-threads", "2"]);
    expect_usage_reason(&alone, "`--render-threads` 必须与 `--export-wav` 一起给");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据：`--loudness-target` / `--true-peak-ceiling` 的用法护栏与真二进制落点。
#[test]
fn export_wav_loudness_switches_are_guarded_and_reach_the_target() {
    let dir = scratch_dir("export-wav-loudness");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("loud.wav");
    let src = source.display().to_string();
    let wav = dir.join("x.wav").display().to_string();
    let run = invoke(&[
        "--open",
        &src,
        "--export-wav",
        &target.display().to_string(),
        "--loudness-target",
        "-16",
        "--wav-seconds",
        "1",
    ]);
    assert_eq!(run.code, 0, "--loudness-target -16 必须是退出码 0: {run:?}");
    let loudness = line_with(&run.stdout, "loudness:").expect("必须有 loudness: 行");
    let achieved: f64 = field(loudness, "achieved")
        .as_deref()
        .expect("achieved")
        .parse()
        .expect("achieved 必须是数字");
    assert!(
        (achieved - (-16.0)).abs() <= 0.5,
        "实测响度必须落在目标 ±0.5 LU 内: {loudness}"
    );
    assert_eq!(
        field(loudness, "bound").as_deref(),
        Some("LoudnessTarget"),
        "目标赢 ⇒ bound 必须是 LoudnessTarget: {loudness}"
    );
    let peak: f64 = field(loudness, "truePeak")
        .as_deref()
        .expect("truePeak")
        .parse()
        .expect("truePeak 必须是数字");
    assert!(peak <= 0.0, "真峰值不得超 0 dBTP: {loudness}");

    let capped = dir.join("capped.wav");
    let run2 = invoke(&[
        "--open",
        &src,
        "--export-wav",
        &capped.display().to_string(),
        "--loudness-target",
        "-16",
        "--true-peak-ceiling",
        "-1.0",
        "--wav-seconds",
        "1",
    ]);
    assert_eq!(run2.code, 0, "带真峰值上限必须是退出码 0: {run2:?}");
    let loudness2 = line_with(&run2.stdout, "loudness:").expect("必须有 loudness: 行");
    let achieved2: f64 = field(loudness2, "achieved")
        .as_deref()
        .expect("achieved")
        .parse()
        .expect("achieved 必须是数字");
    assert!(
        (achieved2 - (-16.0)).abs() <= 0.5,
        "收紧上限后实测响度仍须落在目标 ±0.5 LU 内: {loudness2}"
    );
    let peak2: f64 = field(loudness2, "truePeak")
        .as_deref()
        .expect("truePeak")
        .parse()
        .expect("truePeak 必须是数字");
    assert!(
        peak2 <= -1.0,
        "真峰值必须受 -1.0 dBTP 上限约束: {loudness2}"
    );

    for (args, needle, with_usage) in [
        (
            vec![
                "--open",
                &src,
                "--export-wav",
                &wav,
                "--loudness-target",
                "-71",
                "--wav-seconds",
                "1",
            ],
            "`--loudness-target` 的取值 `-71` 非法",
            true,
        ),
        (
            vec![
                "--open",
                &src,
                "--export-wav",
                &wav,
                "--loudness-target",
                "1",
                "--wav-seconds",
                "1",
            ],
            "`--loudness-target` 的取值 `1` 非法",
            true,
        ),
        (
            vec![
                "--open",
                &src,
                "--export-wav",
                &wav,
                "--loudness-target",
                "abc",
                "--wav-seconds",
                "1",
            ],
            "`--loudness-target` 的取值 `abc` 非法",
            true,
        ),
        (
            vec![
                "--open",
                &src,
                "--export-wav",
                &wav,
                "--loudness-target",
                "NaN",
                "--wav-seconds",
                "1",
            ],
            "`--loudness-target` 的取值 `NaN` 非法",
            true,
        ),
        (
            vec![
                "--open",
                &src,
                "--export-wav",
                &wav,
                "--true-peak-ceiling",
                "0.5",
                "--wav-seconds",
                "1",
            ],
            "`--true-peak-ceiling` 的取值 `0.5` 非法",
            true,
        ),
        (
            vec![
                "--open",
                &src,
                "--export-wav",
                &wav,
                "--loudness-target",
                "-16",
                "--loudness-target",
                "-17",
                "--wav-seconds",
                "1",
            ],
            "`--loudness-target` 只能给一次",
            true,
        ),
        (
            vec!["--headless", "--loudness-target", "-16"],
            "`--loudness-target` 必须与 `--export-wav` 一起给",
            false,
        ),
        (
            vec!["--headless", "--true-peak-ceiling", "-0.5"],
            "`--true-peak-ceiling` 必须与 `--export-wav` 一起给",
            false,
        ),
    ] {
        let run = invoke(&args);
        if with_usage {
            expect_usage(&run, needle);
        } else {
            expect_usage_reason(&run, needle);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B13: `--export-midi` 的失败语义与既有 CLI 一致 —— 非容器输入 ⇒ 退出码 **3**
#[test]
fn export_midi_failures_reuse_the_existing_exit_codes_and_write_nothing() {
    let dir = scratch_dir("export-midi-failures");
    let junk = dir.join("junk.bin");
    std::fs::write(&junk, b"not a zip at all").expect("写垃圾");
    let target = dir.join("never.mid");
    let run = invoke(&[
        "--open",
        &junk.display().to_string(),
        "--export-midi",
        &target.display().to_string(),
    ]);
    assert_eq!(run.code, 3, "非容器输入复用 --open 的退出码 3: {run:?}");
    assert!(run.stdout.is_empty(), "失败时 stdout 必须为空: {run:?}");
    assert!(
        run.stderr.contains("不是 `.yeban` 容器"),
        "必须转达容器的精确裁决: {run:?}"
    );
    assert!(!target.exists(), "打开失败 ⇒ 一个字节都不许写出去");

    let source = write_real_container(&dir, "src.yeban");
    let blocked = dir.join("missing").join("out.mid");
    let run2 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-midi",
        &blocked.display().to_string(),
    ]);
    expect_export_write_failure(&run2, "导出 MIDI 到");
    assert!(!blocked.exists(), "失败不得留下目标文件");
    assert!(
        !dir.join("missing").exists(),
        "失败不得凭空造出目录（更不许留半个文件）"
    );
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .expect("列目录")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(yeban_app::save::TEMP_INFIX))
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B14: 带 `experimental-als-export` 时，`--export-als` 写出 Gzip 文档并把
#[cfg(feature = "experimental-als-export")]
#[test]
fn export_als_writes_a_gzip_document_and_prints_the_loss_summary() {
    use yeban_render::als::build_live_set_xml;
    let dir = scratch_dir("export-als");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("song.als");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-als",
        &target.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "--export-als 必须是退出码 0: {run:?}");
    let line = line_with(&run.stdout, "exported-als:").expect("必须有 exported-als: 行");
    assert!(line.contains("song.als"), "{line}");
    assert_eq!(field(line, "tracks").as_deref(), Some("7"), "{line}");
    assert_eq!(field(line, "clips").as_deref(), Some("4"), "{line}");
    assert_eq!(field(line, "notes").as_deref(), Some("6"), "{line}");
    assert_eq!(field(line, "losses").as_deref(), Some("17"), "{line}");
    assert!(
        line.contains(yeban_app::save::TEMP_INFIX),
        "必须用临时文件（原子落盘）: {line}"
    );
    assert!(
        line.contains("from=") && line.contains("song.yeban"),
        "报告行必须说清来源: {line}"
    );

    let bytes = std::fs::read(&target).expect("文件必须真的在");
    assert_eq!(
        field(line, "bytes").as_deref(),
        Some(bytes.len().to_string().as_str()),
        "打印的字节数必须是实际落盘字节数: {line}"
    );
    let bake_root = dir.join(".yeban-baked");
    let mut sidecars = Vec::new();
    for project_dir in std::fs::read_dir(&bake_root).expect("烘焙根目录必须存在") {
        for entry in
            std::fs::read_dir(project_dir.expect("工程子目录").path()).expect("工程子目录可读")
        {
            let path = entry.expect("目录项").path();
            if path.extension().is_some_and(|ext| ext == "wav") {
                sidecars.push(path);
            }
        }
    }
    assert_eq!(sidecars.len(), 1, "只有一条设备轨需要烘焙: {sidecars:?}");
    let bake_bytes = std::fs::read(&sidecars[0]).expect("sidecar 必须可读");
    assert!(
        bake_bytes.starts_with(b"RIFF") || bake_bytes.starts_with(b"RF64"),
        "烘焙产物必须是 WAV 容器"
    );
    let document = build_live_set_xml(&yeban_app::bridge::demo_project());
    let mut expected_xml = document.xml;
    assert!(
        !expected_xml.contains(".yeban-baked/"),
        "未被注入烘焙的 XML 不得凭空引用 sidecar"
    );
    let project = yeban_app::bridge::demo_project();
    let device_track = project
        .tracks
        .iter()
        .find(|(_, track)| !track.devices.is_empty())
        .map(|(track_id, _)| *track_id)
        .expect("demo 工程必须有内置合成器轨");
    let duration_ticks = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .map(|placement| {
            placement
                .start_tick
                .saturating_add(placement.duration_ticks)
        })
        .max()
        .unwrap_or(0);
    {
        use sha2::{Digest, Sha256};
        let control_dir = dir.join("control-stems");
        let report = yeban_app::export_stems::export_stems(
            yeban_app::cli::Language::ZhCn,
            &project,
            &dir,
            &control_dir,
            Some(&[device_track.to_canonical_string()]),
            &yeban_model::samples::filled_project_assets(),
        )
        .expect("独立分轨导出");
        assert_eq!(report.stems.len(), 1, "只烘一条设备轨");
        let control =
            std::fs::read(control_dir.join(&report.stems[0].file_name)).expect("分轨产物可读");
        let sidecar = std::fs::read(&sidecars[0]).expect("sidecar 可读");
        let digest = |bytes: &[u8]| {
            Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        assert_eq!(
            digest(&sidecar),
            digest(&control),
            "烘焙 WAV 必须与分轨渲染逐字节一致（同一条渲染链、同 bit depth/采样率）"
        );
    }

    let baked = [yeban_render::als::BakedTrackAudio {
        track_id: device_track,
        relative_path: format!(
            ".yeban-baked/{}/{}",
            sidecars[0]
                .parent()
                .and_then(|parent| parent.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            sidecars[0]
                .file_name()
                .expect("sidecar 文件名")
                .to_string_lossy()
        ),
        duration_ticks,
    }];
    let expected =
        yeban_render::als::export_project_with_baked(&project, &baked).expect("库内导出");
    assert_eq!(
        bytes, expected.bytes,
        "二进制写出的 .als 必须逐字节等于同一工程的库内导出（含烘焙注入）"
    );
    assert_eq!(expected.mapped_tracks, 7, "库内导出的轨道数");
    assert_eq!(expected.mapped_clips, 4, "库内导出的片段数（含烘焙音频）");
    assert_eq!(expected.mapped_notes, 6, "库内导出的音符数");
    let bounced = expected
        .losses
        .iter()
        .filter(|loss| loss.bounced_to_audio)
        .collect::<Vec<_>>();
    assert_eq!(bounced.len(), 1, "只有被烘焙的设备轨可以声称已产出");
    assert!(
        bounced[0].reason.contains(".yeban-baked/"),
        "损失表必须点名真实 sidecar: {}",
        bounced[0].reason
    );

    assert_eq!(&bytes[..2], &[0x1F, 0x8B], "必须是 gzip 魔数开头");
    assert_eq!(bytes[2], 8, "压缩方法必须是 deflate");
    let isize = u32::from_le_bytes(
        bytes[bytes.len() - 4..]
            .try_into()
            .expect("gzip 尾部 ISIZE"),
    );
    let document = yeban_render::als::build_live_set_xml_with_baked(&project, &baked);
    assert_eq!(
        isize as usize,
        document.xml.len(),
        "gzip 尾部声明的未压缩长度必须等于同一工程（含烘焙注入）的库内 XML 长度"
    );

    #[cfg(unix)]
    {
        let out = std::process::Command::new("gzip")
            .arg("-dc")
            .arg(&target)
            .output()
            .expect("unix 测试宿主必须有 gzip");
        assert!(
            out.status.success(),
            "gzip -dc 必须成功: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            out.stdout.len(),
            document.xml.len(),
            "解出的 XML 长度必须等于同一工程的库内 XML 长度"
        );
        assert!(out.stdout.starts_with(b"<?xml"), "解出的内容必须是 XML");
        let xml = String::from_utf8(out.stdout).expect("XML 必须是 UTF-8");
        assert!(xml.contains("<Ableton"), "XML 必须是 LiveSet 文档");
        assert!(xml.contains("yeban-loss"), "XML 必须带损失注释");
    }

    let losses = line_with(&run.stdout, "als-losses:").expect("必须有 als-losses: 行");
    assert_eq!(field(losses, "count").as_deref(), Some("17"), "{losses}");
    let printed: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("als-loss:"))
        .collect();
    assert_eq!(printed.len(), 17, "17 条损失必须全打印");
    assert!(
        printed.iter().all(|line| line.contains("reason=")),
        "每条损失必须有可读原因"
    );
    assert!(
        !run.stdout.contains("als-losses-truncated"),
        "18 条不该被截断"
    );

    let second = dir.join("song-again.als");
    let again = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-als",
        &second.display().to_string(),
    ]);
    assert_eq!(again.code, 0, "第二次导出必须成功: {again:?}");
    assert_eq!(
        std::fs::read(&target).expect("读第一次"),
        std::fs::read(&second).expect("读第二次"),
        "同一工程的两次导出必须逐字节相同"
    );

    let noopen = dir.join("sample.als");
    let run2 = invoke(&["--export-als", &noopen.display().to_string()]);
    assert_eq!(run2.code, 0, "不给 --open 也能导出演示工程: {run2:?}");
    let line2 = line_with(&run2.stdout, "exported-als:").expect("必须有 exported-als: 行");
    assert!(
        line2.contains("from=sample=default"),
        "不给 --open ⇒ from=sample=default: {line2}"
    );

    let blocked = dir.join("missing").join("out.als");
    let run3 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-als",
        &blocked.display().to_string(),
    ]);
    expect_export_write_failure(&run3, "导出 .als 到");
    assert!(!blocked.exists(), "失败不得留下目标文件");
    assert!(
        !dir.join("missing").exists(),
        "失败不得凭空造出目录（更不许留半个文件）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B15: 带 `experimental-logic-export` 时，`--export-logic` 写出 `.logicx`
#[cfg(feature = "experimental-logic-export")]
#[test]
fn export_logic_writes_a_bundle_directory_and_prints_the_loss_summary() {
    let dir = scratch_dir("export-logic");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("out.logicx");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-logic",
        &target.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "--export-logic 必须是退出码 0: {run:?}");
    let line = line_with(&run.stdout, "exported-logic:").expect("必须有 exported-logic: 行");
    assert!(line.contains("out.logicx"), "{line}");
    assert_eq!(field(line, "files").as_deref(), Some("4"), "{line}");
    assert_eq!(field(line, "bytes").as_deref(), Some("294318"), "{line}");
    assert_eq!(field(line, "regions").as_deref(), Some("1"), "{line}");
    assert_eq!(field(line, "notes").as_deref(), Some("6"), "{line}");
    assert_eq!(field(line, "losses").as_deref(), Some("46"), "{line}");
    assert!(
        line.contains("from=") && line.contains("song.yeban"),
        "报告行必须说清来源: {line}"
    );

    let mut found = Vec::new();
    let mut stack = vec![target.clone()];
    while let Some(path) = stack.pop() {
        for entry in std::fs::read_dir(&path).expect("列 bundle 目录") {
            let path = entry.expect("目录项").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(
                    path.strip_prefix(&target)
                        .expect("相对路径")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    found.sort();
    assert_eq!(
        found,
        [
            "Alternatives/000/DisplayState.plist",
            "Alternatives/000/MetaData.plist",
            "Alternatives/000/ProjectData",
            "Resources/ProjectInformation.plist",
        ],
        "bundle 必须恰好是这 4 个文件"
    );

    let project_data =
        std::fs::read(target.join("Alternatives/000/ProjectData")).expect("读 ProjectData");
    assert_eq!(
        project_data.len(),
        266_151,
        "ProjectData 必须是 266151 字节"
    );
    assert_eq!(
        &project_data[..4],
        &[0x23, 0x47, 0xC0, 0xAB],
        "供体头部魔数"
    );
    assert_eq!(
        u16::from_le_bytes(project_data[4..6].try_into().expect("版本码")),
        0x09d0,
        "根头版本码必须是 0x09d0（旧判据写的 0x09CF 是错的，已同步修正）"
    );
    assert_eq!(
        u32::from_le_bytes(project_data[0x10..0x14].try_into().expect("声明长度")) as usize,
        project_data.len() - 0x18,
        "声明长度 @0x10 必须等于文件长度减去 24 字节根头"
    );
    assert_eq!(
        &project_data[0x18..0x1c],
        b"gnoS",
        "Song 记录标记必须在 0x18"
    );

    let meta = std::fs::read(target.join("Alternatives/000/MetaData.plist")).expect("读 MetaData");
    assert!(
        meta.starts_with(b"bplist00"),
        "MetaData.plist 必须是二进制 plist"
    );

    let losses = line_with(&run.stdout, "logic-losses:").expect("必须有 logic-losses: 行");
    assert_eq!(field(losses, "count").as_deref(), Some("46"), "{losses}");
    let printed: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("logic-loss:"))
        .collect();
    assert_eq!(printed.len(), 20, "必须恰好印 20 条损失行");
    let truncated = line_with(&run.stdout, "logic-losses-truncated:").expect("必须有截断行");
    assert!(
        truncated.contains("and 26 more"),
        "截断行必须明说还剩 26 条: {truncated}"
    );

    let second = dir.join("out2.logicx");
    let again = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-logic",
        &second.display().to_string(),
    ]);
    assert_eq!(again.code, 0, "第二次导出必须成功: {again:?}");
    for rel in &found {
        assert_eq!(
            std::fs::read(target.join(rel)).expect("读第一次"),
            std::fs::read(second.join(rel)).expect("读第二次"),
            "{rel} 两次导出必须逐字节相同"
        );
    }

    let noopen = dir.join("sample.logicx");
    let run2 = invoke(&["--export-logic", &noopen.display().to_string()]);
    assert_eq!(run2.code, 0, "不给 --open 也能导出演示工程: {run2:?}");
    let line2 = line_with(&run2.stdout, "exported-logic:").expect("必须有 exported-logic: 行");
    assert!(
        line2.contains("from=sample=default"),
        "不给 --open ⇒ from=sample=default: {line2}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B15b（`#200`）: `--export-logic` 的目标目录**必须**以 `.logicx` 结尾。
#[cfg(feature = "experimental-logic-export")]
#[test]
fn export_logic_forces_the_logicx_suffix_and_prints_the_actual_path() {
    let dir = scratch_dir("export-logic-suffix");
    let source = write_real_container(&dir, "song.yeban");

    let bare = dir.join("hello");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-logic",
        &bare.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "不带后缀的导出必须是退出码 0: {run:?}");
    let line = line_with(&run.stdout, "exported-logic:").expect("必须有 exported-logic: 行");
    assert!(
        line.contains("hello.logicx"),
        "报告行必须印**实际**落点（补后缀后的路径）: {line}"
    );
    assert!(
        dir.join("hello.logicx").is_dir(),
        "bundle 必须落在 hello.logicx"
    );
    assert!(!bare.exists(), "不许留下裸 `hello`");

    let suffixed = dir.join("foo.logicx");
    let run2 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-logic",
        &suffixed.display().to_string(),
    ]);
    assert_eq!(run2.code, 0, "已带后缀的导出必须是退出码 0: {run2:?}");
    assert!(suffixed.is_dir(), "foo.logicx 必须保持 foo.logicx");
    assert!(
        !dir.join("foo.logicx.logicx").exists(),
        "不许叠加第二个 .logicx"
    );

    let blocked = dir.join("blocked.logicx");
    std::fs::write(&blocked, b"in the way").expect("写挡路文件");
    let run3 = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-logic",
        &blocked.display().to_string(),
    ]);
    assert_eq!(run3.code, 5, "bundle 目录建不出来是退出码 5: {run3:?}");
    assert!(run3.stdout.is_empty(), "失败时 stdout 必须为空: {run3:?}");
    assert!(
        run3.stderr.contains("创建 bundle 目录"),
        "必须说清是创建 bundle 目录失败: {run3:?}"
    );
    assert!(
        run3.stderr.contains("Not a directory (os error 20)"),
        "必须带上精确的系统原因: {run3:?}"
    );
    assert_eq!(
        std::fs::read(&blocked).expect("挡路文件仍在"),
        b"in the way",
        "失败的导出绝不能碰挡路文件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B10（T-FIX-565；T-FIX-384 的跟进）: `--open` + `--import-audio` + `--save-as`
#[test]
fn import_audio_save_as_round_trips_asset_through_the_real_binary() {
    let dir = scratch_dir("import-audio-e2e");
    let input = write_real_container_with_empty_history(&dir, "in.yeban");

    let wav = dir.join("take.wav");
    let samples: Vec<i16> = (0..64_i16).map(|index| index * 137 - 4_000).collect();
    yeban_render::wav::write_plain_wav(
        &wav,
        &yeban_render::rf64::PcmFormat::integer(1, 48_000, 16),
        &yeban_render::dither::PcmBuffer::Int16(samples),
    )
    .expect("写夹具 WAV");
    let wav_bytes = std::fs::read(&wav).expect("读夹具 WAV");
    let expected = yeban_model::ids::AssetHash::of_bytes(&wav_bytes);

    let out = dir.join("out.yeban");
    let run = invoke(&[
        "--open",
        input.to_str().expect("输入路径必须是 UTF-8"),
        "--import-audio",
        wav.to_str().expect("WAV 路径必须是 UTF-8"),
        "--save-as",
        out.to_str().expect("输出路径必须是 UTF-8"),
    ]);
    assert_eq!(
        run.code, 0,
        "导入 + 另存必须成功（退出 0），stderr: {}",
        run.stderr
    );
    let line =
        line_with(&run.stdout, "imported-audio:").expect("stdout 必须有 imported-audio 报告行");
    assert_eq!(
        field(line, "asset").as_deref(),
        Some(expected.as_str()),
        "报告行的 asset 必须是源字节的 SHA-256: {line}"
    );
    assert_eq!(
        field(line, "frames").as_deref(),
        Some("64"),
        "解码事实：帧数: {line}"
    );
    assert_eq!(
        field(line, "rate").as_deref(),
        Some("48000"),
        "解码事实：采样率: {line}"
    );
    assert_eq!(
        field(line, "channels").as_deref(),
        Some("1"),
        "解码事实：声道数: {line}"
    );
    assert_eq!(
        field(line, "origin").as_deref(),
        Some("import"),
        "来源标记必须是 `OpOrigin::Import`: {line}"
    );

    let reopened = yeban_app::open::open_project_archive_file(
        &out,
        &yeban_app::open::ProjectOpenOptions::default(),
    )
    .expect("回读另存的容器");
    let entry = reopened
        .project
        .clip_pool
        .values()
        .find(|entry| match &entry.content {
            yeban_model::ClipContent::Audio { asset, .. } => asset.as_str() == expected.as_str(),
            _ => false,
        })
        .expect("保存的工程里必须多一条这份字节的音频片段");
    match entry.content.clone() {
        yeban_model::ClipContent::Audio { asset, gain_db, .. } => {
            assert_eq!(asset, expected, "片段必须指向源字节的 SHA-256");
            assert_eq!(gain_db, 0.0, "本路径的片段增益是单位增益 0.0 dB");
        }
        other => panic!("必须是音频片段: {other:?}"),
    }
    let stored = reopened
        .assets
        .iter()
        .find(|(hash, _)| *hash == expected)
        .map(|(_, bytes)| bytes.clone())
        .expect("容器的资产池必须有该 sha256 的字节");
    assert_eq!(stored, wav_bytes, "容器里的字节必须与源文件逐字节相同");

    let metadata = reopened.project.assets.get(&expected).unwrap_or_else(|| {
        panic!(
            "工程资产索引必须有该 sha256 的条目，实测索引键={:?}",
            reopened.project.assets.keys().collect::<Vec<_>>()
        )
    });
    assert_eq!(metadata.hash, expected, "索引项的 hash 必须自指");
    assert_eq!(
        metadata.byte_len,
        u64::try_from(wav_bytes.len()).expect("字节数放得进 u64"),
        "索引项的 byte_len 必须等于源字节长度"
    );
    assert_eq!(
        metadata.media_kind,
        yeban_model::project::MediaKind::Audio,
        "导入的 WAV 是音频资产"
    );
    assert_eq!(
        metadata.license, "user-imported",
        "许可口径与 import_logic 的导入口径同款"
    );
    assert_eq!(
        metadata.original_path, "take.wav",
        "original_path 只留文件名（⛔ 不把导入机的临时目录钉进工程）"
    );

    let audit = yeban_app::open::audit_project_assets(&reopened);
    assert!(
        audit.missing.is_empty(),
        "引用不得悬空: {:?}",
        audit.missing
    );
    assert!(
        audit.unindexed_pool.is_empty(),
        "池里不许有未索引的条目: {:?}",
        audit.unindexed_pool
    );
    assert!(
        audit.index_without_pool.is_empty(),
        "索引不许指向池里没有的字节: {:?}",
        audit.index_without_pool
    );

    let extracted = dir.join("extracted.wav");
    std::fs::write(&extracted, &stored).expect("写出取回的资产");
    let (back, buffer) =
        yeban_render::wav::read_plain_wav(&extracted).expect("取回的资产必须可解码");
    assert_eq!(back.sample_rate, 48_000);
    assert_eq!(back.channels, 1);
    assert_eq!(buffer.len(), 64, "帧数 = 64（单声道）");
}

/// 判据 B10 的幂等分支（T-FIX-727）: **真二进制**上，同一份 WAV 导入两次（中间经
#[test]
fn importing_the_same_wav_twice_through_the_real_binary_keeps_one_clip_and_one_asset() {
    let dir = scratch_dir("import-audio-idempotent");
    let input = write_real_container_with_empty_history(&dir, "in.yeban");
    let wav = dir.join("take.wav");
    let samples: Vec<i16> = (0..64_i16).map(|index| index * 137 - 4_000).collect();
    yeban_render::wav::write_plain_wav(
        &wav,
        &yeban_render::rf64::PcmFormat::integer(1, 48_000, 16),
        &yeban_render::dither::PcmBuffer::Int16(samples),
    )
    .expect("写夹具 WAV");
    let expected = yeban_model::ids::AssetHash::of_bytes(&std::fs::read(&wav).expect("读夹具 WAV"));

    let mid = dir.join("mid.yeban");
    let first = invoke(&[
        "--open",
        input.to_str().expect("输入路径必须是 UTF-8"),
        "--import-audio",
        wav.to_str().expect("WAV 路径必须是 UTF-8"),
        "--save-as",
        mid.to_str().expect("中间容器路径必须是 UTF-8"),
    ]);
    assert_eq!(first.code, 0, "第一次导入必须成功: {first:?}");
    let first_line =
        line_with(&first.stdout, "imported-audio:").expect("第一次必须有 imported-audio 报告行");
    assert_eq!(
        field(first_line, "created").as_deref(),
        Some("true"),
        "首次导入必须新建片段: {first_line}"
    );
    let first_clip = field(first_line, "clip").expect("报告行必须带片段身份");
    assert_ne!(
        field(first_line, "commit").as_deref(),
        Some("<none>"),
        "首次新建必须有一次提交: {first_line}"
    );

    let final_path = dir.join("out.yeban");
    let second = invoke(&[
        "--open",
        mid.to_str().expect("中间容器路径必须是 UTF-8"),
        "--import-audio",
        wav.to_str().expect("WAV 路径必须是 UTF-8"),
        "--save-as",
        final_path.to_str().expect("最终容器路径必须是 UTF-8"),
    ]);
    assert_eq!(second.code, 0, "第二次导入必须成功: {second:?}");
    let second_line =
        line_with(&second.stdout, "imported-audio:").expect("第二次必须有 imported-audio 报告行");
    assert_eq!(
        field(second_line, "created").as_deref(),
        Some("false"),
        "同内容已落盘 ⇒ 必须复用片段: {second_line}"
    );
    assert_eq!(
        field(second_line, "commit").as_deref(),
        Some("<none>"),
        "幂等命中 ⇒ 不得再提交一次: {second_line}"
    );
    assert_eq!(
        field(second_line, "clip").as_deref(),
        Some(first_clip.as_str()),
        "复用必须是同一个片段身份: {second_line}"
    );
    assert_eq!(
        field(second_line, "asset").as_deref(),
        Some(expected.as_str()),
        "两次导入必须指向同一份源字节: {second_line}"
    );

    let readings = |path: &Path| {
        let reopened = yeban_app::open::open_project_archive_file(
            path,
            &yeban_app::open::ProjectOpenOptions::default(),
        )
        .expect("保存的容器必须能正常打开");
        let clips = reopened
            .project
            .clip_pool
            .values()
            .filter(|entry| matches!(&entry.content, yeban_model::ClipContent::Audio { asset, .. } if asset.as_str() == expected.as_str()))
            .count();
        let assets = reopened
            .assets
            .iter()
            .filter(|(hash, _)| *hash == expected)
            .count();
        let indexed = reopened
            .project
            .assets
            .keys()
            .filter(|hash| **hash == expected)
            .count();
        (clips, assets, indexed)
    };

    assert_eq!(
        readings(&final_path),
        (1, 1, 1),
        "两次导入后：这份字节只许一条片段、一份池字节、一条资产索引"
    );
    assert_eq!(
        readings(&mid),
        (1, 1, 1),
        "第一次落盘的中间容器也必须只有一份"
    );

    let reopened = yeban_app::open::open_project_archive_file(
        &final_path,
        &yeban_app::open::ProjectOpenOptions::default(),
    )
    .expect("最终容器必须能正常打开");
    let audit = yeban_app::open::audit_project_assets(&reopened);
    assert!(
        audit.missing.is_empty(),
        "引用不得悬空: {:?}",
        audit.missing
    );
    assert!(
        audit.unindexed_pool.is_empty(),
        "池里不许有未索引条目: {:?}",
        audit.unindexed_pool
    );
    assert!(
        audit.index_without_pool.is_empty(),
        "索引不许指向池外字节: {:?}",
        audit.index_without_pool
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 B15c（`#200`）: 3 轨产物的**损失表文本**必须同时写明「已验的音色」「音色来自**供体**」
#[cfg(feature = "experimental-logic-export")]
#[test]
fn export_logic_loss_table_names_the_donor_timbres_and_the_device_chain_gap() {
    use yeban_render::logic::LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES;
    let dir = scratch_dir("export-logic-losses");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("out.logicx");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-logic",
        &target.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "--export-logic 必须是退出码 0: {run:?}");

    let scope = run
        .stdout
        .lines()
        .find(|line| line.contains("Studio Grand"))
        .expect("损失表必须点名供体音色");
    assert_eq!(
        scope.matches("Studio Grand").count(),
        2,
        "恰好两条轨是 Studio Grand"
    );
    assert!(
        scope.contains("Epic Cloud Formation"),
        "第 3 轨必须是 Epic Cloud Formation"
    );
    assert!(
        scope.contains("用户工程里挂的 EQ / 混响 / 采样器一个都不会出现在 `.logicx` 里"),
        "必须明说设备链缺口（不是含糊的部分丢失）"
    );

    let project_data =
        std::fs::read(target.join("Alternatives/000/ProjectData")).expect("读 ProjectData");
    for (index, (tag, expected)) in LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES.iter().enumerate() {
        let landed: Vec<u8> = tag.as_bytes().iter().rev().copied().collect();
        let landed_str = String::from_utf8(landed.clone()).expect("落盘 tag 是 ASCII");
        let actual = project_data
            .windows(4)
            .filter(|window| *window == landed.as_slice())
            .count();
        assert_eq!(
            actual, *expected,
            "chunk 家族 {tag}（落盘字节 {landed_str}）：ProjectData 里实际 {actual} 条，登记表说 {expected} 条"
        );
        let sentence = format!(
            "chunk 家族 `{tag}`（落盘字节 `{landed_str}`）由供体**原样携带** {expected} 条"
        );
        if index < 17 {
            assert!(
                run.stdout.contains(&sentence),
                "损失表必须逐条印出 chunk 家族条数: {sentence}"
            );
        } else {
            assert_eq!(*tag, "GenM", "第 18 个家族必须是 GenM");
            assert!(
                !run.stdout.contains(&sentence),
                "GenM 是第 21 条损失，须在 20 行打印上限之外"
            );
            assert!(
                run.stdout.contains("logic-losses-truncated:"),
                "被截断的家族必须有截断行作证"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// T-FIX-2003186：`--wav-bit-depth 32` 必须继续是用法错误，并在文案里
#[test]
fn wav_bit_depth_32_stays_a_usage_error_and_points_at_32f() {
    let dir = scratch_dir("export-wav-bit-depth-32");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("must-not-exist.wav");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &target.display().to_string(),
        "--wav-bit-depth",
        "32",
    ]);
    assert_eq!(run.code, 2, "位深 32 必须是用法错误（退出码 2）: {run:?}");
    let diagnostics = format!("{}{}", run.stdout, run.stderr);
    assert!(
        diagnostics.contains("歧义") && diagnostics.contains("32f"),
        "错误文案必须说明 32 的歧义并给出 32f: {diagnostics}"
    );
    assert!(
        !target.exists(),
        "用法错误 ⇒ 一个字节都不许落盘: {}",
        target.display()
    );
}

/// 判据（审计547 残留，裁决 4764）：`--export-lyrics` 的帮助串与**真产物**都不宣称
/// `[length:…]` 头标签——导出路径不传总时长，`render_lrc` 的 `Some` 分支走不到。
#[test]
fn export_lyrics_help_and_header_never_claim_a_length_tag() {
    let claim = concat!("[len", "gth:");

    let help = invoke(&["--help"]);
    assert_eq!(help.code, 0, "--help 必须是退出码 0: {help:?}");
    assert!(
        help.stdout.contains("--export-lyrics"),
        "--help 必须列出 --export-lyrics"
    );
    assert!(
        help.stdout.contains("[ti:") && help.stdout.contains("[offset:0]"),
        "--help 必须点名真会写出的头标签"
    );
    assert!(
        !help.stdout.contains(claim),
        "帮助串不得再宣称 {claim}…] 头标签（导出实现从不写它）: {help:?}"
    );

    let dir = scratch_dir("export-lyrics");
    let source = write_real_container(&dir, "song.yeban");
    let target = dir.join("song.lrc");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-lyrics",
        &target.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "--export-lyrics 必须是退出码 0: {run:?}");
    let exported = line_with(&run.stdout, "exported-lyrics:").expect("必须有 exported-lyrics: 行");
    assert!(exported.contains("song.lrc"), "{exported}");

    let lrc = std::fs::read_to_string(&target).expect("LRC 必须落盘");
    assert!(lrc.contains("[ti:"), "头标签必须含 [ti:]:\n{lrc}");
    assert!(
        lrc.contains("[by:Yeban]"),
        "头标签必须含 [by:Yeban]:\n{lrc}"
    );
    assert!(
        lrc.contains("[offset:0]"),
        "头标签必须含 [offset:0]:\n{lrc}"
    );
    assert!(
        !lrc.contains(claim),
        "产物里不得出现 {claim}…] 头标签（导出不传总时长）:\n{lrc}"
    );
}

/// 判据（T-FIX-2019743，T-FIX-2019785 改行为判据）：复制/剪切/粘贴三条
/// 登记文案与命令面板标题都必须含「自动化」——三类剪贴板互斥、
/// Cmd+C/V/X 都作用于自动化，文案只写音符/片段会让命令面板搜
/// 「自动化」漏掉这三条。面板标题经活 UI 的 accessible-label 断言
/// （`command-palette-<id>`），不读 .slint 源码字串。
#[test]
fn copy_cut_paste_labels_name_automation() {
    use yeban_app::bridge::ViewState;
    use yeban_app::cli::{Language, shortcut_rows};
    use yeban_app::host;
    use yeban_app::input::Action;
    use yeban_app::scene::DemoScene;
    use yeban_ui_test_port::render::LivePort;
    use yeban_ui_test_port::{Permission, Size, find_by_accessible_id, node_from_handle};
    for action in [
        Action::CopyClipboard,
        Action::CutClipboard,
        Action::PasteClipboard,
    ] {
        let row = shortcut_rows()
            .iter()
            .find(|row| row.action == action)
            .expect("快捷键表必须有复制/剪切/粘贴行");
        assert!(
            row.label.contains("自动化"),
            "登记文案必须含「自动化」: {}",
            row.label
        );
    }
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);
    ui.set_show_cmd_palette(true);
    port.window().capture().expect("渲染命令面板一帧");
    for id in ["edit-copy", "edit-cut", "edit-paste"] {
        let handle = find_by_accessible_id(ui, &format!("command-palette-{id}"))
            .expect("命令面板必须有 edit-copy/edit-cut/edit-paste 条目");
        let node = node_from_handle(&handle)
            .expect("命令面板条目节点")
            .expect("命令面板条目语义 ID");
        assert!(
            node.label.contains("自动化") || node.label.contains("Automation"),
            "命令面板 {id} 标题必须含自动化: {}",
            node.label
        );
    }
}

/// T-FIX-2020542：CLI 全程自动导出与 MCP 同口径——没有隐式 2 秒尾；
/// 回执披露 effectiveTailSeconds/effectiveTailSource，显式时长超出部分如实披露。
#[test]
fn export_wav_default_project_end_has_no_implicit_tail() {
    let dir = scratch_dir("no-implicit-tail");
    let source = write_real_container(&dir, "song.yeban");
    let wav = dir.join("auto.wav");
    let run = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &wav.display().to_string(),
    ]);
    assert_eq!(run.code, 0, "默认导出必须是退出码 0: {run:?}");
    let line = line_with(&run.stdout, "exported-wav:").expect("必须有 exported-wav 行");

    let demo = yeban_app::bridge::demo_project();
    let hz = demo.sample_rate().hz();
    let tick = yeban_app::bridge::project_audible_end_tick(&demo);
    let raw_frames = demo
        .tempo()
        .frames_at_tick(tick, yeban_model::PPQ, hz)
        .expect("frames_at_tick");
    let raw_end = raw_frames as f64 / f64::from(hz);
    let reported_end: f64 = field(line, "projectEndSeconds")
        .expect("projectEndSeconds")
        .parse()
        .expect("projectEndSeconds 必须是数字");
    assert!(
        (reported_end - raw_end).abs() < 0.002,
        "projectEndSeconds 必须是内容末端、不得含隐式 2 秒尾: raw={raw_end}, reported={reported_end}, line={line}"
    );
    assert_eq!(
        field(line, "effectiveTailSeconds").as_deref(),
        Some("0.000")
    );
    assert_eq!(field(line, "effectiveTailSource").as_deref(), Some("none"));
    let (frames, _, _, _, _) = read_wav_shape(&wav);
    assert_eq!(frames, raw_frames, "默认导出帧数必须等于内容末端帧数");

    let explicit_end = raw_end + 2.0;
    let long = dir.join("long.wav");
    let run_long = invoke(&[
        "--open",
        &source.display().to_string(),
        "--export-wav",
        &long.display().to_string(),
        "--wav-seconds",
        &format!("{explicit_end:.3}"),
    ]);
    assert_eq!(run_long.code, 0, "显式时长导出必须是退出码 0: {run_long:?}");
    let line_long = line_with(&run_long.stdout, "exported-wav:").expect("必须有 exported-wav 行");
    let tail: f64 = field(line_long, "effectiveTailSeconds")
        .expect("effectiveTailSeconds")
        .parse()
        .expect("effectiveTailSeconds 必须是数字");
    assert!(
        (tail - 2.0).abs() < 0.01,
        "显式加 2 秒必须披露 effectiveTailSeconds≈2.0: line={line_long}"
    );
    assert_eq!(
        field(line_long, "effectiveTailSource").as_deref(),
        Some("request.explicitDuration")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
