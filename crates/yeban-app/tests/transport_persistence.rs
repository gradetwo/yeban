//! T-FIX-2003888：节拍器开关与预备拍小节数的持久化判据。
//!
//! 任务对象是两条**文档字段**（`TransportConfig::metronome_enabled` /
//! `TransportConfig::count_in_bars`）：
//!
//! 1. 保存工程 ⇒ 重开：字段逐字保留，且投影 `ViewState.count_in_bars` 也是新值；
//! 2. 保存成模板（`templates::template_snapshot`）⇒ 落盘 ⇒ 重开：同样保留。
//!
//! 反向鉴别力：默认工程是 `metronome_enabled = false`、`count_in_bars = 0`；夹具故意写
//! `true` / `2`。任何一层偷用默认值（旧归档、模板清理、重开重置）都会让断言变红。
//!
//! 走的是 GUI 保存 / 打开用的**同一条**入口：`save::save_archive_file` 与
//! `open::open_project_document_file`；模板打开也由同一条归档读取入口完成
//! （`PortOpenProject::open_runtime` 只在这条入口外面加换会话 / 换代）。

use std::path::PathBuf;

use yeban_app::bridge::ViewState;
use yeban_app::open::{ProjectOpenOptions, open_project_document_file};
use yeban_app::save::save_archive_file;
use yeban_app::templates::template_snapshot;
use yeban_model::container::ProjectArchive;
use yeban_model::ids::EntityId;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-transport-persistence-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 夹具：默认工程（`false` / `0`）改成非默认值，避免“重置成缺省”被误判成保留。
fn transport_fixture() -> ProjectArchive {
    let mut archive = yeban_app::host::new_project_archive();
    archive.project.transport.metronome_enabled = true;
    archive.project.transport.count_in_bars = 2;
    archive
}

fn assert_transport(project: &yeban_model::YebanProjectV1, context: &str) {
    assert!(
        project.transport.metronome_enabled,
        "{context}：metronome_enabled 必须保留 true（默认 false 会在这里露出来）"
    );
    assert_eq!(
        project.transport.count_in_bars, 2,
        "{context}：count_in_bars 必须保留 2（默认 0 会在这里露出来）"
    );
    let view = ViewState::from_project(project).expect("重开后的工程必须能投影");
    assert_eq!(
        view.count_in_bars, 2,
        "{context}：ViewState 必须把文档的 2 小节带进界面投影"
    );
}

/// ① 保存重开：GUI 保存 / 打开同一条归档入口。
#[test]
fn save_and_reopen_keeps_metronome_and_count_in_bars() {
    let scratch = Scratch::new();
    let path = scratch.dir.join("transport-roundtrip.yeban");
    let archive = transport_fixture();
    save_archive_file(&archive, &path).expect("保存工程");

    let opened = open_project_document_file(&path, &ProjectOpenOptions::default())
        .expect("重开刚保存的工程");
    assert_transport(&opened.archive.project, "保存重开");
}

/// ② 模板：`template_snapshot` 不改 TransportConfig；落盘后重开仍是新值。
#[test]
fn template_open_keeps_metronome_and_count_in_bars() {
    let scratch = Scratch::new();
    let path = scratch.dir.join("transport-template.yeban");
    let snapshot = template_snapshot(&transport_fixture()).expect("模板快照");
    assert_transport(&snapshot.project, "模板快照（落盘前）");
    save_archive_file(&snapshot, &path).expect("模板落盘");

    let opened =
        open_project_document_file(&path, &ProjectOpenOptions::default()).expect("从模板快照重开");
    assert_transport(&opened.archive.project, "模板重开");
}
