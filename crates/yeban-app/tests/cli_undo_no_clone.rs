//! T-FIX-461：CLI 五条路径（apply-ops / track-sampler / import-midi / import-audio / midi-in）
//! 在打开撤销会话之前**不再整工程克隆**，改走共享句柄（`open_from_shared` + `with_project`）。
//!
//! 为什么是源码判据：克隆与借在行为上完全等价（读同一份工程），行为判据分不出
//! "克隆"与"借"；只有源码判据能钉住"没有克隆"这一条（与 T-FIX-459 的
//! `resolve_target_borrows_project.rs` 同一手法）。行为不变由本文件的两条冒烟判据 +
//! 既有套件（`tests/apply_ops.rs`、`tests/midi_input_notes.rs`、`tests/import_audio_entry.rs`、
//! `tests/midi_round_trip.rs`、`tests/record_after_track_sampler.rs`）共同覆盖，收据里逐项列出。
//!
//! ## 怎么变红
//!
//! | 改哪里 | 哪一条红 |
//! | :--- | :--- |
//! | 任意一条路径改回 `UndoSession::open(…project.clone())` | `guard_five_cli_paths_do_not_clone_the_project` |
//! | 写回改回 `port.project()`（整工程复制） | 同上（`port.project()` 禁令） |
//! | 三个导入/写音符函数改回"传 `&project` 进来" | `guard_import_callees_read_the_project_from_the_port` |
//! | 录音路径之外又出现 `loaded.archive.project.clone()` | `guard_record_path_is_the_only_remaining_project_clone` |
//! | 共享句柄的搬进搬出断了（写回丢了工程） | 两条冒烟判据（音符数对不上） |

use std::path::{Path, PathBuf};

use yeban_app::cli::{self, CliError, Options};
use yeban_app::midi_in::CapturedMessages;
use yeban_app::midi_notes;
use yeban_model::container::ProjectArchive;
use yeban_model::samples::demo_project;
use yeban_model::{ClipContent, YebanProjectV1};

/// 读一份源码（相对 `crates/yeban-app`）。
fn read_src(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("读不到 {rel}"))
}

/// 抽一个函数体：从 `fn {name}(` 起按花括号配对数到闭合（与 459 的同名 helper 同一手法）。
/// `end_marker` 是函数尾部必有的一行——抽取窗口若错位，标记缺失会立刻让判据红（⛔ 不静默截断）。
fn function_body(src: &str, name: &str, end_marker: &str) -> String {
    let marker = format!("fn {name}(");
    let start = src
        .find(&marker)
        .unwrap_or_else(|| panic!("找不到函数 {name}"));
    let open = src[start..]
        .find('{')
        .unwrap_or_else(|| panic!("{name} 没有函数体"));
    let mut depth = 0usize;
    let mut end = None;
    for (i, ch) in src[start + open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(start + open + i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let body = &src[start..end.unwrap_or_else(|| panic!("{name} 的花括号没有闭合"))];
    assert!(
        body.contains(end_marker),
        "{name} 的抽取窗口错位（缺尾部标记 {end_marker:?}）:\n{body}"
    );
    body.to_owned()
}

/// 抽一个 `if … {` 块：从 marker 行起，第一个恰好是 `    }` 的行就是块尾（块内代码缩进 ≥ 8）。
fn if_block(src: &str, marker: &str, end_marker: &str) -> String {
    let start = src
        .find(marker)
        .unwrap_or_else(|| panic!("找不到块 {marker}"));
    let rest = &src[start..];
    let close = rest
        .lines()
        .position(|line| line == "    }")
        .unwrap_or_else(|| panic!("块 {marker} 没有找到缩进 4 的闭合行"));
    let body: String = rest.lines().take(close + 1).collect::<Vec<_>>().join("\n");
    assert!(
        body.contains(end_marker),
        "块 {marker} 的抽取窗口错位（缺尾部标记 {end_marker:?}）:\n{body}"
    );
    body
}

/// 去掉源码里的 `//` 行注释（字符串里的 `//` 不动 —— 扫描时跟踪引号与 `\` 转义）。
/// 禁令查的是**代码**，不是注释：注释里提一句"⛔ 不再 `port.project()`"是解释，⛔ 不是克隆。
fn strip_line_comments(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                out.push(ch);
            }
            '/' if chars.peek() == Some(&'/') => {
                // 行注释：跳到行尾（换行符本身保留）。
                for ch in chars.by_ref() {
                    if ch == '\n' {
                        out.push(ch);
                        break;
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

/// 一条路径的"无克隆"四条禁令：不用 `UndoSession::open`（所有权版），
///
/// 不 `port.project()` 复制整份工程写回，不 `project.clone()`，
///
/// 且必须出现 `open_from_shared`（共享句柄是正面证据）。
fn assert_no_clone(body: &str, what: &str) {
    // 先去注释再查禁令（见 `strip_line_comments` 的说明）。
    let code = strip_line_comments(body);
    let body = code.as_str();
    assert!(
        body.contains("open_from_shared"),
        "{what} 必须走 open_from_shared（共享句柄）:\n{body}"
    );
    assert!(
        !body.contains("UndoSession::open("),
        "{what} 不许再用 UndoSession::open（所有权版）:\n{body}"
    );
    assert!(
        !body.contains("port.project()"),
        "{what} 不许再 port.project() 复制整份工程写回:\n{body}"
    );
    assert!(
        !body.contains("project.clone()"),
        "{what} 不许再 project.clone():\n{body}"
    );
}

/// 判据 ①：五条 CLI 路径都不再整工程克隆。
#[test]
fn guard_five_cli_paths_do_not_clone_the_project() {
    let cli = read_src("src/cli.rs");
    let apply_ops = read_src("src/apply_ops.rs");

    let track_sampler = function_body(
        &cli,
        "apply_track_samplers",
        "std::mem::take(&mut *project.borrow_mut())",
    );
    assert_no_clone(&track_sampler, "track-sampler（apply_track_samplers）");

    let apply = function_body(
        &apply_ops,
        "apply_ops",
        "std::mem::take(&mut *project.borrow_mut())",
    );
    assert_no_clone(&apply, "apply-ops（apply_ops）");

    let import_midi = if_block(
        &cli,
        "if let Some(path) = options.import_midi.as_ref() {",
        "lines.push(report.summary());",
    );
    assert_no_clone(&import_midi, "import-midi（run_batch）");

    let import_audio = if_block(
        &cli,
        "if let Some(path) = options.import_audio.as_ref() {",
        "register_audio_asset(&mut loaded.archive, &report);",
    );
    assert_no_clone(&import_audio, "import-audio（run_batch）");

    let midi_in = if_block(
        &cli,
        "if options.midi_in_write_notes {",
        "lines.push(report.summary());",
    );
    assert_no_clone(&midi_in, "midi-in（apply_captured_midi）");
}

/// 判据 ②：三个导入/写音符函数不再收 `&project`，规划改从端口里借（`with_project`）。
#[test]
fn guard_import_callees_read_the_project_from_the_port() {
    let midi = read_src("src/import_midi.rs");
    let audio = read_src("src/import_audio.rs");
    let notes = read_src("src/midi_notes.rs");

    let bytes = function_body(&midi, "import_midi_bytes", "MidiImportReport {");
    assert!(
        bytes.contains("with_project"),
        "import_midi_bytes 必须从端口借工程（with_project）:\n{bytes}"
    );
    assert!(
        !bytes.contains("project: &YebanProjectV1"),
        "import_midi_bytes 不许再收 &project:\n{bytes}"
    );

    let file = function_body(&midi, "import_midi_file", "import_midi_bytes(port");
    assert!(
        !file.contains("project: &YebanProjectV1"),
        "import_midi_file 不许再收 &project:\n{file}"
    );

    let audio_file = function_body(&audio, "import_audio_file", "AudioImportReport {");
    assert!(
        audio_file.contains("with_project"),
        "import_audio_file 必须从端口借工程（with_project）:\n{audio_file}"
    );
    assert!(
        !audio_file.contains("project: &YebanProjectV1"),
        "import_audio_file 不许再收 &project:\n{audio_file}"
    );

    let write = function_body(&notes, "write_notes", "NoteWriteReport {");
    assert!(
        write.contains("with_project"),
        "write_notes 必须从端口借工程（with_project）:\n{write}"
    );
    assert!(
        !write.contains("project: &YebanProjectV1"),
        "write_notes 不许再收 &project:\n{write}"
    );
}

/// 判据 ③：录音路径的**有意快照**是 `cli.rs` 里唯一剩下的 `loaded.archive.project.clone()`。
/// 那是一份显式快照（录音绑在副本上、真工程稍后在真落点绑定），⛔ 不是残留克隆。
#[test]
fn guard_record_path_is_the_only_remaining_project_clone() {
    let cli = read_src("src/cli.rs");
    let hits: Vec<&str> = cli
        .lines()
        .filter(|line| line.contains("loaded.archive.project.clone()"))
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "cli.rs 里 loaded.archive.project.clone() 必须恰好一处（录音快照），实测 {} 处:\n{}",
        hits.len(),
        hits.join("\n")
    );
    assert!(
        hits[0].contains("snapshot"),
        "唯一的一处必须是录音快照（变量名 snapshot），实测:\n{}",
        hits[0]
    );
}

// ---- 以下两条冒烟判据：共享句柄的搬进搬出不断，行为与改前一致 ----

/// 每个判据一份独立临时目录。
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-cli-undo-no-clone-{tag}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 跑一次批处理，返回 stdout 的每一行（形态照 `tests/apply_ops.rs` 的 `run_batch`）。
fn run_batch(args: &[&str]) -> Result<Vec<String>, CliError> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let options = cli::parse(&argv).map_err(|error| CliError::Usage(error.to_string()))?;
    cli::run_batch(&options)
}

/// 一份最小 SMF（格式 0，960 PPQ，C4 一音；形态照 `import_midi.rs` 单元判据的 `minimal_smf`）。
fn minimal_smf() -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&960u16.to_be_bytes());
    let mut track: Vec<u8> = Vec::new();
    track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
    track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
    track.extend_from_slice(&[0x87, 0x40, 0x80, 0x3C, 0x40]);
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

/// 工程里全部 MIDI 音符数。
fn total_notes(project: &YebanProjectV1) -> usize {
    project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(std::collections::BTreeMap::len)
        .sum()
}

/// 回读一份 `.yeban`（`cli::load_project` 的公开入口）。
fn load_saved(saved: &Path) -> cli::Loaded {
    let argv = vec![
        "--open".to_owned(),
        saved.display().to_string(),
        "--headless".to_owned(),
    ];
    let options = cli::parse(&argv).expect("解析回读命令");
    cli::load_project(&options).expect("回读保存的工程")
}

/// 冒烟 ①：`--import-midi` 经共享句柄走完"搬进会话 → 规划 → 提交 → 搬回 → 保存"，
/// 音符真的落地（+1），且 `--save-as` 写出的是带音符的那一份。
#[test]
fn import_midi_round_trip_through_the_shared_handle() {
    let dir = scratch("import-midi");
    let smf = dir.join("one-note.mid");
    std::fs::write(&smf, minimal_smf()).expect("写 SMF");

    let before = {
        let argv = vec![
            "--project-sample".to_owned(),
            "default".to_owned(),
            "--headless".to_owned(),
        ];
        let options = cli::parse(&argv).expect("解析");
        let loaded = cli::load_project(&options).expect("读 demo 工程");
        total_notes(&loaded.archive.project)
    };

    let saved = dir.join("imported.yeban");
    let lines = run_batch(&[
        "--project-sample",
        "default",
        "--import-midi",
        smf.to_str().expect("utf8"),
        "--save-as",
        saved.to_str().expect("utf8"),
    ])
    .expect("导入 + 保存必须成功");
    let text = lines.join("\n");
    let line = lines
        .iter()
        .find(|line| line.starts_with("imported-midi:"))
        .unwrap_or_else(|| panic!("必须有 imported-midi 行:\n{text}"));
    assert!(line.contains("notes=1"), "必须导入 1 条音符: {line}");

    let loaded = load_saved(&saved);
    assert_eq!(
        total_notes(&loaded.archive.project),
        before + 1,
        "回读的工程必须比 demo 多恰好 1 条音符（导入真的落盘）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 只清**音符**、⛔ 不清摆放（形态照 `tests/midi_input_notes.rs` 的 `without_notes`）。
fn without_notes() -> YebanProjectV1 {
    let mut project = demo_project();
    for entry in project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut entry.content {
            notes.clear();
        }
    }
    project
}

/// 把工程写成 `.yeban` 容器并返回路径（形态照 `tests/midi_input_notes.rs`）。
fn write_container(dir: &Path, project: YebanProjectV1) -> PathBuf {
    let path = dir.join("project.yeban");
    yeban_app::save::save_archive_file(
        &ProjectArchive {
            project,
            history_dag: Vec::new(),
            proposals: None,
            assets: yeban_model::samples::demo_project_assets(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        },
        &path,
    )
    .expect("写出容器");
    path
}

/// 注入 5 条消息（其中 2 条音符；形态照 `tests/midi_input_notes.rs` 的 `injected`）。
fn injected() -> CapturedMessages {
    CapturedMessages {
        origin_us: 0,
        seconds: 2.0,
        messages: vec![
            (0, 0x90, 60, 100),
            (500_000, 0x80, 60, 0),
            (1_000_000, 0x90, 64, 90),
            (1_200_000, 0xB0, 7, 100),
            (1_500_000, 0x80, 64, 0),
        ],
        unsupported: 0,
        dropped_events: 0,
    }
}

/// 冒烟 ②：midi-in 经共享句柄走完"搬进会话 → 写音符 → 搬回"，注入的 2 条音符真的进工程，
/// 且提交来源仍是 `midi-input`（`write_notes` 改从端口借工程后，规划/提交口径不变）。
#[test]
fn midi_in_write_notes_round_trip_through_the_shared_handle() {
    let dir = scratch("midi-in");
    let container = write_container(&dir, without_notes());
    let mut loaded = cli::load_project(&Options {
        open: Some(container.clone()),
        ..Options::default()
    })
    .expect("打开容器");

    let options = Options {
        midi_in: Some("0".to_owned()),
        midi_in_write_notes: true,
        ..Options::default()
    };
    let mut lines: Vec<String> = Vec::new();
    cli::apply_captured_midi(&mut loaded, &options, &injected(), &mut lines)
        .expect("写音符必须成功");
    let text = lines.join("\n");
    assert!(
        text.contains("midi-notes-pairing: notes=2"),
        "配对摘要必须说清条数:\n{text}"
    );
    assert!(
        text.contains("origin=midi-input"),
        "提交来源必须是 midi-input:\n{text}"
    );

    let track_id = midi_notes::default_track(&loaded.archive.project).expect("有音轨");
    let track = loaded
        .archive
        .project
        .tracks
        .get(&track_id)
        .expect("目标轨在工程里");
    let mut notes: Vec<(u8, u8, u64, u64)> = Vec::new();
    for placement in track.clips.values() {
        let Some(entry) = loaded.archive.project.clip_pool.get(&placement.clip_id) else {
            continue;
        };
        let Some(map) = entry.content.notes() else {
            continue;
        };
        for note in map.values() {
            notes.push((
                note.pitch,
                note.velocity,
                note.start_tick,
                note.duration_ticks,
            ));
        }
    }
    notes.sort_unstable();
    assert_eq!(
        notes,
        vec![(60, 100, 0, 960), (64, 90, 1920, 960)],
        "音高 / 力度 / 起点 / 时长必须逐项对得上（共享句柄搬回后工程完整）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
