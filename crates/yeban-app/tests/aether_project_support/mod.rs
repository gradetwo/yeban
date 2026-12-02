//! aether 集成判据的统一工程来源加载器。
//!
//! 来源只有两种，且必须在测试输出里点名：
//! - `real`：`YEBAN_REAL_PROJECT` 指向的 `.yeban` 容器，必须经
//!   `open_project_file` 打开，并断言容器内确有轨道与 MIDI 音符；
//! - `synthetic`：`YEBAN_REAL_PROJECT` 未设置时的 `samples::filled_project()`，
//!   仅用于 CI 等价覆盖，不得冒充真实工程。
//!
//! 判据作者必须把 `[aether-project-source]` 行纳入运行日志；使用替身时
//! 日志会明确写 `synthetic`。

use std::env;
use std::path::Path;

use yeban_app::open::open_project_file;
use yeban_model::YebanProjectV1;

pub struct LoadedProject {
    pub project: YebanProjectV1,
    // Read by some including test targets, not all; keep the source label
    // available without a per-target dead-code failure.
    #[allow(dead_code)]
    pub source: String,
}

fn midi_note_count(project: &YebanProjectV1) -> usize {
    project
        .clip_pool
        .values()
        .map(|entry| entry.content.notes().map_or(0, |notes| notes.len()))
        .sum()
}

/// 按环境变量加载工程；真实路径缺失/打不开/规模为空都直接失败。
pub fn load(test_name: &str) -> LoadedProject {
    let (project, source) = match env::var("YEBAN_REAL_PROJECT") {
        Ok(path) => {
            assert!(!path.trim().is_empty(), "YEBAN_REAL_PROJECT 不能是空路径");
            let file = Path::new(&path);
            assert!(
                file.is_file(),
                "YEBAN_REAL_PROJECT 必须指向存在的 .yeban 文件：{path}"
            );
            assert_eq!(
                file.extension().and_then(|ext| ext.to_str()),
                Some("yeban"),
                "YEBAN_REAL_PROJECT 必须指向 .yeban 容器：{path}"
            );
            let project = open_project_file(&path)
                .unwrap_or_else(|error| panic!("真实 .yeban 容器打不开：{path}: {error}"));
            let tracks = project.tracks.len();
            let midi_notes = midi_note_count(&project);
            assert!(tracks > 0, "真实容器必须至少包含 1 条轨道：{path}");
            assert!(
                midi_notes > 0,
                "真实容器必须至少包含 1 个 MIDI 音符（夹具规模不可为空）：{path}"
            );
            let source = format!("real path={path} tracks={tracks} midi_notes={midi_notes}");
            (project, source)
        }
        Err(env::VarError::NotPresent) => {
            let project = yeban_model::samples::filled_project();
            let tracks = project.tracks.len();
            let midi_notes = midi_note_count(&project);
            assert!(tracks > 0, "synthetic filled_project 必须至少包含 1 条轨道");
            let source =
                format!("synthetic filled_project tracks={tracks} midi_notes={midi_notes}");
            (project, source)
        }
        Err(error) => panic!("YEBAN_REAL_PROJECT 不是合法 UTF-8：{error}"),
    };

    // 让来源在 `--nocapture` 与失败回溯里都可读；CI 必须保留这一行。
    println!("[aether-project-source][{test_name}] {source}");
    LoadedProject { project, source }
}
